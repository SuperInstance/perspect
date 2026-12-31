//! The legibility battery.
//!
//! Every number here is measured on renders of random fields (the trials)
//! and on the real field under test, at a configurable per-pixel bit-flip
//! noise level. The protocol — 32 clean training fields, 64 noisy test
//! fields, one noise seed for the real field, nearest-centroid reader,
//! quantised accuracy, signed-gradient contrast, and the verdict rule — is
//! E5's, unchanged; what `perspect` adds is that it is a library now, and
//! that the magnitude channel is graded too (E5 only graded direction, so
//! `threshold`'s one faithful bit went unmeasured).

use crate::encode::CellEncoding;
use crate::field::{Labels, MAG_CLASSES};
use crate::glyph::{dir_angle, DIR_COUNT};
use crate::noise::apply_noise;
use crate::panel::{Frame, Layout};
use crate::reader::Reader;
use crate::rng::Rng;

/// The per-pixel bit-flip probability the battery works at by default (E5's).
pub const NOISE: f64 = 0.05;

/// Random fields used to train the reader (E5's count).
pub const TRAIN_FIELDS: u32 = 32;

/// Random fields used to test the reader (E5's count).
pub const TEST_FIELDS: u32 = 64;

/// Seed of the training fields (E5's).
pub const TRAIN_SEED: u64 = 0x5eed_0001;

/// Seed of the test fields (E5's).
pub const TEST_SEED: u64 = 0x5eed_0002;

/// Seed of the noise applied to the real field (E5's).
pub const NOISE_SEED: u64 = 0x5eed_0003;

/// The knobs of a battery run. Defaults are E5's protocol.
#[derive(Clone, Copy, Debug)]
pub struct GradeOptions {
    /// Per-pixel bit-flip probability.
    pub noise: f64,
    /// Random fields used to train the reader.
    pub train_fields: u32,
    /// Random fields used to test the reader.
    pub test_fields: u32,
    /// Seed of the training fields.
    pub train_seed: u64,
    /// Seed of the test fields.
    pub test_seed: u64,
    /// Seed of the noise applied to the real field.
    pub noise_seed: u64,
}

impl Default for GradeOptions {
    fn default() -> GradeOptions {
        GradeOptions {
            noise: NOISE,
            train_fields: TRAIN_FIELDS,
            test_fields: TEST_FIELDS,
            train_seed: TRAIN_SEED,
            test_seed: TEST_SEED,
            noise_seed: NOISE_SEED,
        }
    }
}

/// The verdict of a battery run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// Nothing readable: the encoding carries no usable direction.
    Decorative,
    /// One of the two legs (direction accuracy, gradient contrast) holds.
    PartiallyLegible,
    /// Both legs hold: a reader recovers the classes and the gradients.
    Legible,
}

impl Verdict {
    /// The rule `[design]` — E5's, unchanged: legible needs both a readable
    /// direction and a matching gradient; partially legible needs one.
    pub fn of(accuracy: f64, contrast: f64) -> Verdict {
        if accuracy >= 0.70 && contrast >= 0.60 {
            Verdict::Legible
        } else if accuracy >= 0.70 || contrast >= 0.60 {
            Verdict::PartiallyLegible
        } else {
            Verdict::Decorative
        }
    }
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Verdict::Legible => "legible",
            Verdict::PartiallyLegible => "partially legible",
            Verdict::Decorative => "decorative",
        })
    }
}

