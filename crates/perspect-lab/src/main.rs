//! `perspect-lab` — the experiment runner.
//!
//! Subcommands emit markdown sections that `tools/gen_results.py` stitches
//! into `RESULTS-E6.md`. Every subcommand is deterministic: pin the seeds,
//! rerun, get the same bytes.
//!
//! ```text
//! perspect-lab e5          E6.0: the E5 reproduction (the acceptance run)
//! perspect-lab noise-sweep E6.1: legibility vs per-pixel noise
//! perspect-lab fields      E6.2: the battery on a family of real probes
//! perspect-lab geometry    E6.3: the geometry law, measured
//! perspect-lab sheet       the contact sheet (out/contact-sheet.ppm)
//! ```
//!
//! The 0.2 engine demos (`perspect::tick` / `tap` / `digest`) on real fleet
//! streams — each prints its gate verdict, no ungraded renders anywhere:
//!
//! ```text
//! perspect-lab digest [samples-dir [rail]]  one real box-state stream, three
//!                                           perspectives, one absent observer
//! perspect-lab players                      one spasim tick, three panel
//!                                           geometries, per-player verdicts
//! perspect-lab tick [results.jsonl]         experiment #8's measured clocks,
//!                                           united live
//! perspect-lab pipeline-digest              a stable digest of the whole
//!                                           pipeline (was `digest` in 0.1)
//! ```
//!
//! The 0.3 demos ride the new channels, same law (real data, every render
//! graded, the honesty stated beside the number):
//!
//! ```text
//! perspect-lab absent [fleet-tape]          the heartbeat goes quiet: the
//!                                           fleet-state tape's own 10312 s
//!                                           silence, rendered with the
//!                                           explicit absent symbol (E2/A6)
//! perspect-lab risk [samples-dir]           FrameRisk catches the aliased,
//!                                           folded field the channel gate
//!                                           passed as good as the data
//!                                           (E1/A5, real VDD_GPU idle)
//! perspect-lab watermark                    the −474.7 d record refused at
//!                                           the closed line: watermark-as-
//!                                           now + tap_governed on exp #8's
//!                                           measured clocks (B1/A3)
//! ```

use std::path::Path;

use perspect::encode::{e5_encodings, CellEncoding, Glyph3x5, Hatch2x2, Hatch3x3};
use perspect::field as pfield;
use perspect::glyph::{dir_label, min_distance, GLYPH_3X5, HATCH, HATCH3};
use perspect::grade::{evaluate, GradeOptions, Report};
use perspect::panel::{Frame, Layout};
use perspect::rng::Rng;
use perspect::sheet::{ascii_arrows, ascii_panel, contact_sheet};

use perspect_lab::probe;
use perspect_lab::{e5_field, field_of, pipeline_digest};

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    let arg2 = std::env::args().nth(2);
    let arg3 = std::env::args().nth(3);
    let out = match arg.as_str() {
        "e5" => Some(cmd_e5()),
        "noise-sweep" => Some(cmd_noise_sweep()),
        "fields" => Some(cmd_fields()),
        "geometry" => Some(cmd_geometry()),
        "sheet" => cmd_sheet(),
        "digest" => Some(perspect_lab::engine::demo_digest(
            arg2.as_deref(),
            arg3.as_deref(),
        )),
        "players" => Some(perspect_lab::engine::demo_players()),
        "tick" => Some(perspect_lab::engine::demo_tick(arg2.as_deref())),
        "absent" => Some(perspect_lab::engine::demo_absent(arg2.as_deref())),
        "risk" => Some(perspect_lab::engine::demo_risk(arg2.as_deref())),
        "watermark" => Some(perspect_lab::engine::demo_watermark()),
        "pipeline-digest" => Some(format!("pipeline digest: {:016x}\n", pipeline_digest())),
        _ => None,
    };
    match out {
        Some(text) => print!("{text}"),
        None => {
            eprintln!(
                "usage: perspect-lab <e5|noise-sweep|fields|geometry|sheet|digest|players|tick|absent|risk|watermark|pipeline-digest>"
            );
            std::process::exit(2);
        }
    }
}

// ---------------------------------------------------------------- E6.0 ---

