//! Shaped taps: ground-truth records -> the existing `Field` pipeline.
//!
//! `[design]` — engine-0.2 spike (`perspect-engine-design.md` §3.3, §7).
//! The tap is the camera and the lens: `window` = how much past, `stride` =
//! how often, `reduction` = how samples collapse to cells. The engine thesis
//! (T2) is that for one fixed stream the *shape* is the only thing that
//! changes the output `Field` — and therefore everything the battery grades
//! from it. Nothing here touches `field.rs`: the labels come from the same
//! [`crate::field::quantise`] the E5 sampler uses.

use crate::field::{self, Sample};
use crate::panel::CellGrid;

/// One timestamped ground-truth record: `(t, x, y, vx, vy)`.
///
/// Any stream — energy rails, journals, telemetry — folds into this shape;
/// [`TimestampedRecord::sample`] is the conversion into `perspect`'s existing
/// [`Sample`] the field pipeline consumes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TimestampedRecord {
    /// Event time in stream units (a tick count, an ms epoch, whatever the
    /// source calls "now" — the tap only compares it).
    pub t: u64,
    /// World x.
    pub x: f64,
    /// World y.
    pub y: f64,
    /// Velocity x.
    pub vx: f64,
    /// Velocity y.
    pub vy: f64,
}

impl TimestampedRecord {
    /// A record at time `t` with position and velocity.
    pub fn new(t: u64, x: f64, y: f64, vx: f64, vy: f64) -> TimestampedRecord {
        TimestampedRecord { t, x, y, vx, vy }
    }

    /// The time-free view of this record.
    pub fn sample(&self) -> Sample {
        Sample {
            x: self.x,
            y: self.y,
            vx: self.vx,
            vy: self.vy,
        }
    }
}

/// How a bucket's samples collapse to one vector per cell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reduction {
    /// Kernel-free arithmetic mean of the bucket's velocities.
    Mean,
    /// The fastest sample in the bucket.
    Max,
    /// The latest sample in the bucket (ties: the earlier record in input
    /// order keeps it — the fold is order-stable).
    Last,
    /// The sample at the upper quartile of bucket speeds
    /// (position `(n - 1) * 3 / 4` of the speed-sorted bucket).
    Quartile,
}

/// The shape of a subscription: window, stride, reduction, domain, fidelity.
///
/// `domain: None` derives the sampling domain from the records exactly as
/// `field::domain_of` does (8 % margin); a provided domain clamps records
/// outside it to the border cells instead of dropping them. `fidelity` is
/// the magnitude precision floor (0.0 = none): tapped magnitudes are floored
/// to multiples of it before quantisation — the uma-guard cliff model's
/// seat in the shape, as a plain number.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TapShape {
    /// How much past a bucket reads: records with `t` in `[start, start + window)`.
    pub window: u64,
    /// How often buckets start: bucket `k` covers `[k * stride, k * stride + window)`.
    pub stride: u64,
    /// How samples collapse to cells, per bucket and folding buckets.
    pub reduction: Reduction,
    /// Optional fixed sampling domain `(x0, y0, x1, y1)`.
    pub domain: Option<(f64, f64, f64, f64)>,
    /// Magnitude precision floor (0.0 = full precision).
    pub fidelity: f64,
}

impl TapShape {
    /// The plain shape: window, stride, reduction; derived domain, no floor.
    pub fn new(window: u64, stride: u64, reduction: Reduction) -> TapShape {
        TapShape {
            window,
            stride,
            reduction,
            domain: None,
            fidelity: 0.0,
        }
    }

    /// Fix the sampling domain instead of deriving it from the records.
    pub fn with_domain(mut self, domain: (f64, f64, f64, f64)) -> TapShape {
        self.domain = Some(domain);
        self
    }

    /// Floor tapped magnitudes to multiples of `fidelity`.
    pub fn with_fidelity(mut self, fidelity: f64) -> TapShape {
        self.fidelity = fidelity;
        self
    }
}

