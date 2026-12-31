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

use std::fs;
use std::io::Write;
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

/// An appendable tape with a **cached head**: the chain walk a fresh append
/// needs (`seq`, `prev_hash`) is remembered in memory, so an append costs one
/// metadata call, one record hash, and one write — not a re-read of the file.
///
/// fleet-cell's own `append_record` re-walks the tape on every call (its
/// line-number return wants a full count), so calling it per cycle makes
/// appends O(file). This type composes the record from fleet-cell's public
/// format primitives instead — `GENESIS`, `record_hash`, canonical JSON — so
/// the bytes on disk are exactly what `append_record` would have written
/// (pinned by a test), while the file is consulted fully only twice at most:
/// once at `open` (recovery) and once per detected out-of-band change
/// (resync). A same-size rewrite by another writer is not detectable here —
/// that is what `tape-verify` after the run is for.
#[derive(Clone, Debug)]
pub struct Tape {
    path: PathBuf,
    head: Option<String>,
    /// `seq` the next append will carry (= head record's seq + 1).
    next_seq: u64,
    records: u64,
    appended: u64,
    /// Tape bytes as last seen by this handle (the cheap staleness check).
    file_len: u64,
}

impl Tape {
    /// Open (or start) a tape, reading its current head and length (the one
    /// full-file recovery the cache is allowed).
    pub fn open(path: &Path) -> Result<Tape, String> {
        chain::ensure_parent(path)?;
        let last = chain::read_last(path)?;
        let mut head = None;
        let mut next_seq = 0u64;
        if let Some(v) = &last {
            let seq = v
                .get("seq")
                .and_then(|x| x.as_u64())
                .ok_or("last record missing numeric seq")?;
            let sha = v
                .get("sha256")
                .and_then(|x| x.as_str())
                .ok_or("last record missing sha256")?
                .to_string();
            next_seq = seq + 1;
            head = Some(sha);
        }
        let records = if path.exists() {
            chain::iter_records(path)?.len() as u64
        } else {
            0
        };
        let file_len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        Ok(Tape {
            path: path.to_path_buf(),
            head,
            next_seq,
            records,
            appended: 0,
            file_len,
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
        let len_now = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if len_now != self.file_len {
            self.resync(len_now)?;
        }
        let (seq, prev_hash) = match &self.head {
            Some(h) => (self.next_seq, h.clone()),
            None => (0u64, chain::GENESIS.to_string()),
        };
        // The exact field set and construction order of fleet-cell's
        // append_record, from its public primitives: identical bytes.
        let mut rec = Value::obj(vec![
            ("seq", Value::Num(seq.to_string())),
            ("ts", Value::Num(ts_token.to_string())),
            ("measurement", measurement.clone()),
            ("prev_hash", Value::Str(prev_hash)),
            ("sha256", Value::Str(String::new())),
        ]);
        let h = chain::record_hash(&rec).ok_or("internal: hash fields missing")?;
        if let Value::Obj(m) = &mut rec {
            for (k, v) in m.iter_mut() {
                if k == "sha256" {
                    *v = Value::Str(h.clone());
                }
            }
        }
        let line = rec.canonical();
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        f.write_all(line.as_bytes())
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        f.write_all(b"\n")
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        self.head = Some(h.clone());
        self.next_seq = seq + 1;
        self.records = self.records.max(seq + 1);
        self.file_len += line.len() as u64 + 1;
        self.appended += 1;
        Ok(TapeLine { seq, sha256: h })
    }

    /// Re-derive the head and count from disk after the file moved without
    /// this handle (another writer appended, or the tape was truncated).
    /// The one O(file) pass the cache cannot skip — kept rare by the
    /// metadata check that triggers it.
    fn resync(&mut self, len_now: u64) -> Result<(), String> {
        let last = chain::read_last(&self.path)?;
        match &last {
            Some(v) => {
                let seq = v
                    .get("seq")
                    .and_then(|x| x.as_u64())
                    .ok_or("external writer: last record missing numeric seq")?;
                let sha = v
                    .get("sha256")
                    .and_then(|x| x.as_str())
                    .ok_or("external writer: last record missing sha256")?
                    .to_string();
                self.head = Some(sha);
                self.next_seq = seq + 1;
            }
            None => {
                self.head = None;
                self.next_seq = 0;
            }
        }
        self.records = if len_now == 0 {
            0
        } else {
            chain::iter_records(&self.path)?.len() as u64
        };
        self.file_len = len_now;
        Ok(())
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
    fn cached_appends_write_the_bytes_the_format_owner_writes() {
        let a = tmp("parity-runtime.jsonl");
        let b = tmp("parity-fleetcell.jsonl");
        let meas = |i: u64| {
            Value::obj(vec![
                ("i", Value::num_u(i)),
                ("s", Value::Str(format!("m{i}"))),
            ])
        };
        let toks = ["1798684059.5", "1798684071.125", "1798684083.0"];
        let mut t = Tape::open(&a).unwrap();
        for (i, tok) in toks.iter().enumerate() {
            t.append(tok, &meas(i as u64)).unwrap();
        }
        for (i, tok) in toks.iter().enumerate() {
            chain::append_record(&b, tok.to_string(), &meas(i as u64)).unwrap();
        }
        assert_eq!(
            fs::read_to_string(&a).unwrap(),
            fs::read_to_string(&b).unwrap(),
            "the cache must not drift the format even one byte"
        );
        assert!(verify(&a).unwrap().verified);
        drop(fs::remove_file(&a));
        drop(fs::remove_file(&b));
    }

    #[test]
    fn an_out_of_band_writer_is_resynced_and_the_chain_holds() {
        let p = tmp("resync.jsonl");
        let mut t = Tape::open(&p).unwrap();
        t.append("1.0", &meas("x")).unwrap();
        // Someone else appends while this handle sleeps (a second daemon or a
        // manual ingest): the metadata check must catch it before writing.
        chain::append_record(&p, "2.0".to_string(), &meas("foreign")).unwrap();
        let l = t.append("3.0", &meas("y")).unwrap();
        assert_eq!(l.seq, 2, "the cached head must not stamp a forked seq");
        let r = verify(&p).unwrap();
        assert!(r.verified, "errors: {:?}", r.errors);
        assert_eq!(r.records, 3);
        assert_eq!(t.records(), 3);
        // And a truncate-in-place resyncs to genesis, not a stale link.
        fs::write(&p, "").unwrap();
        let l0 = t.append("4.0", &meas("z")).unwrap();
        assert_eq!(l0.seq, 0);
        assert!(verify(&p).unwrap().verified);
        drop(fs::remove_file(&p));
    }

    #[test]
    fn append_cost_stays_flat_as_the_tape_grows() {
        // The 0.1 cost model was O(file) per line (fleet-cell re-counted the
        // whole tape each append). The cached head must make per-append cost
        // independent of tape length; a ratio under 10 per append between a
        // 10-line and a 1000-line run is the pinned bound (old code was ~90).
        let run = |n: u64| -> std::time::Duration {
            let p = tmp(&format!("flat-{n}.jsonl"));
            let mut t = Tape::open(&p).unwrap();
            let started = std::time::Instant::now();
            for i in 0..n {
                t.append("1798684059.5", &meas(&format!("record-{i}")))
                    .unwrap();
            }
            let d = started.elapsed();
            drop(fs::remove_file(&p));
            d
        };
        // One warm-up pass so allocator/first-open noise does not skew small n.
        let _ = run(4);
        let small = run(10);
        let big = run(1000);
        let per_small = small.as_nanos() as f64 / 10.0;
        let per_big = big.as_nanos() as f64 / 1000.0;
        let ratio = per_big / per_small.max(1.0);
        assert!(
            ratio < 10.0,
            "per-append cost grew {ratio:.1}x from 10 to 1000 records — the head cache regressed"
        );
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
