//! The loop: poll, commit, serve.
//!
//! One cycle, in order, with no threads and no async:
//!
//! 1. Poll every source that is due (a source's own interval can only make it
//!    poll *less* often than the loop's `interval_s`, never more — the loop is
//!    the daemon's heartbeat).
//! 2. Append what each poll produced to that source's retained record window
//!    (`retention` records, oldest dropped first).
//! 3. Commit one [`perspect::tick::Tick`] per polled source, whose
//!    `state_digest` is the content address of that window as the engine
//!    addresses it (`Digest::ingest_records`). Unite the batch with
//!    `perspect::tick::unite` — HLC order, arrival order irrelevant — and
//!    append each tick as one tape line, in united order.
//! 4. For every site: refresh its presence handle from the watch file, address
//!    the united window it taps, and pull. Present + changed datum = a graded
//!    render on disk. Absent = zero frames, zero bytes, one counter.
//!
//! A refusal is a commit too: the tape records `status = "refused"` for that
//! source at that tick, so the absence of data is itself witnessed rather than
//! invisible.
//!
//! Two operating conventions 0.2 adds, both std-only:
//!
//! * **Persisted tail offsets** ([`crate::offsets`]). Jsonl positions live in
//!   `<tape>.offsets.json`, written atomically whenever a tail moves. On
//!   restart a position is adopted only after the rotation checks pass
//!   (same path, file not shrunk, first line's hash unchanged); anything
//!   else logs a WARN and re-reads from genesis. A re-read is recoverable —
//!   a mis-tail is not, so every doubt restarts the tail.
//! * **The STOP file** (`touch STOP` next to the config, remove it to run
//!   again). std cannot catch SIGINT/SIGTERM — real signal handling needs an
//!   external crate or `unsafe`, both of which this crate refuses — so the
//!   halting convention is the grid-poc collector's proven one: the loop
//!   checks the file at every cycle boundary and inside each second of the
//!   inter-cycle sleep. A STOP halt is a clean exit: counters log, the
//!   pidfile is removed, the tape is left verified. SIGKILL can still leave
//!   a stale pidfile; `check` shows it, as always.

use std::fs;
use std::path::PathBuf;

use fleet_cell::json::Value;
use perspect::digest::{Digest, SiteId};
use perspect::tap::TimestampedRecord;
use perspect::tick::{unite, united_digest, HlcStamp, Tick};

use crate::conf::{Conf, SourceConf};
use crate::offsets::{self, Offsets};
use crate::site::{describe_shape, Outcome, RenderContext, Site};
use crate::source::{self, Poll, PollStatus, Source};
use crate::tape::{self, Tape};
use crate::{Counters, NAME, VERSION};

/// How long to run and how loudly.
#[derive(Clone, Debug)]
pub struct Options {
    /// Cycles to run; `0` = run until the STOP file halts the loop.
    pub cycles: u64,
    /// Seconds to sleep between cycles; `0` = never sleep (tests).
    pub interval_s: u64,
    /// Skip the `check`-style probes when planning (used by tests).
    pub probe_sources: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            cycles: 0,
            interval_s: 0,
            probe_sources: true,
        }
    }
}

/// What a finished (or failed) run produced.
#[derive(Clone, Debug)]
pub struct Report {
    /// The counters.
    pub counters: Counters,
    /// Tape path.
    pub tape: PathBuf,
    /// Chain length after the run.
    pub tape_records: u64,
    /// Head digest after the run.
    pub head: Option<String>,
    /// Per-site renders, in config order.
    pub per_site: Vec<(String, u64, u64, u64)>,
}

