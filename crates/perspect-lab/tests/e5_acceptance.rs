//! The E5 acceptance test: the battery in this crate must reproduce what
//! `spasim-matrix` (E5) published, bit-exactly.
//!
//! E5's published table (RESULTS-E5.md):
//!
//! ```text
//! | encoding    | frames | coverage | bits/frame | accuracy | own acc | contrast | clean | trials | verdict           |
//! | threshold   | 1      | 0.462    | 24.0       | 0.000    | 0.000   | 0.000    | 0.000 | 0     | decorative         |
//! | hatched-2x2 | 1      | 0.519    | 72.0       | 0.865    | 0.865   | 0.579    | 1.000 | 1536  | partially legible |
//! | pulse12     | 12     | 0.577    | 8.0        | 0.407    | 0.818   | 0.763    | 0.763 | 1536  | legible           |
//! ```
//!
//! and its published hatched confusion matrix. This test pins all of it,
//! plus the field's per-cell labels. If it fails, the port drifted.

use perspect::encode::{Hatch2x2, Pulse12, Threshold};
use perspect::grade::{evaluate, GradeOptions, Verdict};
use perspect::panel::Layout;

use perspect_lab::{e5_field, pipeline_digest, probe};

/// E5's published field labels, row 0 first: direction / magnitude class.
const GOLDEN_LABELS: [(&str, u8); 24] = [
    ("SW", 0),
    ("W", 2),
    ("NW", 2),
    ("NW", 3),
    ("SW", 0),
    ("W", 1),
    ("NW", 2),
    ("NW", 2),
    ("S", 1),
    ("SW", 0),
    ("NW", 1),
    ("N", 0),
    ("S", 3),
    ("SE", 2),
    ("NE", 1),
    ("NE", 0),
    ("SE", 3),
    ("SE", 2),
    ("NE", 1),
    ("NE", 3),
    ("SE", 3),
    ("SE", 1),
    ("NE", 0),
    ("NE", 3),
];

/// E5's published hatched confusion matrix (rows truth, columns read).
const GOLDEN_CONFUSION: [[u32; 8]; 8] = [
    [195, 1, 1, 0, 0, 0, 0, 0],
    [19, 178, 1, 0, 2, 0, 0, 0],
    [21, 9, 156, 2, 0, 0, 0, 0],
    [12, 9, 0, 172, 0, 0, 0, 0],
    [22, 8, 5, 0, 146, 2, 0, 0],
    [14, 6, 0, 8, 0, 163, 0, 0],
    [20, 0, 4, 6, 0, 0, 148, 0],
    [0, 12, 8, 13, 1, 1, 1, 170],
];

#[test]
fn the_field_is_e5s_field_exactly() {
    let samples = probe::pinned_probe();
    assert_eq!(samples.len(), 960, "8 ships x 120 ticks");
    let f = e5_field();
    let layout = Layout::e5();
    assert_eq!(f.labels.dir.len(), 24);

    for (i, (want_dir, want_mag)) in GOLDEN_LABELS.iter().enumerate() {
        assert_eq!(
            perspect::glyph::dir_label(f.labels.dir[i] as usize),
            *want_dir,
            "cell {i} direction"
        );
        assert_eq!(f.labels.mag[i], *want_mag, "cell {i} magnitude");
    }
    let _ = layout;

    // E5's published sampling domain and bandwidth.
    assert!((f.domain.0 - (-4641.0)).abs() < 1.0, "x0 {}", f.domain.0);
    assert!((f.domain.2 - 4652.0).abs() < 1.0, "x1 {}", f.domain.2);
    assert!((f.domain.1 - (-4651.0)).abs() < 1.0, "y0 {}", f.domain.1);
    assert!((f.domain.3 - 4791.0).abs() < 1.0, "y1 {}", f.domain.3);
    let bandwidth = perspect::field::default_bandwidth(&samples, &Layout::e5().grid);
    assert!((bandwidth - 1045.0).abs() < 1.0, "bandwidth {bandwidth}");
}

#[test]
fn threshold_reproduces_e5() {
    let f = e5_field();
    let layout = Layout::e5();
    let r = evaluate(&Threshold, &f.labels, &layout, &GradeOptions::default());
    assert_eq!(r.frames, 1);
    assert!((r.stroke_coverage - 48.0 / 104.0).abs() < 1e-12);
    assert_eq!(r.info_bits_per_frame, 24.0);
    assert_eq!(r.accuracy, 0.0);
    assert_eq!(r.accuracy_own, 0.0);
    assert_eq!(r.trials, 0);
    assert_eq!(r.verdict, Verdict::Decorative);
    // perspect's addition: the magnitude channel is graded too.
    assert!(r.mag_accuracy.unwrap() > 0.99);
}

#[test]
fn hatched_reproduces_e5_exactly() {
    let f = e5_field();
    let layout = Layout::e5();
    let r = evaluate(&Hatch2x2, &f.labels, &layout, &GradeOptions::default());
    assert_eq!(r.frames, 1);
    assert!((r.stroke_coverage - 54.0 / 104.0).abs() < 1e-12);
    assert_eq!(r.info_bits_per_frame, 72.0);
    assert_eq!(r.trials, 1536);
    // The diagonal of the golden confusion: 1328 of 1536.
    assert!((r.accuracy - 1328.0 / 1536.0).abs() < 1e-12);
    assert!((r.accuracy_own - 1328.0 / 1536.0).abs() < 1e-12);
    // The published table rounds 0.8645833 to 0.865.
    assert!((r.accuracy - 0.865).abs() < 0.0005);
    assert!((r.directional_contrast - 0.579).abs() < 0.0005);
    assert!((r.directional_contrast_clean - 1.000).abs() < 1e-12);
    assert_eq!(r.verdict, Verdict::PartiallyLegible);
    assert_eq!(
        r.confusion, GOLDEN_CONFUSION,
        "the whole matrix, cell for cell"
    );
}

#[test]
fn pulse_reproduces_e5() {
    let f = e5_field();
    let layout = Layout::e5();
    let r = evaluate(&Pulse12, &f.labels, &layout, &GradeOptions::default());
    assert_eq!(r.frames, 12);
    // 720 lit pixels across 12 frames of 104: 6 cells per quartile x duties.
    assert!((r.stroke_coverage - 720.0 / 1248.0).abs() < 1e-12);
    assert_eq!(r.info_bits_per_frame, 8.0);
    assert_eq!(r.trials, 1536);
    assert!((r.accuracy - 0.407).abs() < 0.0005);
    assert!((r.accuracy_own - 0.818).abs() < 0.0005);
    assert!((r.directional_contrast - 0.763).abs() < 0.0005);
    assert!((r.directional_contrast_clean - 0.763).abs() < 0.0005);
    assert_eq!(r.verdict, Verdict::Legible);
    assert!(r.mag_accuracy.unwrap() > 0.98);
}

#[test]
fn the_pipeline_digest_is_stable() {
    // 5b40a551883d79b4, pinned 2026-12-31 from the E5-reproducing pipeline.
    assert_eq!(pipeline_digest(), 0x5b40_a551_883d_79b4);
    // And the probe itself is a pure function of its seed.
    assert_eq!(probe::probe(19_740_301), probe::pinned_probe());
}
