//! The field sampler: point velocities -> per-cell mean direction and magnitude.
//!
//! Ported from `spasim-matrix` (E5) with the cell grid lifted out of
//! constants, so the same sampler addresses any [`CellGrid`]. The arithmetic
//! is E5's unchanged — the draw order, the kernel, the quartiles — because
//! the battery's reproduction of E5 depends on it.

use crate::glyph::dir_index;
use crate::panel::CellGrid;
use crate::rng::Rng;

/// Magnitude classes (quartiles of the per-cell mean speed).
pub const MAG_CLASSES: usize = 4;

/// One recorded point velocity: position plus velocity components.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// World x.
    pub x: f64,
    /// World y.
    pub y: f64,
    /// Velocity x.
    pub vx: f64,
    /// Velocity y.
    pub vy: f64,
}

/// The quantised ground truth of every cell.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Labels {
    /// Direction class per cell, `0..8`.
    pub dir: Vec<u8>,
    /// Magnitude class per cell, `0..4` (quartiles).
    pub mag: Vec<u8>,
}

impl Labels {
    /// A labelling for a grid, all-zero.
    pub fn new(grid: &CellGrid) -> Labels {
        Labels {
            dir: vec![0u8; grid.cells()],
            mag: vec![0u8; grid.cells()],
        }
    }

    /// A random labelling, used by the metric trials.
    ///
    /// Per cell the direction is drawn first, then the magnitude — E5's order,
    /// kept so the trial streams match.
    pub fn random(rng: &mut Rng, grid: &CellGrid) -> Labels {
        let mut labels = Labels::new(grid);
        for i in 0..grid.cells() {
            labels.dir[i] = (rng.next_u64() % 8) as u8;
            labels.mag[i] = (rng.next_u64() % MAG_CLASSES as u64) as u8;
        }
        labels
    }

    /// The class counts of each direction class.
    pub fn dir_counts(&self) -> [usize; crate::glyph::DIR_COUNT] {
        let mut counts = [0usize; crate::glyph::DIR_COUNT];
        for &d in &self.dir {
            counts[d as usize % crate::glyph::DIR_COUNT] += 1;
        }
        counts
    }

    /// The class counts of each magnitude class.
    pub fn mag_counts(&self) -> [usize; MAG_CLASSES] {
        let mut counts = [0usize; MAG_CLASSES];
        for &m in &self.mag {
            counts[(m as usize).min(MAG_CLASSES - 1)] += 1;
        }
        counts
    }
}

/// The sampled field: continuous per-cell statistics plus the quantised labels.
#[derive(Clone, Debug)]
pub struct Field {
    /// Mean direction per cell (radians, counter-clockwise from east).
    pub dir: Vec<f64>,
    /// Mean speed per cell.
    pub magnitude: Vec<f64>,
    /// The quantised labels the encodings work from.
    pub labels: Labels,
    /// The sampling domain `(x0, y0, x1, y1)` in world units.
    pub domain: (f64, f64, f64, f64),
}

/// The bounding box of the samples, padded by `margin` of the larger side.
pub fn domain_of(samples: &[Sample], margin: f64) -> (f64, f64, f64, f64) {
    if samples.is_empty() {
        return (-1.0, -1.0, 1.0, 1.0);
    }
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    for s in samples {
        x0 = x0.min(s.x);
        y0 = y0.min(s.y);
        x1 = x1.max(s.x);
        y1 = y1.max(s.y);
    }
    let pad = margin * (x1 - x0).max(y1 - y0).max(1.0);
    (x0 - pad, y0 - pad, x1 + pad, y1 + pad)
}

/// The kernel bandwidth used by the default probes: 0.45 of a cell width.
pub fn default_bandwidth(samples: &[Sample], grid: &CellGrid) -> f64 {
    let d = domain_of(samples, 0.08);
    0.45 * (d.2 - d.0) / grid.cols as f64
}

/// The kernel-weighted mean velocity at a point.
pub fn velocity_at(samples: &[Sample], x: f64, y: f64, bandwidth: f64) -> (f64, f64) {
    let h2 = 2.0 * bandwidth * bandwidth;
    let mut wsum = 0.0;
    let mut vx = 0.0;
    let mut vy = 0.0;
    for s in samples {
        let dx = s.x - x;
        let dy = s.y - y;
        let w = (-(dx * dx + dy * dy) / h2).exp();
        wsum += w;
        vx += w * s.vx;
        vy += w * s.vy;
    }
    if wsum <= 0.0 {
        (0.0, 0.0)
    } else {
        (vx / wsum, vy / wsum)
    }
}

/// Sub-samples per cell edge, so the cell integral is an area average.
pub const SUBSAMPLES: usize = 4;

