//! The stream-adapter contract and the record mapping every adapter shares.
//!
//! One rule, stated once, applied by both adapters and written into every
//! tape line: a ground-truth field becomes exactly one
//! [`perspect::tap::TimestampedRecord`] per accepted sample, as follows.
//!
//! ```text
//! display = raw / unit.divisor          (e.g. rails_uw µW -> W)
//! level   = (display - low) / (high - low), clamped to [0, 1]   (span given)
//!         = display                                          (no span given)
//! record  = ( t      = whole seconds since this STREAM's first accepted sample,
//!             x      = level,
//!             y      = the field's slot index in `field =` order,
//!             vx     = this level minus the field's previous level,
//!             vy     = 0 )
//! ```
//!
//! So on a panel: **+x is the field's level** across its declared range, one
//! **row band per field** (slot order), and **direction is the trend** — E
//! where the level rose since the last sample, W where it fell, magnitude
//! `|Δlevel|`. The raw values are never thrown away: every field's raw and
//! display value rides on the tape line, so a re-tap with different spans or a
//! different reduction is possible from the tape alone. `[design]`
//!
//! `t` is deliberately *relative*: `perspect::tap::tap` walks buckets from 0
//! to `max(t)/stride`, so absolute unix seconds would make it iterate a
//! hundred million empty buckets. One consequence to state plainly: a site
//! that taps several sources merges timelines whose `t = 0` is each stream's
//! own first sample, which is the honest alignment for streams the daemon
//! started polling together — a site that needs absolute alignment across
//! streams with different histories should tap one source at a time.

use std::time::{SystemTime, UNIX_EPOCH};

use fleet_cell::json::Value;
use perspect::tap::TimestampedRecord;

use crate::conf::{FieldSpec, SourceConf};

/// Unix seconds, right now. The daemon's own clock, used only as a wall hint
/// and for tape `ts` fields — never as an ordering authority (that is the
/// HLC's job, `perspect::tick`).
pub fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Unix milliseconds, right now, as the HLC wall hint.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Unix seconds with a sub-second fraction, rendered the way Python's
/// `json.dumps` would (`tape.py`'s `ts`): the chain hash depends on these
/// bytes, so the family crate that owns the format renders them.
pub fn now_ts_token() -> String {
    fleet_cell::cell::now_ts_token()
}

/// Whether a poll heard anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollStatus {
    /// The stream produced at least one record.
    Ok,
    /// The stream was reachable and had nothing new (tail caught up).
    Empty,
    /// The stream refused or failed: `note` says how, and the daemon records
    /// the refusal on the tape instead of inventing a value or retrying hard.
    Refused(String),
}

impl PollStatus {
    /// The tape's one-word status for this poll.
    pub fn label(&self) -> &'static str {
        match self {
            PollStatus::Ok => "ok",
            PollStatus::Empty => "empty",
            PollStatus::Refused(_) => "refused",
        }
    }
}

/// The result of one poll.
#[derive(Clone, Debug)]
pub struct Poll {
    /// Records mapped from this poll (empty unless [`PollStatus::Ok`]).
    pub records: Vec<TimestampedRecord>,
    /// Heard from the stream, or not.
    pub status: PollStatus,
    /// Source-specific provenance merged into the tape `measurement` block:
    /// the command and its exit, the payload digest, per-field raw values,
    /// byte offsets — whatever makes the tick re-auditable later.
    pub measurement: Vec<(String, Value)>,
}

impl Poll {
    /// A poll that heard nothing new.
    pub fn empty() -> Poll {
        Poll {
            records: Vec::new(),
            status: PollStatus::Empty,
            measurement: Vec::new(),
        }
    }

    /// A refusal, recorded honestly: no records, and the reason on the tape.
    pub fn refused(note: impl Into<String>) -> Poll {
        let note = note.into();
        Poll {
            records: Vec::new(),
            status: PollStatus::Refused(note.clone()),
            measurement: vec![("note".to_string(), Value::Str(note))],
        }
    }
}

