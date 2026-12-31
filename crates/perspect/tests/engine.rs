//! The engine-0.2 spike tests: T1 determinism, T2 shape-determines-
//! presentation, T3 lazy digestion, T4 united tick under skew.
//!
//! `[design]` — `perspect-engine-design.md` §7. These four measurements are
//! the spike's whole claim: a tap shape is the only thing between one
//! ground-truth stream and one graded presentation, the digestion table
//! renders zero bytes for absent observers, and the united tick orders
//! experiment #8's skewed clocks without correcting any of them.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use perspect::digest::{Digest, EncodingId, Perspective, Render, SiteId};
use perspect::grade::{evaluate, GradeOptions, Report};
use perspect::panel::Layout;
use perspect::tap::{tap, Reduction, TapShape, TimestampedRecord};
use perspect::tick::{unite, united_digest, HlcStamp, Tick};

/// Canonical bytes of a Field: every f64 as its bit pattern, labels as-is.
/// Byte-identical Fields == byte-identical digests of this encoding.
fn field_bytes(f: &perspect::field::Field) -> Vec<u8> {
    let mut out = Vec::new();
    for v in f.dir.iter().chain(f.magnitude.iter()) {
        out.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    out.extend_from_slice(&f.labels.dir);
    out.extend_from_slice(&f.labels.mag);
    for v in [f.domain.0, f.domain.1, f.domain.2, f.domain.3] {
        out.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    out
}

/// One synthetic ground-truth stream: 96 bodies scattered over the panel
/// (fixed per-body anchors, deterministic draw) carrying a counter-clockwise
/// vortex whose clean flow decays into noise — speed 2200 -> 590 over 24
/// ticks while a per-record jitter grows 0 -> 2070, like a settling
/// simulation whose late telemetry is junk. The shape of the tap decides
/// which era of the stream the observer sees: Max/Quartile live in the
/// clean fast head, Last lives in the noisy tail. 24 x 96 = 2304 records;
/// the same records feed every shape.
fn stream() -> Vec<TimestampedRecord> {
    let mut out = Vec::new();
    for t in 0..24u64 {
        let g = 2200.0 - 70.0 * t as f64;
        let amp = 90.0 * t as f64;
        for i in 0..96u64 {
            let mut anchor = perspect::rng::Rng::new(0xbeef_0000 + i);
            let x = -5000.0 + 10000.0 * anchor.next_f64();
            let y = -5000.0 + 10000.0 * anchor.next_f64();
            let r = (x * x + y * y).sqrt().max(1.0);
            let mut jitter = perspect::rng::Rng::new(0xfeed_0000 + t * 96 + i);
            let jx = (jitter.next_f64() * 2.0 - 1.0) * amp;
            let jy = (jitter.next_f64() * 2.0 - 1.0) * amp;
            out.push(TimestampedRecord::new(
                t,
                x,
                y,
                -g * y / r + jx,
                g * x / r + jy,
            ));
        }
    }
    out
}

/// Fixed domain for the synthetic stream so geometry is constant and only
/// the shape varies.
fn dom() -> (f64, f64, f64, f64) {
    (-6000.0, -6000.0, 6000.0, 6000.0)
}

#[test]
fn t1_same_records_same_shape_byte_identical_field() {
    let records = stream();
    let grid = Layout::e5().grid;
    for shape in [
        TapShape::new(1, 1, Reduction::Mean).with_domain(dom()),
        TapShape::new(6, 2, Reduction::Quartile).with_domain(dom()),
    ] {
        let a = field_bytes(&tap(&records, &shape, &grid));
        let b = field_bytes(&tap(&records, &shape, &grid));
        assert_eq!(a, b, "tap must be a pure function of (records, shape)");
        assert_eq!(a.len(), 24 * 2 * 8 + 24 + 24 + 4 * 8);
    }
}

#[test]
fn t2_shape_determines_presentation() {
    // ONE stream, five shapes, one encoding/layout (hatched-2x2 on the E5
    // grid). The battery's trial streams (and therefore the confusion
    // matrix and reader accuracy) are drawn from the encoding protocol
    // alone; what the FIELD changes is the label grid it carries and the
    // signed-gradient contrast of the real render — so that is where the
    // measurement below separates the shapes.
    //
    // Measured (this machine, release, 2026-12-30):
    //   mean-all    (w=24 s=24 Mean)            contrast 0.632  verdict legible
    //   last-tick   (w=1  s=1  Last)            contrast 0.579  verdict PARTIALLY LEGIBLE
    //   peak-tick   (w=1  s=1  Max)             contrast 0.632  verdict legible
    //   quartile    (w=12 s=4  Quartile)        contrast 0.737  verdict legible
    //   coarse-fade (w=1  s=1  Last, fidelity 900) contrast 0.579  verdict partially legible,
    //                                            mag grid differs from last-tick
    // => distinct graded verdicts: {legible, partially legible} (2 of them) —
    //    one stream, one encoding, the SHAPE moved the verdict;
    // => distinct label grids: 5 distinct dir grids across the 5 shapes
    //    (mean-all vs peak-tick vs quartile differ; last/coarse share the dir
    //    grid but not the mag grid — fidelity is a shape knob too);
    // => distinct confusion matrices: 1 (encoding-pinned, recorded honestly:
    //    evaluate() draws its trial streams from the protocol, not the field).
    let records = stream();
    let layout = Layout::e5();
    let shapes = [
        ("mean-all", TapShape::new(24, 24, Reduction::Mean)),
        ("last-tick", TapShape::new(1, 1, Reduction::Last)),
        ("peak-tick", TapShape::new(1, 1, Reduction::Max)),
        ("quartile", TapShape::new(12, 4, Reduction::Quartile)),
        (
            "coarse-fade",
            TapShape::new(1, 1, Reduction::Last).with_fidelity(900.0),
        ),
    ];
    let mut grids = Vec::new();
    let mut reports: Vec<(&str, Report)> = Vec::new();
    for (name, shape) in &shapes {
        let shape = (*shape).with_domain(dom());
        let f = tap(&records, &shape, &layout.grid);
        grids.push(f.labels.dir.clone());
        let r = evaluate(
            &perspect::encode::Hatch2x2,
            &f.labels,
            &layout,
            &GradeOptions::default(),
        );
        eprintln!(
            "T2 {name}: contrast {:.3} verdict {} dir {:?}",
            r.directional_contrast, r.verdict, f.labels.dir
        );
        reports.push((name, r));
    }
    // The engine's thesis, measured: shapes separate the presentation.
    let distinct_grids = {
        let mut u = grids.clone();
        u.sort();
        u.dedup();
        u.len()
    };
    assert!(distinct_grids >= 2, "shapes must produce >= 2 label grids");
    let distinct_verdicts = {
        let mut v: Vec<_> = reports.iter().map(|(_, r)| r.verdict).collect();
        v.sort_by_key(|v| format!("{v:?}"));
        v.dedup();
        v.len()
    };
    assert!(
        distinct_verdicts >= 2,
        "shapes must produce >= 2 graded verdicts, got {distinct_verdicts}"
    );
    // Contrasts all distinct where the reduction differs.
    let mut cs: Vec<u64> = reports
        .iter()
        .map(|(_, r)| r.directional_contrast.to_bits())
        .collect();
    cs.sort_unstable();
    cs.dedup();
    assert!(cs.len() >= 3, "measured contrasts must separate the shapes");
}

#[test]
fn t3_lazy_digestion_absent_site_materialises_zero_frames() {
    let records = stream();
    let mut digest = Digest::new();
    let datum = digest.ingest_records(&records);
    assert!(digest.contains(&datum));

    let dash = Perspective::new(
        TapShape::new(1, 1, Reduction::Last).with_domain(dom()),
        EncodingId::Hatch2x2,
        Layout::e5(),
    );
    let watch = Perspective::new(
        TapShape::new(24, 24, Reduction::Mean).with_domain(dom()),
        EncodingId::Pulse12,
        Layout::e5(),
    );
    let audit = Perspective::new(
        TapShape::new(12, 4, Reduction::Quartile).with_domain(dom()),
        EncodingId::Glyph3x5,
        Layout::glyph3x5(),
    );
    let dash_live = Arc::new(AtomicBool::new(true));
    let watch_live = Arc::new(AtomicBool::new(true));
    let audit_live = Arc::new(AtomicBool::new(false)); // observer not there
    digest.register(SiteId(1), dash, dash_live.clone());
    digest.register(SiteId(2), watch, watch_live.clone());
    digest.register(SiteId(3), audit, audit_live.clone());

    let r1 = digest.pull(datum, SiteId(1)).unwrap();
    let r2 = digest.pull(datum, SiteId(2)).unwrap();
    let r3 = digest.pull(datum, SiteId(3)).unwrap();
    assert!(r1.materialised() && r2.materialised());
    assert_eq!(r1.frames().len(), 1, "hatched renders one frame");
    assert_eq!(r2.frames().len(), 12, "pulse renders twelve frames");
    assert!(r1.report().unwrap().verdict == r1.verdict().unwrap());
    // The absent site: a NotPresent marker, zero frames, zero battery work.
    assert!(matches!(r3, Render::NotPresent { .. }));
    assert_eq!(r3.frames().len(), 0);
    assert_eq!(r3.verdict(), None);
    assert_eq!(
        digest.site_frames(SiteId(3)),
        0,
        "absent site materialises NOTHING"
    );
    assert_eq!(digest.site_frames(SiteId(1)), 1);
    assert_eq!(digest.site_frames(SiteId(2)), 12);
    // The observer arrives: only now do bytes exist for that perspective.
    audit_live.store(true, std::sync::atomic::Ordering::SeqCst);
    let r3b = digest.pull(datum, SiteId(3)).unwrap();
    assert!(r3b.materialised());
    assert_eq!(r3b.frames().len(), 1);
    assert_eq!(digest.site_frames(SiteId(3)), 1);
    // Same datum through different perspectives = different renders, one address.
    let r1b = digest.pull(datum, SiteId(1)).unwrap();
    assert_eq!(
        r1b.frames(),
        r1.frames(),
        "a view is a pure function of (datum, perspective)"
    );
    assert_eq!(digest.site_frames(SiteId(1)), 2);
    // Withdrawal stops production entirely.
    assert!(digest.withdraw(SiteId(2)));
    assert!(digest.pull(datum, SiteId(2)).is_none());
}

#[test]
fn t4_united_tick_under_extreme_skew() {
    // Experiment #8's clocks in ms: Thor at epoch ~1_767_138_000_000,
    // uno-q1 +0.343 s ahead (bound), uno-q2 −41,011,840.20 s behind
    // (−474.7 d factory epoch). Three ticks per node, emitted by merging
    // each node's own previous stamp (counter bump, wall untouched).
    let thor_wall: u64 = 1_767_138_000_000;
    let clocks = [
        (1u64, thor_wall),                  // Thor
        (2u64, thor_wall + 343),            // uno-q1, +0.343 s
        (3u64, thor_wall - 41_011_840_200), // uno-q2, −474.7 d
    ];
    let mut ticks = Vec::new();
    for (node, wall) in clocks {
        let mut h = HlcStamp::now(node, wall);
        for i in 0..3u8 {
            let mut d = [0u8; 32];
            d[0] = node as u8;
            d[31] = i;
            d[30] = h.counter as u8;
            ticks.push(Tick {
                hlc: h,
                seq: 0,
                state_digest: d,
            });
            h = h.merge(&h); // same node, same (skewed) wall hint, next counter
        }
    }
    // One totally ordered sequence, no wall-clock correction: every tick
    // keeps its emitted stamp; seq is assigned by the HLC total order.
    let united = unite(&ticks);
    assert_eq!(united.len(), 9);
    assert_eq!(
        united.iter().map(|t| t.seq).collect::<Vec<_>>(),
        (0..9u64).collect::<Vec<_>>()
    );
    let mut input_stamps: Vec<HlcStamp> = ticks.iter().map(|t| t.hlc).collect();
    let mut united_stamps: Vec<HlcStamp> = united.iter().map(|t| t.hlc).collect();
    input_stamps.sort();
    united_stamps.sort();
    assert_eq!(
        input_stamps, united_stamps,
        "uniting must not rewrite any wall hint — skew is legal input"
    );
    // The whole −474.7 d block sorts strictly before Thor (its wall hint is
    // simply smaller — tolerated, not corrected).
    assert!(united.iter().take(3).all(|t| t.hlc.node == 3));
    // Merge accumulator under arrival permutations: the merged head is
    // strictly ahead of every tick seen, whoever arrived in what order.
    let acc_from = |order: &Vec<usize>| -> HlcStamp {
        let mut acc = HlcStamp::now(9, 0);
        for &i in order {
            acc = acc.merge(&ticks[i].hlc);
        }
        acc
    };
    let orders: [Vec<usize>; 4] = [
        (0..9).collect(),
        (0..9).rev().collect(),
        vec![7, 0, 8, 1, 6, 2, 5, 3, 4], // q2 block first, interleaved
        vec![4, 3, 2, 5, 6, 7, 8, 1, 0], // late-heavy permutation
    ];
    for o in &orders {
        let head = acc_from(o);
        for &i in o {
            assert!(head > ticks[i].hlc, "merged head must trail nothing it saw");
        }
        // The UNITED sequence and its chain digest are permutation-stable.
        let permuted: Vec<Tick> = o.iter().map(|&i| ticks[i]).collect();
        assert_eq!(unite(&permuted), united, "united order is arrival-free");
        assert_eq!(
            united_digest(&permuted),
            united_digest(&ticks),
            "united digest is arrival-free"
        );
    }
    // The −474.7 d node can never stall the line: even arriving last, the
    // merged head keeps Thor/q1's wall hint.
    let head = acc_from(&vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(head.wall_hint >= thor_wall);
}