/// A record's velocity as an (angle-carrying) vector plus its speed.
fn speed(vx: f64, vy: f64) -> f64 {
    (vx * vx + vy * vy).sqrt()
}

/// Reduce one bucket's records for one cell to a single velocity.
fn reduce_bucket(records: &[&TimestampedRecord], reduction: Reduction) -> (f64, f64) {
    if records.is_empty() {
        return (0.0, 0.0);
    }
    match reduction {
        Reduction::Mean => {
            let mut sx = 0.0;
            let mut sy = 0.0;
            for r in records {
                sx += r.vx;
                sy += r.vy;
            }
            (sx / records.len() as f64, sy / records.len() as f64)
        }
        Reduction::Max => {
            // Fastest wins; first in input order keeps ties (stable fold).
            let mut best = records[0];
            let mut bs = speed(best.vx, best.vy);
            for r in &records[1..] {
                let s = speed(r.vx, r.vy);
                if s > bs {
                    best = r;
                    bs = s;
                }
            }
            (best.vx, best.vy)
        }
        Reduction::Last => {
            // Latest time wins; first in input order keeps ties.
            let mut best = records[0];
            for r in &records[1..] {
                if r.t > best.t {
                    best = r;
                }
            }
            (best.vx, best.vy)
        }
        Reduction::Quartile => {
            // Sort by (speed, input index) so the pick is deterministic.
            let mut idx: Vec<usize> = (0..records.len()).collect();
            idx.sort_by(|&a, &b| {
                let sa = speed(records[a].vx, records[a].vy);
                let sb = speed(records[b].vx, records[b].vy);
                sa.partial_cmp(&sb)
                    .unwrap_or(core::cmp::Ordering::Equal)
                    .then(a.cmp(&b))
            });
            let pick = records[idx[(records.len() - 1) * 3 / 4]];
            (pick.vx, pick.vy)
        }
    }
}

/// Fold the per-bucket cell vectors across buckets into one cell vector.
fn fold_buckets(vectors: &[(f64, f64)], reduction: Reduction) -> (f64, f64) {
    // Encode each vector as a record so both folds share one reduction
    // implementation; `t = i` keeps the bucket order.
    let recs: Vec<TimestampedRecord> = vectors
        .iter()
        .enumerate()
        .map(|(i, &(vx, vy))| TimestampedRecord {
            t: i as u64,
            x: 0.0,
            y: 0.0,
            vx,
            vy,
        })
        .collect();
    let refs: Vec<&TimestampedRecord> = recs.iter().collect();
    reduce_bucket(&refs, reduction)
}