/// Run the daemon. `log` receives every line the CLI would print, so tests can
/// assert on the log without capturing stdout.
pub fn run(conf: &Conf, opts: &Options, log: &mut dyn FnMut(&str)) -> Result<Report, Vec<String>> {
    let mut c = Counters::default();
    let mut fatal: Vec<String> = Vec::new();

    if let Some(dir) = conf.runtime.tape.parent() {
        if !dir.as_os_str().is_empty() {
            if let Err(e) = fs::create_dir_all(dir) {
                return Err(vec![format!("{}: {e}", dir.display())]);
            }
        }
    }
    if let Err(e) = fs::create_dir_all(&conf.runtime.out) {
        return Err(vec![format!("{}: {e}", conf.runtime.out.display())]);
    }
    let mut tape = match Tape::open(&conf.runtime.tape) {
        Ok(t) => t,
        Err(e) => return Err(vec![format!("tape {}: {e}", conf.runtime.tape.display())]),
    };
    if let Some(head) = tape.head() {
        log(&format!(
            "resuming tape {} at {} records, head {}",
            tape.path().display(),
            tape.records(),
            head
        ));
    }
    if let Some(pf) = &conf.runtime.pidfile {
        if let Err(e) = write_pidfile(pf) {
            fatal.push(format!("pidfile: {e}"));
        }
    }

    // Persisted tail positions (0.2): read them before the adapters are
    // built, so a jsonl tail resumes where the last process stopped — or
    // restarts honestly from genesis when the rotation checks say it must.
    let (mut tails, offset_warn) = Offsets::load(&offsets::path_for(&conf.runtime.tape));
    if let Some(w) = offset_warn {
        log(&format!("WARN {w}"));
    }
    let mut sources = source::build(conf, &mut tails, log);
    let mut buffers: Vec<Vec<TimestampedRecord>> = sources.iter().map(|_| Vec::new()).collect();
    let mut digest = Digest::new();
    let mut sites: Vec<Site> = conf
        .sites
        .iter()
        .enumerate()
        .map(|(i, sc)| Site::new(sc, SiteId(i as u64 + 1), &conf.runtime.out))
        .collect();
    for site in &sites {
        digest.register(site.id(), site.perspective(), site.handle());
    }
    log(&format!(
        "{NAME} {VERSION} — node {} interval {}s retention {} — {} source(s), {} site(s)",
        conf.runtime.node,
        conf.runtime.interval_s,
        conf.runtime.retention,
        sources.len(),
        sites.len()
    ));
    for src in sources.iter() {
        log(&format!(
            "source {} ({}): interval {}s, due at {}",
            src.name(),
            src.kind(),
            src.interval_s(),
            src.next_due_s()
        ));
    }
    for site in sites.iter() {
        log(&format!(
            "site {}: sources {} tap {} gate {:?}",
            site.name(),
            site.conf().sources.join(","),
            describe_shape(site.conf()),
            site.conf().gate
        ));
    }

    let max_cycles = if opts.cycles == 0 {
        u64::MAX
    } else {
        opts.cycles
    };
    let mut cycle: u64 = 0;
    let mut stopped = false;
    // The daemon's own HLC line. Two commits inside one cycle would otherwise
    // share a stamp and tie in `unite` — `merge` is what keeps one node's line
    // strictly increasing, so the united order never depends on arrival.
    let mut last_stamp: Option<HlcStamp> = None;
    while cycle < max_cycles && fatal.is_empty() {
        // The halting convention: STOP exists -> this run ends now, cleanly
        // (counters below, pidfile removed at the end of this function). The
        // file itself is left for the operator, grid-collector style.
        if stop_present(conf) {
            log(&format!(
                "cycle {cycle}: STOP file {} seen — halting after {cycle} completed cycle(s)",
                conf.runtime
                    .stopfile
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ));
            stopped = true;
            break;
        }
        let now_s = source::now_s();
        let now_ms = source::now_ms();
        let ts_token = source::now_ts_token();
        c.cycles += 1;

        // (1..3) poll, buffer, commit.
        let mut committed: Vec<(usize, Tick, Poll)> = Vec::new();
        let mut ticks: Vec<Tick> = Vec::new();
        for (i, src) in sources.iter_mut().enumerate() {
            if src.next_due_s() > now_s {
                continue;
            }
            c.polls += 1;
            let poll = src.poll(now_s);
            match poll.status {
                PollStatus::Ok => {
                    c.polls_ok += 1;
                    c.records += poll.records.len() as u64;
                }
                PollStatus::Empty => c.polls_empty += 1,
                PollStatus::Refused(ref note) => {
                    c.polls_refused += 1;
                    log(&format!(
                        "cycle {cycle}: source {} refused: {note}",
                        src.name()
                    ));
                }
            }
            let mut fresh = poll.records.clone();
            buffers[i].append(&mut fresh);
            if buffers[i].len() > conf.runtime.retention.max(1) {
                let drop = buffers[i].len() - conf.runtime.retention.max(1);
                buffers[i].drain(..drop);
            }
            let fresh = HlcStamp::now(conf.runtime.node, now_ms);
            let hlc = match last_stamp {
                Some(prev) => prev.merge(&fresh),
                None => fresh,
            };
            last_stamp = Some(hlc);
            let tick = Tick {
                hlc,
                seq: 0,
                state_digest: digest.ingest_records(&buffers[i]),
            };
            ticks.push(tick);
            committed.push((i, tick, poll));
        }

        let ordered = unite(&ticks);
        let ud = united_digest(&ticks);
        let mut last_seq: i64 = -1;
        for ut in &ordered {
            let slot = match committed
                .iter()
                .position(|(_, t, _)| t.state_digest == ut.state_digest && t.hlc == ut.hlc)
            {
                Some(s) => s,
                None => continue,
            };
            let (si, _, poll) = &committed[slot];
            let src = sources[*si].as_ref();
            let measurement = tick_measurement(conf, cycle, ut, &ud, src, poll, &buffers[*si]);
            match tape.append(&ts_token, &measurement) {
                Ok(line) => {
                    c.ticks += 1;
                    last_seq = line.seq as i64;
                    log(&format!(
                        "cycle {cycle}: tick seq={} source={} status={} records={} tape_line_seq={} state={} head={}",
                        ut.seq,
                        src.name(),
                        poll.status.label(),
                        poll.records.len(),
                        line.seq,
                        crate::tape::hex(&ut.state_digest),
                        line.sha256
                    ));
                }
                Err(e) => {
                    c.errors += 1;
                    fatal.push(format!("tape append: {e}"));
                }
            }
        }
        if !ordered.is_empty() {
            log(&format!(
                "cycle {cycle}: united {} tick(s) -> {}",
                ordered.len(),
                crate::tape::hex(&ud)
            ));
        }

        // (4) serve the present.
        let ctx = RenderContext {
            cycle,
            ts_token,
            tick_seq: last_seq,
            node: conf.runtime.node,
        };
        for site in &mut sites {
            let merged = merged_window(&buffers, &sources, site.conf().sources.as_slice());
            if merged.is_empty() {
                c.no_data_skips += 1;
                site.no_data_skips += 1;
                continue;
            }
            let datum = digest.ingest_records(&merged);
            let outcome = site.render(&mut digest, datum, &ctx);
            match &outcome {
                Outcome::Rendered(info) | Outcome::Stamped(info) => {
                    c.renders += 1;
                    // 0.3: `risk_fields = on` appends the frame-state token
                    // to the cycle line; default sites log 0.2 bytes.
                    let risk_tag = match &info.risk {
                        Some(ri) => format!(" risk-state={} silent={}", ri.frame_state, ri.silent),
                        None => String::new(),
                    };
                    log(&format!(
                        "cycle {cycle}: render site={} verdict={} own-acc={:.3} contrast={:.3} frames={} stamp={} digest={}{} -> {}",
                        site.name(),
                        info.verdict,
                        info.accuracy_own,
                        info.contrast,
                        info.frames,
                        matches!(outcome, Outcome::Stamped(_)),
                        info.frame_digest,
                        risk_tag,
                        site.out_dir().join("latest.txt").display()
                    ));
                }
                Outcome::GateRefused(info) => {
                    c.gate_refusals += 1;
                    log(&format!(
                        "cycle {cycle}: gate refused site={} verdict={} (gate = refuse): no bytes written",
                        site.name(),
                        info.verdict
                    ));
                }
                Outcome::NotPresent => {
                    c.absent_skips += 1;
                }
                Outcome::Unchanged => {
                    c.unchanged_skips += 1;
                }
                Outcome::NoData => {
                    c.no_data_skips += 1;
                }
                Outcome::Failed(msg) => {
                    log(&format!("cycle {cycle}: FAIL {msg}"));
                }
            }
        }

        // Persist tail progress whenever it moved (a few lines of JSON, an
        // atomic rename). Losing a write costs a re-read at worst — the
        // rotation checks guard every resume — never a mis-tail.
        for src in sources.iter() {
            if let Some(st) = src.tail_state() {
                tails.set(src.name(), &st);
            }
        }
        if let Err(e) = tails.save() {
            c.errors += 1;
            log(&format!("WARN {}: {e}", tails.path().display()));
        }

        cycle += 1;
        if cycle < max_cycles && opts.interval_s > 0 {
            sleep_stop_aware(opts.interval_s, conf.runtime.stopfile.as_deref());
        }
    }
    if stopped {
        log("halted on the STOP file — remove it to run again");
    }

    for site in sites.iter() {
        log(&format!(
            "site {}: renders={} absent_skips={} unchanged={} refused_gate={} errors={}",
            site.name(),
            site.renders,
            site.absent_skips,
            site.unchanged_skips,
            site.gate_refusals,
            site.errors
        ));
    }
    if let Some(pf) = &conf.runtime.pidfile {
        let _ = fs::remove_file(pf);
    }
    let per_site = sites
        .iter()
        .map(|s| {
            (
                s.name().to_string(),
                s.renders,
                s.absent_skips,
                s.gate_refusals,
            )
        })
        .collect();
    let report = Report {
        counters: c,
        tape: conf.runtime.tape.clone(),
        tape_records: tape.records(),
        head: tape.head().map(|s| s.to_string()),
        per_site,
    };
    log(&report.counters.result_line(report.head.as_deref()));
    if !fatal.is_empty() {
        return Err(fatal);
    }
    Ok(report)
}

