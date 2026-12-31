//! The `box-state` adapter: poll the box's own instrument, snapshot by snapshot.
//!
//! `box-state json` prints one `box-state/v1` document and exits — it is the
//! fleet's lightweight reading of power rails, thermals and clocks, and it is
//! what the runner's own instrument line is, so polling it is in-band
//! observation, not load. `[real]` schema:
//! `box-state/src/lib.rs` (`{"schema":"box-state/v1","unix_ts":…, "rails_uw":{…µW},
//! "thermals_mC":{"<zone>":{"temp":m°C,"trip":m°C}, …}, "freqs_khz":{…}, …}`).
//!
//! Two things this adapter does on purpose:
//!
//! * **It never runs `box-state energy`.** `energy` is a burn: it holds the
//!   box under load to integrate joules. The runtime taps state, not stress.
//! * **A refusal is an observation.** `box-state` exits 3 when its thermal
//!   guard refuses to proceed (family convention, see `box-state/src/main.rs`),
//!   and any nonzero exit or unreadable payload makes this poll
//!   [`PollStatus::Refused`]. Nothing is invented, the refusal goes on the
//!   tape as a tick with `status = "refused"`, and the source backs off
//!   (interval doubled per consecutive refusal up to `backoff_cap_s`) instead
//!   of hammering a box that is asking to be left alone.

use std::process::Command;
use std::time::Duration;

use fleet_cell::json::Value;
use fleet_cell::sha256::sha256_hex;

use crate::conf::BoxStateConf;
use crate::scan;
use crate::source::{FieldStream, Poll, PollStatus, Source};

/// The `box-state/v1` schema tag this adapter expects.
pub const SCHEMA: &str = "box-state/v1";

/// A source that runs a snapshot command and maps its JSON fields.
#[derive(Clone, Debug)]
pub struct BoxState {
    conf: BoxStateConf,
    streams: Vec<FieldStream>,
    next_due: u64,
    interval_s: u64,
    backoff_s: u64,
    refusals: u64,
    /// Seconds of the box's own clock at the first accepted sample.
    origin: Option<f64>,
    snapshots: u64,
}

impl BoxState {
    /// From a validated `[source.NAME]` section and the runtime's default
    /// cadence. A snapshot command is never polled faster than once a second,
    /// whatever the config says: it reads the box, and the guard is the point.
    pub fn new(conf: &BoxStateConf, default_interval_s: u64) -> BoxState {
        let interval_s = conf.interval_s.unwrap_or(default_interval_s).max(1);
        BoxState {
            conf: conf.clone(),
            streams: conf
                .fields
                .iter()
                .cloned()
                .enumerate()
                .map(|(slot, spec)| FieldStream::new(spec, slot))
                .collect(),
            next_due: 0,
            interval_s,
            backoff_s: interval_s,
            refusals: 0,
            origin: None,
            snapshots: 0,
        }
    }

    /// The configured command's argv, for the tape and `check`.
    pub fn argv(&self) -> Vec<String> {
        let mut v = vec![self.conf.command.display().to_string()];
        v.extend(self.conf.args.iter().cloned());
        v
    }

    /// Consecutive refusals so far (0 once the stream speaks again).
    pub fn refusals(&self) -> u64 {
        self.refusals
    }

    /// Snapshots accepted so far.
    pub fn snapshots(&self) -> u64 {
        self.snapshots
    }

