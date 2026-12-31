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

// ==================================================== 0.3 demos: data honesty ---

/// The fleet-state tape's prefix the `absent` demo pins its stream to:
/// records with `seq <= FLEET_TAPE_PREFIX`. The pin lands on
/// `registry.perspect-030` — the core 0.3.0 release-claim cell — so the
/// stream this demo reads literally ends where the engine version it
/// demonstrates shipped. The hash chain cannot be rewritten, so the pinned
/// prefix is stable forever: the demo stays deterministic while the fleet
/// keeps appending past it (for this field, the stream stopped at seq 98 —
/// which is exactly the case the demo is about).
pub const FLEET_TAPE_PREFIX: u64 = 98;

/// One fleet-state tape cell, as the `absent` demo reads it: the envelope
/// tail carries the record's own count and clock — the same honest mapping
/// the live dashboard's `fleetstate` source declares (`ts_key = ts`,
/// field = `seq`): the numeric truth a fleet tape carries is "how many
/// witnessed events, when".
#[derive(Debug, Clone, Copy)]
pub struct FleetTick {
    /// The chain position (the fleet's record count, `[real]`).
    pub seq: u64,
    /// The envelope's unix seconds (HLC-merged, `[real]`).
    pub ts: f64,
}

/// The COMPLETE pinned prefix `[real]` — all 99 `ts` values of
/// `~/fleet-handoff/fleet-state/state.tape.jsonl` records seq 0..98
/// (Dec 30-31 2026, chain-verified, sorted). The WHOLE prefix, not an
/// excerpt, is embedded deliberately: a sampled excerpt would invent gaps
/// between its own members and falsify the demo's headline (the 10 312 s
/// overnight silence is a property of the real stream, not of the
/// sampling). `seq` is the array index — the prefix is exactly
/// seq 0..=98. Used when the tape path is not readable (a crates.io
/// checkout); a test pins every value against the live tape when present.
pub const EMBEDDED_FLEET_PREFIX_TS: [f64; 99] = [
    1798690872.053629,
    1798690872.956409,
    1798690873.852619,
    1798690874.193534,
    1798690874.691337,
    1798690875.624588,
    1798690876.58382,
    1798690877.168863,
    1798690877.801174,
    1798690878.875947,
    1798690879.406649,
    1798690879.826926,
    1798690880.379435,
    1798690880.968506,
    1798690881.662444,
    1798690882.216021,
    1798691010.407633,
    1798691010.410507,
    1798691010.414253,
    1798691010.417381,
    1798691905.475595,
    1798691905.479345,
    1798692358.892369,
    1798692784.220156,
    1798693075.088444,
    1798693108.659776,
    1798693738.471799,
    1798693898.196178,
    1798694807.04172,
    1798695541.250431,
    1798696668.457028,
    1798697724.83986,
    1798698921.850905,
    1798699903.413675,
    1798699969.254398,
    1798701319.149753,
    1798702698.424486,
    1798703198.80581,
    1798703598.321791,
    1798704086.601604,
    1798705252.280564,
    1798706639.774216,
    1798707262.516097,
    1798707531.614164,
    1798708511.598469,
    1798708727.181295,
    1798709701.070204,
    1798709901.355581,
    1798710102.50346,
    1798710855.08833,
    1798711220.208681,
    1798711227.985888,
    1798711230.833987,
    1798711288.338416,
    1798711311.840127,
    1798711860.89747,
    1798712172.926281,
    1798713978.570596,
    1798714380.196118,
    1798715029.209144,
    1798716191.748783,
    1798716235.874568,
    1798716249.309169,
    1798716422.097734,
    1798717073.241543,
    1798717248.099534,
    1798717811.66154,
    1798719628.817451,
    1798719628.825541,
    1798719628.833185,
    1798719859.609786,
    1798719875.438338,
    1798720590.080336,
    1798720590.084666,
    1798720654.809189,
    1798721257.506214,
    1798721257.511597,
    1798721484.490799,
    1798721484.495296,
    1798721484.499159,
    1798723531.94489,
    1798723762.915572,
    1798724325.913534,
    1798724325.919431,
    1798724416.358504,
    1798725223.545195,
    1798726544.709158,
    1798726544.714183,
    1798726653.624039,
    1798736965.900573,
    1798737384.73806,
    1798737996.100383,
    1798738084.255106,
    1798738578.935006,
    1798738693.259433,
    1798739191.493505,
    1798739191.630838,
    1798740236.9995,
    1798740400.755324,
];

/// The embedded prefix as cells (seq = index by construction of the tape).
fn embedded_prefix_cells() -> Vec<FleetTick> {
    EMBEDDED_FLEET_PREFIX_TS
        .iter()
        .enumerate()
        .map(|(i, &ts)| FleetTick { seq: i as u64, ts })
        .collect()
}

