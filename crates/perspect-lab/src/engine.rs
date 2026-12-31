//! The engine demos: `perspect` 0.2 (tick / tap / digest) driven by REAL
//! fleet streams. Every render a demo shows rides its gate verdict — no
//! ungraded renders anywhere, including here.
//!
//! Data provenance `[real]`: the digest demo reads the box-state/v1 sample
//! series collected on the Thor during the grid-poc lane on 2026-12-30
//! (`~/fleet-handoff/data/grid-poc-2026-12-30/samples/`, 60 samples at a
//! 30 s cadence, power rails in µW); the tick demo's clock offsets are
//! experiment #8's measured values (`~/fleet-handoff/data/exp8-three-clock-
//! 2026-12-30/clocks_final.json`, pinned in `perspect/tests/engine.rs` T4)
//! and its provenance line reads that bundle's `results.jsonl`. The players
//! demo runs the real `spasim` universe through `crate::probe`, like every
//! other lab subcommand. Paths are overridable via argv; when the default
//! fleet paths are absent (e.g. a crates.io checkout) the digest demo falls
//! back to [`EMBEDDED_VDD_GPU`], a 13-sample excerpt of the same real
//! stream, and says so in its output.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use perspect::digest::{Digest, EncodingId, Perspective, Render, SiteId};
use perspect::glyph::{min_distance, GLYPH_3X5, HATCH, HATCH3};
use perspect::panel::Layout;
use perspect::rng::fnv1a64_words;
use perspect::sheet::ascii_panel;
use perspect::tap::{Reduction, TapShape, TimestampedRecord};
use perspect::tick::{unite, united_digest, HlcStamp, Tick};

use crate::probe;

// ------------------------------------------------------------ box-state ---

/// One `box-state/v1` sample: unix seconds plus per-rail power in watts.
pub struct BoxSample {
    /// Sample time, unix seconds (the box's own clock — `[real]`).
    pub unix_ts: f64,
    /// Per-rail power, watts, in the schema's own order.
    pub rails: Vec<(String, f64)>,
}

/// Scan a numeric literal at `i` (after optional whitespace): returns the
/// value and the index just past it. Deliberately tiny — the lab has no
/// JSON dependency, and `box-state/v1` numbers are plain decimals.
fn scan_number(text: &str, i: usize) -> Option<(f64, usize)> {
    let b = text.as_bytes();
    let mut j = i;
    while j < b.len() && b[j].is_ascii_whitespace() {
        j += 1;
    }
    let start = j;
    while j < b.len() && (b[j].is_ascii_digit() || matches!(b[j], b'-' | b'+' | b'.' | b'e' | b'E'))
    {
        j += 1;
    }
    if j == start {
        return None;
    }
    Some((text[start..j].parse().ok()?, j))
}

/// Scan a JSON string literal at `i` (which must point at the opening
/// quote): returns the unescaped-verbatim content and the index past the
/// closing quote. Rail names and schema keys contain no escapes.
fn scan_string(text: &str, i: usize) -> Option<(&str, usize)> {
    let b = text.as_bytes();
    if b.get(i) != Some(&b'"') {
        return None;
    }
    let end = text[i + 1..].find('"')? + i + 1;
    Some((&text[i + 1..end], end + 1))
}

/// Parse one `box-state/v1` JSON document: `unix_ts` plus the `rails_uw`
/// map (µW in the schema, converted to watts here). Not a general JSON
/// parser — a scanner for exactly this schema, honest about it.
pub fn parse_box_state(text: &str) -> Option<BoxSample> {
    let ts_at = text.find("\"unix_ts\":")? + "\"unix_ts\":".len();
    let (unix_ts, _) = scan_number(text, ts_at)?;
    let rails_at = text.find("\"rails_uw\":{")? + "\"rails_uw\":{".len();
    let mut rails = Vec::new();
    let mut i = rails_at;
    let b = text.as_bytes();
    loop {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') {
            i += 1;
        }
        if i >= b.len() || b[i] == b'}' {
            break;
        }
        let (name, after_name) = scan_string(text, i)?;
        if b.get(after_name) != Some(&b':') {
            return None;
        }
        let (uw, after_num) = scan_number(text, after_name + 1)?;
        rails.push((name.to_string(), uw / 1e6));
        i = after_num;
    }
    Some(BoxSample { unix_ts, rails })
}