    /// Run the command and return its stdout. Kept separate from `poll` so a
    /// test can drive the mapping without touching a real box.
    pub fn run_command(&self) -> Result<String, String> {
        let out = Command::new(&self.conf.command)
            .args(&self.conf.args)
            .output()
            .map_err(|e| format!("spawn {}: {e}", self.conf.command.display()))?;
        if out.status.code() != Some(0) {
            let err = String::from_utf8_lossy(&out.stderr);
            let first = err
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim();
            return Err(format!(
                "exit={} {}",
                out.status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string()),
                if first.is_empty() {
                    "(no stderr)"
                } else {
                    first
                }
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// Map one snapshot's text into records plus its tape provenance.
    ///
    /// `Err(note)` is the refusal path: the payload was unreadable or was not
    /// a `box-state/v1` document.
    pub fn read_snapshot(&mut self, text: &str, exit: Option<i32>) -> Poll {
        if !text.contains("\"schema\":\"") {
            return refused(
                String::from("not a JSON snapshot (no \"schema\" member)"),
                exit,
            );
        }
        let schema = scan::string_after_key(text, "schema").unwrap_or_default();
        if schema != SCHEMA {
            return refused(format!("schema `{schema}` is not {SCHEMA}"), exit);
        }
        let ts = scan::path_number(text, "unix_ts");
        let t = match (self.origin, ts) {
            (None, Some(v)) => {
                self.origin = Some(v);
                0u64
            }
            (Some(a), Some(v)) => ((v - a).max(0.0)).round() as u64,
            // No clock in the payload: fall back to poll count * interval.
            (_, None) => self.snapshots.saturating_mul(self.interval_s),
        };
        let mut values: Vec<(String, f64, Option<f64>)> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        let mut records = Vec::new();
        for stream in &mut self.streams {
            match scan::path_number(text, &stream.spec.path) {
                Some(raw) => {
                    // Same law as the jsonl adapter: a field with a second
                    // declared path feeds vy from it, on the same unit/span.
                    let raw_v = stream
                        .spec
                        .vy_path
                        .as_ref()
                        .and_then(|vy| scan::path_number(text, vy));
                    if stream.spec.vy_path.is_some() && raw_v.is_none() {
                        stream.note_missing_v();
                    }
                    values.push((stream.spec.label.clone(), raw, raw_v));
                    records.push(stream.push_with_v(t, raw, raw_v));
                }
                None => {
                    stream.note_missing();
                    missing.push(stream.spec.label.clone());
                }
            }
        }
        if records.is_empty() {
            return refused(
                format!(
                    "snapshot carries none of the configured fields ({missing})",
                    missing = missing.join(", ")
                ),
                exit,
            );
        }
        let mut measurement = vec![
            (
                "command".to_string(),
                Value::Arr(self.argv().iter().map(|a| Value::Str(a.clone())).collect()),
            ),
            ("exit".to_string(), exit_value(exit)),
            ("schema".to_string(), Value::Str(schema.to_string())),
            (
                "payload_sha256".to_string(),
                Value::Str(sha256_hex(text.as_bytes())),
            ),
            (
                "box_ts".to_string(),
                match ts {
                    Some(v) => Value::num_f(v),
                    None => Value::Null,
                },
            ),
            ("t".to_string(), Value::num_u(t)),
            (
                "fields".to_string(),
                Value::Obj(
                    values
                        .iter()
                        .map(|(label, raw, raw_v)| {
                            let stream = self
                                .streams
                                .iter()
                                .find(|s| &s.spec.label == label)
                                .expect("field");
                            (label.clone(), stream.sample_value(*raw, *raw_v))
                        })
                        .collect(),
                ),
            ),
        ];
        if !missing.is_empty() {
            measurement.push((
                "missing_fields".to_string(),
                Value::Arr(missing.iter().map(|m| Value::Str(m.clone())).collect()),
            ));
        }
        // The whole snapshot rides inside `measurement` (the tape format is
        // frozen: everything new lives under `measurement`).
        match Value::parse(text.trim()) {
            Ok(v) => measurement.push(("payload".to_string(), v)),
            Err(e) => {
                measurement.push((
                    "payload_parse".to_string(),
                    Value::Str(format!("skipped: {e}")),
                ));
            }
        }
        self.snapshots += 1;
        Poll {
            records,
            status: PollStatus::Ok,
            measurement,
        }
    }

    fn note_refusal(&mut self, now_s: u64) {
        self.refusals += 1;
        // 1x, 2x, 4x ... capped: a box that refuses is asked less, not more.
        self.backoff_s = (self
            .interval_s
            .saturating_mul(1u64 << (self.refusals - 1).min(6)))
        .min(self.conf.backoff_cap_s.max(1));
        self.next_due = now_s.saturating_add(self.backoff_s);
    }

    fn note_success(&mut self, now_s: u64) {
        self.refusals = 0;
        self.backoff_s = self.interval_s;
        self.next_due = now_s.saturating_add(self.interval_s);
    }
}

/// The tape's `exit` for a refusal: the status the process reported, or `null`
/// when it never ran. A spawn failure has no exit status, and `exit as u64`
/// would record one anyway (`18446744073709551615`) — that is a lie on a
/// tamper-evident log, so it is not what gets written.
fn exit_value(exit: Option<i32>) -> Value {
    match exit {
        Some(code) => Value::num_u(code as u64),
        None => Value::Null,
    }
}

/// One refusal: the reason and the exit status (or its absence) on the tape.
pub fn refused(note: impl Into<String>, exit: Option<i32>) -> Poll {
    let mut p = Poll::refused(note);
    p.measurement.push(("exit".to_string(), exit_value(exit)));
    p
}

impl Source for BoxState {
    fn name(&self) -> &str {
        &self.conf.name
    }

    fn kind(&self) -> &'static str {
        "boxstate"
    }

    fn next_due_s(&self) -> u64 {
        self.next_due
    }

    fn interval_s(&self) -> u64 {
        self.interval_s
    }

    fn poll(&mut self, now_s: u64) -> Poll {
        match self.run_command() {
            Err(note) => {
                let mut p = refused(note.clone(), None);
                p.measurement.push((
                    "command".to_string(),
                    Value::Arr(self.argv().iter().map(|a| Value::Str(a.clone())).collect()),
                ));
                self.note_refusal(now_s);
                p
            }
            Ok(text) => {
                let poll = self.read_snapshot(&text, Some(0));
                match poll.status {
                    PollStatus::Refused(_) => self.note_refusal(now_s),
                    _ => self.note_success(now_s),
                }
                poll
            }
        }
    }
}

/// The guard used by tests and by `check`: is the instrument even there?
pub fn probe(conf: &BoxStateConf) -> Result<(), String> {
    if !conf.command.exists() {
        return Err(format!("command not found: {}", conf.command.display()));
    }
    let out = Command::new(&conf.command)
        .args(&conf.args)
        .output()
        .map_err(|e| format!("spawn {}: {e}", conf.command.display()))?;
    match out.status.code() {
        Some(0) => {}
        Some(3) => {
            return Err(
                "box-state thermal guard refused (exit 3) — the daemon will record refusals"
                    .to_string(),
            )
        }
        Some(c) => return Err(format!("command exited {c}")),
        None => return Err("command killed by signal".to_string()),
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if !text.contains(SCHEMA) {
        return Err(format!("stdout has no {SCHEMA} tag"));
    }
    Ok(())
}

/// Sleep between cycles. Lives here so the loop and the adapters share one
/// `Duration` import and the daemon's only blocking call is obvious.
pub(crate) fn sleep_secs(s: u64) {
    if s > 0 {
        std::thread::sleep(Duration::from_secs(s));
    }
}
