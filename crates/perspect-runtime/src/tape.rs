//! The tape: `unoq-witness/tape.py`'s hash chain, written through the family
//! crate that owns it.
//!
//! The design is explicit that the tape is not a new format — "fleet-evidence's
//! canonical chain (sha256, prev_hash, tape.py compatible) IS the tape"
//! (`perspect-engine-design.md` §3.2), and §3's box for it says the engine
//! treats the head digest as `now` and any prefix as replayable history.
//!
//! So this module owns no hashing and no canonical JSON: it delegates to
//! [`fleet_cell::tape`], whose chain writer is the byte-exact Rust twin of
//! `tape.py`/`verify_tape.py` (five top-level fields, genesis = 64 zeros,
//! Python-`repr` number parity — cross-verified against real Python-written
//! tapes in fleet-cell's own suite). Everything the runtime invents lives
//! *inside* `measurement`, which is exactly how fleet-cell's `--tape` ingest
//! keeps `tape.py` working byte-for-byte.

use std::path::{Path, PathBuf};

use fleet_cell::json::Value;
use fleet_cell::tape as chain;

/// The record this crate appends, as `tape.py` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapeLine {
    /// Chain position (`seq`), assigned by the tape, not by the daemon.
    pub seq: u64,
    /// The record's own sha256 — the next line's `prev_hash`.
    pub sha256: String,
}

/// An appendable tape, remembering its head so the loop can report it without
/// re-reading the file every cycle.
#[derive(Clone, Debug)]
pub struct Tape {
    path: PathBuf,
    head: Option<String>,
    records: u64,
    appended: u64,
}

impl Tape {
    /// Open (or start) a tape, reading its current head.
    pub fn open(path: &Path) -> Result<Tape, String> {
        chain::ensure_parent(path)?;
        let last = chain::read_last(path)?;
        let head = last
            .as_ref()
            .and_then(|v| v.get("sha256"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let records = if path.exists() {
            chain::iter_records(path)?.len() as u64
        } else {
            0
        };
        Ok(Tape {
            path: path.to_path_buf(),
            head,
            records,
            appended: 0,
        })
    }

    /// Where it writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The head digest: `now`, per the design. `None` for a genesis tape.
    pub fn head(&self) -> Option<&str> {
        self.head.as_deref()
    }

    /// Chain length on disk.
    pub fn records(&self) -> u64 {
        self.records
    }

    /// Lines appended by this handle.
    pub fn appended(&self) -> u64 {
        self.appended
    }

    /// Append one measurement object as a chain record. `ts_token` is the
    /// wall-clock `ts` field (seconds, rendered by [`crate::source::now_ts_token`]
    /// so `tape.py`'s float repr parity holds).
    pub fn append(&mut self, ts_token: &str, measurement: &Value) -> Result<TapeLine, String> {
        let (rec, _lineno) = chain::append_record(&self.path, ts_token.to_string(), measurement)?;
        let seq = rec
            .get("seq")
            .and_then(|v| v.as_u64())
            .ok_or("appended record lost seq")?;
        let sha256 = rec
            .get("sha256")
            .and_then(|v| v.as_str())
            .ok_or("appended record lost sha256")?
            .to_string();
        self.head = Some(sha256.clone());
        self.records = self.records.max(seq + 1);
        self.appended += 1;
        Ok(TapeLine { seq, sha256 })
    }
}

/// What a chain walk found.
#[derive(Clone, Debug)]
pub struct ChainReport {
    /// Records walked.
    pub records: usize,
    /// Did every link and hash hold?
    pub verified: bool,
    /// The last record's sha256 (genesis zeros for an empty tape).
    pub head_hash: String,
    /// `(line, error, detail)` for every break, first one first.
    pub errors: Vec<(usize, String, String)>,
}

impl ChainReport {
    /// The human-readable walk, ending in the family's YES/NO verdict line.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for (line, err, detail) in &self.errors {
            s.push_str(&format!("FAIL line {line}: {err} {detail}\n"));
        }
        s.push_str(&format!(
            "RESULT tape_records={} tape_verified={} tape_head={}\n",
            self.records,
            if self.verified { "YES" } else { "NO" },
            self.head_hash
        ));
        s
    }
}

/// Re-walk a tape with the family verifier: field presence, `seq` order,
/// `prev_hash` links, recomputed sha256 over the canonical
/// `{seq, ts, measurement, prev_hash}`.
pub fn verify(path: &Path) -> Result<ChainReport, String> {
    let r = chain::verify_tape(path)?;
    Ok(ChainReport {
        records: r.records,
        verified: r.verified,
        head_hash: r.head_hash,
        errors: r
            .errors
            .iter()
            .map(|e| {
                (
                    e.line,
                    e.error.clone(),
                    e.detail.clone().unwrap_or_default(),
                )
            })
            .collect(),
    })
}

/// Hex for a 32-byte digest, the way the tape and the frames name it.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "perspect-runtime-tape-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_file(&p);
        p
    }

    fn meas(kind: &str) -> Value {
        Value::obj(vec![("kind", Value::Str(kind.to_string()))])
    }

    #[test]
    fn appends_chain_and_verifies() {
        let p = tmp("chain.jsonl");
        let mut t = Tape::open(&p).unwrap();
        assert_eq!(t.head(), None);
        let l0 = t.append("1798684059.5", &meas("a")).unwrap();
        assert_eq!(l0.seq, 0);
        let l1 = t.append("1798684071.5", &meas("b")).unwrap();
        assert_eq!(l1.seq, 1);
        assert_eq!(t.head(), Some(l1.sha256.as_str()));
        let r = verify(&p).unwrap();
        assert!(r.verified, "errors: {:?}", r.errors);
        assert_eq!(r.records, 2);
        assert_eq!(r.head_hash, l1.sha256);
        // Reopening a populated tape continues the chain, it does not restart it.
        let mut t2 = Tape::open(&p).unwrap();
        assert_eq!(t2.head(), Some(l1.sha256.as_str()));
        let l2 = t2.append("1798684083.5", &meas("c")).unwrap();
        assert_eq!(l2.seq, 2);
        assert!(verify(&p).unwrap().verified);
        drop(fs::remove_file(&p));
    }

    #[test]
    fn a_tampered_line_breaks_the_walk_at_that_line() {
        let p = tmp("tamper.jsonl");
        let mut t = Tape::open(&p).unwrap();
        t.append("1.0", &meas("x")).unwrap();
        t.append("2.0", &meas("y")).unwrap();
        t.append("3.0", &meas("z")).unwrap();
        let text = fs::read_to_string(&p).unwrap();
        let tampered = text.replace("\"kind\":\"y\"", "\"kind\":\"TAMPERED\"");
        assert_ne!(tampered, text);
        fs::write(&p, tampered).unwrap();
        let r = verify(&p).unwrap();
        assert!(!r.verified);
        assert_eq!(
            r.errors[0].0, 2,
            "first break must be line 2: {:?}",
            r.errors
        );
        assert_eq!(r.errors[0].1, "hash mismatch");
        drop(fs::remove_file(&p));
    }
}
