//! The JSON-lines tail adapter: read what is new, from a byte offset.
//!
//! Semantics, stated exactly (and pinned by `tests/runtime.rs`):
//!
//! * The tail remembers a **byte offset**. Each poll reads from it to the
//!   current end of file (only the unread region is read) and advances it
//!   past the **complete** lines only — a trailing chunk with no `\n` is a
//!   half-written line, so it is left for the next poll. Re-polling an idle
//!   file therefore yields zero records, never duplicates.
//! * The position is **persistable**: [`crate::offsets`] records
//!   `(path, offset, origin, counters, head-line hash)` next to the tape, so
//!   a restart continues the tail where it stopped instead of re-reading the
//!   stream from 0. A persisted position is only trusted when the file still
//!   matches it (see the rotation checks in that module); otherwise the tail
//!   restarts from genesis with a logged WARN. What resumes is the position,
//!   the clock origin and the counters; a field's trend chain starts fresh
//!   with the process, so the first post-restart sample carries no `vx`/
//!   `vy` — the same no-direction convention as any stream's first sample.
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
//! * 0.3: every tail carries a `perspect::tick::Watermark` of its own stream
//!   time — live bookkeeping (the head persists in `<tape>.offsets.json`, so
//!   the closed line survives a restart). With `allowed_lateness = SECONDS`
//!   the watermark also GATES arrivals: a record stamped further behind the
//!   tail's `now` than the grace is refused at the door (`Arrived::Late`),
//!   counted in `late_dropped`, and written on the tape line with
//!   `watermark_now` — never silently inserted into history (M4 review
//!   B1/A3, the −474.7 d shape). Unset, the grace is infinite and the 0.2
//!   behaviour is exact: every record enters, no extra tape keys, the tail
//!   just knows where its head is. Multi-producer `now` (min over active
//!   producers) is inert-but-correct until a source gains a second writer.

use std::io::{Read, Seek};

use fleet_cell::json::Value;
use fleet_cell::sha256::sha256_hex;
use perspect::tap::TimestampedRecord;
use perspect::tick::{Arrived, Watermark};

use crate::conf::JsonlConf;
use crate::offsets::TailState;
use crate::scan;
use crate::source::{FieldStream, Poll, PollStatus, Source};