/// The union of the sources a site taps, sorted by record time so the fold is
/// arrival-independent (the same rule `unite` applies to ticks).
fn merged_window(
    buffers: &[Vec<TimestampedRecord>],
    sources: &[Box<dyn Source>],
    names: &[String],
) -> Vec<TimestampedRecord> {
    let mut out: Vec<TimestampedRecord> = Vec::new();
    for want in names {
        for (i, src) in sources.iter().enumerate() {
            if src.name() == want {
                out.extend(buffers[i].iter().copied());
            }
        }
    }
    out.sort_by_key(|r| r.t);
    out
}

/// One tape line's `measurement` block. Everything the runtime adds lives here,
/// which is what keeps `tape.py` and `fleet-cell verify` reading the file
/// byte-for-byte (design §3.2, fleet-cell's "tape parity" rule).
fn tick_measurement(
    conf: &Conf,
    cycle: u64,
    tick: &Tick,
    united: &[u8; 32],
    src: &dyn Source,
    poll: &Poll,
    buffer: &[TimestampedRecord],
) -> Value {
    let mut pairs: Vec<(String, Value)> = Vec::new();
    pairs.push(("kind".to_string(), Value::Str(format!("{NAME}/tick/v1"))));
    pairs.push((
        "runtime".to_string(),
        Value::obj(vec![
            ("name", Value::Str(NAME.to_string())),
            ("version", Value::Str(VERSION.to_string())),
            ("node", Value::num_u(conf.runtime.node)),
            ("cycle", Value::num_u(cycle)),
        ]),
    ));
    pairs.push((
        "tick".to_string(),
        Value::obj(vec![
            (
                "hlc",
                Value::obj(vec![
                    ("wall_hint_ms", Value::num_u(tick.hlc.wall_hint)),
                    ("counter", Value::num_u(u64::from(tick.hlc.counter))),
                    ("node", Value::num_u(tick.hlc.node)),
                ]),
            ),
            ("seq", Value::num_u(tick.seq)),
            ("state_digest", Value::Str(tape::hex(&tick.state_digest))),
            ("united_digest", Value::Str(tape::hex(united))),
            ("window_records", Value::num_u(buffer.len() as u64)),
        ]),
    ));
    pairs.push((
        "source".to_string(),
        Value::obj(vec![
            ("name", Value::Str(src.name().to_string())),
            ("kind", Value::Str(src.kind().to_string())),
            ("interval_s", Value::num_u(src.interval_s())),
            ("status", Value::Str(poll.status.label().to_string())),
            ("records", Value::num_u(poll.records.len() as u64)),
        ]),
    ));
    for (k, v) in &poll.measurement {
        pairs.push((k.clone(), v.clone()));
    }
    // The state-delta commit itself: this cycle's records, in engine order.
    pairs.push((
        "records".to_string(),
        Value::Arr(poll.records.iter().map(record_value).collect()),
    ));
    Value::Obj(pairs)
}