/// E6.0 — the E5 reproduction: the acceptance run.
///
/// Same probe, same sampler, same encodings, same reader protocol. What E5
/// published, this must reproduce.
fn cmd_e5() -> String {
    let samples = probe::pinned_probe();
    let layout = Layout::e5();
    let f = field_of(&samples, &layout);
    let reports: Vec<Report> = e5_encodings()
        .iter()
        .map(|enc| evaluate(enc.as_ref(), &f.labels, &layout, &GradeOptions::default()))
        .collect();

    let mut s = String::new();
    s.push_str("### E6.0 — the E5 reproduction (acceptance)\n\n");
    s.push_str(&format!(
        "The pinned probe: {} ship states from a real `spasim` run (seed {}), \
sampled with the default bandwidth rule ({:.0}). `[real]`\n\n",
        samples.len(),
        probe::SEED,
        pfield::default_bandwidth(&samples, &layout.grid),
    ));
    s.push_str(&field_table(&f, &layout));
    s.push('\n');
    s.push_str(&battery_table(&reports));
    s.push('\n');
    s.push_str(&confusion_table(&reports[1]));
    s.push('\n');
    s.push_str(&panels_section(&f, &layout));
    s
}

// ---------------------------------------------------------------- E6.1 ---

/// E6.1 — legibility vs per-pixel noise.
///
/// E5's caveat 3: "a different noise level moves the accuracies." Here is
/// how much: the same battery rerun at each level, verdicts included —
/// and the two bigger geometries, so the cliff each alphabet falls off
/// can be compared against its distance.
fn cmd_noise_sweep() -> String {
    let samples = probe::pinned_probe();
    let cases: Vec<(Layout, Box<dyn CellEncoding>)> = vec![
        (Layout::e5(), Box::new(perspect::encode::Threshold)),
        (Layout::e5(), Box::new(Hatch2x2)),
        (Layout::e5(), Box::new(perspect::encode::Pulse12)),
        (Layout::hatch3x3(), Box::new(Hatch3x3)),
        (Layout::glyph3x5(), Box::new(Glyph3x5)),
    ];
    let fields: Vec<perspect::field::Field> = cases
        .iter()
        .map(|(layout, _)| field_of(&samples, layout))
        .collect();
    let levels = [0.0, 0.02, 0.05, 0.08, 0.10, 0.15, 0.20];

    let mut s = String::new();
    s.push_str("### E6.1 — legibility vs per-pixel noise\n\n");
    s.push_str(
        "The same battery at every noise level: the accuracy columns are \
random-field reader trials at that noise, the contrast is the real field read \
through the same reader. The distance-4 and distance-5 alphabets run at \
their own geometries (12x18, 12x30) — their cells hold more pixels, so the \
per-pixel flip is a softer hit per glyph. `[design]`\n\n",
    );
    s.push_str("| noise | encoding | own acc | contrast | mag acc | verdict |\n");
    s.push_str("|---|---|---|---|---|---|\n");
    for &noise in &levels {
        for ((layout, enc), f) in cases.iter().zip(&fields) {
            let opts = GradeOptions {
                noise,
                ..GradeOptions::default()
            };
            let r = evaluate(enc.as_ref(), &f.labels, layout, &opts);
            s.push_str(&format!(
                "| {:.2} | {} | {:.3} | {:.3} | {} | {} |\n",
                noise,
                r.encoding,
                r.accuracy_own,
                r.directional_contrast,
                r.mag_accuracy
                    .map(|m| format!("{m:.3}"))
                    .unwrap_or_else(|| "—".into()),
                r.verdict
            ));
        }
    }
    s.push('\n');
    s
}

// ---------------------------------------------------------------- E6.2 ---

/// E6.2 — the battery on a family of real probes.
///
/// E5's caveat 4: "the field is one snapshot of one probe... not a worst
/// case." Four probes answer it: the ring, a counter-rotating pair, an
/// incoherent scatter, two approaching fleets.
fn cmd_fields() -> String {
    let mut s = String::new();
    s.push_str("### E6.2 — the field family\n\n");
    s.push_str(
        "Four real probes, one battery. Each probe's field is sampled \
with the default bandwidth rule and graded with the E5 encodings. `[real]` \
fields, `[design]` battery.\n\n",
    );
    for (name, run) in probe::family() {
        let samples = run(probe::SEED);
        let layout = Layout::e5();
        let f = field_of(&samples, &layout);
        let reports: Vec<Report> = e5_encodings()
            .iter()
            .map(|enc| evaluate(enc.as_ref(), &f.labels, &layout, &GradeOptions::default()))
            .collect();
        s.push_str(&format!(
            "**{}** ({} samples `[real]`):\n\n",
            name,
            samples.len()
        ));
        s.push_str("```\n");
        s.push_str(&ascii_arrows(&layout.grid, &f.labels.dir, None));
        s.push_str("```\n\n");
        s.push_str(&battery_table(&reports));
        s.push('\n');
    }
    s
}

// ---------------------------------------------------------------- E6.3 ---