/// The measured result for one encoding against one field.
#[derive(Clone, Debug)]
pub struct Report {
    /// The encoding name.
    pub encoding: &'static str,
    /// Frames the encoding renders.
    pub frames: usize,
    /// Fraction of the panel pixels that are lit, averaged over the frames.
    pub stroke_coverage: f64,
    /// Agreement between the true and the decoded adjacent-cell gradients.
    pub directional_contrast: f64,
    /// The same, without the noise: how much of the loss is the encoding
    /// itself and how much is the noise assumption.
    pub directional_contrast_clean: f64,
    /// Bits of field state carried per frame.
    pub info_bits_per_frame: f64,
    /// Directional accuracy of the reader against the eight-class truth.
    pub accuracy: f64,
    /// Directional accuracy against the truth the encoding can express.
    pub accuracy_own: f64,
    /// Magnitude accuracy against the groups the encoding can express
    /// (`None` when the encoding has no magnitude channel).
    pub mag_accuracy: Option<f64>,
    /// How many cells the direction battery classified.
    pub trials: u32,
    /// The direction confusion matrix: rows are truth, columns are prediction.
    pub confusion: [[u32; DIR_COUNT]; DIR_COUNT],
    /// The verdict.
    pub verdict: Verdict,
}

/// One trial: the observation, the truth direction and the truth magnitude.
pub struct Trial {
    /// The per-cell bitmap the reader sees.
    pub obs: u32,
    /// The truth direction class.
    pub dir: u8,
    /// The truth magnitude class.
    pub mag: u8,
}

/// Per-cell observations and truth classes for a batch of random fields.
///
/// The draw order — per field, `Labels::random`, then render, then noise —
/// is E5's, so the trial streams (and therefore the accuracies) match.
pub fn trials(
    enc: &dyn CellEncoding,
    layout: &Layout,
    fields: u32,
    seed: u64,
    noise: f64,
) -> Vec<Trial> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    for _ in 0..fields {
        let labels = Labels::random(&mut rng, &layout.grid);
        let render = enc.render(&labels, layout);
        let render = if noise > 0.0 {
            apply_noise(&render, noise, &mut rng)
        } else {
            render
        };
        for cell in 0..layout.grid.cells() {
            out.push(Trial {
                obs: enc.cell_observation(&render, layout, cell),
                dir: labels.dir[cell],
                mag: labels.mag[cell],
            });
        }
    }
    out
}

/// The adjacent cell pairs (right and below) of the grid.
pub fn adjacent_pairs(grid: &crate::panel::CellGrid) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let a = grid.index(col, row);
            if col + 1 < grid.cols {
                pairs.push((a, grid.index(col + 1, row)));
            }
            if row + 1 < grid.rows {
                pairs.push((a, grid.index(col, row + 1)));
            }
        }
    }
    pairs
}

/// The signed angular difference between two direction classes, in degrees.
pub fn signed_angle(a: u8, b: u8) -> f64 {
    let mut d = (dir_angle(a as usize) - dir_angle(b as usize)).to_degrees();
    while d > 180.0 {
        d -= 360.0;
    }
    while d < -180.0 {
        d += 360.0;
    }
    d
}

/// Agreement between the true and the decoded adjacent-cell gradients.
///
/// Signed differences are used, so a global inversion of the field is
/// penalised instead of being hidden by the gradient.
pub fn directional_contrast(
    truth: &[u8],
    predicted: &[Option<u8>],
    grid: &crate::panel::CellGrid,
) -> f64 {
    let mut total = 0.0;
    let mut n = 0usize;
    for (a, b) in adjacent_pairs(grid) {
        let (Some(pa), Some(pb)) = (predicted[a], predicted[b]) else {
            continue;
        };
        let err = (signed_angle(truth[a], truth[b]) - signed_angle(pa, pb)).abs();
        total += (1.0 - err / 45.0).max(0.0);
        n += 1;
    }
    if n == 0 {
        0.0
    } else {
        total / n as f64
    }
}

/// The fraction of panel pixels that are lit, averaged over the frames.
pub fn stroke_coverage(frames: &[Frame]) -> f64 {
    let mut on = 0u32;
    for frame in frames {
        on += frame.count_on();
    }
    let panel = frames
        .first()
        .map(|f| f.panel())
        .unwrap_or(crate::panel::Panel::E5);
    let budget = (frames.len() * panel.pixels()) as f64;
    if budget == 0.0 {
        0.0
    } else {
        f64::from(on) / budget
    }
}

