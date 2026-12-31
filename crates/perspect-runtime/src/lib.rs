//! `perspect-runtime` — the daemon between the engine and the ground truth.
//!
//! `perspect` 0.2 is an engine with no wires: it unites ticks, shapes taps,
//! digests data and grades renders, but nothing feeds it live state and no
//! observer is standing in front of it. This crate is that wiring — the
//! "connected to ground truth streams" box of `perspect-engine-design.md` §3
//! and the `perspect-runtime` item of §6:
//!
//! ```text
//!  sources                     RUNTIME                        sites
//!  --------      -----------------------------------      ------------------
//!  box-state  --┐  (a) poll -> TimestampedRecord stream   ┌─ present site:
//!  jsonl file   ├──► (b) Tick + unite -> tape line        ├+  latest.txt,
//!  (any /v1     │  (c) content-address the window         │   renders.jsonl
//!   jsonl)     ─┘  (d) pull renders for PRESENT sites  ───┘   (graded)
//!                   (e) absent sites: zero frames, zero bytes  └─ absent site:
//!                                                                     nothing
//! ```
//!
//! * **(a) adapters** — [`source::Source`]: [`boxstate::BoxState`] runs the
//!   fleet's own `box-state json` instrument on an interval; [`jsonl::JsonlTail`]
//!   tails a JSON-lines file from a byte offset. Both fold the stream into
//!   `perspect::tap::TimestampedRecord` with ONE shared mapping ([`scan`],
//!   [`source::map_field`]).
//! * **(b) the united tick** — one [`perspect::tick::Tick`] per source per
//!   cycle, united by [`perspect::tick::unite`] (HLC order, no wall-clock
//!   authority) and appended as one line each to a tape in the
//!   `unoq-witness/tape.py` chain format, written and verified through
//!   [`fleet_cell`] so the bytes stay cross-tool compatible ([`tape`]).
//! * **(c) taps** — a site's `TapShape` slices the retained record window it
//!   registered for; the datum is the content address of that window, so a
//!   tick addresses a prefix of history and an idle stream cannot make the
//!   daemon re-render itself.
//! * **(d/e) presence and the gate** — a site is present iff its presence
//!   watch file exists and is fresh ([`site::Site::presence_open`]), which is
//!   the design's explicit-handle rule expressed in the filesystem. Renders
//!   go through [`perspect::digest::Digest::pull`], so an absent site
//!   materialises zero frames by construction; every frame that IS
//!   materialised carries its `grade` verdict, and a decorative verdict is
//!   either stamped or refused per site policy ([`conf::Gate`]).
//!
//! 0.3 consumes the engine's data-side additions, both strictly opt-in so
//!   every 0.2 config keeps its exact bytes (the running fleet dashboard's
//!   legible/DECORATIVE/refused vocabulary is load-bearing): jsonl tails
//!   carry a `perspect::tick::Watermark` and, with `allowed_lateness`, a
//!   real arrival gate (past-stamped records are refused-with-metric, never
//!   silently inserted — M4 review B1/A3); `risk_fields = on` sites expose
//!   the engine's per-frame `FrameRisk` (support floor, absent fraction,
//!   staleness, alias-fold evidence) as additive keys on `renders.jsonl`
//!   and a risk line on `latest.txt`. The gate cache, shape-keyed memo and
//!   pin/refcount GC are the engine's and work through the unchanged
//!   `Digest` calls, invisible at this level by design.
//!
//! std only, no async runtime, no unsafe: a single-threaded poll loop is the
//! correct v1 for a daemon that wakes every few seconds to read a snapshot.
//! 0.2 keeps the daemon restartable: jsonl tails resume from a persisted,
//! rotation-checked position ([`offsets`]), and a run halts cleanly on a STOP
//! file next to the config — std has no signal handling, so the STOP
//! convention is the family precedent (the grid-poc collector).
//!
//! # Configuration
//!
//! A hand-parsed, line-based `runtime.conf` (see [`conf`] and
//! `example/runtime.conf`): `[runtime]`, `[source.NAME]`, `[site.NAME]`
//! sections of `key = value` lines. No TOML dependency — the format is
//! deliberately spartan and every key is listed in the [`conf`] docs.
//!
//! # Exit codes (family convention)
//!
//! * `0` — ok.
//! * `1` — findings: `tape-verify` walked a chain that does not verify.
//! * `2` — usage or IO error (bad config, unreadable stream, unwritable tape).
//! * `3` — every poll in the run was refused (the box-state thermal guard is
//!   the case this is reserved for): the refusals were committed to the tape as
//!   witnessed absences and no record was observed.
//!
//! # The mapping, as a test you can run
//!
//! ```
//! use perspect_runtime::{conf, source};
//!
//! // One real Thor rail sample: 13376960 uW inside a declared 0..40 W span.
//! let spec = conf::field_spec("watts:rails_uw>VDD_GPU:uw2w:0:40").unwrap();
//! let mut field = source::FieldStream::new(spec, 0);
//! let idle = field.push(0, 13_376_960.0);
//! assert_eq!(field.display_of(13_376_960.0), 13.37696);
//! assert!((idle.x - 0.334424).abs() < 1e-9);
//! assert_eq!((idle.t, idle.y, idle.vx, idle.vy), (0, 0.0, 0.0, 0.0));
//! // The first sample has nothing to be a delta against: no direction yet.
//! let rising = field.push(1772, 24_393_280.0);
//! assert!(rising.vx > 0.0, "a rising rail points east");
//! assert_eq!((rising.t, rising.y, rising.vy), (1772, 0.0, 0.0));
//! // Past the top of the span the level clamps instead of inventing headroom.
//! assert_eq!(field.level_of(400_000_000.0), 1.0);
//! ```
//!
//! # Evidence labels
//!
//! `[real]` for data read off the box, `[design]` for the mapping and the
//! loop, `[unverified]` for anything the daemon assumed about its streams.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod boxstate;
pub mod conf;
pub mod fixtures;
pub mod jsonl;
pub mod offsets;
pub mod run;
pub mod scan;
pub mod site;
pub mod source;
pub mod tape;