/// Load a directory of `box-*.json` samples in filename order (the
/// collector zero-pads, so lexicographic order is collection order, and
/// collection order is time order — verified monotone on the real series).
pub fn load_box_samples(dir: &Path) -> std::io::Result<Vec<BoxSample>> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        let name = p.file_name().map(|n| n.to_string_lossy().to_string());
        if let Some(n) = name {
            if n.starts_with("box-") && n.ends_with(".json") {
                paths.push(p);
            }
        }
    }
    if paths.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no box-*.json samples under {}", dir.display()),
        ));
    }
    paths.sort();
    let mut out = Vec::with_capacity(paths.len());
    for p in &paths {
        let text = std::fs::read_to_string(p)?;
        let sample = parse_box_state(&text).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not box-state/v1", p.display()),
            )
        })?;
        out.push(sample);
    }
    Ok(out)
}

/// A 13-sample excerpt of the real grid-poc VDD_GPU stream `[real]`, for
/// runs where the fleet data directory is absent (crates.io checkouts).
/// Source: `~/fleet-handoff/data/grid-poc-2026-12-30/samples/box-NNN.json`,
/// Thor, 2026-12-30, every 5th sample plus the last; `rails_uw.VDD_GPU`.
/// The idle ~13 W plateau and the 23–27 W GPU-workload onset are both in
/// the excerpt, so the fallback demo shows the same real transition.
pub const EMBEDDED_VDD_GPU: [(f64, u64); 13] = [
    (1798684059.642, 13_376_960), // box-000.json
    (1798684209.815, 13_376_960), // box-005.json
    (1798684360.009, 12_988_800), // box-010.json
    (1798684510.193, 13_382_400), // box-015.json
    (1798684660.375, 12_988_800), // box-020.json
    (1798684810.558, 13_382_400), // box-025.json
    (1798684960.755, 13_770_400), // box-030.json
    (1798685110.961, 12_988_800), // box-035.json
    (1798685261.149, 23_606_400), // box-040.json
    (1798685411.350, 26_753_920), // box-045.json
    (1798685561.543, 23_606_400), // box-050.json
    (1798685711.734, 23_606_400), // box-055.json
    (1798685831.888, 24_393_280), // box-059.json
];

/// The embedded excerpt as `BoxSample`s (rail `VDD_GPU`, watts).
fn embedded_samples() -> Vec<BoxSample> {
    EMBEDDED_VDD_GPU
        .iter()
        .map(|&(ts, uw)| BoxSample {
            unix_ts: ts,
            rails: vec![("VDD_GPU".to_string(), uw as f64 / 1e6)],
        })
        .collect()
}