/// Tap a stream through a shape onto a cell grid: the engine's only new
/// public conversion, `records x shape -> Field`.
///
/// Pipeline: bucket the records by `[k * stride, k * stride + window)`,
/// spatially assign each record to a cell of `grid` under the shape's
/// domain, reduce each bucket's cell members to one vector per cell, fold
/// the buckets by the same reduction, floor magnitudes to the fidelity
/// budget, and quantise with the existing [`field::quantise`].
///
/// For fixed `records` and `grid`, only `shape` changes the output.
pub fn tap(records: &[TimestampedRecord], shape: &TapShape, grid: &CellGrid) -> Field {
    let cells = grid.cells();
    let empty = || Field {
        dir: vec![0.0f64; cells],
        magnitude: vec![0.0f64; cells],
        labels: field::Labels::new(grid),
        domain: shape.domain.unwrap_or((-1.0, -1.0, 1.0, 1.0)),
    };
    let Some(&last) = records.iter().max_by_key(|r| r.t) else {
        return empty();
    };
    let stride = shape.stride.max(1);
    let window = shape.window.max(1);
    let samples: Vec<Sample> = records.iter().map(|r| r.sample()).collect();
    let domain = shape
        .domain
        .unwrap_or_else(|| field::domain_of(&samples, 0.08));
    let (x0, y0, x1, y1) = domain;
    let cw = (x1 - x0) / grid.cols as f64;
    // +y runs downwards through the rows, exactly as field::build keeps it.
    let ch = (y1 - y0) / grid.rows as f64;

    let mut dir = vec![0.0f64; cells];
    let mut magnitude = vec![0.0f64; cells];
    let bucket_count = last.t / stride + 1;
    for cell in 0..cells {
        let mut per_bucket = Vec::with_capacity(bucket_count as usize);
        for k in 0..bucket_count {
            let t0 = k * stride;
            let t1 = t0.saturating_add(window);
            // Records of this cell inside this bucket's window.
            let members: Vec<&TimestampedRecord> = records
                .iter()
                .filter(|r| {
                    r.t >= t0 && r.t < t1 && cell_of(r, x0, x1, y0, y1, cw, ch, grid) == cell
                })
                .collect();
            let v = reduce_bucket(&members, shape.reduction);
            // An empty bucket contributes a zero vector only to Mean/Quartile
            // folds where "no sample" is a measured nothing; Max and Last
            // skip it so idle buckets cannot erase a real signal.
            if members.is_empty() && matches!(shape.reduction, Reduction::Max | Reduction::Last) {
                continue;
            }
            per_bucket.push(v);
        }
        let (vx, vy) = fold_buckets(&per_bucket, shape.reduction);
        let idx = cell;
        dir[idx] = vy.atan2(vx);
        let mut m = speed(vx, vy);
        if shape.fidelity > 0.0 {
            m = (m / shape.fidelity).floor() * shape.fidelity;
        }
        magnitude[idx] = m;
    }
    let labels = field::quantise(&dir, &magnitude);
    Field {
        dir,
        magnitude,
        labels,
        domain,
    }
}

/// The cell a record falls in under the tap's domain (border-clamped).
// clippy counts 8 parameters; the signature mirrors the tap's domain axes
// (`_x1`/`_y0` are deliberate placeholders documenting the full domain
// even where the clamped mapping needs only two corners). `tap` is a
// frozen-semantics module — its bytes are pinned by the E6/T1–T4 proofs —
// so the private signature is allowed, not restructured for a lint.
#[allow(clippy::too_many_arguments)]
fn cell_of(
    r: &TimestampedRecord,
    x0: f64,
    _x1: f64,
    _y0: f64,
    y1: f64,
    cw: f64,
    ch: f64,
    grid: &CellGrid,
) -> usize {
    let col = (((r.x - x0) / cw).floor() as isize).clamp(0, grid.cols as isize - 1) as usize;
    let row = (((y1 - r.y) / ch).floor() as isize).clamp(0, grid.rows as isize - 1) as usize;
    grid.index(col, row)
}