/// The crate version, for `--version` and for the tape's `runtime` block.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The program name, as it appears in frames and on the tape.
pub const NAME: &str = "perspect-runtime";

/// What the daemon did, as plain counters. Printed as `RESULT` lines at exit
/// and returned by [`run::run`].
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Counters {
    /// Poll cycles completed.
    pub cycles: u64,
    /// Source polls attempted.
    pub polls: u64,
    /// Polls that produced at least one record.
    pub polls_ok: u64,
    /// Polls that found nothing new (tail caught up, source not due).
    pub polls_empty: u64,
    /// Polls the source refused (bad exit, unreadable snapshot).
    pub polls_refused: u64,
    /// Records mapped out of the streams.
    pub records: u64,
    /// Ticks appended to the tape.
    pub ticks: u64,
    /// Renders materialised for present sites.
    pub renders: u64,
    /// Present-site pulls skipped because the datum had not changed.
    pub unchanged_skips: u64,
    /// Site cycles where the observer was absent: zero frames, zero bytes.
    pub absent_skips: u64,
    /// Site cycles where the tapped window had no records yet.
    pub no_data_skips: u64,
    /// Renders the legibility gate withheld (`gate = refuse`, decorative).
    pub gate_refusals: u64,
    /// IO errors hit while writing frames, tape lines, or tail-offset state.
    pub errors: u64,
}

impl Counters {
    /// The `RESULT` line family convention: one grep-friendly summary.
    pub fn result_line(&self, tape_head: Option<&str>) -> String {
        let head = tape_head.unwrap_or("-");
        format!(
            "RESULT cycles={} polls={} ok={} empty={} refused={} records={} ticks={} renders={} unchanged_skips={} absent_skips={} no_data_skips={} gate_refusals={} errors={} tape_head={}",
            self.cycles,
            self.polls,
            self.polls_ok,
            self.polls_empty,
            self.polls_refused,
            self.records,
            self.ticks,
            self.renders,
            self.unchanged_skips,
            self.absent_skips,
            self.no_data_skips,
            self.gate_refusals,
            self.errors,
            head
        )
    }
}