/// Map one rail's series to `TimestampedRecord`s, honestly:
/// `t` = whole seconds since the first sample carrying the rail,
/// `x` = rail watts, `y` = 0, `vx` = watts delta vs the previous sample
/// (0 for the first), `vy` = 0. The panel's x axis is therefore watts and
/// every record shares the y = 0 centre band: direction = sign of the
/// delta (E rising, W falling), magnitude = |delta| in watts.
pub fn rail_records(samples: &[BoxSample], rail: &str) -> Option<Vec<TimestampedRecord>> {
    let mut out = Vec::new();
    let mut t0: Option<f64> = None;
    let mut prev: Option<f64> = None;
    for s in samples {
        let watts = s.rails.iter().find(|(n, _)| n == rail).map(|(_, w)| *w)?;
        let t0v = *t0.get_or_insert(s.unix_ts);
        let t = (s.unix_ts - t0v).round().max(0.0) as u64;
        let vx = watts - prev.unwrap_or(watts);
        prev = Some(watts);
        out.push(TimestampedRecord::new(t, watts, 0.0, vx, 0.0));
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- digest ---

/// What the digest demo measured — returned alongside the report so tests
/// can pin the economy without parsing markdown.
pub struct DigestStats {
    /// Present sites that materialised a graded view.
    pub present_views: usize,
    /// Frames the absent site materialised (must be 0 — the point).
    pub absent_frames: u64,
}

/// The digest demo proper: ONE real fleet stream, THREE perspectives, ONE
/// absent observer. `source` names the stream in the report.
pub fn digest_report(
    samples: &[BoxSample],
    rail: &str,
    source: &str,
) -> Option<(String, DigestStats)> {
    let records = rail_records(samples, rail)?;
    let max_w = records.iter().map(|r| r.x).fold(0.0f64, f64::max);
    let mut dts: Vec<u64> = records
        .windows(2)
        .map(|w| w[1].t.saturating_sub(w[0].t))
        .filter(|d| *d > 0)
        .collect();
    dts.sort_unstable();
    let dt = if dts.is_empty() {
        1
    } else {
        dts[dts.len() / 2]
    }
    .max(1);
    // One fixed domain for every site: only the tap shape differs.
    let domain = (0.0, -1.0, (max_w * 1.1).max(1.0), 1.0);

    let mut digest = Digest::new();
    let datum = digest.ingest_records(&records);

    // (a) human dashboard: a 5-sample sliding window, Mean — the smooth read.
    let dash = Perspective::new(
        TapShape::new(5 * dt, dt, Reduction::Mean).with_domain(domain),
        EncodingId::Hatch2x2,
        Layout::e5(),
    );
    // (b) watcher: event-shaped — 1 s buckets, Last. Empty buckets are
    //     skipped by Last, so only sample instants register: the same
    //     encoding as the dashboard, so ONLY the shape differs (T2, live).
    let watch = Perspective::new(
        TapShape::new(1, 1, Reduction::Last).with_domain(domain),
        EncodingId::Hatch2x2,
        Layout::e5(),
    );
    // (c) auditor site: the rich perspective, presence handle CLOSED.
    let audit = Perspective::new(
        TapShape::new(12 * dt, 4 * dt, Reduction::Quartile).with_domain(domain),
        EncodingId::Glyph3x5,
        Layout::glyph3x5(),
    );
    digest.register(SiteId(1), dash, Arc::new(AtomicBool::new(true)));
    digest.register(SiteId(2), watch, Arc::new(AtomicBool::new(true)));
    digest.register(SiteId(3), audit, Arc::new(AtomicBool::new(false)));

    let mut s = String::new();
    s.push_str(
        "### Engine demo: digest — one real stream, three perspectives, one absent observer\n\n",
    );
    s.push_str(&format!(
        "stream: {source} — {} box-state/v1 samples, rail `{rail}`, unix_ts {:.3} -> {:.3}, median dt {} s. `[real]`\n\n",
        records.len(),
        samples.first().map(|b| b.unix_ts).unwrap_or(0.0),
        samples.last().map(|b| b.unix_ts).unwrap_or(0.0),
        dt,
    ));
    s.push_str(
        "mapping (honest): record = (t = whole seconds since first sample, x = rail watts, \
y = 0, vx = watts delta vs previous sample, vy = 0). The panel's x axis is watts, every \
record shares the y = 0 centre band; direction = sign of the delta (E rising / W falling), \
magnitude = |delta| W. One fixed domain for all sites, so ONLY the tap shape and the \
perspective differ. `[design]`\n\n",
    );
    s.push_str(&format!(
        "datum: sha256 {} — ONE address, three registrations.\n\n",
        hex(&datum)
    ));
    s.push_str("| site | perspective | tap (window/stride/reduction) | presence | frames | verdict | own acc | contrast | frame digest |\n");
    s.push_str("|---|---|---|---|---|---|---|---|---|\n");

    let mut present_views = 0;
    let mut fps: Vec<u64> = Vec::new();
    for (id, name, perspective, tap_label) in [
        (
            1u64,
            "human-dashboard",
            "hatched-2x2 8×13",
            format!("{}/{} mean", 5 * dt, dt),
        ),
        (2, "watcher", "hatched-2x2 8×13", "1/1 last".to_string()),
    ] {
        if let Some(Render::View { frames, report, .. }) = digest.pull(datum, SiteId(id)) {
            present_views += 1;
            // Fingerprint of what actually got materialised: the render bits.
            let mut words = Vec::new();
            for frame in &frames {
                for row in frame.rows() {
                    words.push(*row);
                }
            }
            let fp = fnv1a64_words(&words);
            fps.push(fp);
            s.push_str(&format!(
                "| {name} | {perspective} | {tap_label} | present | {} | {} | {:.3} | {:.3} | {fp:016x} |\n",
                frames.len(), report.verdict, report.accuracy_own, report.directional_contrast,
            ));
        }
    }
    // The absent auditor: a NotPresent marker and a zero-frames counter.
    let r3 = digest.pull(datum, SiteId(3));
    let absent_frames = digest.site_frames(SiteId(3));
    match r3 {
        Some(Render::NotPresent { .. }) => {
            s.push_str(&format!(
                "| auditor | glyph3x5 12×30 | {}/{} quartile | ABSENT | 0 | NotPresent | — | — |\n\n",
                12 * dt,
                4 * dt,
            ));
        }
        _ => return None,
    }
    s.push_str(&format!(
        "absent site frames materialised (digest.site_frames): {absent_frames} — no observer, no render, no bytes.\n",
    ));
    if fps.len() == 2 && fps[0] == fps[1] {
        s.push_str(
            "\nThe dashboard and the watcher share ONE encoding — only the tap shape differs, and \
this rail is quiet, so the two shapes materialise byte-identical frames (frame digests \
match): the agreement is earned by measurement, not assumed. The separation the shapes can \
produce is pinned dynamically in `perspect`'s T2 (one stream, five shapes, distinct verdicts). \
The grade rides with every render — no ungraded frames exist in this demo.\n",
        );
    } else {
        s.push_str(
            "\nThe dashboard and the watcher share ONE encoding — only the tap shape differs, and \
the frame digests above differ: on real data, the shape of the tap is the presentation of \
the flow. The grade rides with every render — no ungraded frames exist in this demo.\n",
        );
    }
    Some((
        s,
        DigestStats {
            present_views,
            absent_frames,
        },
    ))
}

/// `perspect-lab digest [samples-dir [rail]]` — defaults to the grid-poc
/// box-state series and the VDD_GPU rail.
pub fn demo_digest(dir_arg: Option<&str>, rail_arg: Option<&str>) -> String {
    let rail = rail_arg.unwrap_or("VDD_GPU");
    let default_dir = home_data("grid-poc-2026-12-30/samples");
    let dir = dir_arg.map(PathBuf::from).unwrap_or(default_dir.clone());
    match load_box_samples(&dir) {
        Ok(samples) => match digest_report(&samples, rail, &dir.display().to_string()) {
            Some((report, _)) => report,
            None => format!(
                "digest demo: rail `{rail}` not carried by the samples in {}\n",
                dir.display()
            ),
        },
        Err(e) => {
            // Honest fallback: the embedded excerpt of the SAME real stream.
            let source = format!(
                "[fallback — {} not readable: {e}] embedded 13-sample excerpt of \
~/fleet-handoff/data/grid-poc-2026-12-30/samples (provenance in crates/perspect-lab/src/engine.rs)",
                dir.display()
            );
            if rail != "VDD_GPU" {
                return format!(
                    "digest demo: the embedded fallback excerpt carries VDD_GPU only; \
pass a samples directory holding rail `{rail}` as argv 2.\n"
                );
            }
            let samples = embedded_samples();
            match digest_report(&samples, rail, &source) {
                Some((report, _)) => report,
                None => "digest demo: the embedded excerpt failed to map (bug)\n".to_string(),
            }
        }
    }
}

fn home_data(rel: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    Path::new(&home).join("fleet-handoff/data").join(rel)
}

// --------------------------------------------------------------- players ---

/// The players demo proper: ONE spasim-style tick of universe state,
/// THREE observers with different panel geometries (the E6 geometry-law
/// rows), the same field for everyone, per-player verdicts side by side.
/// The geometry law is the price list.
pub fn players_report() -> String {
    // The tick's state: the pinned E5 probe — 8 ships x 120 ticks of the
    // real spasim universe, recorded by `probe` (as in E6.0). `[real]`
    let samples = probe::pinned_probe();
    let records: Vec<TimestampedRecord> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| TimestampedRecord::new((i / probe::AGENTS) as u64, s.x, s.y, s.vx, s.vy))
        .collect();

    let mut digest = Digest::new();
    let datum = digest.ingest_records(&records);

    // One tap shape for every player — window and stride cover the whole
    // committed trajectory, Mean: the players differ ONLY in panel geometry
    // and encoding, so the verdict spread is the geometry law's price list.
    let shape = TapShape::new(probe::TICKS as u64, probe::TICKS as u64, Reduction::Mean);
    let players = [
        (
            SiteId(1),
            "badge",
            Perspective::new(shape, EncodingId::Hatch2x2, Layout::e5()),
            HATCH.iter().map(|&c| c as u32).collect::<Vec<_>>(),
        ),
        (
            SiteId(2),
            "rich",
            Perspective::new(shape, EncodingId::Hatch3x3, Layout::hatch3x3()),
            HATCH3.iter().map(|&c| c as u32).collect::<Vec<_>>(),
        ),
        (
            SiteId(3),
            "premium",
            Perspective::new(shape, EncodingId::Glyph3x5, Layout::glyph3x5()),
            GLYPH_3X5.iter().map(|&c| c as u32).collect::<Vec<_>>(),
        ),
    ];
    for (id, _, persp, _) in &players {
        digest.register(*id, *persp, Arc::new(AtomicBool::new(true)));
    }

    let mut s = String::new();
    s.push_str(
        "### Engine demo: players — one spasim tick, three panel geometries, one price list\n\n",
    );
    s.push_str(&format!(
        "The server committed ONE tick of the pinned E5 universe ({} ships x {} ticks of real \
`spasim` v0.5.0 state, content-addressed as datum sha256 {}). It rendered nothing: three \
players pull the same datum through different panel geometries, and the gate rides with \
every render. `[real]` field, `[design]` geometry law.\n\n",
        probe::AGENTS,
        probe::TICKS,
        &hex(&datum)[..16],
    ));
    s.push_str("| player | encoding | panel | px/frame | alphabet d-min | frames | verdict | own acc | contrast |\n");
    s.push_str("|---|---|---|---|---|---|---|---|---|\n");
    let mut views = Vec::new();
    for (id, name, _, alphabet) in &players {
        match digest.pull(datum, *id) {
            Some(Render::View { frames, report, .. }) => {
                let layout = layout_of(report.encoding);
                s.push_str(&format!(
                    "| {name} | {} | {}×{} | {} | {} | {} | {} | {:.3} | {:.3} |\n",
                    report.encoding,
                    layout.panel.width,
                    layout.panel.height,
                    layout.panel.pixels(),
                    min_distance(alphabet),
                    frames.len(),
                    report.verdict,
                    report.accuracy_own,
                    report.directional_contrast,
                ));
                views.push((name.to_string(), frames));
            }
            other => {
                s.push_str(&format!(
                    "| {name} | NOT RENDERED ({:?}) |\n",
                    other.is_none()
                ));
            }
        }
    }
    s.push_str(
        "\nSame tick, same tap, same cells — only the pixels differ, and the verdicts spread \
with the alphabet's minimum Hamming distance: the geometry law is the price list. Each \
player's HUD could display its own row — its own epistemic status.\n\nClean frame 0 per \
player:\n",
    );
    for (name, frames) in &views {
        s.push_str(&format!("**{name}:**\n\n```\n"));
        s.push_str(&ascii_panel(&frames[0]));
        s.push_str("```\n\n");
    }
    s
}

/// The layout a report's encoding was graded on, for the panel columns.
fn layout_of(encoding: &str) -> Layout {
    match encoding {
        "hatch3x3" => Layout::hatch3x3(),
        "glyph3x5" => Layout::glyph3x5(),
        _ => Layout::e5(),
    }
}

/// `perspect-lab players`.
pub fn demo_players() -> String {
    players_report()
}

// ------------------------------------------------------------------ tick ---

/// Experiment #8's measured clock offsets, in ms, pinned exactly as in
/// `perspect/tests/engine.rs` T4 (`clocks_final.json` `[real]`): Thor is
/// the reference, uno-q1 runs +343 ms ahead (its RTT/2 bound), uno-q2
/// lives at its −41,011,840,200 ms factory epoch (−474.7 days).
const THOR_WALL_MS: u64 = 1_767_138_000_000;
const Q1_OFFSET_MS: i64 = 343;
const Q2_OFFSET_MS: i64 = -41_011_840_200;
const TICKS_PER_NODE: u64 = 3;

/// The tick demo proper: three skewed clocks, a few ticks each, ONE united
/// order, ONE chain digest, ZERO wall-hint rewrites.
pub fn tick_report(exp8_results: Option<&Path>) -> String {
    let clocks = [
        (1u64, "thor", THOR_WALL_MS as i128),
        (2, "uno-q1", THOR_WALL_MS as i128 + Q1_OFFSET_MS as i128),
        (3, "uno-q2", THOR_WALL_MS as i128 + Q2_OFFSET_MS as i128),
    ];
    // Each node emits TICKS_PER_NODE ticks, chaining its own stamp the way
    // a producer does (merge with itself: same skewed wall hint, counter
    // bump). State digests are demo payloads — deterministic, documented:
    // fnv1a64 over (node, tick index, wall hint), spread across 32 bytes.
    let mut ticks = Vec::new();
    for &(node, _, wall) in &clocks {
        let wall_hint = wall as u64;
        let mut h = HlcStamp::now(node, wall_hint);
        for i in 0..TICKS_PER_NODE {
            let mut d = [0u8; 32];
            for (j, chunk) in d.chunks_mut(8).enumerate() {
                chunk
                    .copy_from_slice(&fnv1a64_words(&[node, i, j as u64, wall_hint]).to_le_bytes());
            }
            ticks.push(Tick {
                hlc: h,
                seq: 0,
                state_digest: d,
            });
            h = h.merge(&h);
        }
    }

    let united = unite(&ticks);
    let digest = united_digest(&ticks);

    // Zero wall-hint rewrites: uniting assigns seq, it never touches a stamp.
    let mut in_stamps: Vec<HlcStamp> = ticks.iter().map(|t| t.hlc).collect();
    let mut un_stamps: Vec<HlcStamp> = united.iter().map(|t| t.hlc).collect();
    in_stamps.sort();
    un_stamps.sort();
    let rewrites = in_stamps
        .iter()
        .zip(&un_stamps)
        .filter(|(a, b)| a != b)
        .count();

    // Arrival-order freedom: reversed arrival unites to the same digest.
    let mut reversed = ticks.clone();
    reversed.reverse();
    let digest_rev = united_digest(&reversed);

    // The merged head: an accumulator that saw every tick, in arrival order.
    let mut acc = HlcStamp::now(9, 0);
    for t in &ticks {
        acc = acc.merge(&t.hlc);
    }
    let trails_nothing = ticks.iter().all(|t| acc > t.hlc);

    let name_of = |node: u64| {
        clocks
            .iter()
            .find(|c| c.0 == node)
            .map(|c| c.1)
            .unwrap_or("?")
    };
    let mut s = String::new();
    s.push_str("### Engine demo: tick — experiment #8's measured clocks, united live\n\n");
    s.push_str(
        "The three clocks are experiment #8's measured offsets `[real]` \
(~/fleet-handoff/data/exp8-three-clock-2026-12-30/clocks_final.json, pinned in \
perspect/tests/engine.rs T4): Thor at the reference epoch, uno-q1 +343 ms (its RTT/2 \
bound), uno-q2 −41,011,840,200 ms (−474.7 d factory epoch). Each node emits 3 ticks, \
chaining its own stamp; state digests are deterministic demo payloads. No wall clock is \
ever corrected — ordering is the HLC total order. `[design]`\n\n",
    );
    s.push_str("| seq | node | wall_hint (ms) | Δ vs Thor (ms) | counter | state_digest[0..8] |\n");
    s.push_str("|---|---|---|---|---|---|\n");
    for t in &united {
        s.push_str(&format!(
            "| {} | {} | {} | {:+} | {} | {} |\n",
            t.seq,
            name_of(t.hlc.node),
            t.hlc.wall_hint,
            t.hlc.wall_hint as i128 - THOR_WALL_MS as i128,
            t.hlc.counter,
            hex(&t.state_digest[..8]),
        ));
    }
    s.push_str(&format!("\nunited_digest: {}\n", hex(&digest)));
    s.push_str(&format!(
        "same digest under reversed arrival: {}\n",
        if digest == digest_rev { "yes" } else { "NO" }
    ));
    s.push_str(&format!(
        "wall-hint rewrites: {rewrites} — skew is legal input, never corrected.\n"
    ));
    s.push_str(&format!(
        "merged accumulator head: (wall {}, counter {}, node {}); head strictly after every tick: {}\n",
        acc.wall_hint, acc.counter, acc.node,
        if trails_nothing { "yes" } else { "NO" }
    ));
    s.push_str(&exp8_line(exp8_results));
    s
}

/// The provenance line: what experiment #8 actually measured, read from its
/// results.jsonl when present.
fn exp8_line(results: Option<&Path>) -> String {
    let default_path = home_data("exp8-three-clock-2026-12-30/results.jsonl");
    let path = results.unwrap_or(&default_path);
    let Ok(text) = std::fs::read_to_string(path) else {
        return format!(
            "\n[provenance] {} not readable from here — pass exp8's results.jsonl as argv 2. \
The offsets above are its measured values, pinned in tests/engine.rs T4.\n",
            path.display()
        );
    };
    let mut lines = 0;
    let mut digests: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("\"digest\":\"") else {
            continue;
        };
        let rest = &line[at + "\"digest\":\"".len()..];
        let Some(end) = rest.find('\"') else { continue };
        lines += 1;
        let d = rest[..end].to_string();
        if !digests.contains(&d) {
            digests.push(d);
        }
    }
    format!(
        "\n[provenance] {}: {} measured result lines, {} distinct digest(s){} — exp8's own \
tape-chain format, 18/18 across three clocks and two implementations. (perspect's \
united_digest above is a different fold, over the demo ticks — the agreement it proves \
is the ordering's, not the bytes'.)\n",
        path.display(),
        lines,
        digests.len(),
        digests
            .first()
            .map(|d| format!(": {}…", &d[..8]))
            .unwrap_or_default(),
    )
}

