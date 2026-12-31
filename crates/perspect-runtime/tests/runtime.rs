//! The daemon's integration tests: conf parsing, tail semantics, the tick
//! chain, and the two laws the engine exists for — an absent observer renders
//! nothing, and a decorative view is stamped or refused.
//!
//! No test here touches the live box or the network. The `boxstate` adapter is
//! driven with a shell stand-in that honours the same contract (print one
//! `box-state/v1` document on stdout, exit 0) so the refusal path, including
//! exit 3, is exercised for real.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use fleet_cell::json::Value;
use perspect_runtime::boxstate::BoxState;
use perspect_runtime::conf::{field_spec, BoxStateConf, Conf, JsonlConf};
use perspect_runtime::fixtures::BOX_STATE_JSONL;
use perspect_runtime::jsonl::JsonlTail;
use perspect_runtime::run::{self, Options};
use perspect_runtime::site::set_mtime;
use perspect_runtime::source::{PollStatus, Source};
use perspect_runtime::tape;

// ----------------------------------------------------------------- plumbing ---

fn workdir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("perspect-runtime-it-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(p.join("presence")).expect("presence dir");
    fs::create_dir_all(p.join("tape")).expect("tape dir");
    p
}

fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).expect("write");
}

/// The first real snapshot of the bundled fixture.
fn first_snapshot() -> &'static str {
    BOX_STATE_JSONL
        .lines()
        .find(|l| !l.starts_with('#') && !l.trim().is_empty())
        .expect("fixture has a snapshot line")
}

/// Second snapshot: 30 s later, same idle rail, so a delta-free case exists.
fn nth_snapshot(n: usize) -> &'static str {
    BOX_STATE_JSONL
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .nth(n)
        .expect("fixture line")
}

/// The last snapshot of the fixture: the real GPU-work onset.
fn last_snapshot() -> &'static str {
    nth_snapshot(12)
}

fn second_snapshot() -> &'static str {
    let mut lines = BOX_STATE_JSONL
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty());
    lines.next();
    lines.next().expect("fixture has two snapshot lines")
}

/// Publish an executable test script so the adapter never races the publish
/// itself: stage as `.part`, chmod, rename (the crate's own atomic-publish
/// convention), then ONE warm exec proves the inode is executable. On CI
/// runners' filesystems a just-materialized file can answer execve with a
/// transient ETXTBSY ("Text file busy"); settling it here keeps that race
/// inside the harness instead of inside an assertion.
fn publish_script(dir: &Path, tag: &str, body: &str) -> PathBuf {
    let script = dir.join(format!("{tag}.sh"));
    let stage = dir.join(format!("{tag}.sh.part"));
    write(&stage, body.as_bytes());
    fs::set_permissions(&stage, fs::Permissions::from_mode(0o755)).expect("chmod");
    fs::rename(&stage, &script).expect("rename");
    for i in 0..200u32 {
        match Command::new(&script).output() {
            Ok(_) => return script,
            Err(e) if e.raw_os_error() == Some(26) && i < 199 => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => panic!("spawn {}: {e}", script.display()),
        }
    }
    panic!("{} never became executable", script.display());
}

/// A stand-in for the box instrument: identical contract, no live box needed.
fn fake_box(dir: &Path, tag: &str, snapshot: &str) -> PathBuf {
    let snap = dir.join(format!("{tag}.snapshot"));
    write(&snap, snapshot.as_bytes());
    publish_script(dir, tag, &format!("#!/bin/sh\ncat {}\n", snap.display()))
}

/// An instrument that refuses, the way `box-state` does under its thermal
/// guard (exit 3).
fn refusing_box(dir: &Path, tag: &str, code: u8) -> PathBuf {
    publish_script(
        dir,
        tag,
        &format!("#!/bin/sh\necho 'thermal guard: too hot' >&2\nexit {code}\n"),
    )
}

fn box_conf(name: &str, command: &Path, interval: Option<u64>, cap: u64) -> BoxStateConf {
    BoxStateConf {
        name: name.to_string(),
        command: command.to_path_buf(),
        args: vec!["json".to_string()],
        interval_s: interval,
        fields: fields(),
        backoff_cap_s: cap,
    }
}

fn fields() -> Vec<perspect_runtime::conf::FieldSpec> {
    vec![
        field_spec("watts:rails_uw>VDD_GPU:uw2w:0:40").unwrap(),
        field_spec("temp:thermals_mC>tj-thermal(thermal_zone0)>temp:mc2c:20:110").unwrap(),
        field_spec("freq:freqs_khz>gpu-gpc-0:hz2mhz:0:2000").unwrap(),
    ]
}

fn jsonl_conf(path: &Path) -> JsonlConf {
    JsonlConf {
        name: "stream".to_string(),
        path: path.to_path_buf(),
        interval_s: Some(0),
        ts_key: "unix_ts".to_string(),
        fields: fields(),
        allowed_lateness: None,
    }
}

const SOURCE_FIELDS: &str = "field = watts:rails_uw>VDD_GPU:uw2w:0:40\nfield = temp:thermals_mC>tj-thermal(thermal_zone0)>temp:mc2c:20:110\nfield = freq:freqs_khz>gpu-gpc-0:hz2mhz:0:2000";

fn conf_text(dir: &Path, sources: &str, sites: &str) -> String {
    format!(
        "[runtime]\nnode = 42\ninterval_s = 0\nretention = 200\ntape = {}\nout = {}\n\n{}\n\n{}\n",
        dir.join("tape/runtime.jsonl").display(),
        dir.join("out").display(),
        sources,
        sites
    )
}

fn site_text(
    name: &str,
    source: &str,
    encoding: &str,
    layout: &str,
    presence: Option<&Path>,
    gate: &str,
) -> String {
    let presence = match presence {
        Some(p) => format!("presence = {}\npresence_max_age_s = 60\n", p.display()),
        None => String::new(),
    };
    format!(
        "[site.{name}]\nsource = {source}\nwindow = 1800\nstride = 300\nreduction = mean\nencoding = {encoding}\nlayout = {layout}\n{presence}gate = {gate}\n"
    )
}

fn write_conf(dir: &Path, text: &str) -> PathBuf {
    let p = dir.join("runtime.conf");
    write(&p, text.as_bytes());
    p
}

/// One daemon run in `dir`, with the log lines it printed kept for assertions.
fn run_logged(dir: &Path, conf: &str, cycles: u64) -> (run::Report, Vec<String>) {
    let path = write_conf(dir, conf);
    let conf = Conf::load(&path).unwrap_or_else(|e| panic!("conf: {e:?}"));
    let opts = Options {
        cycles,
        interval_s: 0,
        probe_sources: false,
    };
    let mut log: Vec<String> = Vec::new();
    let report = run::run(&conf, &opts, &mut |l| log.push(l.to_string()))
        .unwrap_or_else(|e| panic!("run: {e:?}"));
    (report, log)
}