/// The static half of the battery: everything the protocol measures from
/// the (encoding, layout, noise) ladder alone — the 32 + 64 random trial
/// fields, both readers, the confusion matrix, and the accuracies.
///
/// None of it depends on the field under test (T2's recorded fact: the
/// confusion matrix is encoding-pinned). Grading a ladder ONCE per
/// perspective registration and finishing each frame with
/// [`measure`] is what kills the per-pull battery (M4 review D1/A10:
/// `digest.rs` ran the full protocol on EVERY pull at 0.2) while leaving
/// the verdict rule — and every published byte — exactly as E5 defined
/// them.
#[derive(Clone, Debug)]
pub struct Ladder {
    /// The encoding name.
    pub encoding: &'static str,
    /// Bits of field state carried per frame (geometry constant).
    pub info_bits_per_cell: f64,
    /// Directional accuracy of the reader against the eight-class truth.
    pub accuracy: f64,
    /// Directional accuracy against the truth the encoding can express.
    pub accuracy_own: f64,
    /// Magnitude accuracy (`None` when the encoding has no magnitude
    /// channel) — protocol constant, like the direction accuracies.
    pub mag_accuracy: Option<f64>,
    /// How many cells the direction battery classified.
    pub trials: u32,
    /// The direction confusion matrix (rows truth, columns prediction).
    pub confusion: [[u32; DIR_COUNT]; DIR_COUNT],
    /// The accuracy leg of the verdict rule, decided statically: a field
    /// can never lift a channel whose own-accuracy sits under 0.70.
    pub static_verdict_leg: bool,
    /// The trained direction reader (`None` when the encoding has no
    /// direction channel) — kept private: it is the machinery
    /// [`measure`] replays the real field through, identical to what
    /// `evaluate` trained in place at 0.2.
    reader: Option<Reader>,
}

impl Ladder {
    /// Run the protocol half of the battery for one encoding at one
    /// (layout, noise). This is the expensive part — it is what 0.2
    /// repeated on every pull.
    pub fn build(enc: &dyn CellEncoding, layout: &Layout, opts: &GradeOptions) -> Ladder {
        let train = trials(enc, layout, opts.train_fields, opts.train_seed, 0.0);
        let test = trials(enc, layout, opts.test_fields, opts.test_seed, opts.noise);
        let mut l = Ladder {
            encoding: enc.name(),
            info_bits_per_cell: enc.bits_per_cell(),
            accuracy: 0.0,
            accuracy_own: 0.0,
            mag_accuracy: None,
            trials: 0,
            confusion: [[0; DIR_COUNT]; DIR_COUNT],
            static_verdict_leg: false,
            reader: None,
        };
        if enc.dir_classes() > 0 {
            let reader = Reader::train(
                &train.iter().map(|t| (t.obs, t.dir)).collect::<Vec<_>>(),
                enc.obs_bits(),
            );
            let mut correct = 0u32;
            let mut correct_own = 0u32;
            let mut total = 0u32;
            for t in &test {
                let pred = reader.classify(t.obs).unwrap_or(0);
                l.confusion[t.dir as usize][pred as usize] += 1;
                total += 1;
                if enc.quantised_class(pred) == t.dir {
                    correct += 1;
                }
                if enc.quantised_class(pred) == enc.quantised_class(t.dir) {
                    correct_own += 1;
                }
            }
            l.trials = total;
            l.accuracy = f64::from(correct) / f64::from(total.max(1));
            l.accuracy_own = f64::from(correct_own) / f64::from(total.max(1));
            l.static_verdict_leg = l.accuracy_own >= 0.70;
            l.reader = Some(reader);
        }
        if enc.mag_groups().is_some() {
            let reader = Reader::train(
                &train
                    .iter()
                    .map(|t| (t.obs, enc.quantised_mag(t.mag)))
                    .collect::<Vec<_>>(),
                enc.obs_bits(),
            );
            let mut correct = 0u32;
            let mut total = 0u32;
            for t in &test {
                let pred = reader.classify(t.obs).unwrap_or(0);
                total += 1;
                if pred == enc.quantised_mag(t.mag) {
                    correct += 1;
                }
            }
            l.mag_accuracy = Some(f64::from(correct) / f64::from(total.max(1)));
        }
        l
    }
}