/// The sampled field a tap produced: continuous per-cell direction and
/// magnitude plus the quantised labels — the same `Field` the battery eats.
///
/// Same name and shape as [`crate::field::Field`], re-exported for the tap
/// docs; `tap` returns the existing type, not a parallel one.
pub type Field = crate::field::Field;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::Layout;

    fn rec(t: u64, x: f64, vx: f64) -> TimestampedRecord {
        TimestampedRecord::new(t, x, 0.0, vx, 0.0)
    }

    #[test]
    fn empty_stream_yields_an_empty_field() {
        let grid = Layout::e5().grid;
        let f = tap(&[], &TapShape::new(1, 1, Reduction::Mean), &grid);
        assert_eq!(f.labels, field::Labels::new(&grid));
        assert!(f.dir.iter().all(|&d| d == 0.0));
    }

    #[test]
    fn single_bucket_mean_is_the_plain_average() {
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        let shape = TapShape::new(10, 10, Reduction::Mean).with_domain(domain);
        let records = [rec(0, 100.0, 2.0), rec(1, 100.0, 4.0)];
        let f = tap(&records, &shape, &grid);
        // x=100 on 100-wide columns, y=0 on 1/3-tall rows from the top edge:
        // the record lands in cell (1, 3).
        let cell = grid.index(1, 3);
        assert!((f.magnitude[cell] - 3.0).abs() < 1e-12, "{:?}", f.magnitude);
    }

    #[test]
    fn last_and_max_pick_different_members() {
        let grid = Layout::e5().grid;
        // One cell-wide domain so every record lands in the same column band.
        let domain = (0.0, -1.0, 400.0, 1.0);
        let shape_last = TapShape::new(4, 4, Reduction::Last).with_domain(domain);
        let shape_max = TapShape::new(4, 4, Reduction::Max).with_domain(domain);
        let records = [rec(0, 10.0, 1.0), rec(1, 10.0, 9.0), rec(2, 10.0, 2.0)];
        let fl = tap(&records, &shape_last, &grid);
        let fm = tap(&records, &shape_max, &grid);
        // x=10, y=0 lands in cell (0, 3): t=2 is last (v=2), t=1 is fastest
        // (v=9) — the same stream, two shapes, two magnitudes.
        let cell = grid.index(0, 3);
        assert!(
            (fl.magnitude[cell] - 2.0).abs() < 1e-12,
            "{:?}",
            fl.magnitude
        );
        assert!(
            (fm.magnitude[cell] - 9.0).abs() < 1e-12,
            "{:?}",
            fm.magnitude
        );
    }

    #[test]
    fn stride_drops_records_window_overlaps_them() {
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        // Three buckets t=0..2 with speeds 1, 2, 3.
        let records = [rec(0, 10.0, 1.0), rec(1, 10.0, 2.0), rec(2, 10.0, 3.0)];
        // stride 2 window 1: buckets {0}, {2} -> mean of (1, 3) = 2.
        let cell = grid.index(0, 3);
        let thin = tap(
            &records,
            &TapShape::new(1, 2, Reduction::Mean).with_domain(domain),
            &grid,
        );
        assert!(
            (thin.magnitude[cell] - 2.0).abs() < 1e-12,
            "{:?}",
            thin.magnitude
        );
        // stride 1 window 2: buckets {0,1}, {1,2}, {2} -> mean of (1.5, 2.5, 3) = 7/3.
        let fat = tap(
            &records,
            &TapShape::new(2, 1, Reduction::Mean).with_domain(domain),
            &grid,
        );
        assert!(
            (fat.magnitude[cell] - 7.0 / 3.0).abs() < 1e-12,
            "{:?}",
            fat.magnitude
        );
    }

    #[test]
    fn fidelity_floors_magnitudes() {
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        let records = [rec(0, 10.0, 3.7)];
        let raw = tap(
            &records,
            &TapShape::new(1, 1, Reduction::Mean).with_domain(domain),
            &grid,
        );
        let floored = tap(
            &records,
            &TapShape::new(1, 1, Reduction::Mean)
                .with_domain(domain)
                .with_fidelity(1.0),
            &grid,
        );
        let cell = grid.index(0, 3);
        assert!((raw.magnitude[cell] - 3.7).abs() < 1e-12);
        assert!((floored.magnitude[cell] - 3.0).abs() < 1e-12);
    }

    #[test]
    fn quartile_picks_the_upper_quartile_member() {
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        let records: Vec<TimestampedRecord> =
            (0..4).map(|i| rec(i, 10.0, (i + 1) as f64)).collect();
        let f = tap(
            &records,
            &TapShape::new(4, 4, Reduction::Quartile).with_domain(domain),
            &grid,
        );
        // n=4 -> position (4-1)*3/4 = 2 of speeds 1,2,3,4 -> speed 3.
        let cell = grid.index(0, 3);
        assert!((f.magnitude[cell] - 3.0).abs() < 1e-12, "{:?}", f.magnitude);
    }
}