/// E6.3 — the geometry law, measured.
///
/// E5's caveat 2: "the 2 x 2 sub-cell is the binding constraint... a 3 x 5
/// fallback alphabet could reach distance 5, but an 8 x 13 panel cannot
/// host three-wide cells." Same field, three geometries, one battery: the
/// accuracy you can buy with pixels.
fn cmd_geometry() -> String {
    let samples = probe::pinned_probe();
    type GeoCase = (&'static str, Layout, Box<dyn CellEncoding>, Vec<u32>);
    let cases: Vec<GeoCase> = vec![
        (
            "hatched-2x2",
            Layout::e5(),
            Box::new(Hatch2x2),
            HATCH.iter().map(|&c| c as u32).collect(),
        ),
        (
            "hatch3x3",
            Layout::hatch3x3(),
            Box::new(Hatch3x3),
            HATCH3.iter().map(|&c| c as u32).collect(),
        ),
        (
            "glyph3x5",
            Layout::glyph3x5(),
            Box::new(Glyph3x5),
            GLYPH_3X5.iter().map(|&c| c as u32).collect(),
        ),
    ];

    let mut s = String::new();
    s.push_str("### E6.3 — the geometry law, measured\n\n");
    s.push_str(
        "One field (the E5 ring), three geometries. The alphabet distance \
is the minimum pairwise Hamming distance of the direction code — the noise \
tolerance geometry can buy. `delivered bits/frame` is `bits/frame` weighted by \
the reader's accuracy against the expressible classes: what actually crosses \
the channel. `[design]`\n\n",
    );

    // Each geometry samples the field at its own bandwidth: the bandwidth
    // rule follows the cell columns, which are the same 4 everywhere.
    s.push_str(
        "| encoding | panel | px/frame | alphabet d-min | own acc | acc (8 cls) | contrast | clean | delivered bits/frame | verdict |\n",
    );
    s.push_str("|---|---|---|---|---|---|---|---|---|---|\n");
    for (name, layout, enc, alphabet) in &cases {
        let f = field_of(&samples, layout);
        let r = evaluate(enc.as_ref(), &f.labels, layout, &GradeOptions::default());
        let delivered = r.info_bits_per_frame * r.accuracy_own;
        s.push_str(&format!(
            "| {} | {}×{} | {} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.1} | {} |\n",
            name,
            layout.panel.width,
            layout.panel.height,
            layout.panel.pixels(),
            min_distance(alphabet),
            r.accuracy_own,
            r.accuracy,
            r.directional_contrast,
            r.directional_contrast_clean,
            delivered,
            r.verdict
        ));
    }
    s.push_str("\nClean renders of the same field at each geometry:\n\n");
    for (name, layout, enc, _) in &cases {
        let f = field_of(&samples, layout);
        let frames = enc.render(&f.labels, layout);
        s.push_str(&format!(
            "**{}** ({}×{}, cell {}×{}):\n\n```\n",
            name, layout.panel.width, layout.panel.height, layout.grid.cell_w, layout.grid.cell_h
        ));
        s.push_str(&ascii_panel(&frames[0]));
        s.push_str("```\n\n");
    }
    s
}

// -------------------------------------------------------------- sheet ---

/// The contact sheet: the artefact a human needs for the judgement the
/// metrics cannot make.
fn cmd_sheet() -> Option<String> {
    let f = e5_field();
    let layout = Layout::e5();
    let labels = &f.labels;
    let hatch = Hatch2x2.render(labels, &layout);
    let threshold = perspect::encode::Threshold.render(labels, &layout);
    let pulse = perspect::encode::Pulse12.render(labels, &layout);
    let mut rng = Rng::new(perspect::grade::NOISE_SEED);
    let noisy = perspect::noise::apply_noise(&hatch, perspect::grade::NOISE, &mut rng);
    // The direction classes the pulse encoding can actually express.
    let mut quantised = labels.clone();
    for d in quantised.dir.iter_mut() {
        *d = (*d / 2) * 2;
    }
    let pulse_alphabet = Hatch2x2.render(&quantised, &layout);

    let mut frames: Vec<&Frame> = vec![&hatch[0], &threshold[0], &noisy[0], &pulse_alphabet[0]];
    for frame in &pulse {
        frames.push(frame);
    }
    let sheet = contact_sheet(&frames);
    let _ = std::fs::create_dir_all("out");
    let path = Path::new("out/contact-sheet.ppm");
    if sheet.write_ppm(path).is_err() {
        return None;
    }
    Some(format!(
        "contact sheet: {}×{} PPM at {}\n",
        sheet.width,
        sheet.height,
        path.display()
    ))
}

// ------------------------------------------------------------ formatting ---

/// The field's per-cell table: direction / magnitude class.
fn field_table(f: &perspect::field::Field, layout: &Layout) -> String {
    let grid = &layout.grid;
    let mut s = String::new();
    s.push_str("Per-cell labels, `direction / magnitude` (row 0 is the panel's top):\n\n");
    s.push_str(&format!(
        "| |{}\n",
        (0..grid.cols)
            .map(|c| format!(" col {c} |"))
            .collect::<String>()
    ));
    s.push_str(&format!(
        "|{}|\n",
        (0..grid.cols).map(|_| "---|").collect::<String>() + "---"
    ));
    for row in 0..grid.rows {
        let mut line = format!("| row {row} |");
        for col in 0..grid.cols {
            let idx = grid.index(col, row);
            line.push_str(&format!(
                " {} / {} |",
                dir_label(f.labels.dir[idx] as usize),
                f.labels.mag[idx]
            ));
        }
        s.push_str(&line);
        s.push('\n');
    }
    let dc = f.labels.dir_counts();
    let mc = f.labels.mag_counts();
    s.push_str(&format!(
        "\nDirection class counts: {}; magnitude quartiles: {}.\n",
        (0..8)
            .map(|i| format!("{} {}", dir_label(i), dc[i]))
            .collect::<Vec<_>>()
            .join(", "),
        (0..4)
            .map(|i| format!("q{i} {}", mc[i]))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    s
}

/// The battery table: one row per report.
fn battery_table(reports: &[Report]) -> String {
    let mut s = String::new();
    s.push_str("| encoding | frames | coverage | bits/frame | accuracy | own acc | mag acc | contrast | clean contrast | trials | verdict |\n");
    s.push_str("|---|---|---|---|---|---|---|---|---|---|---|\n");
    for r in reports {
        s.push_str(&format!(
            "| {} | {} | {:.3} | {:.1} | {:.3} | {:.3} | {} | {:.3} | {:.3} | {} | {} |\n",
            r.encoding,
            r.frames,
            r.stroke_coverage,
            r.info_bits_per_frame,
            r.accuracy,
            r.accuracy_own,
            r.mag_accuracy
                .map(|m| format!("{m:.3}"))
                .unwrap_or_else(|| "—".into()),
            r.directional_contrast,
            r.directional_contrast_clean,
            r.trials,
            r.verdict
        ));
    }
    s
}

/// The confusion matrix of a report.
fn confusion_table(r: &Report) -> String {
    let mut s = String::new();
    s.push_str("Confusion matrix (rows truth, columns read; 5% noise):\n\n");
    s.push_str(&format!(
        "| truth \\ read |{}\n",
        (0..8)
            .map(|i| format!(" {} |", dir_label(i)))
            .collect::<String>()
    ));
    s.push_str("|---|---|---|---|---|---|---|---|---|\n");
    for (t, row) in r.confusion.iter().enumerate() {
        s.push_str(&format!(
            "| {} |{}\n",
            dir_label(t),
            row.iter().map(|c| format!(" {c} |")).collect::<String>()
        ));
    }
    s
}

/// ASCII panels: the hatched reference, the threshold panel, the noisy
/// hatched panel at the reader's noise, and the field's arrows.
fn panels_section(f: &perspect::field::Field, layout: &Layout) -> String {
    let labels = &f.labels;
    let hatch = Hatch2x2.render(labels, layout);
    let threshold = perspect::encode::Threshold.render(labels, layout);
    let pulse = perspect::encode::Pulse12.render(labels, layout);
    let decoded = perspect::encode::Pulse12.decode_dir(&pulse, layout);
    let mut rng = Rng::new(perspect::grade::NOISE_SEED);
    let noisy = perspect::noise::apply_noise(&hatch, perspect::grade::NOISE, &mut rng);

    let mut s = String::new();
    s.push_str("The field, as arrows — truth left, pulse12's own decoding right:\n\n```\n");
    s.push_str(&ascii_arrows(&layout.grid, &labels.dir, Some(&decoded)));
    s.push_str("```\n\n");
    s.push_str("The hatched reference (the ground-truth direction, lossless):\n\n```\n");
    s.push_str(&ascii_panel(&hatch[0]));
    s.push_str("```\n\nThe threshold panel (a magnitude blob):\n\n```\n");
    s.push_str(&ascii_panel(&threshold[0]));
    s.push_str("```\n\nThe hatched panel at the 5% noise the reader actually sees:\n\n```\n");
    s.push_str(&ascii_panel(&noisy[0]));
    s.push_str("```\n");
    s
}
