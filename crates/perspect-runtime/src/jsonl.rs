//! The JSON-lines tail adapter: read what is new, from a byte offset.
//!
//! Semantics, stated exactly (and pinned by `tests/runtime.rs`):
//!
//! * The tail remembers a **byte offset**. Each poll reads from it to the
//!   current end of file and advances it past the **complete** lines only —
//!   a trailing chunk with no `\n` is a half-written line, so it is left for
//!   the next poll. Re-polling an idle file therefore yields zero records,
//!   never duplicates.
//! * A file that has **shrunk** below the recorded offset (truncated or
//!   rotated in place) is re-read from byte 0 and the event is recorded on
//!   the tape as `restarted`. The tail does not guess about rotation.
//! * Blank lines and lines starting with `#` are skipped and counted, so the
//!   shipped fixture can carry its own provenance inline.
//! * A line that yields none of the configured fields is counted `malformed`
//!   and skipped: one bad line cannot stop the daemon, and it shows up in the
//!   counters instead of vanishing.
//! * `ts_key` names the line's clock as a `>`-path (default `unix_ts`). Empty
//!   means the file has no clock: record time is then the accepted-line
//!   index, which is honest ordering without pretending to a clock.

use fleet_cell::json::Value;
use perspect::tap::TimestampedRecord;

use crate::conf::JsonlConf;
use crate::scan;
use crate::source::{FieldStream, Poll, PollStatus, Source};

/// A tailed file plus the fields to read out of its lines.
#[derive(Clone, Debug)]
pub struct JsonlTail {
    conf: JsonlConf,
    streams: Vec<FieldStream>,
    offset: u64,
    next_due: u64,
    interval_s: u64,
    lines: u64,
    comments: u64,
    blanks: u64,
    malformed: u64,
    restarted: u64,
    origin: Option<f64>,
    index: u64,
}

impl JsonlTail {
    /// From a validated `[source.NAME]` section and the runtime's default
    /// cadence. `0` means "look at the file every cycle" — a local tail is
    /// cheap, and tests use it to avoid sleeping in wall-clock time.
    pub fn new(conf: &JsonlConf, default_interval_s: u64) -> JsonlTail {
        let interval_s = conf.interval_s.unwrap_or(default_interval_s);
        JsonlTail {
            conf: conf.clone(),
            streams: conf
                .fields
                .iter()
                .cloned()
                .enumerate()
                .map(|(slot, spec)| FieldStream::new(spec, slot))
                .collect(),
            offset: 0,
            next_due: 0,
            interval_s,
            lines: 0,
            comments: 0,
            blanks: 0,
            malformed: 0,
            restarted: 0,
            origin: None,
            index: 0,
        }
    }

    /// Bytes consumed so far.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Lines accepted so far.
    pub fn lines(&self) -> u64 {
        self.lines
    }

    /// Lines skipped as malformed.
    pub fn malformed(&self) -> u64 {
        self.malformed
    }