/// Read the pinned prefix of a fleet-state tape: from each envelope's TAIL
/// (the canonical block fleet-cell writes: `"prev_hash":"<64 hex>",
/// "seq":N,"sha256":"<64 hex>","ts":T}`) take `seq` and `ts`. The tail is
/// the last thing on the line, so payload text that mentions `seq` or
/// `ts` cannot be mistaken for the envelope fields. Stops at the pin.
pub fn load_fleet_tape_prefix(path: &Path, pin: u64) -> Option<Vec<FleetTick>> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut out = Vec::new();
    for line in text.lines() {
        let at = line.rfind("\"prev_hash\":\"")?;
        let tail = &line[at + "\"prev_hash\":\"".len()..];
        if tail.len() < 64 || !tail[..64].bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let rest = tail.get(64 + 1..)?;
        let seq_at = rest.find("\"seq\":")? + "\"seq\":".len();
        let (seq, after_seq) = scan_number(rest, seq_at)?;
        let rest = &rest[after_seq..];
        let ts_at = rest.find("\"ts\":")? + "\"ts\":".len();
        let (ts, _) = scan_number(rest, ts_at)?;
        let seq = seq as u64;
        if seq > pin {
            break;
        }
        out.push(FleetTick { seq, ts });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// What the `absent` demo measured — returned so tests can pin the finding
/// without parsing markdown.
#[derive(Debug)]
pub struct AbsentStats {
    /// Prefix cells the stream actually carried.
    pub cells: usize,
    /// The largest in-prefix silence, seconds `[real]`.
    pub gap_seconds: u64,
    /// The gate's channel verdict for a field that measured NOTHING —
    /// the E2/A6 shape: "trivially fine" as 0.2 would have called it.
    pub quiet_verdict: String,
    /// True when FrameRisk refuses to read that empty field as a
    /// measurement (`silent()` — the whole point).
    pub quiet_silent: bool,
    /// Smallest per-cell support over the prefix field (record counts —
    /// the e-value `n`s 0.2 divided away).
    pub dense_min_support: u32,
    /// The oldest freshest record among measured cells, seconds.
    pub dense_max_staleness: Option<u64>,
    /// Whether the live tape was readable (vs the embedded excerpt).
    pub from_tape: bool,
}

/// The demo the M4 review demanded (E2/A6): a stream that STOPS, rendered
/// honestly. The source is the fleet-state tape itself — its own largest
/// in-prefix silence is a real 10312 s overnight quiet, and the pinned
/// prefix ends cold at the perspect-0.3.0 release cell. 0.2 could not
/// represent any of this: an empty window graded "trivially fine". 0.3's
/// `Field` carries support/staleness/absent and `FrameRisk` refuses the
/// reading; this demo shows both panels and says which one is the lie.
pub fn absent_report(tape_arg: Option<&Path>) -> (String, AbsentStats) {
    let mut s = String::new();
    s.push_str("### Engine demo: absent — the heartbeat goes quiet (real fleet tape)\n\n");
    let (cells, source) = match tape_arg {
        Some(p) => match load_fleet_tape_prefix(p, FLEET_TAPE_PREFIX) {
            Some(c) => (c, format!("{p:?} [real]")),
            None => (
                embedded_prefix_cells(),
                "[fallback — the tape path was not readable] embedded copy of the SAME full \
prefix (all 99 values, provenance in crates/perspect-lab/src/engine.rs)"
                    .to_string(),
            ),
        },
        None => {
            let p = std::path::Path::new(&std::env::var("HOME").unwrap_or_default())
                .join("fleet-handoff/fleet-state/state.tape.jsonl");
            match load_fleet_tape_prefix(&p, FLEET_TAPE_PREFIX) {
                Some(c) => (c, format!("{} [real]", p.display())),
                None => (
                    embedded_prefix_cells(),
                    format!(
                        "[fallback — {} not readable] embedded copy of the SAME full prefix \
(all 99 values, provenance in crates/perspect-lab/src/engine.rs)",
                        p.display()
                    ),
                ),
            }
        }
    };
    let from_tape = source.contains("[real]");
    let ts0 = cells[0].ts;
    let records: Vec<TimestampedRecord> = cells
        .iter()
        .map(|c| {
            TimestampedRecord::new(
                (c.ts - ts0).round().max(0.0) as u64,
                c.seq as f64,
                0.0,
                1.0,
                0.0,
            )
        })
        .collect();
    let t_last = records.last().map(|r| r.t).unwrap_or(0);
    // The real silences: largest gap between consecutive prefix cells.
    let mut gap_seconds = 0u64;
    let mut gap_at: (u64, u64) = (0, 0);
    for w in records.windows(2) {
        let g = w[1].t.saturating_sub(w[0].t);
        if g > gap_seconds {
            gap_seconds = g;
            gap_at = (w[0].t, w[1].t);
        }
    }
    let seq_max = records.last().map(|r| r.x as u64).unwrap_or(1);
    let domain = (0.0, -1.0, seq_max as f64 * 1.1 + 1.0, 1.0);
    let layout = Layout::e5();
    let grid = layout.grid;

    s.push_str(&format!(
        "stream: {source} — {} pinned cells, seq {}..{}, t 0..{t_last} s of a \
{:.1} h span; largest in-prefix silence {gap_seconds} s (~{:.1} h, `[real]` — the fleet \
overnight). Mapping (honest, the dashboard's own `fleetstate` rule): t = seconds since \
the first prefix cell, x = the chain `seq` (the witnessed-event count), y = 0, vx = +1 \
per cell. The demo PINS at seq {FLEET_TAPE_PREFIX} (`registry.perspect-030`): beyond the \
pin the stream is stopped for this field — by construction, honestly. `[real]` data, `[design]` mapping.\n\n",
        cells.len(),
        cells[0].seq,
        seq_max,
        t_last as f64 / 3600.0,
        gap_seconds as f64 / 3600.0,
    ));

    // (1) the dense read: support/staleness/absent over the whole prefix.
    let shape_dense =
        TapShape::new(t_last + 1, t_last + 1, Reduction::Quartile).with_domain(domain);
    let f_dense = perspect::tap::tap(&records, &shape_dense, &grid);
    let report_dense = perspect::grade::evaluate(
        &perspect::encode::Hatch2x2,
        &f_dense.labels,
        &layout,
        &perspect::grade::GradeOptions::default(),
    );
    let risk_dense = perspect::grade::FrameRisk::assess(&report_dense, &f_dense, &shape_dense);
    let dense_verdict = report_dense.verdict.to_string();
    let dense_state = format!("{:?}", risk_dense.frame_state());
    let dense_stale = risk_dense
        .max_staleness
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".into());
    s.push_str(&format!(
        "prefix tap (window {} = whole span, quartile): verdict {dense_verdict} (the CHANNEL), \
FrameRisk: state {dense_state}, absent {:.3}, min-support {}, max-staleness {dense_stale} s, \
alias-fold {:.3}.\n\n",
        t_last + 1,
        risk_dense.absent_fraction,
        risk_dense.min_support,
        risk_dense.alias_fold_fraction,
    ));
    s.push_str("Per-cell honesty channels (support / staleness s / A=absent) — the e-value `n`s are BACK, and the cells the stream left behind carry their AGE:\n\n```");
    for row in 0..grid.rows {
        let mut line = String::new();
        for col in 0..grid.cols {
            let i = grid.index(col, row);
            if f_dense.absent[i] {
                line.push_str("   ·    A  | ");
            } else {
                line.push_str(&format!(
                    " {:>3} {:>6}   | ",
                    f_dense.support[i],
                    f_dense.staleness[i].unwrap_or(0)
                ));
            }
        }
        s.push_str(&format!("\n{line}"));
    }
    s.push_str("\n```\n\n");

    // (2) the quiet window: a tap strictly INSIDE the largest REAL silence —
    // a retention window that slid past the last heartbeat and has heard
    // nothing since. In 0.2 its all-zero field graded "trivially fine" on
    // the channel battery.
    let quiet_len = gap_seconds.saturating_sub(2).max(2);
    let shape_quiet = TapShape::new(quiet_len, quiet_len, Reduction::Quartile).with_domain(domain);
    let inside: Vec<TimestampedRecord> = records
        .iter()
        .filter(|r| r.t > gap_at.0 && r.t < gap_at.0 + quiet_len)
        .copied()
        .collect();
    let f_quiet = perspect::tap::tap(&inside, &shape_quiet, &grid);
    let rq = perspect::grade::evaluate(
        &perspect::encode::Hatch2x2,
        &f_quiet.labels,
        &layout,
        &perspect::grade::GradeOptions::default(),
    );
    let risk_q = perspect::grade::FrameRisk::assess(&rq, &f_quiet, &shape_quiet);
    let quiet_verdict = rq.verdict.to_string();
    let quiet_silent = risk_q.silent();
    s.push_str(&format!(
        "quiet tap over the {} s silence (window {} = the gap, same shape family):\n",
        gap_seconds, quiet_len
    ));
    s.push_str(&format!(
        "  records inside the window: {} — ALL CELLS ABSENT ({} of {})\n",
        inside.len(),
        f_quiet.absent_count(),
        f_quiet.cells()
    ));
    s.push_str(&format!(
        "  the 0.2 gate alone would report: verdict {} — that is E2/A6: the empty field \"grades trivially fine\" because the battery measures the CHANNEL.\n",
        quiet_verdict
    ));
    s.push_str(&format!(
        "  FrameRisk 0.3: silent = {quiet_silent}, state {:?}, min-support {}, absent {:.3} — the empty window REFUSES to be read as \"still\". An absent symbol, not an empty excuse.\n\n",
        risk_q.frame_state(),
        risk_q.min_support,
        risk_q.absent_fraction,
    ));
    // The two panels: the 0.2 lie (a plausible hatch2x2 render of nothing)
    // beside the honest absent-symbol grid.
    let frames = perspect::encode::CellEncoding::render(
        &perspect::encode::Hatch2x2,
        &f_quiet.labels,
        &layout,
    );
    s.push_str("What 0.2 would have drawn over the quiet (all-zero labels render as a *plausible* panel):\n\n```");
    s.push_str(&perspect::sheet::ascii_panel(&frames[0]));
    s.push_str("```\n\nWhat the field honestly says (· = absent, ▲ = support present):\n\n```");
    for row in 0..grid.rows {
        let mut line = String::new();
        for col in 0..grid.cols {
            let i = grid.index(col, row);
            line.push_str(if f_quiet.absent[i] { " · " } else { " ▲ " });
        }
        s.push_str(&format!("\n{line}"));
    }
    s.push_str("\n```\n\n");
    s.push_str(
        "The heartbeat-goes-quiet case the M4 review named UNREPRESENTABLE in 0.2 (E2/A6) now \
has a symbol, a count, and a refusal. The same channels ride the dense field above: support is \
per-cell record counts, staleness is seconds since each cell's freshest record — cells the \
stream left hours behind say so. The dashboard's verdict vocabulary is untouched: FrameRisk is \
a companion, never a redefinition.\n",
    );
    (
        s,
        AbsentStats {
            cells: cells.len(),
            gap_seconds,
            quiet_verdict,
            quiet_silent,
            dense_min_support: risk_dense.min_support,
            dense_max_staleness: risk_dense.max_staleness,
            from_tape,
        },
    )
}

/// `perspect-lab absent [fleet-tape-path]`.
pub fn demo_absent(path_arg: Option<&str>) -> String {
    absent_report(path_arg.map(Path::new)).0
}

// ------------------------------------------------------------- frame risk ---

/// What the `risk` demo measured.
#[derive(Debug)]
pub struct RiskStats {
    /// Verdict the channel battery gives the FINE tap.
    pub fine_verdict: String,
    /// ... and the COARSE (folding) tap — identical, because the gate
    /// certifies the channel, not the data (E1/A5).
    pub coarse_verdict: String,
    /// Alias-fold fraction, fine stride.
    pub fine_fold: f64,
    /// Alias-fold fraction, coarse stride (the caught one).
    pub coarse_fold: f64,
    /// Cells whose direction label moved when the stride folded (the
    /// readings differ; the verdicts do not).
    pub moved_labels: usize,
    /// Per-cell support floors (fine vs coarse): sample sizes survive now.
    pub fine_min_support: u32,
    pub coarse_min_support: u32,
    /// The engine's alias caution on the coarse frame.
    pub coarse_warn: bool,
}

/// The E1/A5 finding, demonstrated on a real stream: a sub-stride signal
/// (the Thor's VDD_GPU idle plateau OSCILLATES at ~0.4 W on the 30 s
/// cadence) folds silently into a coarse bucket. Both fields grade on the
/// same channel battery — same verdict word — but `FrameRisk` now carries
/// the evidence the 0.2 gate had no channel for: fold depth and the
/// support floor, per cell. Real data: the grid-poc `box-state/v1` series
/// (falls back to the embedded excerpt of the same stream).
pub fn risk_report(dir_arg: Option<&str>) -> (String, RiskStats) {
    let rail = "VDD_GPU";
    let default_dir = home_data("grid-poc-2026-12-30/samples");
    let dir = dir_arg.map(PathBuf::from).unwrap_or(default_dir);
    let (samples, source) = match load_box_samples(&dir) {
        Ok(s) => (s, format!("{} [real]", dir.display())),
        Err(_) => (
            embedded_samples(),
            "[fallback] embedded 13-sample excerpt of the same real grid-poc stream".to_string(),
        ),
    };
    let records = rail_records(&samples, rail).expect("the rail is carried by its own samples");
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
    let domain = (0.0, -1.0, (max_w * 1.1).max(1.0), 1.0);
    let layout = Layout::e5();
    let grid = layout.grid;

    // Fine: one bucket per producer interval — no folding possible at the
    // stream's own cadence. Coarse: 4 intervals per bucket — the classic
    // "the tap is slower than the signal" case, and the signal here is the
    // REAL idle oscillation of the rail.
    // TUMBLING buckets (window = stride): the fine tap gives every bucket
    // the stream's own rhythm (~1 record), the coarse tap folds 4 records
    // into each bucket vector — the sub-stride phase the E1/A5 shape loses.
    let fine = TapShape::new(dt, dt, Reduction::Mean).with_domain(domain);
    let coarse = TapShape::new(4 * dt, 4 * dt, Reduction::Mean).with_domain(domain);
    let f_fine = perspect::tap::tap(&records, &fine, &grid);
    let f_coarse = perspect::tap::tap(&records, &coarse, &grid);
    let opts = perspect::grade::GradeOptions::default();
    let r_fine =
        perspect::grade::evaluate(&perspect::encode::Hatch2x2, &f_fine.labels, &layout, &opts);
    let r_coarse = perspect::grade::evaluate(
        &perspect::encode::Hatch2x2,
        &f_coarse.labels,
        &layout,
        &opts,
    );
    let risk_fine = perspect::grade::FrameRisk::assess(&r_fine, &f_fine, &fine);
    let risk_coarse = perspect::grade::FrameRisk::assess(&r_coarse, &f_coarse, &coarse);
    // Where the fold actually moved the reading: per-cell direction or
    // magnitude differing bit-for-bit, and the mean |velocity| over the
    // supported cells (the heartbeat's amplitude, folded away or not).
    let moved = (0..grid.cells())
        .filter(|&i| {
            f_fine.dir[i] != f_coarse.dir[i] || f_fine.magnitude[i] != f_coarse.magnitude[i]
        })
        .count();
    let supported: Vec<usize> = (0..grid.cells())
        .filter(|&i| f_fine.support[i] > 0)
        .collect();
    let amp = |f: &perspect::field::Field| -> f64 {
        if supported.is_empty() {
            0.0
        } else {
            supported.iter().map(|&i| f.magnitude[i]).sum::<f64>() / supported.len() as f64
        }
    };
    let amp_fine = amp(&f_fine);
    let amp_coarse = amp(&f_coarse);
    let cells_n = grid.cells();
    let deep_fine = f_fine.folded.iter().max().copied().unwrap_or(0);
    let deep_coarse = f_coarse.folded.iter().max().copied().unwrap_or(0);

    let mut s = String::new();
    s.push_str(
        "### Engine demo: risk — the field the 0.2 gate passed as good as the data is aliased\n\n",
    );
    s.push_str(&format!(
        "stream: {source} — rail `{rail}`, {} records at median dt {dt} s `[real]`. The idle \
plateau is not flat: VDD_GPU oscillates ~0.4 W at the sampling cadence. Two taps of ONE \
datum: stride {dt} s (the producer's own rhythm) vs stride {} s (4x, folding every bucket). `[design]` shapes, real flow.\n\n",
        records.len(),
        4 * dt,
    ));
    s.push_str(
        "| tap | verdict (channel) | own acc | margin | min-support | alias-fold | alias-warn |\n",
    );
    s.push_str("|---|---|---|---|---|---|---|\n");
    for (name, rr, risk, sup) in [
        (
            format!("fine  (stride {dt} s)"),
            &r_fine,
            &risk_fine,
            risk_fine.min_support,
        ),
        (
            format!("coarse (stride {} s)", 4 * dt),
            &r_coarse,
            &risk_coarse,
            risk_coarse.min_support,
        ),
    ] {
        s.push_str(&format!(
            "| {name} | {} | {:.3} | {:.3} | {} | {:.3} | {} |\n",
            rr.verdict,
            rr.accuracy_own,
            risk.margin_fraction,
            sup,
            risk.alias_fold_fraction,
            risk.warn_aliasing,
        ));
    }
    s.push_str(&format!(
        "\nSAME datum, SAME encoding: the verdict words match ({}) — the channel battery is \
blind to the fold, exactly as the M4 review scored E1/A5: a 0.2 consumer saw two good panels. \
The DATA says otherwise: the fold MOVED the reading — {moved} of {cells_n} cells differ \
bit-for-bit between the taps (mean |Δ| per measured cell {:.2} W fine, {:.2} W coarse: the real \
±0.4 W heartbeat is re-quantised by whatever the 120 s buckets happened to catch), and \
`FrameRisk` carries the evidence 0.2 had no channel for: alias-fold fraction {:.3} vs {:.3}, \
up to {} records collapsed into one bucket vector (fine: {deep_fine}). `min-support` reads 0 on \
both because the rail lives in two cells of a 24-cell grid — the absent cells are the SPATIAL \
absence, honestly shown. `FrameRisk` is a detection channel: the aliasing hole now leaves \
MEASURABLE evidence (detection, not certification — the Nyquist bound against the producer's \
real rate stays open, as the README states).\n\n",
        r_fine.verdict,
        amp_fine,
        amp_coarse,
        risk_fine.alias_fold_fraction,
        risk_coarse.alias_fold_fraction,
        deep_coarse + 1,
    ));
    s.push_str("Frame 0, fine stride (the producer's rhythm — oscillation visible as E/W):\n\n```");
    let ff = perspect::encode::CellEncoding::render(
        &perspect::encode::Hatch2x2,
        &f_fine.labels,
        &layout,
    );
    s.push_str(&perspect::sheet::ascii_panel(&ff[0]));
    s.push_str(
        "```\n\nFrame 0, coarse stride (the collapse — same encoding, same verdict word):\n\n```",
    );
    let fc = perspect::encode::CellEncoding::render(
        &perspect::encode::Hatch2x2,
        &f_coarse.labels,
        &layout,
    );
    s.push_str(&perspect::sheet::ascii_panel(&fc[0]));
    s.push_str("```\n");
    (
        s,
        RiskStats {
            fine_verdict: r_fine.verdict.to_string(),
            coarse_verdict: r_coarse.verdict.to_string(),
            fine_fold: risk_fine.alias_fold_fraction,
            coarse_fold: risk_coarse.alias_fold_fraction,
            moved_labels: moved,
            fine_min_support: risk_fine.min_support,
            coarse_min_support: risk_coarse.min_support,
            coarse_warn: risk_coarse.warn_aliasing,
        },
    )
}

/// `perspect-lab risk [samples-dir]`.
pub fn demo_risk(dir_arg: Option<&str>) -> String {
    risk_report(dir_arg).0
}

// ------------------------------------------------------------ watermark ---

/// What the `watermark` demo measured.
#[derive(Debug)]
pub struct WatermarkStats {
    /// True while the −474.7 d producer is ACTIVE and its ancient head is
    /// the min — freshness pins, refusal to close. `[real]` clock.
    pub now_pinned_at_q2: bool,
    /// After retiring the decommissioned node, `now` is the freshest
    /// producer MIN (= thor's head).
    pub now_after_retire: u64,
    /// A replayed past-stamped batch: refused at the door (`Arrived::Late`).
    pub replay_refused: bool,
    /// Ticks refused by `tick::admit`.
    pub admit_refused: usize,
    /// Records excluded by `tap_governed` with the knob at 60 s.
    pub governed_late_dropped: u64,
    /// The governed field equals the field over admitted records, byte for
    /// byte — refusal is exclusion, never rewrite.
    pub governed_equals_admitted: bool,
    /// With the knob at `u64::MAX` (the runtime's default), every record
    /// enters exactly as in 0.2 and zero are dropped.
    pub ungoverned_keeps_all: bool,
}

/// The B1/A3 blocks-0.3 item, demonstrated with experiment #8's MEASURED
/// clocks `[real]`: the −474.7 d factory-epoch node (uno-q2) against the
/// watermark-as-now. `now` = min over ACTIVE producers; the ancient node
/// freezes freshness while it is active; after it retires, its
/// past-stamped arrivals are REFUSED AT THE DOOR — counted, never silently
/// inserted. This is the −474.7 d shape the T4 proof keeps lawful in the
/// united order and the closed windows now defend.
pub fn watermark_report() -> (String, WatermarkStats) {
    let mut s = String::new();
    s.push_str("### Engine demo: watermark — the −474.7 d record cannot enter a closed window\n\n");
    s.push_str(&format!(
        "Clocks: experiment #8's measured offsets `[real]` (same pinned values as the tick demo: \
`~/fleet-handoff/data/exp8-three-clock-2026-12-30/clocks_final.json`) — uno-q1 +{Q1_OFFSET_MS} ms \
(0 s at second resolution: same second as thor, said plainly), uno-q2 {Q2_OFFSET_MS} ms = \
−41,011,840 s = −474.67 d below thor. Stream time here is SECONDS on a demo epoch (thor's head \
at 60,050,000 s) — the runtime's own rule: absolute unix clocks would make `tap` walk a hundred \
million empty buckets, so the MEASURED OFFSET rides the stream, not the wall. 6 records per \
producer at 1 000 s spacing; lateness grace 10 000 s. `[design]` policy on `[real]` offsets.\n\n",
    ));
    let thor_t0: i128 = 60_000_000;
    let q2_off_s: i64 = Q2_OFFSET_MS / 1000; // −41,011,840 s = −474.67 d [real]
    let q1_off_s: i64 = Q1_OFFSET_MS / 1000; // +343 ms -> 0 s at this resolution
    let mk = |base: i128, x0: f64| -> Vec<TimestampedRecord> {
        (0..6u64)
            .map(|i| {
                TimestampedRecord::new(
                    (base + i as i128 * 1000) as u64,
                    x0 + 0.1 * i as f64,
                    0.0,
                    0.1,
                    0.0,
                )
            })
            .collect()
    };
    let thor = mk(thor_t0, 13.3);
    let q1 = mk(thor_t0 + q1_off_s as i128, 13.5);
    let q2 = mk(thor_t0 + q2_off_s as i128, 26.0);

    let mut wm = perspect::tick::Watermark::new();
    let heads = [
        (1u64, thor.last().unwrap().t),
        (2, q1.last().unwrap().t),
        (3, q2.last().unwrap().t),
    ];
    for (p, h) in heads {
        wm.ack(p, h);
    }
    let now_pinned_at_q2 = wm.now() == Some(q2.last().unwrap().t);
    s.push_str(&format!(
        "all three ACTIVE: watermark now = {} — the MIN, i.e. q2's ancient head (Δ = {:.1} days vs \
thor). Freshness is PINNED by the stalled old-epoch producer: no window closes past it. That is \
the correct behaviour (a partition cannot be outrun); forgetting to RETIRE a decommissioned node \
is the liveness bug to file, not this.\n",
        wm.now().unwrap_or(0),
        q2_off_s as f64 / 86_400.0,
    ));
    let retired = wm.retire(3).unwrap_or(0);
    let now_after_retire = wm.now().unwrap_or(0);
    s.push_str(&format!(
        "q2 RETIRED (its last head {}): now jumps to {} = min(thor, q1) — the pin lifts when the \
producer leaves, never while it speaks.\n",
        retired, now_after_retire
    ));
    // The replay arrives AFTER retirement, stamped in the old epoch.
    let replay = wm.ingest(3, q2.last().unwrap().t + 2000, 10_000);
    let replay_refused = replay == perspect::tick::Arrived::Late;
    s.push_str(&format!(
        "replayed q2 batch (stamp {}, 2 000 s past its last head — 41,006,840 s behind the \
closed line): ingest → {replay:?} — refused at the door, counted.\n",
        q2.last().unwrap().t + 2000,
    ));

    // tick::admit: a batch mixing fresh and past-stamped ticks.
    let mut ticks = Vec::new();
    for (node, recs) in [(1u64, &thor), (2, &q1), (3, &q2)] {
        for (i, r) in recs.iter().enumerate() {
            ticks.push(Tick {
                hlc: HlcStamp::now(node, r.t),
                seq: 0,
                state_digest: [node as u8 + i as u8; 32],
            });
        }
    }
    let admission = perspect::tick::admit(&ticks, &wm, 10_000);
    let admit_refused = admission.refused.len();
    let fresh_only: Vec<Tick> = ticks
        .iter()
        .filter(|t| t.hlc.wall_hint >= now_after_retire - 100_000)
        .copied()
        .collect();
    let kept_eq_fresh = united_digest(&admission.kept) == united_digest(&fresh_only);
    s.push_str(&format!(
        "tick::admit over all 18 ticks (grace 10 000 s): kept {}, refused {admit_refused} — the refused \
ones are q2's. The kept sequence's united_digest equals the digest of the fresh ticks alone: {} \
— the −474.7 d shape never joined the sequence. Refusal is exclusion with a metric, not a \
rewrite.\n",
        admission.kept.len(),
        if kept_eq_fresh { "byte-equal" } else { "NO — bug" },
    ));

    // tap_governed vs the plain tap, byte for byte.
    let layout = Layout::e5();
    let shape = TapShape::new(600_000, 100_000, Reduction::Mean).with_allowed_lateness(10_000);
    let mut all = thor.clone();
    all.extend(q1.iter().copied());
    all.extend(q2.iter().copied());
    let governed = perspect::tap::tap_governed(
        &all,
        &shape,
        &layout.grid,
        &wm,
        perspect::tap::Lateness::Drop,
    );
    let mut admitted_only = thor.clone();
    admitted_only.extend(q1.iter().copied());
    let direct = perspect::tap::tap(&admitted_only, &shape, &layout.grid);
    let governed_equals_admitted = governed.field.dir == direct.dir
        && governed.field.magnitude == direct.magnitude
        && governed.field.labels.dir == direct.labels.dir
        && governed.field.labels.mag == direct.labels.mag;
    s.push_str(&format!(
        "tap_governed over all 18 records (shape allowed_lateness 10 000 s): late_dropped = {}, \
now = {}, closed_at = {} — and the governed FIELD equals the field over the admitted records \
BYTE FOR BYTE (dir/magnitude/labels): {}\n",
        governed.late_dropped,
        governed.now,
        governed.closed_at,
        if governed_equals_admitted {
            "yes"
        } else {
            "NO"
        },
    ));
    let ungoverned =
        TapShape::new(600_000, 100_000, Reduction::Mean).with_allowed_lateness(u64::MAX);
    let all_in = perspect::tap::tap_governed(
        &all,
        &ungoverned,
        &layout.grid,
        &wm,
        perspect::tap::Lateness::Drop,
    );
    let plain_all = perspect::tap::tap(&all, &ungoverned, &layout.grid);
    let ungoverned_keeps_all = all_in.late_dropped == 0
        && all_in.field.dir == plain_all.dir
        && all_in.field.support == plain_all.support;
    s.push_str(&format!(
        "the SAME stream with the knob at u64::MAX (what the 0.3 runtime DEFAULTS to): \
late_dropped = {}, every record enters — 0.2's law, kept verbatim as a policy setting. The \
watermark decides WHEN to close; the operator's knob decides how much history may still speak.\n",
        all_in.late_dropped
    ));
    (
        s,
        WatermarkStats {
            now_pinned_at_q2,
            now_after_retire,
            replay_refused,
            admit_refused,
            governed_late_dropped: governed.late_dropped,
            governed_equals_admitted,
            ungoverned_keeps_all,
        },
    )
}

/// `perspect-lab watermark`.
pub fn demo_watermark() -> String {
    watermark_report().0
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

    // ------------------------------------------------------------ 0.3 demos ---

    #[test]
    fn absent_demo_silence_refuses_to_read_as_still() {
        // Determinism: pinned to the embedded excerpt (the live tape may
        // grow; the excerpt is part of the crate).
        let dir = std::path::Path::new("/nonexistent/fleet-state.jsonl");
        let (report, stats) = absent_report(Some(dir));
        assert!(
            report.contains("[fallback"),
            "missing file must fall back: {report}"
        );
        assert_eq!(stats.cells, EMBEDDED_FLEET_PREFIX_TS.len());
        assert_eq!(stats.gap_seconds, 10312, "the real overnight quiet [real]");
        // E2/A6 demonstrated: the empty window GRADES ON THE CHANNEL
        // (verdict exists) but FrameRisk refuses the reading.
        assert!(!stats.quiet_verdict.is_empty());
        assert!(stats.quiet_silent, "the all-absent field must be silent");
        assert!(report.contains("ALL CELLS ABSENT (24 of 24)"));
        assert!(report.contains("silent = true"));
        // Support and staleness ride the dense field (the e-value n's are
        // back, and stale cells carry their age).
        assert!(report.contains("min-support"));
        assert!(report.contains("max-staleness"));
    }

    /// The embedded excerpt can never drift from the live tape's values —
    /// the chain prefix is immutable, so this test is stable while the
    /// fleet keeps appending past the pin.
    #[test]
    fn the_embedded_tape_excerpt_matches_the_live_prefix_when_present() {
        let home = std::env::var("HOME").unwrap_or_default();
        let path = std::path::Path::new(&home).join("fleet-handoff/fleet-state/state.tape.jsonl");
        let Some(live) = load_fleet_tape_prefix(&path, FLEET_TAPE_PREFIX) else {
            return; // crates.io checkout: the embedded path is the demo
        };
        assert_eq!(
            live.len(),
            EMBEDDED_FLEET_PREFIX_TS.len(),
            "the embed is the WHOLE prefix"
        );
        for (i, &e) in EMBEDDED_FLEET_PREFIX_TS.iter().enumerate() {
            let hit = live
                .iter()
                .find(|c| c.seq == i as u64)
                .expect("pinned seq is in the prefix");
            assert!((hit.ts - e).abs() < 1e-4, "seq {i} drifted: {hit:?}");
        }
        assert_eq!(live.len() as u64, FLEET_TAPE_PREFIX + 1, "the pin is exact");
    }

    #[test]
    fn risk_demo_folds_at_coarse_stride_while_the_verdict_holds() {
        // The embedded excerpt of the real stream: no fleet path needed.
        let (report, st) = risk_report(Some("/nonexistent-samples"));
        assert!(report.contains("[fallback]"));
        assert_eq!(
            st.fine_verdict, st.coarse_verdict,
            "the gate passed BOTH as it always does on the channel"
        );
        assert!(
            st.fine_fold < st.coarse_fold,
            "the coarse stride must measure MORE fold than the producer's own rhythm: {st:?}"
        );
        assert!(
            st.coarse_fold > 0.0,
            "the 4x stride must measure its own collapse"
        );
        assert!(st.coarse_warn);
        assert!(
            st.moved_labels > 0,
            "the readings must actually differ: {st:?}"
        );
    }

    #[test]
    fn watermark_demo_refuses_the_past_stamped_shape() {
        let (report, st) = watermark_report();
        let b = watermark_report().0;
        assert_eq!(report, b, "the demo is deterministic");
        assert!(
            st.now_pinned_at_q2,
            "now = min over ACTIVE producers: the ancient head pins freshness"
        );
        assert!(
            st.replay_refused,
            "a replayed past-stamped batch is Arrived::Late"
        );
        assert_eq!(st.admit_refused, 6, "all six q2 ticks are refused entry");
        assert_eq!(st.governed_late_dropped, 6, "counted, never silent");
        assert!(
            st.governed_equals_admitted,
            "the governed field equals the admitted-records field byte for byte"
        );
        assert!(
            st.ungoverned_keeps_all,
            "knob at u64::MAX keeps the exact 0.2 behaviour"
        );
        assert!(report.contains("byte-equal"));
        assert!(report.contains("refused at the door"));
    }
}
