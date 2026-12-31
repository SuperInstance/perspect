//! Persisted tail offsets: the daemon's memory of where each jsonl source
//! stopped, so a restart continues the tail instead of re-reading the stream.
//!
//! One small JSON document lives next to the tape — `<tape>.offsets.json` —
//! written atomically (`.part` sibling + rename, the same convention as
//! `latest.txt`), holding one entry per file-tailed source:
//!
//! ```text
//! { "kind": "perspect-runtime/offsets/v1", "version": 1,
//!   "sources": { "<name>": { path, offset, origin, index, lines, comments,
//!                             blanks, malformed, restarted, head_sha256 } } }
//! ```
//!
//! Rotation safety, stated exactly: resuming from a persisted `offset` is
//! only honest if the file on disk is still the same file the offset was
//! earned on. Two checks guard that:
//!
//! * **Size**: a file smaller than the recorded offset shrank (truncated in
//!   place) — it cannot still hold what was already read. Restart from 0.
//! * **Head line**: the sha256 of the file's first complete line (bytes up to
//!   and including its `\n`) was recorded when that line was consumed. A
//!   replacement whose first line differs is a rotated/rewritten file, even
//!   when the size grew. Restart from 0.
//!
//! A restart is always safe (worst case: a re-read of a stream the tap
//! tolerates, counted `restarted` on the tape) and a mis-tail never is, so a
//! mismatch anywhere — missing file, unreadable head, a head line longer than
//! [`HEAD_SCAN_CAP`] — drops the state and logs a WARN rather than guessing.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use fleet_cell::json::Value;
use fleet_cell::sha256::sha256_hex;

/// The `kind` tag of the offsets document.
pub const TAG: &str = "perspect-runtime/offsets/v1";

/// File format version (a future v2 reader can tell the difference).
pub const VERSION: u64 = 1;

/// How far the verifier scans for the first `\n` when re-hashing the head
/// line. A head line longer than this cannot be verified and restarts the
/// tail from 0 — safe, never a mis-tail.
pub const HEAD_SCAN_CAP: u64 = 16 * 1024 * 1024;

/// Where the state file for a tape lives: right next to it, derived name.
pub fn path_for(tape: &Path) -> PathBuf {
    PathBuf::from(format!("{}.offsets.json", tape.display()))
}

/// One jsonl source's resumable tail position, exactly as the tail carries it
/// in memory (see [`crate::jsonl::JsonlTail`]).
#[derive(Clone, Debug, PartialEq)]
pub struct TailState {
    /// The file this position was earned on.
    pub path: PathBuf,
    /// Bytes consumed (complete lines only).
    pub offset: u64,
    /// The stream clock's first accepted sample; `None` = not seen yet.
    pub origin: Option<f64>,
    /// Accepted-line index (the no-clock `t` sequence continues from here).
    pub index: u64,
    /// Lines that carried at least one configured field.
    pub lines: u64,
    /// `#` comment lines skipped.
    pub comments: u64,
    /// Blank lines skipped.
    pub blanks: u64,
    /// Lines that yielded none of the configured fields.
    pub malformed: u64,
    /// Restarts from genesis observed so far.
    pub restarted: u64,
    /// sha256 of the file's first complete line, recorded when it was
    /// consumed. `None` while no line has been consumed yet.
    pub head_sha256: Option<String>,
    /// 0.3: the tail's watermark head (highest stream tick acknowledged by
    /// its single producer) — the closed line survives a restart, so a
    /// governed tail does not treat its first post-restart batch as the
    /// founding event. `None` = nothing acknowledged yet. Absent from 0.2
    /// documents, which parse as `None` (the watermark then relearns from
    /// the resumed stream — position honesty never depends on it).
    pub watermark: Option<u64>,
    /// 0.3: past-stamped records refused by the arrival gate (jsonl tails
    /// with `allowed_lateness` set). A counter, like `lines`: a 0.2
    /// document missing it resumes the count at 0; a 0.2 reader ignores
    /// the key entirely (from_value reads only fields it knows).
    pub late_dropped: u64,
}