/// A stream adapter. Poll-only by design: no subscriptions, no threads, no
/// async — the daemon owns the cadence and calls `poll` when it is due.
pub trait Source {
    /// The configured section name.
    fn name(&self) -> &str;

    /// The configured kind, for the tape and `check`.
    fn kind(&self) -> &'static str;

    /// Unix seconds at which this source next wants to be polled. A refusal
    /// pushes it out (backoff); a successful poll resets it to `now + interval`.
    fn next_due_s(&self) -> u64;

    /// The steady-state poll interval in seconds.
    fn interval_s(&self) -> u64;

    /// Read the stream once. Must not block: v1 adapters are snapshot
    /// readers (one command run, or one file tail from an offset).
    fn poll(&mut self, now_s: u64) -> Poll;
}

/// Per-field state: the slot it owns on the panel and its previous level.
#[derive(Clone, Debug)]
pub struct FieldStream {
    /// The configured field.
    pub spec: FieldSpec,
    /// Row band on the panel (index in `field =` order).
    pub slot: usize,
    /// Previous level, for `vx`.
    prev: Option<f64>,
    /// Samples pushed.
    accepted: u64,
    /// Samples where the path was absent from the payload.
    missing: u64,
}

impl FieldStream {
    /// A fresh stream for `spec` at panel row `slot`.
    pub fn new(spec: FieldSpec, slot: usize) -> FieldStream {
        FieldStream {
            spec,
            slot,
            prev: None,
            accepted: 0,
            missing: 0,
        }
    }

    /// How many samples this field has produced.
    pub fn accepted(&self) -> u64 {
        self.accepted
    }

    /// How many samples did not carry this field.
    pub fn missing(&self) -> u64 {
        self.missing
    }

    /// The level a raw value maps to, per the module mapping.
    pub fn level_of(&self, raw: f64) -> f64 {
        let display = raw / self.spec.unit.divisor();
        match self.spec.span {
            Some((lo, hi)) => ((display - lo) / (hi - lo)).clamp(0.0, 1.0),
            None => display,
        }
    }

    /// The display value (unit-converted, unnormalised) for a raw value.
    pub fn display_of(&self, raw: f64) -> f64 {
        raw / self.spec.unit.divisor()
    }

    /// Note that a sample did not carry this field.
    pub fn note_missing(&mut self) {
        self.missing += 1;
    }

    /// Map one sample: raw value at stream time `t` -> the record.
    pub fn push(&mut self, t: u64, raw: f64) -> TimestampedRecord {
        let level = self.level_of(raw);
        let vx = level - self.prev.unwrap_or(level);
        self.prev = Some(level);
        self.accepted += 1;
        TimestampedRecord {
            t,
            x: level,
            y: self.slot as f64,
            vx,
            vy: 0.0,
        }
    }

    /// The tape's record of one field of one sample: what was read, where it
    /// came from, and what the mapping made of it. Raw is the stored number,
    /// display is the unit-converted one, level is the panel position.
    pub fn sample_value(&self, raw: f64) -> Value {
        Value::obj(vec![
            ("path", Value::Str(self.spec.path.clone())),
            ("unit", Value::Str(self.spec.unit.label().to_string())),
            ("raw", Value::num_f(raw)),
            ("display", Value::num_f(self.display_of(raw))),
            ("level", Value::num_f(self.level_of(raw))),
            (
                "span",
                match self.spec.span {
                    Some((lo, hi)) => Value::Arr(vec![Value::num_f(lo), Value::num_f(hi)]),
                    None => Value::Null,
                },
            ),
        ])
    }
}

/// Build the adapters a config declares, in file order.
pub fn build(conf: &crate::conf::Conf) -> Vec<Box<dyn Source>> {
    conf.sources
        .iter()
        .map(|s| match s {
            SourceConf::BoxState(c) => {
                Box::new(crate::boxstate::BoxState::new(c, conf.runtime.interval_s))
                    as Box<dyn Source>
            }
            SourceConf::Jsonl(c) => {
                Box::new(crate::jsonl::JsonlTail::new(c, conf.runtime.interval_s))
                    as Box<dyn Source>
            }
        })
        .collect()
}