fn record_value(r: &TimestampedRecord) -> Value {
    Value::obj(vec![
        ("t", Value::num_u(r.t)),
        ("x", Value::num_f(r.x)),
        ("y", Value::num_f(r.y)),
        ("vx", Value::num_f(r.vx)),
        ("vy", Value::num_f(r.vy)),
    ])
}

/// Whether the configured halting file exists right now. No stopfile
/// configured (only reachable through a hand-built `Conf`, never through
/// `Conf::load`) means the loop runs to its `--cycles` bound only.
fn stop_present(conf: &Conf) -> bool {
    conf.runtime.stopfile.as_ref().is_some_and(|p| p.exists())
}

/// Sleep between cycles, waking in one-second slices to notice the STOP file:
/// an unbounded run spends its life here, so this is what makes `touch STOP`
/// mean "halt within about a second", not "halt when the interval expires".
fn sleep_stop_aware(total_s: u64, stopfile: Option<&std::path::Path>) {
    let mut slept = 0u64;
    while slept < total_s {
        let slice = (total_s - slept).min(1);
        crate::boxstate::sleep_secs(slice);
        slept += slice;
        if stopfile.is_some_and(|p| p.exists()) {
            return;
        }
    }
}

fn write_pidfile(path: &PathBuf) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
    }
    fs::write(path, format!("{}\n", std::process::id())).map_err(|e| e.to_string())
}