/// Sample the field onto the cell grid.
///
/// Row 0 of the panel is its top row, so world +y runs downwards through the
/// rows: the view is not mirrored. `[real]` — E5's sampler, arithmetic
/// unchanged.
pub fn build(samples: &[Sample], bandwidth: f64, grid: &CellGrid) -> Field {
    let domain = domain_of(samples, 0.08);
    let (x0, _y0, x1, y1) = domain;
    let cw = (x1 - x0) / grid.cols as f64;
    let ch = (y1 - domain.1) / grid.rows as f64;
    let cells = grid.cells();
    let mut dir = vec![0.0f64; cells];
    let mut magnitude = vec![0.0f64; cells];
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let mut ax = 0.0;
            let mut ay = 0.0;
            for sy in 0..SUBSAMPLES {
                for sx in 0..SUBSAMPLES {
                    let px = x0 + (col as f64 + (sx as f64 + 0.5) / SUBSAMPLES as f64) * cw;
                    let py = y1 - (row as f64 + (sy as f64 + 0.5) / SUBSAMPLES as f64) * ch;
                    let (vx, vy) = velocity_at(samples, px, py, bandwidth);
                    ax += vx;
                    ay += vy;
                }
            }
            let n = (SUBSAMPLES * SUBSAMPLES) as f64;
            let idx = grid.index(col, row);
            let (mx, my) = (ax / n, ay / n);
            dir[idx] = my.atan2(mx);
            magnitude[idx] = (mx * mx + my * my).sqrt();
        }
    }
    let labels = quantise(&dir, &magnitude);
    Field {
        dir,
        magnitude,
        labels,
        domain,
    }
}

/// Quantise continuous per-cell statistics into direction and magnitude classes.
pub fn quantise(dir: &[f64], magnitude: &[f64]) -> Labels {
    let cells = dir.len();
    let mut labels = Labels {
        dir: vec![0u8; cells],
        mag: vec![0u8; cells],
    };
    let mut sorted = magnitude.to_vec();
    sorted.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    let mut thresholds = [0.0f64; MAG_CLASSES - 1];
    for (k, t) in thresholds.iter_mut().enumerate() {
        let idx = ((k + 1) * cells / MAG_CLASSES) - 1;
        *t = sorted[idx.min(cells - 1)];
    }
    for i in 0..cells {
        labels.dir[i] = dir_index(dir[i]) as u8;
        let mut c = 0u8;
        for t in thresholds.iter() {
            if magnitude[i] > *t {
                c += 1;
            }
        }
        labels.mag[i] = c.min((MAG_CLASSES - 1) as u8);
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::Layout;

    fn sample(x: f64, y: f64, vx: f64, vy: f64) -> Sample {
        Sample { x, y, vx, vy }
    }

    #[test]
    fn quartiles_split_into_four_classes() {
        let grid = Layout::e5().grid;
        let mag = (0..grid.cells()).map(|i| i as f64).collect::<Vec<f64>>();
        let dir = vec![0.0f64; grid.cells()];
        let labels = quantise(&dir, &mag);
        assert_eq!(labels.mag[0], 0);
        assert_eq!(labels.mag[grid.cells() - 1], (MAG_CLASSES - 1) as u8);
        let mut seen = [false; MAG_CLASSES];
        for c in labels.mag {
            seen[c as usize] = true;
        }
        assert!(seen.iter().all(|s| *s), "every magnitude class must occur");
    }

    #[test]
    fn kernel_average_is_exact_for_one_sample() {
        let samples = [sample(0.0, 0.0, 3.0, 4.0)];
        let (vx, vy) = velocity_at(&samples, 1.0, 1.0, 100.0);
        assert!((vx - 3.0).abs() < 1e-9 && (vy - 4.0).abs() < 1e-9);
    }

    #[test]
    fn domain_covers_every_sample() {
        let samples = [sample(-1.0, 2.0, 0.0, 0.0), sample(3.0, -4.0, 0.0, 0.0)];
        let d = domain_of(&samples, 0.1);
        assert!(d.0 < -1.0 && d.1 < 2.0 && d.2 > 3.0 && d.3 > -4.0);
    }

    #[test]
    fn a_pure_rotation_samples_as_a_swirl() {
        // Eight points on a ring, each moving along the tangent: the sampled
        // field must point round the compass, one class per cell row pair.
        let grid = Layout::e5().grid;
        let mut samples = Vec::new();
        for i in 0..8u64 {
            let phi = 2.0 * core::f64::consts::PI * (i as f64) / 8.0;
            samples.push(sample(
                4000.0 * phi.cos(),
                4000.0 * phi.sin(),
                -4000.0 * phi.sin(),
                4000.0 * phi.cos(),
            ));
        }
        let f = build(&samples, 2000.0, &grid);
        let counts = f.labels.dir_counts();
        assert!(counts.iter().sum::<usize>() == grid.cells());
        // The left half of the panel (world +x < 0) must point south-ish, the
        // right half north-ish: a rotation, not a translation.
        for row in 0..grid.rows {
            let west = f.labels.dir[grid.index(0, row)];
            let east = f.labels.dir[grid.index(grid.cols - 1, row)];
            assert!(
                (4..8).contains(&west) && (0..4).contains(&east),
                "row {row}: west {west}, east {east}"
            );
        }
    }

    #[test]
    fn random_labels_draw_direction_then_magnitude() {
        let grid = Layout::e5().grid;
        let mut rng = Rng::new(42);
        // Draw the stream by hand: dir, mag, dir, mag...
        let mut stream = Vec::new();
        for _ in 0..4 {
            stream.push(rng.next_u64());
            stream.push(rng.next_u64());
        }
        let mut rng = Rng::new(42);
        let labels = Labels::random(&mut rng, &grid);
        for i in 0..4 {
            assert_eq!(labels.dir[i], (stream[2 * i] % 8) as u8);
            assert_eq!(labels.mag[i], (stream[2 * i + 1] % 4) as u8);
        }
    }
}