    /// Map the new bytes of the file into records plus tape provenance.
    ///
    /// Split out from [`Source::poll`] so a test can feed text without a
    /// filesystem race. `chunk` is the unread tail of the file, possibly
    /// ending in a partial line.
    pub fn read_chunk(&mut self, chunk: &str) -> (Vec<TimestampedRecord>, Vec<(String, Value)>) {
        let before = self.offset;
        let complete: Vec<&str> = match chunk.rsplit_once('\n') {
            Some((head, _partial)) => head.split('\n').collect(),
            None => Vec::new(),
        };
        let consumed = chunk
            .rsplit_once('\n')
            .map(|(head, _partial)| head.len() + 1)
            .unwrap_or(0);
        self.offset += consumed as u64;

        let mut records = Vec::new();
        let mut series: Vec<Value> = Vec::new();
        for raw in complete {
            let line = raw.trim();
            if line.is_empty() {
                self.blanks += 1;
                continue;
            }
            if line.starts_with('#') {
                self.comments += 1;
                continue;
            }
            let ts = if self.conf.ts_key.is_empty() {
                None
            } else {
                scan::path_number(line, &self.conf.ts_key)
            };
            let t = match (self.origin, ts) {
                (None, Some(v)) => {
                    self.origin = Some(v);
                    0u64
                }
                (Some(a), Some(v)) => ((v - a).max(0.0)).round() as u64,
                (_, None) => self.index,
            };
            let mut values: Vec<(String, f64)> = Vec::new();
            for stream in &mut self.streams {
                match scan::path_number(line, &stream.spec.path) {
                    Some(raw_v) => {
                        values.push((stream.spec.label.clone(), raw_v));
                        records.push(stream.push(t, raw_v));
                    }
                    None => stream.note_missing(),
                }
            }
            self.index += 1;
            if values.is_empty() {
                self.malformed += 1;
                continue;
            }
            self.lines += 1;
            let fields = Value::Obj(
                values
                    .iter()
                    .map(|(label, raw)| {
                        let st = self
                            .streams
                            .iter()
                            .find(|s| &s.spec.label == label)
                            .expect("label came from a stream");
                        (label.clone(), st.sample_value(*raw))
                    })
                    .collect(),
            );
            series.push(Value::obj(vec![
                ("t", Value::num_u(t)),
                ("line_ts", ts.map(Value::num_f).unwrap_or(Value::Null)),
                ("fields", fields),
            ]));
        }
        let detail = vec![
            ("lines".to_string(), Value::num_u(series.len() as u64)),
            ("offset_before".to_string(), Value::num_u(before)),
            ("offset_after".to_string(), Value::num_u(self.offset)),
            ("lines_total".to_string(), Value::num_u(self.lines)),
            ("comments".to_string(), Value::num_u(self.comments)),
            ("blanks".to_string(), Value::num_u(self.blanks)),
            ("malformed".to_string(), Value::num_u(self.malformed)),
            ("restarted_total".to_string(), Value::num_u(self.restarted)),
            ("series".to_string(), Value::Arr(series)),
        ];
        (records, detail)
    }

    fn provenance(&self) -> Vec<(String, Value)> {
        vec![
            (
                "path".to_string(),
                Value::Str(self.conf.path.display().to_string()),
            ),
            ("ts_key".to_string(), Value::Str(self.conf.ts_key.clone())),
        ]
    }
}

impl Source for JsonlTail {
    fn name(&self) -> &str {
        &self.conf.name
    }

