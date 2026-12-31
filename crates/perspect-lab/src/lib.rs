//! `perspect-lab` library surface — the probes and the pipeline the binary
//! and the acceptance tests share.

pub mod engine;
pub mod probe;

use perspect::field::Sample;
use perspect::panel::Layout;

/// Sample a probe onto a layout with the default bandwidth rule.
pub fn field_of(samples: &[Sample], layout: &Layout) -> perspect::field::Field {
    let bandwidth = perspect::field::default_bandwidth(samples, &layout.grid);
    perspect::field::build(samples, bandwidth, &layout.grid)
}

/// The E5 field: the pinned ring probe sampled onto the E5 layout.
pub fn e5_field() -> perspect::field::Field {
    field_of(&probe::pinned_probe(), &Layout::e5())
}

/// A stable digest of the whole pipeline: probe -> field -> renders ->
/// metrics. Two runs must agree bit-for-bit; the acceptance test pins it.
pub fn pipeline_digest() -> u64 {
    use perspect::encode::e5_encodings;
    use perspect::grade::{evaluate, GradeOptions};
    use perspect::rng::fnv1a64_words;

    let samples = probe::pinned_probe();
    let layout = Layout::e5();
    let f = field_of(&samples, &layout);
    let mut words: Vec<u64> = Vec::new();
    for s in &samples {
        words.push(s.x.to_bits());
        words.push(s.y.to_bits());
        words.push(s.vx.to_bits());
        words.push(s.vy.to_bits());
    }
    for d in &f.dir {
        words.push(d.to_bits());
    }
    for m in &f.magnitude {
        words.push(m.to_bits());
    }
    for enc in e5_encodings() {
        let render = enc.render(&f.labels, &layout);
        for frame in &render {
            for row in frame.rows() {
                words.push(*row);
            }
        }
        let r = evaluate(enc.as_ref(), &f.labels, &layout, &GradeOptions::default());
        words.push(r.stroke_coverage.to_bits());
        words.push(r.directional_contrast.to_bits());
        words.push(r.info_bits_per_frame.to_bits());
        words.push(r.accuracy.to_bits());
        words.push(r.accuracy_own.to_bits());
    }
    fnv1a64_words(&words)
}