fn run(dir: &Path, conf: &str, cycles: u64) -> run::Report {
    run_logged(dir, conf, cycles).0
}

// ------------------------------------------------------------------- fixture ---

#[test]
fn the_embedded_fixture_and_the_shipped_file_are_the_same_bytes() {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("example/stream.jsonl");
    let text = fs::read_to_string(&shipped).expect("example/stream.jsonl ships with the crate");
    // The embedded raw literal opens with a newline (Rust layout, not data);
    // everything else must be byte-identical.
    assert_eq!(
        text.trim(),
        BOX_STATE_JSONL.trim(),
        "the fixture drifted: {} vs {} bytes",
        text.trim().len(),
        BOX_STATE_JSONL.trim().len()
    );
    // And it is really 13 box-state/v1 snapshots of the real stream.
    let snaps: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(snaps.len(), 13);
    assert!(snaps
        .iter()
        .all(|s| s.starts_with("{\"schema\":\"box-state/v1\"")));
}

// -------------------------------------------------------------------- jsonl ---

#[test]
fn the_tail_reads_every_line_exactly_once() {
    let dir = workdir("tail");
    let file = dir.join("s.jsonl");
    write(&file, format!("{}\n", first_snapshot()).as_bytes());
    let mut t = JsonlTail::new(&jsonl_conf(&file), 0);

    let p1 = t.poll(1000);
    assert_eq!(p1.records.len(), 3, "one record per configured field");
    assert_eq!(p1.status, PollStatus::Ok);
    let after_first = t.offset();

    let p2 = t.poll(1001);
    assert!(p2.records.is_empty(), "no new bytes, no new records");
    assert_eq!(p2.status, PollStatus::Empty);
    assert_eq!(t.offset(), after_first);

    // A partial line is not consumed until its newline lands.
    let mut fh = fs::OpenOptions::new().append(true).open(&file).unwrap();
    use std::io::Write;
    fh.write_all(b"{\"unix_ts\":1798684089.5,\"rails_uw\":{\"VDD_GPU\":14000000}")
        .unwrap();
    drop(fh);
    let p3 = t.poll(1002);
    assert!(
        p3.records.is_empty(),
        "half a line must not become a record"
    );
    assert_eq!(t.offset(), after_first);

    fh = fs::OpenOptions::new().append(true).open(&file).unwrap();
    fh.write_all(b"}\n").unwrap();
    drop(fh);
    let p4 = t.poll(1003);
    // The completed line carries rails_uw only, so one of the three
    // configured fields resolves and the other two are noted as missing.
    assert_eq!(p4.records.len(), 1, "the completed line reads once");
    assert_eq!(t.lines(), 2);
    assert!(t.offset() > after_first);
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn a_shrinking_file_restarts_from_genesis_and_says_so() {
    let dir = workdir("truncate");
    let file = dir.join("s.jsonl");
    write(
        &file,
        format!(
            "{first}\n{second}\n",
            first = first_snapshot(),
            second = second_snapshot()
        )
        .as_bytes(),
    );
    let mut t = JsonlTail::new(&jsonl_conf(&file), 0);
    assert_eq!(t.poll(10).records.len(), 6);
    write(
        &file,
        format!("{second}\n", second = second_snapshot()).as_bytes(),
    );
    let p = t.poll(11);
    assert!(p.records.len() >= 3, "the surviving line is read again");
    let restarted = p
        .measurement
        .iter()
        .find(|(k, _)| k == "restarted")
        .and_then(|(_, v)| match v {
            Value::Bool(b) => Some(*b),
            _ => None,
        })
        .expect("a restart flag on the measurement");
    assert!(restarted, "the restart is recorded, not hidden");
    drop(fs::remove_dir_all(&dir));
}

// ----------------------------------------------------------------- boxstate ---

#[test]
fn the_snapshot_maps_watts_temp_and_freq_by_the_documented_rule() {
    let dir = workdir("boxmap");
    let script = fake_box(&dir, "ok", first_snapshot());
    let mut b = BoxState::new(&box_conf("thor", &script, Some(5), 60), 10);
    let poll = b.read_snapshot(first_snapshot(), Some(0));
    assert_eq!(poll.status, PollStatus::Ok);
    assert_eq!(poll.records.len(), 3);

    // watts: 13376960 uW -> 13.37696 W -> level / 40 = 0.334424
    let w = &poll.records[0];
    assert_eq!((w.t, w.y), (0, 0.0));
    assert!((w.x - 0.334424).abs() < 1e-6, "level {}", w.x);
    assert_eq!(w.vy, 0.0);
    assert_eq!(
        w.vx, 0.0,
        "the first sample has no predecessor to differ from"
    );
    // temp: mC -> C inside its 20..110 span, in slot 1
    let t = &poll.records[1];
    assert_eq!(t.y, 1.0);
    let raw_c = 45000.0 / 1e3;
    assert!(
        (t.x - (raw_c - 20.0) / 90.0).abs() < 1e-9,
        "temp level {}",
        t.x
    );
    // freq: Hz -> MHz inside 0..2000, slot 2
    let f = &poll.records[2];
    assert_eq!(f.y, 2.0);
    assert!((f.x - 1575.0 / 2000.0).abs() < 1e-9, "freq level {}", f.x);

    // Provenance the tape needs, on the poll.
    for key in [
        "command",
        "exit",
        "schema",
        "payload_sha256",
        "fields",
        "payload",
    ] {
        assert!(
            poll.measurement.iter().any(|(k, _)| k == key),
            "missing {key}"
        );
    }
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn a_rising_rail_moves_the_level_and_the_delta_together() {
    let dir = workdir("boxdelta");
    let script = fake_box(&dir, "ok", first_snapshot());
    let mut b = BoxState::new(&box_conf("thor", &script, Some(5), 60), 10);
    let a = b.read_snapshot(first_snapshot(), Some(0));
    // box-005 is a flat idle sample: same watts, so the level holds and the
    // delta is exactly zero - a stream that has not moved must not pretend to.
    let c = b.read_snapshot(second_snapshot(), Some(0));
    assert!(
        (a.records[0].x - 0.334424).abs() < 1e-6,
        "box-000 level {}",
        a.records[0].x
    );
    assert_eq!(c.records[0].x, a.records[0].x, "13376960 uW again: no move");
    assert_eq!(c.records[0].vx, 0.0, "no move, no direction");
    assert_eq!(
        c.records[0].t, 150,
        "the box's own clock, relative to its first sample"
    );
    // box-059: the real GPU-work onset, 24393280 uW = 24.39328 W = 0.609832.
    let last = last_snapshot();
    let e = b.read_snapshot(last, Some(0));
    assert!(
        (e.records[0].x - 0.609832).abs() < 1e-6,
        "box-059 level {}",
        e.records[0].x
    );
    assert!(e.records[0].vx > 0.0, "a rising rail points east");
    assert!(
        (e.records[0].vx - (e.records[0].x - c.records[0].x)).abs() < 1e-12,
        "vx is exactly the level delta"
    );
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn a_refusal_is_recorded_and_the_source_asks_less_not_more() {
    let dir = workdir("boxrefuse");
    let script = refusing_box(&dir, "hot", 3);
    let mut b = BoxState::new(&box_conf("thor", &script, Some(5), 60), 10);

    let p1 = b.poll(1000);
    assert!(
        matches!(p1.status, PollStatus::Refused(_)),
        "{:?}",
        p1.status
    );
    assert!(p1.records.is_empty(), "a refusal invents no data");
    let note = match &p1.status {
        PollStatus::Refused(n) => n.clone(),
        _ => String::new(),
    };
    assert!(
        note.contains("exit=3"),
        "the exit code is in the note: {note}"
    );
    assert_eq!(b.next_due_s(), 1005, "first refusal waits one interval");

    let _p2 = b.poll(1005);
    assert_eq!(b.next_due_s(), 1015, "second refusal waits two");
    let _p3 = b.poll(1015);
    assert_eq!(b.next_due_s(), 1035, "third waits four");
    let _p4 = b.poll(1035);
    assert_eq!(b.next_due_s(), 1075, "fourth refusal waits 40 s");
    let _p5 = b.poll(1075);
    assert_eq!(
        b.next_due_s(),
        1135,
        "the fifth would be 80 s but backoff_cap_s is 60"
    );
    assert_eq!(b.refusals(), 5);

    // Recovery: the instrument speaks again, the cadence resets.
    let good = fake_box(&dir, "cool", first_snapshot());
    let mut b2 = BoxState::new(&box_conf("thor", &good, Some(5), 60), 10);
    assert!(matches!(b2.poll(2000).status, PollStatus::Ok));
    assert_eq!(b2.next_due_s(), 2005);
    assert_eq!(b2.refusals(), 0);
    drop(fs::remove_dir_all(&dir));
}

/// A missing instrument has no exit status, and the tape must not claim one:
/// `exit = null`, not a wrapped `u64::MAX`.
#[test]
fn a_spawn_failure_records_no_exit_status() {
    let dir = workdir("spawnfail");
    let missing = dir.join("no-such-instrument");
    let mut b = BoxState::new(&box_conf("thor", &missing, Some(5), 60), 10);
    let p = b.poll(500);
    assert!(matches!(p.status, PollStatus::Refused(_)), "{:?}", p.status);
    let exit = p
        .measurement
        .iter()
        .find(|(k, _)| k == "exit")
        .expect("an exit field on a refusal")
        .1
        .clone();
    assert_eq!(exit, Value::Null, "no exit status was observed: {exit:?}");
    assert!(b.refusals() == 1, "the refusal counts toward the backoff");
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn a_non_snapshot_payload_is_a_refusal_not_a_zero() {
    let dir = workdir("boxjunk");
    let script = fake_box(&dir, "junk", "hello, not json\n");
    let mut b = BoxState::new(&box_conf("thor", &script, Some(5), 60), 10);
    let p = b.poll(100);
    assert!(matches!(p.status, PollStatus::Refused(_)), "{:?}", p.status);
    let script2 = fake_box(&dir, "other", "{\"schema\":\"other/v1\",\"x\":1}");
    let mut b2 = BoxState::new(&box_conf("thor", &script2, Some(5), 60), 10);
    assert!(matches!(b2.poll(100).status, PollStatus::Refused(_)));
    drop(fs::remove_dir_all(&dir));
}

// ---------------------------------------------------------------- the chain ---

#[test]
fn a_run_appends_a_united_chain_that_verifies() {
    let dir = workdir("chain");
    let stream = stream_in(&dir);
    let script = fake_box(&dir, "ok", first_snapshot());
    let sources = format!(
        "[source.stream]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 0\n{fields}\n\n[source.thor]\nkind = boxstate\ncommand = {script}\nargs = json\ninterval_s = 5\n{fields}",
        stream.display(),
        script = script.display(),
        fields = SOURCE_FIELDS
    );
    let site = site_text(
        "dashboard",
        "stream",
        "hatch2x2",
        "e5",
        Some(&dir.join("presence/dashboard.watch")),
        "stamp",
    );
    write(&dir.join("presence/dashboard.watch"), b"alive\n");
    let report = run(&dir, &conf_text(&dir, &sources, &site), 3);

    assert!(report.counters.ticks >= 4, "ticks: {:?}", report.counters);
    assert_eq!(report.counters.polls_refused, 0);
    let v = tape::verify(&report.tape).expect("verifiable");
    assert!(v.verified, "errors: {:?}", v.errors);
    assert_eq!(v.records as u64, report.counters.ticks);
    assert_eq!(report.head.as_deref(), Some(v.head_hash.as_str()));
    assert_eq!(v.head_hash.len(), 64);

    // Every line is a tape.py-shaped record carrying the engine's tick.
    let text = fs::read_to_string(&report.tape).unwrap();
    let mut prev_hashes: Vec<String> = Vec::new();
    let mut last_hlc: Option<(u64, u32, u64)> = None;
    for (i, line) in text.lines().enumerate() {
        let rec = Value::parse(line).expect("json line");
        for k in ["seq", "ts", "measurement", "prev_hash", "sha256"] {
            assert!(rec.get(k).is_some(), "line {i} lost {k}");
        }
        assert_eq!(rec.get("seq").unwrap().as_u64(), Some(i as u64));
        if i > 0 {
            assert_eq!(
                rec.get("prev_hash").unwrap().as_str(),
                Some(prev_hashes[i - 1].as_str()),
                "line {i} must link to line {}",
                i - 1
            );
        } else {
            assert_eq!(
                rec.get("prev_hash").unwrap().as_str(),
                Some("0000000000000000000000000000000000000000000000000000000000000000")
            );
        }
        prev_hashes.push(rec.get("sha256").unwrap().as_str().unwrap().to_string());
        let m = rec.get("measurement").unwrap();
        assert_eq!(
            m.get("kind").unwrap().as_str(),
            Some("perspect-runtime/tick/v1")
        );
        assert_eq!(
            m.get("runtime").unwrap().get("node").unwrap().as_u64(),
            Some(42)
        );
        let tick = m.get("tick").unwrap();
        let hex = tick.get("state_digest").unwrap().as_str().unwrap();
        assert_eq!(hex.len(), 64, "state_digest is a sha256");
        assert_eq!(
            tick.get("united_digest").unwrap().as_str().unwrap().len(),
            64
        );
        let h = tick.get("hlc").unwrap();
        let stamp = (
            h.get("wall_hint_ms").unwrap().as_u64().unwrap(),
            h.get("counter").unwrap().as_u64().unwrap() as u32,
            h.get("node").unwrap().as_u64().unwrap(),
        );
        assert_eq!(stamp.2, 42, "the node id came from the config");
        if let Some(prev) = last_hlc {
            assert!(
                stamp > prev,
                "one node's tape line is strictly monotone: {prev:?} then {stamp:?}"
            );
        }
        last_hlc = Some(stamp);
        assert!(
            matches!(m.get("records"), Some(Value::Arr(_))),
            "the state-delta commit rides on the line"
        );
    }
    drop(fs::remove_dir_all(&dir));
}

fn stream_in(dir: &Path) -> PathBuf {
    let p = dir.join("stream.jsonl");
    write(&p, BOX_STATE_JSONL.as_bytes());
    p
}

// -------------------------------------------------------- presence and gate ---

#[test]
fn renders_happen_for_present_observers_and_nowhere_else() {
    let dir = workdir("presence");
    let stream = stream_in(&dir);
    let sources = format!(
        "[source.stream]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 0\n{fields}",
        stream.display(),
        fields = SOURCE_FIELDS
    );
    let fresh = dir.join("presence/dashboard.watch");
    let stale = dir.join("presence/stale.watch");
    let gone = dir.join("presence/ghost.watch");
    write(&fresh, b"alive\n");
    write(&stale, b"was here an hour ago\n");
    set_mtime(&stale, SystemTime::now() - Duration::from_secs(3600)).expect("set_mtime");
    let sites = [
        site_text(
            "dashboard",
            "stream",
            "hatch2x2",
            "e5",
            Some(&fresh),
            "stamp",
        ),
        site_text("stale", "stream", "hatch2x2", "e5", Some(&stale), "stamp"),
        site_text("ghost", "stream", "hatch2x2", "e5", Some(&gone), "stamp"),
        site_text("windowless", "stream", "hatch2x2", "e5", None, "stamp"),
    ]
    .concat();
    let report = run(&dir, &conf_text(&dir, &sources, &sites), 2);
    let c = &report.counters;
    // Two sites are present, each renders ONCE: the fixture stream is idle in
    // cycle 2, the datum is the same content address, so nothing re-renders.
    assert_eq!(c.renders, 2, "two present sites, one changed datum: {c:?}");
    assert_eq!(c.absent_skips, 4, "two absent sites x two cycles: {c:?}");
    assert_eq!(
        c.unchanged_skips, 2,
        "an idle stream is not re-rendered: {c:?}"
    );

    let per = |name: &str| {
        report
            .per_site
            .iter()
            .find(|(n, ..)| n == name)
            .cloned()
            .unwrap()
    };
    let (dash, dash_renders, dash_absent, _) = per("dashboard");
    assert_eq!(
        (dash.as_str(), dash_renders, dash_absent),
        ("dashboard", 1, 0)
    );
    let (_, stale_renders, stale_absent, _) = per("stale");
    assert_eq!(
        (stale_renders, stale_absent),
        (0, 2),
        "a stale watch file means absent"
    );
    let (_, ghost_renders, ghost_absent, _) = per("ghost");
    assert_eq!((ghost_renders, ghost_absent), (0, 2));

    // The law, in bytes: absent sites have no directory at all.
    assert!(
        !dir.join("out/stale").exists(),
        "a stale observer got no bytes"
    );
    assert!(
        !dir.join("out/ghost").exists(),
        "an absent observer got no bytes"
    );
    let latest = fs::read_to_string(dir.join("out/dashboard/latest.txt")).unwrap();
    assert!(
        latest.contains("perspect-runtime 0.3.0"),
        "provenance header: {latest}"
    );
    assert!(latest.contains("site dashboard"));
    assert!(
        latest.contains("verdict "),
        "the grade rides with the frames"
    );
    assert!(latest.contains("datum sha256 "));
    assert!(
        latest.contains("#") || latest.contains("."),
        "a panel was drawn"
    );
    let logged = fs::read_to_string(dir.join("out/dashboard/renders.jsonl")).unwrap();
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines.len(), 1, "one line per materialised render: {logged}");
    let rec = Value::parse(lines[0]).expect("canonical json line");
    assert_eq!(rec.get("site").unwrap().as_str(), Some("dashboard"));
    assert_eq!(
        rec.get("verdict").unwrap().as_str(),
        Some("legible"),
        "measured on this fixture"
    );
    assert_eq!(rec.get("frame_digest").unwrap().as_str().unwrap().len(), 16);
    let own = rec.get("accuracy_own").unwrap().as_f64().unwrap();
    assert!(
        (own - 0.865).abs() < 5e-4,
        "the E5 hatch2x2 own-accuracy, at full precision: {own}"
    );
    // The windowless site (no watch file) renders too, and says so in its file.
    assert!(dir.join("out/windowless/latest.txt").exists());
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn the_gate_stamps_or_refuses_a_decorative_view() {
    let dir = workdir("gate");
    let stream = stream_in(&dir);
    let sources = format!(
        "[source.stream]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 0\n{fields}",
        stream.display(),
        fields = SOURCE_FIELDS
    );
    let fresh = dir.join("presence/dashboard.watch");
    write(&fresh, b"alive\n");
    let sites = format!(
        "{}{}",
        site_text(
            "stamped",
            "stream",
            "threshold",
            "e5",
            Some(&fresh),
            "stamp"
        ),
        site_text(
            "refused",
            "stream",
            "threshold",
            "4,6,2,2",
            Some(&fresh),
            "refuse"
        )
    );
    let report = run(&dir, &conf_text(&dir, &sources, &sites), 1);
    let per = |name: &str| {
        report
            .per_site
            .iter()
            .find(|(n, ..)| n == name)
            .cloned()
            .unwrap()
    };
    let (_, stamp_renders, _, stamp_refusals) = per("stamped");
    let (_, refuse_renders, _, refuse_refusals) = per("refused");
    assert_eq!(
        (stamp_renders, stamp_refusals),
        (1, 0),
        "stamp writes the truth"
    );
    assert_eq!(
        (refuse_renders, refuse_refusals),
        (0, 1),
        "refuse writes nothing"
    );
    assert_eq!(report.counters.gate_refusals, 1);
    let text = fs::read_to_string(dir.join("out/stamped/latest.txt")).unwrap();
    assert!(
        text.contains("DECORATIVE"),
        "the stamp is on the surface: {text}"
    );
    assert!(text.contains("verdict decorative"));
    assert!(
        !dir.join("out/refused").exists(),
        "a withheld view writes no bytes"
    );
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn the_tape_records_a_refusal_instead_of_inventing_a_value() {
    let dir = workdir("refusedtape");
    let script = refusing_box(&dir, "hot", 3);
    let sources = format!(
        "[source.thor]\nkind = boxstate\ncommand = {}\nargs = json\ninterval_s = 1\n{fields}",
        script.display(),
        fields = SOURCE_FIELDS
    );
    let fresh = dir.join("presence/dashboard.watch");
    write(&fresh, b"alive\n");
    let sites = site_text("dashboard", "thor", "hatch2x2", "e5", Some(&fresh), "stamp");
    let report = run(&dir, &conf_text(&dir, &sources, &sites), 2);
    // The instrument refused once and the daemon left it alone: the box's
    // interval is 1 s, the first backoff is therefore 1 s, and both cycles fall
    // in the same wall second, so exactly one poll was attempted.
    assert_eq!(report.counters.polls, 1, "{:?}", report.counters);
    assert_eq!(report.counters.polls_refused, 1, "{:?}", report.counters);
    assert_eq!(report.counters.records, 0, "nothing was invented");
    assert_eq!(report.counters.ticks, 1, "the refusal is still committed");
    assert_eq!(report.counters.renders, 0, "no data, no view");
    let v = tape::verify(&report.tape).unwrap();
    assert!(v.verified, "{:?}", v.errors);
    let text = fs::read_to_string(&report.tape).unwrap();
    let rec = Value::parse(text.lines().next().unwrap()).unwrap();
    let m = rec.get("measurement").unwrap();
    assert_eq!(
        m.get("source").unwrap().get("status").unwrap().as_str(),
        Some("refused")
    );
    assert!(m.get("note").unwrap().as_str().unwrap().contains("exit=3"));
    drop(fs::remove_dir_all(&dir));
}

// ---------------------------------------------------------------------- cli ---

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_perspect-runtime"))
}

#[test]
fn the_cli_reports_a_plan_runs_once_and_verifies_its_own_tape() {
    let dir = workdir("cli");
    let stream = stream_in(&dir);
    let sources = format!(
        "[source.stream]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 0\n{fields}",
        stream.display(),
        fields = SOURCE_FIELDS
    );
    let fresh = dir.join("presence/dashboard.watch");
    write(&fresh, b"alive\n");
    let sites = site_text(
        "dashboard",
        "stream",
        "hatch2x2",
        "e5",
        Some(&fresh),
        "stamp",
    );
    let conf = write_conf(&dir, &conf_text(&dir, &sources, &sites));

    let v = cli().arg("--version").output().unwrap();
    assert!(v.status.success());
    assert_eq!(
        String::from_utf8_lossy(&v.stdout).trim(),
        "perspect-runtime 0.3.0"
    );

    let c = cli()
        .args(["check", "--config"])
        .arg(&conf)
        .arg("--no-probe")
        .output()
        .unwrap();
    assert!(
        c.status.success(),
        "check: {:?}",
        String::from_utf8_lossy(&c.stderr)
    );
    let plan = String::from_utf8_lossy(&c.stdout).to_string();
    assert!(
        plan.contains("RESULT plan_sources=1 plan_sites=1 plan_warnings=0"),
        "{plan}"
    );
    assert!(
        plan.contains("PRESENT:"),
        "the plan reports live presence: {plan}"
    );
    assert!(
        plan.contains("field watts = rails_uw>VDD_GPU [W]"),
        "{plan}"
    );

    let r = cli()
        .args(["run", "--config"])
        .arg(&conf)
        .arg("--cycles")
        .arg("2")
        .output()
        .unwrap();
    assert!(
        r.status.success(),
        "run: {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    let out = String::from_utf8_lossy(&r.stdout).to_string();
    assert!(out.contains("RESULT cycles=2"), "{out}");
    assert!(out.contains("tape_verified=YES"), "{out}");
    let tape_path = dir.join("tape/runtime.jsonl");
    assert!(tape_path.exists());

    let tv = cli().arg("tape-verify").arg(&tape_path).output().unwrap();
    assert!(tv.status.success());
    assert!(String::from_utf8_lossy(&tv.stdout).contains("tape_verified=YES"));

    // Tamper with the chain: the verifier finds the line and exits 1 (findings).
    let text = fs::read_to_string(&tape_path).unwrap();
    let first = text.lines().next().unwrap().replace("tick/v1", "TICK/v9");
    fs::write(
        &tape_path,
        format!("{first}\n{}\n", text.lines().nth(1).unwrap()),
    )
    .unwrap();
    let bad = cli().arg("tape-verify").arg(&tape_path).output().unwrap();
    assert_eq!(bad.status.code(), Some(1), "findings exit 1");
    assert!(String::from_utf8_lossy(&bad.stdout).contains("tape_verified=NO"));

    // Usage and IO errors exit 2; a run where every stream refused exits 3.
    assert_eq!(
        cli().arg("nonsense").output().unwrap().status.code(),
        Some(2)
    );
    assert_eq!(cli().arg("run").output().unwrap().status.code(), Some(2));
    assert_eq!(
        cli()
            .args(["run", "--config"])
            .arg(dir.join("missing.conf"))
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
    // A run where the only stream refuses, in its own directory with its own
    // tape (the tape above was deliberately tampered with just now).
    let hot_dir = workdir("hotcli");
    let hot = refusing_box(&hot_dir, "hotcli", 3);
    let hot_fresh = hot_dir.join("presence/dashboard.watch");
    write(&hot_fresh, b"alive\n");
    let hot_sources = format!(
        "[source.thor]\nkind = boxstate\ncommand = {}\nargs = json\ninterval_s = 1\n{fields}",
        hot.display(),
        fields = SOURCE_FIELDS
    );
    let hot_conf = write_conf(
        &hot_dir,
        &conf_text(
            &hot_dir,
            &hot_sources,
            &site_text(
                "dashboard",
                "thor",
                "hatch2x2",
                "e5",
                Some(&hot_fresh),
                "stamp",
            ),
        ),
    );
    let h = cli()
        .args(["run", "--config"])
        .arg(&hot_conf)
        .arg("--once")
        .output()
        .unwrap();
    assert_eq!(
        h.status.code(),
        Some(3),
        "every stream refused: {:?}",
        String::from_utf8_lossy(&h.stderr)
    );
    // The refusal is still on the tape, and the tape still verifies.
    let hot_tape = hot_dir.join("tape/runtime.jsonl");
    let hv = cli().arg("tape-verify").arg(&hot_tape).output().unwrap();
    assert!(
        hv.status.success(),
        "{:?}",
        String::from_utf8_lossy(&hv.stdout)
    );
    assert!(String::from_utf8_lossy(&hv.stdout).contains("tape_verified=YES"));
    drop(fs::remove_dir_all(&dir));
    drop(fs::remove_dir_all(&hot_dir));
}

#[test]
fn the_shipped_example_runs_in_a_sandbox_copy() {
    // The example config and fixture, run exactly as shipped, in a copy so the
    // repository stays clean. The live `box-state` is on PATH or it is not: the
    // adapter records either answer and the run still completes.
    let dir = workdir("example");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("example");
    fs::copy(root.join("stream.jsonl"), dir.join("stream.jsonl")).unwrap();
    fs::create_dir_all(dir.join("presence")).unwrap();
    write(&dir.join("presence/dashboard.watch"), b"present\n");
    let conf = write_conf(
        &dir,
        &fs::read_to_string(root.join("runtime.conf")).unwrap(),
    );
    let r = cli()
        .args(["run", "--config"])
        .arg(&conf)
        .arg("--cycles")
        .arg("2")
        .arg("--interval")
        .arg("0")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&r.stdout).to_string();
    assert!(
        r.status.success(),
        "example run failed: {out}\n{:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert!(out.contains("RESULT cycles=2"), "{out}");
    assert!(out.contains("tape_verified=YES"), "{out}");
    // The auditor's watch file is never created, so its site stays empty.
    assert!(
        !dir.join("out/auditor").exists(),
        "absent auditor wrote nothing"
    );
    // And the refused gate site wrote nothing while the stamped one did.
    assert!(!dir.join("out/refuser").exists());
    assert!(dir.join("out/dashboard/latest.txt").exists());
    assert!(dir.join("out/thermostat/latest.txt").exists());
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn tail_offsets_survive_restart_and_only_new_lines_are_read() {
    // The dashboard's pain, answered: a restart continues each jsonl tail
    // from the persisted offset; a replaced or shrunk file restarts safely
    // from genesis with a WARN — never a mis-tail.
    let dir = workdir("tails");
    let stream = dir.join("stream.jsonl");
    let lines: Vec<&str> = BOX_STATE_JSONL
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .collect();
    write(&stream, format!("{}\n", lines[0]).as_bytes());
    let sources = format!(
        "[source.stream]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 0\nfield = watts:rails_uw>VDD_GPU:uw2w:0:40",
        stream.display()
    );
    let sites = site_text("dashboard", "stream", "hatch2x2", "e5", None, "stamp");
    let conf = conf_text(&dir, &sources, &sites);

    // Run 1: one line at genesis, tape starts.
    let (r1, _log1) = run_logged(&dir, &conf, 2);
    assert_eq!(r1.counters.records, 1, "one accepted line");
    let off_path = PathBuf::from(format!("{}.offsets.json", r1.tape.display()));
    assert!(off_path.exists(), "the state file lives next to the tape");
    let state = fs::read_to_string(&off_path).unwrap();
    assert!(state.contains("perspect-runtime/offsets/v1"), "{state}");

    // Run 2: two new lines, process restarted: ONLY the new lines are tapped.
    fs::OpenOptions::new()
        .append(true)
        .open(&stream)
        .and_then(|mut f| {
            use std::io::Write;
            f.write_all(format!("{}\n{}\n", lines[1], lines[2]).as_bytes())
        })
        .unwrap();
    let (r2, log2) = run_logged(&dir, &conf, 1);
    assert!(
        log2.iter()
            .any(|l| l.contains("resuming tail stream at byte")),
        "{log2:?}"
    );
    assert_eq!(
        r2.counters.records, 2,
        "the already-read line was NOT re-tapped"
    );
    assert_eq!(r2.tape_records, 3, "the tape continues across restarts");

    // Run 3: a larger file with a DIFFERENT first line (rotation): restart
    // from genesis with a WARN, re-reading honestly rather than mis-tailing.
    fs::write(&stream, format!("{}\n", lines[3..9].join("\n")).as_bytes()).unwrap();
    let (r3, log3) = run_logged(&dir, &conf, 1);
    assert!(
        log3.iter()
            .any(|l| l.contains("WARN tail stream") && l.contains("first line changed")),
        "{log3:?}"
    );
    assert_eq!(
        r3.counters.records, 6,
        "the replacement stream reads from byte 0"
    );

    // Run 4: the file shrank below the persisted offset: same safety.
    fs::write(&stream, format!("{}\n", lines[0]).as_bytes()).unwrap();
    let (r4, log4) = run_logged(&dir, &conf, 1);
    assert!(
        log4.iter()
            .any(|l| l.contains("WARN tail stream") && l.contains("shrank")),
        "{log4:?}"
    );
    assert_eq!(r4.counters.records, 1);

    // Every run appended to one chain that still verifies.
    let v = tape::verify(&r4.tape).expect("verifiable");
    assert!(v.verified, "errors: {:?}", v.errors);
    assert_eq!(v.records as u64, 2 + 1 + 1 + 1);
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn a_stop_file_halts_the_daemon_cleanly_and_removes_the_pidfile() {
    // std cannot catch SIGINT/SIGTERM without a dependency or unsafe, so the
    // halting convention is the grid-poc collector's: an existing STOP file
    // next to the config ends the run at the next cycle boundary, cleanly.
    let dir = workdir("stopfile");
    let stream = stream_in(&dir);
    let sources = format!(
        "[source.stream]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 1\nfield = watts:rails_uw>VDD_GPU:uw2w:0:40",
        stream.display()
    );
    let sites = site_text("dash", "stream", "hatch2x2", "e5", None, "stamp");
    let pid = dir.join("daemon.pid");
    let conf = format!(
        "[runtime]\nnode = 42\ninterval_s = 1\nretention = 200\ntape = {}\nout = {}\npidfile = {}\n\n{}\n\n{}\n",
        dir.join("tape/runtime.jsonl").display(),
        dir.join("out").display(),
        pid.display(),
        sources,
        sites
    );
    let path = write_conf(&dir, &conf);
    let loaded = Conf::load(&path).expect("conf loads");
    assert_eq!(
        loaded.runtime.stopfile,
        Some(dir.join("STOP")),
        "STOP defaults to the config's directory"
    );
    let opts = Options {
        cycles: 0,
        interval_s: 1,
        probe_sources: false,
    };
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = std::sync::Arc::clone(&log);
    let h = std::thread::spawn(move || {
        run::run(&loaded, &opts, &mut |l| {
            sink.lock().unwrap().push(l.to_string())
        })
    });
    // Let cycle 0 commit its tick before asking for the halt: the STOP file
    // can only ever end the run at a boundary, never tear a cycle apart.
    let mut reached = false;
    for _ in 0..800 {
        if log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("cycle 0: tick"))
        {
            reached = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(reached, "daemon reached cycle 0");
    write(&dir.join("STOP"), b"please stop\n");
    let report = h.join().expect("thread").expect("clean exit 0 path");
    let log = log.lock().unwrap();
    assert!(
        log.iter()
            .any(|l| l.contains("STOP file") && l.contains("halting")),
        "{log:?}"
    );
    assert!(log.iter().any(|l| l.contains("halted on the STOP file")));
    assert!(report.counters.cycles >= 1, "cycle 0 completed");
    assert!(
        !pid.exists(),
        "a STOP halt removes the pidfile like a clean exit"
    );
    assert!(
        dir.join("STOP").exists(),
        "STOP is the operator's file; the daemon leaves it"
    );
    let v = tape::verify(&report.tape).expect("verifiable");
    assert!(
        v.verified,
        "the tape of a halted run verifies: {:?}",
        v.errors
    );
    assert_eq!(v.records as u64, report.counters.ticks);
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn a_second_channel_moves_vy_and_the_tapped_field_labels_with_it() {
    // The spasim gap: the stream carried sN>y/sN>vy but the mapping had no
    // config path for a second direction channel. Now a field may declare
    // one; absent, vy stays 0.0 and every 0.1 run is bit-identical.
    let dir = workdir("vychannel");
    let stream = dir.join("two.jsonl");
    let mut text = String::new();
    for k in 0..8u64 {
        text.push_str(&format!(
            "{{\"unix_ts\":{},\"px\":{},\"py\":{}}}\n",
            1000 + 10 * k,
            k * 100,
            k * 60
        ));
    }
    write(&stream, text.as_bytes());
    let base = JsonlConf {
        name: "ship".into(),
        path: stream.clone(),
        interval_s: Some(0),
        ts_key: "unix_ts".into(),
        fields: vec![field_spec("ship:px:raw:0:800").unwrap()],
        allowed_lateness: None,
    };
    let mut two = JsonlConf {
        fields: vec![field_spec("ship:px:raw:0:800:py").unwrap()],
        ..base.clone()
    };
    two.fields[0].vy_path = Some("py".to_string()); // also proves the setter path
    let mut plain = JsonlTail::new(&base, 0);
    let mut both = JsonlTail::new(&two, 0);
    let (recs1, _) = plain.read_chunk(&text);
    let (recs2, _) = both.read_chunk(&text);
    assert_eq!(recs1.len(), 8);
    assert!(
        recs1.iter().all(|r| r.vy == 0.0),
        "no second channel: the 0.1 law unchanged"
    );
    assert!(
        recs2[1..].iter().all(|r| r.vy > 0.0),
        "rising py feeds positive vy"
    );
    // 60 of the shared 0..800 span -> level delta 0.075, quantised from.
    assert!((recs2[1].vy - 0.075).abs() < 1e-9, "vy = {:?}", recs2[1].vy);
    // Feed both through the frozen engine tap: the direction labels differ.
    let grid = perspect::panel::CellGrid {
        cols: 8,
        rows: 4,
        cell_w: 2,
        cell_h: 2,
    };
    let shape = perspect::tap::TapShape::new(100, 10, perspect::tap::Reduction::Mean);
    let f1 = perspect::tap::tap(&recs1, &shape, &grid);
    let f2 = perspect::tap::tap(&recs2, &shape, &grid);
    assert_ne!(
        f1.labels.dir, f2.labels.dir,
        "the second channel must move the panel's reads"
    );
    // With vy = 0 every cell is pure east; with the second channel some cell
    // leaves that class (a north-east read the vy = 0 law can never make).
    assert!(
        f1.labels.dir.windows(2).all(|w| w[0] == w[1]),
        "single channel is one direction everywhere: {:?}",
        f1.labels.dir
    );
    assert!(
        f2.labels.dir.iter().any(|d| *d != f1.labels.dir[0]),
        "two channels are not: {:?}",
        f2.labels.dir
    );
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn bad_configuration_is_refused_with_every_problem_listed() {
    let dir = workdir("badconf");
    let p = write_conf(
        &dir,
        "[runtime]\nnode = 1\ninterval_s = 5\nretention = 10\ntape = t\nout = o\n\n[source.a]\nkind = jsonl\npath = nope.jsonl\nfield = watts:rails_uw>VDD_GPU:nope\n\n[site.s]\nsource = b\nwindow = 5\nstride = 1\nreduction = mean\nencoding = hatch2x2\nlayout = glyph3x5\n",
    );
    let errs = Conf::load(&p).expect_err("must not load");
    let joined = errs.join("\n");
    for want in [
        "unknown unit `nope`",
        "source `b` is not a declared [source.NAME]",
        "encoding `hatched-2x2` needs 2x2 cells",
    ] {
        assert!(joined.contains(want), "missing {want} in:\n{joined}");
    }
    drop(fs::remove_dir_all(&dir));
}

// ---------------------------------------------------------------- 0.3 wiring ---

/// A clocked jsonl stream whose third line is STAMPED BEHIND the head —
/// the −474.7 d shape shrunk to tail scale (a replayed old log, a mixed
/// epoch writer). `unix_ts` is the tail's ts_key.
fn skewed_stream(dir: &Path) -> PathBuf {
    let stream = dir.join("skew.jsonl");
    let mut text = String::new();
    for ts in [1000.0, 1120.0, 1010.0, 1150.0] {
        text.push_str(&format!(
            "{{\"schema\":\"box-state/v1\",\"unix_ts\":{ts},\"rails_uw\":{{\"VDD_GPU\":16000000}}}}\n"
        ));
    }
    write(&stream, text.as_bytes());
    stream
}

fn skewed_source(dir: &Path, lateness: Option<u64>) -> String {
    let knob = match lateness {
        Some(n) => format!("allowed_lateness = {n}\n"),
        None => String::new(),
    };
    format!(
        "[source.skew]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 0\n{}field = watts:rails_uw>VDD_GPU:uw2w:0:40\n",
        skewed_stream(dir).display(),
        knob
    )
}

#[test]
fn a_governed_run_drops_late_records_with_a_tape_metric() {
    let dir = workdir("governed");
    let sites = site_text("dashboard", "skew", "hatch2x2", "e5", None, "stamp");
    let conf = conf_text(&dir, &skewed_source(&dir, Some(60)), &sites);
    let (report, log) = run_logged(&dir, &conf, 1);
    // Accepted: t=0, t=120, t=150. Refused: the line at t=10 (one field
    // per line, so records == accepted lines).
    assert_eq!(report.counters.records, 3, "the late record never entered");
    let joined = log.join("\n");
    assert!(!joined.contains("FAIL"), "{joined}");
    // The tape line carries the ledger, governed mode only.
    let tape_text = fs::read_to_string(dir.join("tape/runtime.jsonl")).unwrap();
    assert!(tape_text.contains("\"late_dropped\":1"), "{tape_text}");
    assert!(tape_text.contains("\"allowed_lateness\":60"));
    assert!(tape_text.contains("\"watermark_now\":150"));
    // The RESULT line is the unchanged family shape (no new keys).
    let result = report.counters.result_line(None);
    assert!(
        result.starts_with("RESULT cycles=")
            && result.contains("gate_refusals=")
            && result.ends_with("tape_head=-")
    );
    // And `check` states the governance in the plan.
    let c = Conf::load(&write_conf(&dir, &conf)).unwrap();
    let (plan, _) = run::plan(&c, false);
    assert!(plan.contains("allowed_lateness=60s (governed)"), "{plan}");
    assert!(plan.contains("RESULT plan_sources=1 plan_sites=1 plan_warnings=0"));
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn an_ungoverned_run_keeps_every_0_2_byte() {
    let dir = workdir("ungoverned");
    let sites = site_text("dashboard", "skew", "hatch2x2", "e5", None, "stamp");
    let conf = conf_text(&dir, &skewed_source(&dir, None), &sites);
    let (report, _) = run_logged(&dir, &conf, 1);
    // 0.2 law, kept verbatim: the past-stamped line enters like any other.
    assert_eq!(report.counters.records, 4);
    let tape_text = fs::read_to_string(dir.join("tape/runtime.jsonl")).unwrap();
    for k in ["late_dropped", "allowed_lateness", "watermark_now"] {
        assert!(
            !tape_text.contains(k),
            "ungoverned tape bytes must be 0.2's: {k}"
        );
    }
    let c = Conf::load(&write_conf(&dir, &conf)).unwrap();
    let (plan, _) = run::plan(&c, false);
    assert!(!plan.contains("allowed_lateness"), "{plan}");
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn risk_fields_on_adds_the_framerisk_line_without_moving_the_verdict_surface() {
    let dir = workdir("riskfields");
    let stream = dir.join("stream.jsonl");
    write(&stream, BOX_STATE_JSONL.as_bytes());
    let sources = format!(
        "[source.stream]\nkind = jsonl\npath = {}\nts_key = unix_ts\ninterval_s = 0\n{}",
        stream.display(),
        SOURCE_FIELDS
    );
    let quiet = site_text("plain", "stream", "hatch2x2", "e5", None, "stamp");
    let loud = format!(
        "{}risk_fields = on\n",
        site_text("risky", "stream", "hatch2x2", "e5", None, "stamp")
    );
    let conf = conf_text(&dir, &sources, &(quiet + "\n" + &loud));
    let (_, log) = run_logged(&dir, &conf, 1);
    let plain_latest = fs::read_to_string(dir.join("out/plain/latest.txt")).unwrap();
    let risky_latest = fs::read_to_string(dir.join("out/risky/latest.txt")).unwrap();
    // Flag OFF: not one byte of the new vocabulary appears.
    assert!(!plain_latest.contains("risk "), "{plain_latest}");
    assert!(!plain_latest.contains("SILENT"));
    let plain_json = fs::read_to_string(dir.join("out/plain/renders.jsonl")).unwrap();
    assert!(!plain_json.contains("risk_"), "{plain_json}");
    // Flag ON: the verdict line keeps its 0.2 words verbatim and gains the
    // FrameRisk companion line; renders.jsonl gains the namespaced keys.
    assert!(
        risky_latest.contains("verdict legible ")
            || risky_latest.contains("verdict partially legible "),
        "verdict vocabulary must be intact: {risky_latest}"
    );
    assert!(
        risky_latest.contains("\nrisk frame-state "),
        "{risky_latest}"
    );
    assert!(risky_latest.contains("alias-fold"));
    assert!(risky_latest.contains("min-support"));
    let risky_json = fs::read_to_string(dir.join("out/risky/renders.jsonl")).unwrap();
    for k in [
        "risk_margin_fraction",
        "risk_absent_fraction",
        "risk_max_staleness",
        "risk_min_support",
        "risk_alias_fold_fraction",
        "risk_warn_aliasing",
        "risk_frame_state",
        "risk_silent",
    ] {
        assert!(risky_json.contains(k), "missing {k} in {risky_json}");
    }
    // A dense real render is never silent, and the cycle log line for the
    // flagged site carries its state token while the plain one does not.
    assert!(risky_json.contains("\"risk_silent\":false"), "{risky_json}");
    let joined = log.join("\n");
    assert!(
        joined.contains("render site=risky") && joined.contains(" risk-state="),
        "{joined}"
    );
    let plain_line = log
        .iter()
        .find(|l| l.contains("render site=plain"))
        .expect("plain render line");
    assert!(!plain_line.contains("risk-state="), "{plain_line}");
    // The flagged site's plan line shows it; nothing else moved.
    let c = Conf::load(&write_conf(&dir, &conf)).unwrap();
    let (plan, _) = run::plan(&c, false);
    assert!(plan.contains("risk_fields=on"), "{plan}");
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn the_new_keys_are_validated_like_the_old_ones() {
    let dir = workdir("newkeys");
    let p = write_conf(
        &dir,
        "[runtime]\nnode = 1\ninterval_s = 1\nretention = 4\ntape = t\nout = o\n\n[source.a]\nkind = jsonl\npath = x.jsonl\nfield = w:rails_uw>VDD_GPU:uw2w\nallowed_lateness = soon\n\n[site.s]\nsource = a\nwindow = 5\nstride = 1\nreduction = mean\nencoding = hatch2x2\nlayout = e5\nrisk_fields = yes\n",
    );
    let errs = Conf::load(&p).expect_err("must not load");
    let joined = errs.join("\n");
    assert!(
        joined.contains("[source.a] `allowed_lateness = soon`")
            || joined.contains("allowed_lateness"),
        "{joined}"
    );
    assert!(
        joined.contains("risk_fields `yes`: want on|off"),
        "{joined}"
    );
    drop(fs::remove_dir_all(&dir));
}