// The jsonl tail is ONE producer to its watermark today (the daemon tails
// one file per source). The producer id is a formality until a
// multi-producer source exists; the semantics it exercises
// (`Watermark::ingest`, closed-line refusal, drop-with-metric) are the
// engine's, and the min-over-producers definition of `now` arms itself the
// day a tail gains a second writer — until then the live wiring is the
// head + the gated line, and the min-over-set is inert but correct (a
// single-member min is the head).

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
    /// sha256 of the file's first complete line, recorded as it was consumed
    /// (the rotation witness — see [`crate::offsets`]).
    head_sha: Option<String>,
    /// 0.3: this tail's watermark-as-now (M4 review B1). It tracks the
    /// highest stream tick seen; when `allowed_lateness` is configured it
    /// also defines the CLOSED LINE past-stamped records may not enter.
    watermark: Watermark,
    /// Records refused by the arrival gate (`Arrived::Late`), counted —
    /// never silent. Only reachable when the source configures
    /// `allowed_lateness`.
    late_dropped: u64,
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
            head_sha: None,
            watermark: Watermark::new(),
            late_dropped: 0,
        }
    }

    /// The effective lateness allowance: the configured grace, or
    /// `u64::MAX` = UNGOVERNED — no closed line is reachable, every
    /// arrival enters, exactly the 0.2 behaviour (the default).
    fn lateness(&self) -> u64 {
        self.conf.allowed_lateness.unwrap_or(u64::MAX)
    }

    /// Adopt a persisted position the caller has already verified against the
    /// file on disk ([`crate::offsets::check`]). A state earned on a
    /// different path is refused — this tail starts from genesis instead.
    pub fn restore(&mut self, st: &TailState) {
        if st.path != self.conf.path {
            return;
        }
        self.offset = st.offset;
        self.origin = st.origin;
        self.index = st.index;
        self.lines = st.lines;
        self.comments = st.comments;
        self.blanks = st.blanks;
        self.malformed = st.malformed;
        self.restarted = st.restarted;
        self.head_sha = st.head_sha256.clone();
        // 0.3: the closed line survives the restart with the position, so a
        // governed tail resumes governing immediately instead of treating
        // its first post-restart batch as the founding event. A 0.2 file
        // (no `watermark` key) relearns the head from the stream.
        self.watermark = Watermark::new();
        if let Some(head) = st.watermark {
            self.watermark.ack(0, head);
        }
        self.late_dropped = st.late_dropped;
    }

    /// The current resumable position, as the offsets store records it.
    pub fn tail_state(&self) -> TailState {
        TailState {
            path: self.conf.path.clone(),
            offset: self.offset,
            origin: self.origin,
            index: self.index,
            lines: self.lines,
            comments: self.comments,
            blanks: self.blanks,
            malformed: self.malformed,
            restarted: self.restarted,
            head_sha256: self.head_sha.clone(),
            watermark: self.watermark.producer_head(0),
            late_dropped: self.late_dropped,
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

    /// Records the 0.3 arrival gate refused as past-stamped (0 until a
    /// source configures `allowed_lateness` — ungoverned tails never drop).
    pub fn late_dropped(&self) -> u64 {
        self.late_dropped
    }

    /// The tail's watermark `now` (its highest acknowledged stream tick;
    /// `None` before the first accepted line). Live even ungoverned — the
    /// head is honest bookkeeping; only the GATE is the knob.
    pub fn watermark_now(&self) -> Option<u64> {
        self.watermark.now()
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
        // The rotation witness: hash the file's first complete line the
        // moment it is consumed, so a restart can prove the bytes before the
        // offset are still the same bytes. Genesis only — a resumed tail
        // (offset > 0) already carries its witness.
        if before == 0 && self.head_sha.is_none() {
            if let Some(first) = complete.first() {
                self.head_sha = Some(sha256_hex(format!("{first}\n").as_bytes()));
            }
        }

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
            // The arrival gate (0.3, `perspect::tick::Watermark::ingest`):
            // judge this stamp BEFORE the arrival moves anything. Ungoverned
            // tails pass `u64::MAX` as the grace, so the closed line is
            // unreachable and this is `ack`-only — 0.2 bytes, 0.2 behaviour.
            // A governed tail refuses a past-stamped record at the door:
            // dropped-with-metric, the trend chain never sees it, history is
            // never silently rewritten. (`late_dropped` counts them.)
            if matches!(self.watermark.ingest(0, t, self.lateness()), Arrived::Late) {
                self.late_dropped += 1;
                self.index += 1;
                continue;
            }
            let mut values: Vec<(String, f64, Option<f64>)> = Vec::new();
            for stream in &mut self.streams {
                match scan::path_number(line, &stream.spec.path) {
                    Some(raw) => {
                        let raw_v = stream
                            .spec
                            .vy_path
                            .as_ref()
                            .and_then(|vy| scan::path_number(line, vy));
                        if stream.spec.vy_path.is_some() && raw_v.is_none() {
                            stream.note_missing_v();
                        }
                        values.push((stream.spec.label.clone(), raw, raw_v));
                        records.push(stream.push_with_v(t, raw, raw_v));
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
                    .map(|(label, raw, raw_v)| {
                        let st = self
                            .streams
                            .iter()
                            .find(|s| &s.spec.label == label)
                            .expect("label came from a stream");
                        (label.clone(), st.sample_value(*raw, *raw_v))
                    })
                    .collect(),
            );
            series.push(Value::obj(vec![
                ("t", Value::num_u(t)),
                ("line_ts", ts.map(Value::num_f).unwrap_or(Value::Null)),
                ("fields", fields),
            ]));
        }
        let mut detail = vec![
            ("lines".to_string(), Value::num_u(series.len() as u64)),
            ("offset_before".to_string(), Value::num_u(before)),
            ("offset_after".to_string(), Value::num_u(self.offset)),
            ("lines_total".to_string(), Value::num_u(self.lines)),
            ("comments".to_string(), Value::num_u(self.comments)),
            ("blanks".to_string(), Value::num_u(self.blanks)),
            ("malformed".to_string(), Value::num_u(self.malformed)),
            ("restarted_total".to_string(), Value::num_u(self.restarted)),
        ];
        // 0.3 watermark keys, governed mode ONLY: an ungoverned tail's
        // measurement (and therefore its tape bytes) stays exactly 0.2's.
        if self.conf.allowed_lateness.is_some() {
            detail.push((
                "allowed_lateness".to_string(),
                Value::num_u(self.lateness()),
            ));
            detail.push((
                "watermark_now".to_string(),
                self.watermark
                    .now()
                    .map(Value::num_u)
                    .unwrap_or(Value::Null),
            ));
            detail.push(("late_dropped".to_string(), Value::num_u(self.late_dropped)));
        }
        detail.push((
            "head_sha256".to_string(),
            self.head_sha
                .as_deref()
                .map(|s| Value::Str(s.to_string()))
                .unwrap_or(Value::Null),
        ));
        detail.push(("series".to_string(), Value::Arr(series)));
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
            // Truncated or rotated in place: everything the offset and the
            // head witness knew is void. Genesis, counted and said on the tape.
            self.offset = 0;
            self.head_sha = None;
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
        // Read only the unread region: the 0.1 line read the whole file and
        // sliced it, so every poll cost O(file). Same bytes, O(new) work.
        let mut f = match std::fs::File::open(&self.conf.path) {
            Ok(f) => f,
            Err(e) => return Poll::refused(format!("{}: {e}", self.conf.path.display())),
        };
        let mut bytes = Vec::new();
        if f.seek(std::io::SeekFrom::Start(self.offset))
            .and_then(|_| f.read_to_end(&mut bytes))
            .is_err()
        {
            return Poll::refused(format!("{}: read failed", self.conf.path.display()));
        }
        let tail = String::from_utf8_lossy(&bytes).to_string();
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

    fn tail_state(&self) -> Option<TailState> {
        Some(JsonlTail::tail_state(self))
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
            allowed_lateness: None,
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

    #[test]
    fn the_head_line_is_hashed_as_a_rotation_witness() {
        let mut t = JsonlTail::new(&conf("unix_ts"), 1);
        assert_eq!(t.tail_state().head_sha256, None);
        let two = format!("{}\n{}\n", line(100.0, 20_000_000), line(130.0, 24_000_000));
        t.read_chunk(&two);
        let want = sha256_hex(format!("{}\n", line(100.0, 20_000_000)).as_bytes());
        assert_eq!(t.tail_state().head_sha256.as_deref(), Some(want.as_str()));
        // A later chunk (resumed tail) never re-earns the witness.
        t.read_chunk(&format!("{}\n", line(160.0, 26_000_000)));
        assert_eq!(t.tail_state().head_sha256.as_deref(), Some(want.as_str()));
    }

    #[test]
    fn a_restored_tail_continues_where_the_first_stopped() {
        let mut a = JsonlTail::new(&conf("unix_ts"), 1);
        a.read_chunk(&format!("{}\n", line(1000.0, 8_000_000)));
        a.read_chunk(&format!("{}\n", line(1030.0, 20_000_000)));
        let st = a.tail_state();
        // A second process with the persisted position sees only new lines,
        // and its clock/index/counters continue from the stored ones.
        let mut b = JsonlTail::new(&conf("unix_ts"), 1);
        b.restore(&st);
        assert_eq!(b.offset(), st.offset);
        let (recs, _) = b.read_chunk(&format!("{}\n", line(1060.0, 24_000_000)));
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].t, 60, "origin survived: the clock did not restart");
        // Documented restart semantics: the position, the clock origin and the
        // counters resume; the in-memory trend chain does not — the first
        // post-restart sample has no `vx`, exactly like any stream's first
        // sample ever. The next sample chains normally from there.
        assert_eq!(recs[0].vx, 0.0, "trend chains restart with the process");
        let (recs3, _) = b.read_chunk(&format!("{}\n", line(1090.0, 40_000_000)));
        assert!(
            recs3[0].vx > 0.0,
            "the trend continues from the resumed level"
        );
        assert_eq!(b.lines(), 4);
        assert_eq!(b.tail_state(), {
            let mut want = st.clone();
            want.offset = b.offset();
            want.lines = 4;
            want.index = 4;
            // 0.3: the restored tail adopted the persisted head (30) and
            // advanced it through its own stream (60, then 90).
            want.watermark = Some(90);
            want
        });
        // A state earned on a different path is refused, not adopted.
        let mut mut_st = st.clone();
        mut_st.path = PathBuf::from("elsewhere.jsonl");
        let mut c = JsonlTail::new(&conf("unix_ts"), 1);
        c.restore(&mut_st);
        assert_eq!(c.offset(), 0);
    }

    #[test]
    fn a_second_channel_feeds_vy_through_the_same_span() {
        let mut spec = field_spec("w:rails_uw>VDD_GPU:uw2w:0:40").unwrap();
        spec.vy_path = Some("north".to_string());
        let mut cf = conf("unix_ts");
        cf.fields = vec![spec];
        let mut t = JsonlTail::new(&cf, 1);
        // The vy member lives beside the main path in the same line.
        let (a, _) =
            t.read_chunk("{\"unix_ts\":100,\"rails_uw\":{\"VDD_GPU\":8000000},\"north\":0}\n");
        assert_eq!((a[0].x, a[0].vy), (0.2, 0.0), "first sample: no delta yet");
        // north rides the same unit+span law: 16 W stored the way the rail is
        // stored (µW), 16000000 raw -> display 16 -> level 0.4.
        let (b, _) = t.read_chunk(
            "{\"unix_ts\":130,\"rails_uw\":{\"VDD_GPU\":8000000},\"north\":16000000}\n",
        );
        assert_eq!(b[0].vx, 0.0, "flat rail: no east trend");
        assert!(
            b[0].vy > 0.0,
            "rising north: vy is the second channel's delta"
        );
        // 16 of span 0..40 = level 0.4, from 0.0 -> vy = 0.4 exactly.
        assert!((b[0].vy - 0.4).abs() < 1e-9, "vy = {:?}", b[0].vy);
    }

    /// 0.3: an ungoverned tail still KNOWS its watermark head (live
    /// bookkeeping), but nothing is gated and the governed tape keys stay
    /// unwritten — the 0.2 measurement bytes are untouched.
    #[test]
    fn the_watermark_is_live_but_inert_when_ungoverned() {
        let mut t = JsonlTail::new(&conf("unix_ts"), 1);
        let (recs, detail) = t.read_chunk(&format!(
            "{}\n{}\n",
            line(1000.0, 8_000_000),
            line(1030.0, 9_000_000)
        ));
        assert_eq!(recs.len(), 2, "ungoverned: everything enters (0.2)");
        assert_eq!(t.watermark_now(), Some(30), "the head is tracked anyway");
        assert_eq!(t.late_dropped(), 0);
        for k in ["late_dropped", "allowed_lateness", "watermark_now"] {
            assert!(
                !detail.iter().any(|(key, _)| key == k),
                "ungoverned measurement must stay 0.2 bytes"
            );
        }
        // Even a past-stamped line enters ungoverned — 0.2 behaviour, kept.
        let (late, _) = t.read_chunk(&format!("{}\n", line(1010.0, 8_500_000)));
        assert_eq!(late.len(), 1);
        assert_eq!(
            t.watermark_now(),
            Some(30),
            "an old ack never moves the head"
        );
    }

    fn governed_conf(lateness: u64) -> JsonlConf {
        JsonlConf {
            allowed_lateness: Some(lateness),
            ..conf("unix_ts")
        }
    }

    /// 0.3: with the knob set, a record stamped behind the closed line is
    /// refused AT THE DOOR: not in the window, not in the trend chain,
    /// counted on the tape line — the −474.7 d shape as the jsonl tail
    /// actually handles it (M4 review B1/A3).
    #[test]
    fn a_governed_tail_refuses_past_stamped_arrivals() {
        let mut t = JsonlTail::new(&governed_conf(60), 1);
        let (a, _) = t.read_chunk(&format!("{}\n", line(1000.0, 8_000_000))); // t=0
        let (b, _) = t.read_chunk(&format!("{}\n", line(1120.0, 9_000_000))); // t=120
        assert_eq!((a.len(), b.len()), (1, 1));
        assert_eq!(t.watermark_now(), Some(120));
        // closed line = 120 - 60 = 60: t=10 is behind it.
        let (c, detail) = t.read_chunk(&format!("{}\n", line(1010.0, 8_500_000)));
        assert!(c.is_empty(), "a past-stamped record never enters");
        assert_eq!(t.late_dropped(), 1);
        assert_eq!(t.lines(), 2, "refused is not accepted");
        let want =
            |k: &str| -> Option<&Value> { detail.iter().find(|(key, _)| key == k).map(|(_, v)| v) };
        assert_eq!(want("allowed_lateness"), Some(&Value::num_u(60)));
        assert_eq!(want("watermark_now"), Some(&Value::num_u(120)));
        assert_eq!(want("late_dropped"), Some(&Value::num_u(1)));
        // The trend chain never saw the refused value: next fresh sample
        // deltas against the LAST ACCEPTED level, not against the ghost.
        let (d, _) = t.read_chunk(&format!("{}\n", line(1150.0, 10_000_000)));
        assert_eq!(d[0].t, 150);
        assert!(d[0].vx > 0.0, "delta vs the accepted predecessor");
        assert_eq!(t.late_dropped(), 1, "on-time arrivals do not change it");
    }

    /// 0.3: the closed line survives the restart with the position — a
    /// resumed governed tail refuses from batch one (the whole point of
    /// persisted offsets applied to the watermark).
    #[test]
    fn the_closed_line_survives_a_restart() {
        let mut a = JsonlTail::new(&governed_conf(60), 1);
        a.read_chunk(&format!("{}\n", line(1000.0, 8_000_000)));
        a.read_chunk(&format!("{}\n", line(1120.0, 9_000_000)));
        let st = a.tail_state();
        assert_eq!(st.watermark, Some(120), "the head persists with the tail");
        let mut b = JsonlTail::new(&governed_conf(60), 1);
        b.restore(&st);
        assert_eq!(b.watermark_now(), Some(120));
        let (late, _) = b.read_chunk(&format!("{}\n", line(1010.0, 8_500_000)));
        assert!(late.is_empty(), "resumed governing, not relearning");
        assert_eq!(b.late_dropped(), 1);
        // And a state from the 0.2 era (no watermark key) still resumes —
        // the tail simply relearns its head, position honesty unchanged.
        let mut old_style = st.clone();
        old_style.watermark = None;
        old_style.late_dropped = 0;
        old_style.path = st.path.clone();
        let mut c = JsonlTail::new(&governed_conf(60), 1);
        c.restore(&old_style);
        assert_eq!(
            c.watermark_now(),
            None,
            "0.2 state: head unknown, not invented"
        );
        let (n, _) = c.read_chunk(&format!("{}\n", line(1010.0, 8_500_000)));
        assert_eq!(n.len(), 1, "no closed line yet: nothing is refused yet");
    }
}
