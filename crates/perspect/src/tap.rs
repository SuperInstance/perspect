//! Shaped taps: ground-truth records -> the existing `Field` pipeline.
//!
//! `[design]` — engine-0.2 spike (`perspect-engine-design.md` §3.3, §7).
//! The tap is the camera and the lens: `window` = how much past, `stride` =
//! how often, `reduction` = how samples collapse to cells. The engine thesis
//! (T2) is that for one fixed stream the *shape* is the only thing that
//! changes the output `Field` — and therefore everything the battery grades
//! from it. Nothing here touches `field.rs`: the labels come from the same
//! [`crate::field::quantise`] the E5 sampler uses.
//!
//! 0.3 adds, additively: the honesty channels on the produced `Field`
//! (support / staleness / absent / fold depth — the bucketing pass already
//! walks every record, so measuring them cannot move a golden byte), the
//! `allowed_lateness` shape knob with a watermark-governed tap
//! (`tap_governed`), and `TapShape::canonical_bytes` — the shape identity the
//! digest table keys its memo caches on.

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
    /// How far behind the watermark a record may arrive and still enter a
    /// window (stream time units; 0 = windows close exactly at `now`).
    ///
    /// The Flink `allowedLateness` seat (M4 review B1/A3/P4): records older
    /// than `watermark - allowed_lateness` can never enter a closed window —
    /// `tap_governed` excludes them with a counted metric instead of letting
    /// a past-stamped producer (experiment #8's −474.7 d factory epoch)
    /// silently reorder history. The plain `tap` never reads this field:
    /// 0.2 output bytes are 0.2 output bytes.
    pub allowed_lateness: u64,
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
            allowed_lateness: 0,
        }
    }

    /// Allow records this far behind the watermark to still reach a window.
    pub fn with_allowed_lateness(mut self, lateness: u64) -> TapShape {
        self.allowed_lateness = lateness;
        self
    }

    /// Canonical identity bytes of the shape: the shape-key for memo
    /// caches and the perspective address. Fixed-width little-endian words
    /// in field order; f64s enter as bit patterns so the encoding is a
    /// total function of the shape (NaN-safe, no float compare).
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(72);
        out.extend_from_slice(&self.window.to_le_bytes());
        out.extend_from_slice(&self.stride.to_le_bytes());
        let tag: u8 = match self.reduction {
            Reduction::Mean => 0,
            Reduction::Max => 1,
            Reduction::Last => 2,
            Reduction::Quartile => 3,
        };
        out.push(tag);
        match self.domain {
            None => out.push(0),
            Some(d) => {
                out.push(1);
                for v in [d.0, d.1, d.2, d.3] {
                    out.extend_from_slice(&v.to_bits().to_le_bytes());
                }
            }
        }
        out.extend_from_slice(&self.fidelity.to_bits().to_le_bytes());
        out.extend_from_slice(&self.allowed_lateness.to_le_bytes());
        out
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
        // No records: every cell carries the explicit absent symbol. The
        // 0.2 bytes (all-zero labels) stay, but the field is never
        // silently legible — it reports support 0 everywhere (E2/A6).
        support: vec![0u32; cells],
        staleness: vec![None; cells],
        absent: vec![true; cells],
        folded: vec![0u32; cells],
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

    // The cell of every record, resolved once. `cell_of` is a pure
    // function of the record and the domain, so bucket membership tested
    // against this table is bitwise the same set, in the same (input)
    // order, as the per-bucket filter it replaces — the goldens prove it.
    let rec_cell: Vec<usize> = records
        .iter()
        .map(|r| cell_of(r, x0, x1, y0, y1, cw, ch, grid))
        .collect();
    // Honesty channels (0.3): support = distinct records reaching a cell,
    // newest = freshest record time per cell. Both ride the walk, neither
    // feeds dir/magnitude.
    let mut support = vec![0u32; cells];
    let mut newest: Vec<Option<u64>> = vec![None; cells];
    for (i, r) in records.iter().enumerate() {
        let c = rec_cell[i];
        support[c] += 1;
        newest[c] = Some(newest[c].map_or(r.t, |t| t.max(r.t)));
    }
    let mut dir = vec![0.0f64; cells];
    let mut magnitude = vec![0.0f64; cells];
    let mut fold_depth = vec![0u32; cells];
    let bucket_count = last.t / stride + 1;
    for cell in 0..cells {
        let mut deepest = 0u32;
        let mut per_bucket = Vec::with_capacity(bucket_count as usize);
        for k in 0..bucket_count {
            let t0 = k * stride;
            let t1 = t0.saturating_add(window);
            // Records of this cell inside this bucket's window.
            let members: Vec<&TimestampedRecord> = records
                .iter()
                .enumerate()
                .filter(|(i, r)| r.t >= t0 && r.t < t1 && rec_cell[*i] == cell)
                .map(|(_, r)| r)
                .collect();
            if members.len() as u32 > deepest {
                deepest = members.len() as u32;
            }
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
        // Deepest single-bucket membership; the projected channel subtracts
        // the first record (fold DEPTH = members beyond the survivor).
        let idx = cell;
        fold_depth[idx] = deepest;
        dir[idx] = vy.atan2(vx);
        let mut m = speed(vx, vy);
        if shape.fidelity > 0.0 {
            m = (m / shape.fidelity).floor() * shape.fidelity;
        }
        magnitude[idx] = m;
    }
    let labels = field::quantise(&dir, &magnitude);
    let staleness: Vec<Option<u64>> = newest.iter().map(|n| n.map(|t| last.t - t)).collect();
    let absent: Vec<bool> = support.iter().map(|&s| s == 0).collect();
    let folded: Vec<u32> = fold_depth.iter().map(|&d| d.saturating_sub(1)).collect();
    Field {
        dir,
        magnitude,
        labels,
        domain,
        support,
        staleness,
        absent,
        folded,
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

/// What a record older than the closed line does to a governed tap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lateness {
    /// Drop it and count it (`late_dropped`). The default policy: an
    /// energy audit joins matched epochs or it reports the gap.
    Drop,
    /// Count it as superseded (`superseded`) and keep it out of the closed
    /// windows too — the re-fire it licenses belongs to the still-open
    /// edge of the stream, which a fresh ungoverned `tap` recomputes in
    /// full (the snapshot model has no in-place buckets to amend).
    Supersede,
}

/// The output of [`tap_governed`]: the field plus the closed-window ledger.
#[derive(Clone, Debug)]
pub struct GovernedTap {
    /// The tapped field over the admitted records only.
    pub field: Field,
    /// The watermark `now` it was measured against (0 when no producer is
    /// active — see [`crate::tick::Watermark::now`]).
    pub now: u64,
    /// `now - shape.allowed_lateness` (saturating): records stamped before
    /// this line could not enter the windows it produced.
    pub closed_at: u64,
    /// Past-stamped records excluded under [`Lateness::Drop`].
    pub late_dropped: u64,
    /// Past-stamped records excluded under [`Lateness::Supersede`].
    pub superseded: u64,
}

/// Tap a stream under a watermark: past-stamped records (the −474.7 d
/// shape, M4 review B1/A3) can never enter a closed window.
///
/// A record is *closed* when `t < now - allowed_lateness`, where `now` is
/// the watermark's min-over-active-producers, not the chain head and not
/// any node's wall clock. Closed records are excluded and counted — never
/// silently reordered into history. With no active producer (`now()` is
/// `None`) the governed tap degrades to the plain `tap` with zero metrics
/// — a daemon that has not heard from its producers yet must not invent a
/// closed line.
pub fn tap_governed(
    records: &[TimestampedRecord],
    shape: &TapShape,
    grid: &crate::panel::CellGrid,
    watermark: &crate::tick::Watermark,
    policy: Lateness,
) -> GovernedTap {
    let now = watermark.now().unwrap_or(0);
    let closed_at = if watermark.now().is_some() {
        now.saturating_sub(shape.allowed_lateness)
    } else {
        0
    };
    let mut late_dropped = 0u64;
    let mut superseded = 0u64;
    let kept: Vec<TimestampedRecord> = records
        .iter()
        .filter(|r| {
            if watermark.now().is_some() && r.t < closed_at {
                match policy {
                    Lateness::Drop => late_dropped += 1,
                    Lateness::Supersede => superseded += 1,
                }
                false
            } else {
                true
            }
        })
        .copied()
        .collect();
    GovernedTap {
        field: tap(&kept, shape, grid),
        now,
        closed_at,
        late_dropped,
        superseded,
    }
}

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
    fn channels_mark_heartbeats_and_holes() {
        // E2/E3: a stopped heartbeat and an untouched cell are measurable,
        // not silently legible zeros. Domain: one column band, y centered.
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        // One live cell fed until t=20; the stream then keeps ticking at
        // another cell for ten more ticks — the heartbeat stopped.
        let mut records: Vec<TimestampedRecord> = (0..=20).map(|t| rec(t, 10.0, 1.0)).collect();
        records.push(rec(30, 350.0, 1.0));
        let f = tap(
            &records,
            &TapShape::new(1, 1, Reduction::Mean).with_domain(domain),
            &grid,
        );
        let live = grid.index(0, 3);
        assert_eq!(f.support[live], 21, "sample size survives the reduction");
        assert_eq!(
            f.staleness[live],
            Some(10),
            "freshest member is 10 ticks behind the stream head"
        );
        assert!(!f.absent[live]);
        let dead = grid.index(3, 0);
        assert_ne!(dead, live);
        assert_eq!(f.support[dead], 0);
        assert!(f.absent[dead], "untouched cell carries the absent symbol");
        assert!(!f.all_absent());
    }

    #[test]
    fn fold_depth_counts_sub_stride_collapse() {
        // E1/A5: stride 10, one cell, three records inside a single bucket
        // -> two of them folded away (their sub-stride phase is gone).
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        let records = [rec(1, 10.0, 1.0), rec(2, 10.0, 2.0), rec(3, 10.0, 4.0)];
        let f = tap(
            &records,
            &TapShape::new(10, 10, Reduction::Mean).with_domain(domain),
            &grid,
        );
        let live = grid.index(0, 3);
        assert_eq!(f.folded[live], 2, "three members, one vector: depth 2");
        assert_eq!(f.support[live], 3);
        // stride 1, window 1: every bucket holds a single instant.
        let g = tap(
            &records,
            &TapShape::new(1, 1, Reduction::Mean).with_domain(domain),
            &grid,
        );
        assert!(
            g.folded.iter().all(|&d| d == 0),
            "no bucket holds two stamps"
        );
    }

    #[test]
    fn governed_tap_excludes_past_stamped_records_from_closed_windows() {
        // B1: the demo's relative-stream convention (t in seconds since
        // origin). A q2-shaped arrival stamps BELOW the stream's own
        // history; with the watermark closed past it, it must be counted
        // out, never folded into the field. Healthy records above the
        // closed line (the open tail of the view) pass through untouched.
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        let healthy: Vec<TimestampedRecord> = (20..30).map(|t| rec(t, 10.0, 1.0)).collect();
        let mut w = crate::tick::Watermark::new();
        w.ack(1, 29); // the daemon's producer acknowledged tick 29
        let mut stream = healthy.clone();
        stream.push(TimestampedRecord::new(5, 10.0, 0.0, 900.0, 0.0)); // q2 shape
                                                                       // closed_at = 29 - 9 = 20: the healthy tail is open territory, t=5
                                                                       // is a past stamp into a window that closed nine ticks ago.
        let shape = TapShape::new(10, 10, Reduction::Mean)
            .with_domain(domain)
            .with_allowed_lateness(9);
        let g = tap_governed(&stream, &shape, &grid, &w, Lateness::Drop);
        assert_eq!(g.closed_at, 20);
        assert_eq!(
            g.late_dropped, 1,
            "the past-stamped record is counted, not folded in"
        );
        assert_eq!(g.superseded, 0);
        let clean = tap(&healthy, &shape, &grid);
        assert_eq!(
            g.field.magnitude, clean.magnitude,
            "same field as the clean stream"
        );
        assert_eq!(g.field.labels.dir, clean.labels.dir);
        // Supersede keeps it out of the closed windows too — same field,
        // the metric lands in the other column (its re-fire belongs to the
        // open edge, which a fresh pull recomputes anyway).
        let s = tap_governed(&stream, &shape, &grid, &w, Lateness::Supersede);
        assert_eq!(s.superseded, 1);
        assert_eq!(s.late_dropped, 0);
        assert_eq!(s.field.magnitude, clean.magnitude);
        // Inside the grace band the late record IS admitted — and visible
        // in the mean of the bucket it joins. Stream: healthy tail 25..29
        // (v=1), a late arrival at t=24 (v=77). closed_at = 29-5 = 24.
        let shape_late = TapShape::new(4, 4, Reduction::Mean)
            .with_domain(domain)
            .with_allowed_lateness(5);
        let mut stream2: Vec<TimestampedRecord> = (25..30).map(|t| rec(t, 10.0, 1.0)).collect();
        stream2.push(TimestampedRecord::new(24, 10.0, 0.0, 77.0, 0.0));
        let g2 = tap_governed(&stream2, &shape_late, &grid, &w, Lateness::Drop);
        assert_eq!(
            g2.late_dropped, 0,
            "t=24 >= closed_at: its window has not closed yet"
        );
        let cell = grid.index(0, 3);
        // Buckets 0..7; bucket 6 ([24,28)) folds {24:77, 25..27:1} -> 20,
        // bucket 7 {28,29} -> 1, the six earlier buckets are empty means
        // (zero vectors under Mean): (20 + 1) / 8.
        assert!(
            (g2.field.magnitude[cell] - 21.0 / 8.0).abs() < 1e-12,
            "{:?}",
            g2.field.magnitude
        );
        // With zero grace the same record is closed territory: dropped,
        // and the field is the healthy one. closed_at = 29.
        let shape_now = TapShape::new(4, 4, Reduction::Mean)
            .with_domain(domain)
            .with_allowed_lateness(0);
        let g3 = tap_governed(&stream2, &shape_now, &grid, &w, Lateness::Drop);
        assert_eq!(g3.late_dropped, 5, "24..28 all sit below the closed line");
        // Only t=29 survives: buckets 0..6 empty means, bucket 7 -> 1:
        // (0*7 + 1) / 8.
        assert!((g3.field.magnitude[cell] - 1.0 / 8.0).abs() < 1e-12);
    }

    #[test]
    fn governed_tap_without_producers_degrades_to_plain_tap() {
        let grid = Layout::e5().grid;
        let domain = (0.0, -1.0, 400.0, 1.0);
        let records: Vec<TimestampedRecord> = (0..10).map(|t| rec(t, 10.0, 1.0)).collect();
        let shape = TapShape::new(4, 4, Reduction::Last)
            .with_domain(domain)
            .with_allowed_lateness(3);
        let g = tap_governed(
            &records,
            &shape,
            &grid,
            &crate::tick::Watermark::new(),
            Lateness::Drop,
        );
        assert_eq!(g.late_dropped, 0);
        assert_eq!(g.field.magnitude, tap(&records, &shape, &grid).magnitude);
    }

    #[test]
    fn canonical_bytes_identity_tracks_every_knob() {
        let a = TapShape::new(8, 2, Reduction::Mean).with_domain((0.0, 0.0, 1.0, 1.0));
        let b = TapShape::new(8, 2, Reduction::Mean).with_domain((0.0, 0.0, 1.0, 1.0));
        assert_eq!(a.canonical_bytes(), b.canonical_bytes());
        let mut moved = 0;
        for c in [
            TapShape::new(9, 2, Reduction::Mean),
            TapShape::new(8, 3, Reduction::Mean),
            TapShape::new(8, 2, Reduction::Max),
            a.with_allowed_lateness(1),
            a.with_fidelity(0.5),
            TapShape::new(8, 2, Reduction::Mean).with_domain((0.0, 0.0, 1.0, 1.0000001)),
        ] {
            if c.canonical_bytes() != a.canonical_bytes() {
                moved += 1;
            }
        }
        assert_eq!(moved, 6, "every knob must move the identity");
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