impl TailState {
    /// The document form stored under the source's name.
    pub fn to_value(&self) -> Value {
        Value::Obj(vec![
            (
                "path".to_string(),
                Value::Str(self.path.display().to_string()),
            ),
            ("offset".to_string(), Value::num_u(self.offset)),
            (
                "origin".to_string(),
                self.origin.map(Value::num_f).unwrap_or(Value::Null),
            ),
            ("index".to_string(), Value::num_u(self.index)),
            ("lines".to_string(), Value::num_u(self.lines)),
            ("comments".to_string(), Value::num_u(self.comments)),
            ("blanks".to_string(), Value::num_u(self.blanks)),
            ("malformed".to_string(), Value::num_u(self.malformed)),
            ("restarted".to_string(), Value::num_u(self.restarted)),
            (
                "head_sha256".to_string(),
                self.head_sha256
                    .as_deref()
                    .map(|s| Value::Str(s.to_string()))
                    .unwrap_or(Value::Null),
            ),
            (
                "watermark".to_string(),
                self.watermark.map(Value::num_u).unwrap_or(Value::Null),
            ),
            ("late_dropped".to_string(), Value::num_u(self.late_dropped)),
        ])
    }

    /// Read one entry back, or a reason it is unusable. Numbers must be whole
    /// and fields present: a half-parsed state could mis-tail, so a bad entry
    /// is dropped, never repaired.
    pub fn from_value(v: &Value) -> Result<TailState, String> {
        let num = |k: &str| -> Result<u64, String> {
            v.get(k)
                .and_then(|x| x.as_u64())
                .ok_or_else(|| format!("`{k}` is missing or not a whole number"))
        };
        let origin = match v.get("origin") {
            None | Some(Value::Null) => None,
            Some(x) => Some(x.as_f64().ok_or("`origin` is not a number")?),
        };
        let head_sha256 = match v.get("head_sha256") {
            None | Some(Value::Null) => None,
            Some(x) => Some(
                x.as_str()
                    .filter(|s| s.len() == 64)
                    .ok_or("`head_sha256` is not a 64-char hex digest")?
                    .to_string(),
            ),
        };
        Ok(TailState {
            path: PathBuf::from(
                v.get("path")
                    .and_then(|x| x.as_str())
                    .ok_or("`path` is missing")?,
            ),
            offset: num("offset")?,
            origin,
            index: num("index")?,
            lines: num("lines")?,
            comments: num("comments")?,
            blanks: num("blanks")?,
            malformed: num("malformed")?,
            restarted: num("restarted")?,
            head_sha256,
            // 0.3 keys are OPTIONAL by contract: a 0.2 document is whole,
            // not half-parsed (these are freshness/counter fields — the
            // mis-tail risk lives entirely in the keys above, which stay
            // mandatory). A present-but-broken 0.3 value is still an error.
            watermark: match v.get("watermark") {
                None | Some(Value::Null) => None,
                Some(x) => Some(x.as_u64().ok_or("`watermark` is not a whole number")?),
            },
            late_dropped: match v.get("late_dropped") {
                None | Some(Value::Null) => 0,
                Some(x) => x.as_u64().ok_or("`late_dropped` is not a whole number")?,
            },
        })
    }
}

/// What checking a persisted position against the file on disk concluded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resume {
    /// The file still matches the position — safe to continue at `offset`.
    Ok,
    /// The position is not trustworthy: restart this tail from byte 0. The
    /// string is the WARN's reason.
    Restart(String),
}

/// Check one persisted state against the file as it exists now.
///
/// A missing file is NOT a restart condition here: a stream whose file has not
/// appeared yet (or vanished mid-history) keeps its state — the tail's own
/// shrink/head checks handle what it sees when bytes show up, and a vanished
/// file with a stored head line is caught the moment a replacement appears.
pub fn check(state: &TailState) -> Resume {
    let meta = match fs::metadata(&state.path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Resume::Ok,
        Err(e) => return Resume::Restart(format!("{}: {e}", state.path.display())),
    };
    if meta.len() < state.offset {
        return Resume::Restart(format!(
            "file shrank below the recorded offset ({} < {})",
            meta.len(),
            state.offset
        ));
    }
    if let Some(want) = &state.head_sha256 {
        match first_line_sha256(&state.path) {
            Some(got) => {
                if got == *want {
                    Resume::Ok
                } else {
                    Resume::Restart(format!(
                        "the first line changed (head {} != recorded {}) — the file was replaced or rotated",
                        &got[..16],
                        &want[..16]
                    ))
                }
            }
            None => Resume::Restart(
                "the first line can no longer be re-read — restarting from genesis".to_string(),
            ),
        }
    } else {
        Resume::Ok
    }
}