/// Finish a battery run against one labelled field, reusing a cached
/// [`Ladder`]. Byte-identical to what [`evaluate`] computes: same trial
/// streams (protocol constants), same reader, same noise seed, same
/// arithmetic — only the recomputation is cached away.
pub fn measure(
    enc: &dyn CellEncoding,
    ladder: &Ladder,
    truth: &Labels,
    layout: &Layout,
    opts: &GradeOptions,
) -> Report {
    let clean = enc.render(truth, layout);
    let frames = clean.len();
    let coverage = stroke_coverage(&clean);
    let mut report = Report {
        encoding: ladder.encoding,
        frames,
        stroke_coverage: coverage,
        directional_contrast: 0.0,
        directional_contrast_clean: 0.0,
        info_bits_per_frame: ladder.info_bits_per_cell * layout.grid.cells() as f64 / frames as f64,
        accuracy: ladder.accuracy,
        accuracy_own: ladder.accuracy_own,
        mag_accuracy: ladder.mag_accuracy,
        trials: ladder.trials,
        confusion: ladder.confusion,
        verdict: Verdict::Decorative,
    };
    if let Some(reader) = &ladder.reader {
        // The real field, read back through the cached reader — exactly
        // 0.2's pass: fresh noise stream at NOISE_SEED, same quantisation.
        let mut rng = Rng::new(opts.noise_seed);
        let noisy = apply_noise(&clean, opts.noise, &mut rng);
        let predicted: Vec<Option<u8>> = (0..layout.grid.cells())
            .map(|cell| {
                reader
                    .classify(enc.cell_observation(&noisy, layout, cell))
                    .map(|c| enc.quantised_class(c))
            })
            .collect();
        let predicted_clean: Vec<Option<u8>> = (0..layout.grid.cells())
            .map(|cell| {
                reader
                    .classify(enc.cell_observation(&clean, layout, cell))
                    .map(|c| enc.quantised_class(c))
            })
            .collect();
        let qtruth = enc.quantised_truth(truth);
        report.directional_contrast = directional_contrast(&qtruth.dir, &predicted, &layout.grid);
        report.directional_contrast_clean =
            directional_contrast(&qtruth.dir, &predicted_clean, &layout.grid);
        report.verdict = Verdict::of(report.accuracy_own, report.directional_contrast);
    } else {
        report.verdict = Verdict::of(0.0, 0.0);
    }
    report
}

/// Run the whole battery for one encoding against one labelled field.
///
/// Kept as the one-call entry point and semantically unchanged since 0.2
/// (it is pinned by the E5 acceptance goldens); internally it is
/// [`Ladder::build`] + [`measure`]. A caller that grades the same
/// (encoding, layout, noise) repeatedly should build the ladder once —
/// `perspect::digest::Digest` does exactly that since 0.3.
pub fn evaluate(
    enc: &dyn CellEncoding,
    truth: &Labels,
    layout: &Layout,
    opts: &GradeOptions,
) -> Report {
    measure(enc, &Ladder::build(enc, layout, opts), truth, layout, opts)
}