/// `perspect-lab tick [results-jsonl]`.
pub fn demo_tick(results_arg: Option<&str>) -> String {
    tick_report(results_arg.map(Path::new))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real box-state/v1 document (abridged to the fields the scanner
    /// reads), from the grid-poc collector on Thor, 2026-12-30.
    const REAL_SAMPLE: &str = "{\"schema\":\"box-state/v1\",\"unix_ts\":1798684059.642,\"load\":[6.34,6.00,5.67],\"rails_uw\":{\"VDD_CPU_SOC_MSS\":13776000,\"VDD_GPU\":13376960,\"VIN_SYS_5V0\":9478560},\"thermals_mC\":{\"cpu-thermal(thermal_zone2)\":{\"temp\":49375,\"trip\":109000}},\"mem_total_kib\":128702716}";

    #[test]
    fn parse_box_state_reads_ts_and_watts() {
        let s = parse_box_state(REAL_SAMPLE).unwrap();
        assert!((s.unix_ts - 1798684059.642).abs() < 1e-9);
        assert_eq!(s.rails.len(), 3);
        assert_eq!(s.rails[1].0, "VDD_GPU");
        assert!((s.rails[1].1 - 13.37696).abs() < 1e-12, "µW -> W");
        // An empty rails map is legal (the unoq1 box-state carried none).
        let none = parse_box_state("{\"unix_ts\":1.5,\"rails_uw\":{}}").unwrap();
        assert!(none.rails.is_empty());
        // Not a box-state document: honest None.
        assert!(parse_box_state("{\"schema\":\"other\"}").is_none());
    }

    #[test]
    fn rail_records_maps_watts_and_deltas_honestly() {
        let samples = embedded_samples();
        let recs = rail_records(&samples, "VDD_GPU").unwrap();
        assert_eq!(recs.len(), EMBEDDED_VDD_GPU.len());
        assert_eq!(recs[0].t, 0);
        assert!((recs[0].x - 13.37696).abs() < 1e-9);
        assert_eq!(recs[0].vx, 0.0, "the first sample has no predecessor");
        assert_eq!(recs[1].t, 150, "every 5th sample of the 30 s series");
        assert!(
            (recs[2].vx - (12.98880 - 13.37696)).abs() < 1e-9,
            "Δ vs previous"
        );
        assert!(recs.iter().all(|r| r.y == 0.0 && r.vy == 0.0));
        assert!(rail_records(&samples, "NO_SUCH_RAIL").is_none());
    }

    #[test]
    fn digest_demo_renders_only_for_present_observers() {
        let samples = embedded_samples();
        let (report, stats) = digest_report(&samples, "VDD_GPU", "embedded excerpt").unwrap();
        assert_eq!(stats.present_views, 2, "dashboard and watcher render");
        assert_eq!(
            stats.absent_frames, 0,
            "the absent observer materialises NOTHING"
        );
        assert!(report.contains("NotPresent"));
        assert!(report.contains("frames materialised (digest.site_frames): 0"));
        // Every rendered row carries its verdict — no ungraded renders.
        let rows: Vec<&str> = report
            .lines()
            .filter(|l| l.contains("| present |"))
            .collect();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert!(
                row.contains("legible") || row.contains("decorative"),
                "row without a verdict: {row}"
            );
        }
    }

    #[test]
    fn tick_demo_unites_skew_without_rewriting_and_is_stable() {
        let a = tick_report(None);
        let b = tick_report(None);
        assert_eq!(a, b, "the demo is deterministic");
        assert!(a.contains("wall-hint rewrites: 0"));
        assert!(a.contains("same digest under reversed arrival: yes"));
        assert!(a.contains("head strictly after every tick: yes"));
        // The −474.7 d block sorts strictly first — tolerated, not corrected.
        assert!(a.contains("| 0 | uno-q2 |"));
        assert!(a.contains("| 3 | thor |"));
        assert!(a.contains("| 8 | uno-q1 |") || a.contains("| 6 | uno-q1 |"));
    }

    #[test]
    fn players_demo_grades_every_present_player() {
        let out = players_report();
        assert_eq!(
            out.matches("| present |").count(),
            0,
            "players table has no presence column"
        );
        for p in ["badge", "rich", "premium"] {
            assert!(out.contains(&format!("| {p} |")), "{p} plays");
        }
        // Every player's row carries a verdict.
        let rows: Vec<&str> = out
            .lines()
            .filter(|l| {
                l.starts_with("| badge") || l.starts_with("| rich") || l.starts_with("| premium")
            })
            .collect();
        assert_eq!(rows.len(), 3);
        for row in rows {
            assert!(
                row.contains("legible") || row.contains("decorative"),
                "player row without a verdict: {row}"
            );
        }
        assert!(out.contains("the geometry law is the price list"));
    }
}