/// The `check` report: the plan, plus what the daemon found when it looked at
/// its streams once. Nothing is written by `check` except probe reads.
pub fn plan(conf: &Conf, probe: bool) -> (String, usize) {
    let mut s = String::new();
    let mut warns = 0usize;
    s.push_str(&format!("{NAME} {VERSION} — plan\n"));
    s.push_str(&format!(
        "runtime: node={} interval_s={} retention={} pidfile={}\n",
        conf.runtime.node,
        conf.runtime.interval_s,
        conf.runtime.retention,
        conf.runtime
            .pidfile
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none".to_string())
    ));
    let existing = Tape::open(&conf.runtime.tape).ok();
    s.push_str(&format!(
        "tape: {} ({})\n",
        conf.runtime.tape.display(),
        match &existing {
            Some(t) if t.records() > 0 =>
                format!("{} records, head {}", t.records(), t.head().unwrap_or("-")),
            Some(_) => "new (genesis)".to_string(),
            None => "UNWRITABLE".to_string(),
        }
    ));
    s.push_str(&format!("out: {}\n", conf.runtime.out.display()));
    s.push_str(&format!(
        "stop: {}\n",
        match &conf.runtime.stopfile {
            None => "none".to_string(),
            Some(p) if p.exists() => format!(
                "{} PRESENT — a run would halt at its first cycle check",
                p.display()
            ),
            Some(p) => p.display().to_string(),
        }
    ));
    let off_path = offsets::path_for(&conf.runtime.tape);
    let (store, off_warn) = Offsets::load(&off_path);
    if let Some(w) = off_warn {
        s.push_str(&format!("offsets: WARN {w}\n"));
    }
    s.push_str(&format!(
        "offsets: {}{}\n",
        off_path.display(),
        if off_path.exists() {
            ""
        } else {
            " (none yet — genesis tails)"
        }
    ));
    for (name, st) in store.sources() {
        s.push_str(&format!("  tail {name}: byte {}\n", st.offset));
    }
    s.push_str(&format!("\nsources ({}):\n", conf.sources.len()));
    for src in &conf.sources {
        match src {
            SourceConf::BoxState(b) => {
                s.push_str(&format!(
                    "  {} boxstate  command={} args={} interval_s={} backoff_cap_s={}\n",
                    b.name,
                    b.command.display(),
                    b.args.join(" "),
                    b.interval_s.unwrap_or(conf.runtime.interval_s),
                    b.backoff_cap_s
                ));
                for f in &b.fields {
                    s.push_str(&format!(
                        "    field {} = {} [{}] {}\n",
                        f.label,
                        f.path,
                        f.unit.label(),
                        span_text(f.span),
                    ));
                }
                if probe {
                    match crate::boxstate::probe(b) {
                        Ok(()) => s.push_str("    probe: snapshot readable\n"),
                        Err(e) => {
                            warns += 1;
                            s.push_str(&format!("    WARN probe: {e}\n"));
                        }
                    }
                }
            }
            SourceConf::Jsonl(j) => {
                s.push_str(&format!(
                    "  {} jsonl  path={} ts_key={} interval_s={}{}\n",
                    j.name,
                    j.path.display(),
                    if j.ts_key.is_empty() {
                        "(line index)"
                    } else {
                        &j.ts_key
                    },
                    j.interval_s.unwrap_or(conf.runtime.interval_s),
                    // governed tails say so in the plan; ungoverned plans
                    // stay byte-identical to 0.2
                    match j.allowed_lateness {
                        Some(n) => format!(" allowed_lateness={n}s (governed)"),
                        None => String::new(),
                    }
                ));
                for f in &j.fields {
                    s.push_str(&format!(
                        "    field {} = {} [{}] {}\n",
                        f.label,
                        f.path,
                        f.unit.label(),
                        span_text(f.span)
                    ));
                }
                match fs::metadata(&j.path) {
                    Ok(m) => s.push_str(&format!("    probe: readable, {} bytes\n", m.len())),
                    Err(e) => {
                        warns += 1;
                        s.push_str(&format!("    WARN probe: {e}\n"));
                    }
                }
            }
        }
    }
    s.push_str(&format!("\nsites ({}):\n", conf.sites.len()));
    for site in &conf.sites {
        let presence = match &site.presence {
            None => "always open (no watch file)".to_string(),
            Some(p) => match fs::metadata(p) {
                Err(_) => format!("absent: {} missing", p.display()),
                Ok(m) => match m.modified() {
                    Err(_) => format!("unknown mtime: {}", p.display()),
                    Ok(modified) => {
                        let age = std::time::SystemTime::now()
                            .duration_since(modified)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        if age <= site.presence_max_age_s {
                            format!("PRESENT: {} fresh ({}s old)", p.display(), age)
                        } else {
                            format!(
                                "absent: {} stale ({}s > {}s)",
                                p.display(),
                                age,
                                site.presence_max_age_s
                            )
                        }
                    }
                },
            },
        };
        s.push_str(&format!(
            "  {}  sources={}  tap={}  encoding={}  layout={}  gate={}{}\n      presence: {}\n",
            site.name,
            site.sources.join(","),
            describe_shape(site),
            site.encoding.name(),
            site.layout.describe(),
            match site.gate {
                crate::conf::Gate::Stamp => "stamp",
                crate::conf::Gate::Refuse => "refuse",
            },
            // 0.3: flagged sites show it; flag-off plans are 0.2 bytes
            if site.risk_fields {
                "  risk_fields=on"
            } else {
                ""
            },
            presence
        ));
    }
    s.push_str(&format!(
        "\nRESULT plan_sources={} plan_sites={} plan_warnings={}\n",
        conf.sources.len(),
        conf.sites.len(),
        warns
    ));
    (s, warns)
}

fn span_text(span: Option<(f64, f64)>) -> String {
    match span {
        Some((lo, hi)) => {
            format!("level = (v-{lo})/({hi}-{lo}) clamped to [0,1], row slot by order")
        }
        None => "level = raw as displayed, row slot by order".to_string(),
    }
}