/// The per-frame risk pass (0.3): O(cells) numbers the static ladder
/// cannot see — how empty, how stale, and how folded the field that
/// produced this report actually is.
///
/// The ladder certifies the CHANNEL; `FrameRisk` reports what this frame
/// says about the DATA riding it. It never changes `Verdict` (the E5 rule
/// is frozen) — refusals and staleness are the consumer's policy, made
/// possible by numbers that 0.2 did not carry.
#[derive(Clone, Copy, Debug)]
pub struct FrameRisk {
    /// Cells measured.
    pub cells: usize,
    /// Mean over the confusion rows of (own-class probability minus the
    /// best wrong-class probability): the channel's discrimination margin
    /// against its own worst confusion. 0.0 when the encoding has no
    /// direction channel (0 trials).
    pub margin_fraction: f64,
    /// Fraction of cells carrying the explicit absent symbol (support 0).
    pub absent_fraction: f64,
    /// Oldest freshest-record among measured cells, in stream ticks —
    /// the heartbeat-stopped detector (E2/A6). `None` when the field
    /// carries no time channel or every cell is absent.
    pub max_staleness: Option<u64>,
    /// Smallest per-cell support: the sample-size floor that makes
    /// per-cell statistics (and e-values over repeated frames) computable
    /// instead of divided away (E3/A7).
    pub min_support: u32,
    /// Fraction of cells where at least one stride bucket folded two or
    /// more records into one vector (sub-stride phase collapse, E1/A5).
    pub alias_fold_fraction: f64,
    /// Aliasing caution: some cell demonstrably folded records this frame,
    /// or the shape's stride can fold sub-stride phase at all
    /// (`stride > 1`). This is a DETECTION channel — true anti-alias
    /// certification needs Nyquist-aware stride bounds against the
    /// producer's rate, which remains open (documented in the README).
    pub warn_aliasing: bool,
}

/// Coarse state of a frame, derived from its absent fraction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrameState {
    /// Nothing measured: an empty window (never to be read as "still").
    Absent,
    /// Less than half the cells measured.
    Sparse,
    /// At least half the cells measured.
    Dense,
}

impl FrameRisk {
    /// Measure the per-frame risk of a field against its (already graded)
    /// report and the shape that produced it. O(cells) plus the fixed
    /// 8 x 8 confusion walk — no battery, no renders.
    pub fn assess(
        report: &Report,
        field: &crate::field::Field,
        shape: &crate::tap::TapShape,
    ) -> FrameRisk {
        let cells = field.cells();
        let mut margin_sum = 0.0f64;
        let mut margin_rows = 0usize;
        for (r, row) in report.confusion.iter().enumerate() {
            let total: u32 = row.iter().sum();
            if total == 0 {
                continue;
            }
            let own = f64::from(row[r]) / f64::from(total);
            let worst = row
                .iter()
                .enumerate()
                .filter(|(c, _)| *c != r)
                .map(|(_, &v)| f64::from(v) / f64::from(total))
                .fold(0.0f64, f64::max);
            margin_sum += own - worst;
            margin_rows += 1;
        }
        let margin_fraction = if margin_rows == 0 {
            0.0
        } else {
            margin_sum / margin_rows as f64
        };
        let absent = field.absent_count();
        let absent_fraction = if cells == 0 {
            0.0
        } else {
            absent as f64 / cells as f64
        };
        let max_staleness = field.staleness.iter().flatten().max().copied();
        let min_support = field.min_support();
        let folded = field.folded.iter().filter(|&&d| d > 0).count();
        let alias_fold_fraction = if cells == 0 {
            0.0
        } else {
            folded as f64 / cells as f64
        };
        FrameRisk {
            cells,
            margin_fraction,
            absent_fraction,
            max_staleness,
            min_support,
            alias_fold_fraction,
            warn_aliasing: alias_fold_fraction > 0.0 || shape.stride > 1,
        }
    }

    /// The frame's coarse measurement state.
    pub fn frame_state(&self) -> FrameState {
        if self.cells == 0 || self.absent_fraction >= 1.0 {
            FrameState::Absent
        } else if self.absent_fraction >= 0.5 {
            FrameState::Sparse
        } else {
            FrameState::Dense
        }
    }

    /// True when the verdict cannot be trusted as a reading of THIS
    /// frame: an all-absent field grades on whatever the encoding does
    /// with empty labels, and that is legibility of the channel, not a
    /// measurement of the world.
    pub fn silent(&self) -> bool {
        self.frame_state() == FrameState::Absent
    }
}