/// sha256 over the file's first complete line (through the `\n`, inclusive).
/// `None` when the file is unreadable, empty, or has no `\n` within
/// [`HEAD_SCAN_CAP`].
pub fn first_line_sha256(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut chunk).ok()?;
        if n == 0 {
            return None; // EOF before any newline
        }
        if let Some(pos) = chunk[..n].iter().position(|b| *b == b'\n') {
            buf.extend_from_slice(&chunk[..=pos]);
            return Some(sha256_hex(&buf));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() as u64 > HEAD_SCAN_CAP {
            return None;
        }
    }
}

/// The whole state file: one entry per file-tailed source, plus the save
/// bookkeeping (write only when something moved).
#[derive(Clone, Debug)]
pub struct Offsets {
    path: PathBuf,
    sources: BTreeMap<String, TailState>,
    dirty: bool,
}

impl Offsets {
    /// An empty store that saves to `path`.
    pub fn new(path: &Path) -> Offsets {
        Offsets {
            path: path.to_path_buf(),
            sources: BTreeMap::new(),
            dirty: false,
        }
    }

    /// Where this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The recorded sources, in name order.
    pub fn sources(&self) -> impl Iterator<Item = (&String, &TailState)> {
        self.sources.iter()
    }

    /// Load a store. A missing file is genesis, not an error: `(empty, None)`.
    /// An unreadable or unrecognised document is `(empty, Some(warning))` —
    /// the daemon keeps running with fresh tails rather than trusting bytes it
    /// cannot read.
    pub fn load(path: &Path) -> (Offsets, Option<String>) {
        let mut store = Offsets::new(path);
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (store, None),
            Err(e) => {
                return (
                    store,
                    Some(format!(
                        "{}: {e} — tails restart from genesis",
                        path.display()
                    )),
                )
            }
        };
        let doc = match Value::parse(text.trim()) {
            Ok(v) => v,
            Err(e) => {
                return (
                    store,
                    Some(format!(
                        "{}: not readable JSON ({e}) — tails restart from genesis",
                        path.display()
                    )),
                )
            }
        };
        if doc.get("kind").and_then(|v| v.as_str()) != Some(TAG) {
            return (
                store,
                Some(format!(
                    "{}: not a `{TAG}` document — tails restart from genesis",
                    path.display()
                )),
            );
        }
        let mut sources: BTreeMap<String, TailState> = BTreeMap::new();
        let mut warn: Option<String> = None;
        match doc.get("sources") {
            Some(Value::Obj(m)) => {
                for (name, v) in m {
                    match TailState::from_value(v) {
                        Ok(st) => {
                            sources.insert(name.clone(), st);
                        }
                        Err(e) => {
                            warn = Some(format!(
                                "{}: entry `{name}` unusable ({e}) — that tail restarts from genesis",
                                path.display()
                            ));
                        }
                    }
                }
            }
            _ => {
                warn = Some(format!(
                    "{}: has no usable `sources` block — tails restart from genesis",
                    path.display()
                ));
            }
        }
        if warn.is_some() {
            return (Offsets::new(path), warn);
        }
        store.sources = sources;
        (store, None)
    }

    /// The persisted position for a source, if any.
    pub fn get(&self, name: &str) -> Option<&TailState> {
        self.sources.get(name)
    }

    /// Forget a source's position (after a failed rotation check).
    pub fn remove(&mut self, name: &str) {
        if self.sources.remove(name).is_some() {
            self.dirty = true;
        }
    }

    /// Record where a tail stands. Returns whether the entry actually changed
    /// (the loop saves only when something moved).
    pub fn set(&mut self, name: &str, state: &TailState) -> bool {
        match self.sources.get(name) {
            Some(old) if old == state => false,
            _ => {
                self.sources.insert(name.to_string(), state.clone());
                self.dirty = true;
                true
            }
        }
    }

    /// Write the document atomically: canonical JSON to a `.part` sibling,
    /// then rename — a reader (or a crash) sees either the old file or the
    /// new one, never a half-written state.
    pub fn save(&mut self) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            if !dir.as_os_str().is_empty() {
                fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
        }
        let doc = Value::Obj(vec![
            ("kind".to_string(), Value::Str(TAG.to_string())),
            ("version".to_string(), Value::num_u(VERSION)),
            (
                "sources".to_string(),
                Value::Obj(
                    self.sources
                        .iter()
                        .map(|(n, s)| (n.clone(), s.to_value()))
                        .collect(),
                ),
            ),
        ]);
        let stage = PathBuf::from(format!("{}.part", self.path.display()));
        fs::write(&stage, doc.canonical() + "\n")
            .map_err(|e| format!("{}: {e}", stage.display()))?;
        fs::rename(&stage, &self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        self.dirty = false;
        Ok(())
    }

    /// The persisted offset of a source, for logs and `check`.
    pub fn offset_of(&self, name: &str) -> Option<u64> {
        self.sources.get(name).map(|s| s.offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "perspect-runtime-offsets-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        let _ = fs::remove_file(&p);
        p
    }

    fn state(path: &Path, offset: u64) -> TailState {
        TailState {
            path: path.to_path_buf(),
            offset,
            origin: Some(1798700000.5),
            index: 12,
            lines: 10,
            comments: 1,
            blanks: 1,
            malformed: 2,
            restarted: 0,
            head_sha256: Some(fleet_cell::sha256::sha256_hex(b"first line\n")),
            watermark: Some(1798701234),
            late_dropped: 0,
        }
    }

    #[test]
    fn save_and_load_round_trip_is_exact() {
        let dir = tmp("roundtrip");
        fs::create_dir_all(&dir).unwrap();
        let stream = dir.join("s.jsonl");
        fs::write(&stream, "first line\nsecond\n").unwrap();
        let off_path = path_for(&dir.join("t.jsonl"));
        let mut store = Offsets::new(&off_path);
        assert!(store.save().is_ok(), "clean save is a no-op");
        assert!(store.set("s", &state(&stream, 11)));
        assert!(
            !store.set("s", &state(&stream, 11)),
            "unchanged set is not dirty"
        );
        store.save().unwrap();
        assert!(
            !off_path.with_extension("json.part").exists(),
            "stage cleaned"
        );
        let (back, warn) = Offsets::load(&off_path);
        assert!(warn.is_none(), "warn: {warn:?}");
        let got = back.get("s").expect("entry");
        assert_eq!(got, &state(&stream, 11));
        assert_eq!(back.offset_of("s"), Some(11));
        // The head line still matches the file: resuming is allowed.
        assert_eq!(check(got), Resume::Ok);
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_replaced_file_restarts_and_a_shrunken_file_restarts() {
        let dir = tmp("rotate");
        fs::create_dir_all(&dir).unwrap();
        let stream = dir.join("s.jsonl");
        fs::write(&stream, "first line\nsecond\n").unwrap();
        let st = state(&stream, 11);
        assert_eq!(check(&st), Resume::Ok);
        // Same size, different first line: the head hash catches it.
        fs::write(&stream, "FIRST line\nsecond\n").unwrap();
        match check(&st) {
            Resume::Restart(r) => assert!(r.contains("first line changed"), "{r}"),
            Resume::Ok => panic!("a replaced head must not resume"),
        }
        // Shrink below the offset: caught even before the head is consulted.
        fs::write(&stream, "short").unwrap();
        match check(&st) {
            Resume::Restart(r) => assert!(r.contains("shrank"), "{r}"),
            Resume::Ok => panic!("a truncated file must not resume"),
        }
        // Missing file: keep the position — the head check guards whatever
        // appears later, and a tail with no bytes read has nothing to mis-tail.
        fs::remove_file(&stream).unwrap();
        assert_eq!(check(&st), Resume::Ok);
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn unreadable_documents_degrade_to_genesis_with_a_warning() {
        let dir = tmp("corrupt");
        fs::create_dir_all(&dir).unwrap();
        let p = path_for(&dir.join("t.jsonl"));
        let (store, warn) = Offsets::load(&p);
        assert!(warn.is_none(), "a missing file is genesis, not a warning");
        assert!(store.sources().next().is_none());
        fs::write(&p, "not json at all").unwrap();
        let (store, warn) = Offsets::load(&p);
        assert!(warn.is_some(), "garbage must warn");
        assert!(store.sources().next().is_none());
        fs::write(&p, "{\"kind\":\"other/thing\",\"sources\":{}}").unwrap();
        let (store, warn) = Offsets::load(&p);
        assert!(warn.is_some(), "a foreign document must warn");
        assert!(store.sources().next().is_none());
        drop(fs::remove_dir_all(&dir));
    }
}