    fn kind(&self) -> &'static str {
        "jsonl"
    }

    fn next_due_s(&self) -> u64 {
        self.next_due
    }

    fn interval_s(&self) -> u64 {
        self.interval_s
    }

    fn poll(&mut self, now_s: u64) -> Poll {
        self.next_due = now_s.saturating_add(self.interval_s);
        let size = match std::fs::metadata(&self.conf.path) {
            Ok(m) => m.len(),
            Err(e) => return Poll::refused(format!("{}: {e}", self.conf.path.display())),
        };
        let mut restarted = false;
        if size < self.offset {
            self.offset = 0;
            self.restarted += 1;
            restarted = true;
        }
        let mut measurement = self.provenance();
        measurement.push(("restarted".to_string(), Value::Bool(restarted)));
        if size == self.offset {
            let mut p = Poll::empty();
            measurement.push(("offset".to_string(), Value::num_u(self.offset)));
            p.measurement = measurement;
            return p;
        }
        let bytes = match std::fs::read(&self.conf.path) {
            Ok(b) => b,
            Err(e) => return Poll::refused(format!("{}: {e}", self.conf.path.display())),
        };
        let start = (self.offset as usize).min(bytes.len());
        let tail = String::from_utf8_lossy(&bytes[start..]).to_string();
        let (records, mut detail) = self.read_chunk(&tail);
        measurement.append(&mut detail);
        let status = if records.is_empty() {
            PollStatus::Empty
        } else {
            PollStatus::Ok
        };
        Poll {
            records,
            status,
            measurement,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conf::{field_spec, JsonlConf};
    use std::path::PathBuf;

    fn conf(ts_key: &str) -> JsonlConf {
        JsonlConf {
            name: "t".into(),
            path: PathBuf::from("nowhere.jsonl"),
            interval_s: Some(1),
            ts_key: ts_key.into(),
            fields: vec![field_spec("w:rails_uw>VDD_GPU:uw2w:0:40").unwrap()],
        }
    }

    fn line(ts: f64, uw: u64) -> String {
        format!(
            "{{\"schema\":\"box-state/v1\",\"unix_ts\":{ts},\"rails_uw\":{{\"VDD_GPU\":{uw}}}}}"
        )
    }

    #[test]
    fn offsets_consume_only_complete_lines() {
        let mut t = JsonlTail::new(&conf("unix_ts"), 1);
        let (recs, detail) = t.read_chunk(&format!("{}\n", line(100.0, 20_000_000)));
        assert_eq!(recs.len(), 1);
        assert_eq!(t.offset(), line(100.0, 20_000_000).len() as u64 + 1);
        // A partial line is not consumed.
        let partial = line(130.0, 24_000_000);
        let (recs2, _) = t.read_chunk(&partial[..partial.len() - 5]);
        assert!(recs2.is_empty());
        assert_eq!(t.offset(), line(100.0, 20_000_000).len() as u64 + 1);
        // Completed, it reads once and only once.
        let (recs3, _) = t.read_chunk(&format!("{partial}\n"));
        assert_eq!(recs3.len(), 1);
        assert_eq!(t.lines(), 2);
        let (recs4, _) = t.read_chunk("");
        assert!(recs4.is_empty());
        assert_eq!(t.lines(), 2);
        let off = detail
            .iter()
            .find(|(k, _)| k == "offset_after")
            .expect("offset_after");
        assert!(matches!(off.1, Value::Num(_)));
    }

    #[test]
    fn mapping_is_level_slot_delta() {
        let mut t = JsonlTail::new(&conf("unix_ts"), 1);
        let (a, _) = t.read_chunk(&format!("{}\n", line(1000.0, 8_000_000))); // 8 W of 0..40 -> 0.2
        let (b, _) = t.read_chunk(&format!("{}\n", line(1030.0, 20_000_000))); // 0.5
        assert_eq!(
            (a[0].t, a[0].x, a[0].y, a[0].vx, a[0].vy),
            (0, 0.2, 0.0, 0.0, 0.0)
        );
        assert_eq!((b[0].t, b[0].x, b[0].y, b[0].vx), (30, 0.5, 0.0, 0.3));
        // Out-of-range clamps rather than inventing a level.
        let (c, _) = t.read_chunk(&format!("{}\n", line(1060.0, 400_000_000)));
        assert_eq!(c[0].x, 1.0);
    }

    #[test]
    fn comments_blanks_and_garbage_are_counted_not_fatal() {
        let mut t = JsonlTail::new(&conf("unix_ts"), 1);
        let (recs, _) = t.read_chunk(&format!(
            "# provenance\n\n{}\nnot json at all\n",
            line(10.0, 4_000_000)
        ));
        assert_eq!(recs.len(), 1);
        assert_eq!(t.lines(), 1);
        assert_eq!(t.malformed(), 1);
    }

    #[test]
    fn a_file_with_no_clock_orders_by_index() {
        let mut t = JsonlTail::new(&conf(""), 1);
        let chunk = "{\"rails_uw\":{\"VDD_GPU\":1000}}\n{\"rails_uw\":{\"VDD_GPU\":24000}}\n";
        let (recs, _) = t.read_chunk(chunk);
        assert_eq!(recs.len(), 2);
        assert_eq!((recs[0].t, recs[1].t), (0, 1));
    }
}