/// The magnitude classes the field's labels span, as a sanity line for
/// reports (`0..MAG_CLASSES`).
pub fn mag_span(labels: &Labels) -> usize {
    let counts = labels.mag_counts();
    counts.iter().filter(|c| **c > 0).count().min(MAG_CLASSES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{Hatch2x2, Pulse12, Threshold};
    use crate::rng::Rng;

    fn e5() -> Layout {
        crate::panel::Layout::e5()
    }

    #[test]
    fn adjacent_pairs_cover_the_grid() {
        let grid = e5().grid;
        assert_eq!(
            adjacent_pairs(&grid).len(),
            grid.rows * (grid.cols - 1) + grid.cols * (grid.rows - 1)
        );
    }

    #[test]
    fn a_perfect_prediction_gives_full_contrast() {
        let layout = e5();
        let labels = Labels::random(&mut Rng::new(3), &layout.grid);
        let predicted = labels.dir.iter().map(|&d| Some(d)).collect::<Vec<_>>();
        assert!((directional_contrast(&labels.dir, &predicted, &layout.grid) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn an_inverted_field_is_penalised() {
        let layout = e5();
        let labels = Labels::random(&mut Rng::new(5), &layout.grid);
        let predicted = labels
            .dir
            .iter()
            .map(|&d| Some((d + 4) % 8))
            .collect::<Vec<_>>();
        assert!(directional_contrast(&labels.dir, &predicted, &layout.grid) < 1.0);
    }

    #[test]
    fn the_verdict_rule_is_e5s() {
        assert_eq!(Verdict::of(0.9, 0.7), Verdict::Legible);
        assert_eq!(Verdict::of(0.9, 0.5), Verdict::PartiallyLegible);
        assert_eq!(Verdict::of(0.5, 0.7), Verdict::PartiallyLegible);
        assert_eq!(Verdict::of(0.5, 0.5), Verdict::Decorative);
        assert_eq!(Verdict::of(0.70, 0.60), Verdict::Legible);
        assert_eq!(Verdict::of(0.699, 0.60), Verdict::PartiallyLegible);
    }

    #[test]
    fn threshold_reports_its_magnitude_and_scores_direction_zero() {
        let layout = e5();
        let labels = Labels::random(&mut Rng::new(7), &layout.grid);
        let r = evaluate(&Threshold, &labels, &layout, &GradeOptions::default());
        assert_eq!(r.accuracy, 0.0);
        assert_eq!(r.trials, 0);
        assert_eq!(r.verdict, Verdict::Decorative);
        // The one faithful bit: a 1-bit magnitude map read through the same
        // reader is nearly perfect at 5% noise.
        let mag = r.mag_accuracy.expect("threshold has a magnitude channel");
        assert!(mag > 0.99, "magnitude accuracy {mag}");
    }

    #[test]
    fn pulse_reports_both_channels() {
        let layout = e5();
        let labels = Labels::random(&mut Rng::new(7), &layout.grid);
        let r = evaluate(&Pulse12, &labels, &layout, &GradeOptions::default());
        assert_eq!(r.trials, (64 * layout.grid.cells()) as u32);
        let mag = r.mag_accuracy.expect("pulse has a magnitude channel");
        assert!(mag > 0.9, "magnitude accuracy {mag}");
    }

    #[test]
    fn hatch_has_no_magnitude_channel() {
        let layout = e5();
        let labels = Labels::random(&mut Rng::new(7), &layout.grid);
        let r = evaluate(&Hatch2x2, &labels, &layout, &GradeOptions::default());
        assert_eq!(r.mag_accuracy, None);
    }

    #[test]
    fn ladder_plus_measure_is_bit_identical_to_evaluate() {
        // The 0.3 cache rewrite may not move a single report byte: run
        // both paths and compare every published field, floats by bits.
        let layout = e5();
        let labels = Labels::random(&mut Rng::new(11), &layout.grid);
        for enc in [
            &Threshold as &dyn crate::encode::CellEncoding,
            &Hatch2x2,
            &Pulse12,
        ] {
            let opts = GradeOptions::default();
            let a = evaluate(enc, &labels, &layout, &opts);
            let b = measure(
                enc,
                &Ladder::build(enc, &layout, &opts),
                &labels,
                &layout,
                &opts,
            );
            assert_eq!(a.frames, b.frames);
            assert_eq!(a.stroke_coverage.to_bits(), b.stroke_coverage.to_bits());
            assert_eq!(
                a.directional_contrast.to_bits(),
                b.directional_contrast.to_bits()
            );
            assert_eq!(
                a.directional_contrast_clean.to_bits(),
                b.directional_contrast_clean.to_bits()
            );
            assert_eq!(
                a.info_bits_per_frame.to_bits(),
                b.info_bits_per_frame.to_bits()
            );
            assert_eq!(a.accuracy.to_bits(), b.accuracy.to_bits());
            assert_eq!(a.accuracy_own.to_bits(), b.accuracy_own.to_bits());
            assert_eq!(
                a.mag_accuracy.map(|v| v.to_bits()),
                b.mag_accuracy.map(|v| v.to_bits())
            );
            assert_eq!(a.trials, b.trials);
            assert_eq!(a.confusion, b.confusion);
            assert_eq!(a.verdict, b.verdict);
        }
    }

    #[test]
    fn frame_risk_reads_the_honesty_channels() {
        let layout = e5();
        let grid = layout.grid;
        let mut field = crate::field::build(
            &[crate::field::Sample {
                x: 0.0,
                y: 0.0,
                vx: 1.0,
                vy: 0.0,
            }],
            10.0,
            &grid,
        );
        // Hand-set the channels the kernel sampler cannot know.
        field.support[0] = 0;
        field.absent[0] = true;
        field.staleness[0] = None;
        field.folded[3] = 2;
        let shape = crate::tap::TapShape::new(4, 4, crate::tap::Reduction::Mean);
        let r = evaluate(&Hatch2x2, &field.labels, &layout, &GradeOptions::default());
        let risk = FrameRisk::assess(&r, &field, &shape);
        assert_eq!(risk.cells, grid.cells());
        assert!(risk.absent_fraction > 0.0 && risk.absent_fraction < 1.0);
        assert_eq!(risk.min_support, 0);
        assert!((risk.alias_fold_fraction - 1.0 / grid.cells() as f64).abs() < 1e-12);
        assert!(risk.warn_aliasing);
        assert_eq!(risk.frame_state(), FrameState::Dense);
        assert!(
            risk.margin_fraction > 0.7,
            "hatched rows ~0.68-0.98: {:.3}",
            risk.margin_fraction
        );
    }

    #[test]
    fn an_all_absent_frame_is_never_silently_legible() {
        let layout = e5();
        let mut field = crate::field::build(&[], 10.0, &layout.grid);
        field.support.iter_mut().for_each(|s| *s = 0);
        field.absent.iter_mut().for_each(|a| *a = true);
        let r = evaluate(&Hatch2x2, &field.labels, &layout, &GradeOptions::default());
        let risk = FrameRisk::assess(
            &r,
            &field,
            &crate::tap::TapShape::new(1, 1, crate::tap::Reduction::Last),
        );
        assert!(
            risk.silent(),
            "the E2/A6 hole: empty labels must report absent"
        );
        assert_eq!(risk.frame_state(), FrameState::Absent);
        assert_eq!(risk.max_staleness, None);
    }

    #[test]
    fn a_smaller_train_count_leaves_the_protocol_intact() {
        // The battery honours its knobs: fewer trial fields, fewer trials.
        let layout = e5();
        let labels = Labels::random(&mut Rng::new(7), &layout.grid);
        let opts = GradeOptions {
            train_fields: 2,
            test_fields: 4,
            ..GradeOptions::default()
        };
        let r = evaluate(&Pulse12, &labels, &layout, &opts);
        assert_eq!(r.trials, (4 * layout.grid.cells()) as u32);
    }
}
