//! The 0.3 canary: every byte the E6 acceptance and the engine proofs pin
//! must survive the 0.3 additions unchanged. Recorded 2026-12-31 on the
//! published 0.2.0 tree (before any 0.3 edit) and re-asserted after: the
//! law "an optimization that moves a digest is a different universe"
//! operationalized for the whole engine surface, not just the lab digest.
//!
//! The values below are sha256 over canonical bytes of: the five T2-shape
//! Fields of the engine.rs stream (dir+magnitude+labels+domain, exactly
//! the T1 field_bytes encoding), the full report vectors of the three E5
//! encodings on the mean-all field, and the three Digest pull renders.

use perspect::digest::{Digest, EncodingId, Perspective, Render, SiteId};
use perspect::encode::e5_encodings;
use perspect::grade::{evaluate, GradeOptions};
use perspect::panel::Layout;
use perspect::tap::{tap, Reduction, TapShape, TimestampedRecord};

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

fn dom() -> (f64, f64, f64, f64) {
    (-6000.0, -6000.0, 6000.0, 6000.0)
}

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

fn sha(bytes: &[u8]) -> String {
    // The crate's own content address: sha256 of the bytes.
    let mut d = Digest::new();
    d.ingest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

const GOLD_FIELDS: [&str; 5] = [
    "a2517c91fac8dc8712622220becbed0a8aa8b2be42f6ed1fbe08a9f551d6a6fd",
    "9762cb654c679631194dc75e5586a8e223bc1212cf59c191d0fe3dbc9bcd3521",
    "35477e8adddea0e7fed53c8142b92f0d4cffd4a93e68653e12eb27657076f217",
    "1acec884d845a465bed876167e20e64d3de61a22548fd508d07615cf24146208",
    "8f13d60e3aeb804cfca080be78ebf3ec079def103be65746c90b843a1e866226",
];

const GOLD_REPORTS: [(&str, &str); 3] = [
    (
        "threshold",
        "189824fdd3e9fbddd8e0765a99a81131cd5b093314020e70d5a0bcc3de86c251",
    ),
    (
        "hatched-2x2",
        "f89849f6e1f897ee3c29d66e8c57821f3ab3a75c1450b0fd8826db7f82d2990f",
    ),
    (
        "pulse12",
        "f60d8ffa681beef6df2e4796662ed1bd30a867a78c4abe88102a9514ea1e3367",
    ),
];

const GOLD_PULLS: [&str; 3] = [
    "ad37cfbef7f2be1d82bd5b74a6953fc02c53cf10307cd83eed556b3ec2cdb041",
    "16813645125450c334aa33df95261ca55db2b5ab8493d3fa8e3ca6a35f83adbd",
    "cb1268f0fcc17bc5570b317f22708e0819cc870fffe0f061cd1ce3f878b72b62",
];

#[test]
fn golden_fields_unchanged() {
    let records = stream();
    let grid = Layout::e5().grid;
    let shapes = [
        TapShape::new(24, 24, Reduction::Mean).with_domain(dom()),
        TapShape::new(1, 1, Reduction::Last).with_domain(dom()),
        TapShape::new(1, 1, Reduction::Max).with_domain(dom()),
        TapShape::new(12, 4, Reduction::Quartile).with_domain(dom()),
        TapShape::new(1, 1, Reduction::Last)
            .with_domain(dom())
            .with_fidelity(900.0),
    ];
    for (i, shape) in shapes.iter().enumerate() {
        assert_eq!(
            sha(&field_bytes(&tap(&records, shape, &grid))),
            GOLD_FIELDS[i],
            "T2-shape field {i} moved — goldens never move"
        );
    }
}

#[test]
fn golden_reports_unchanged() {
    let records = stream();
    let layout = Layout::e5();
    let f = tap(
        &records,
        &TapShape::new(24, 24, Reduction::Mean).with_domain(dom()),
        &layout.grid,
    );
    let mut seen = 0;
    for enc in e5_encodings() {
        let r = evaluate(enc.as_ref(), &f.labels, &layout, &GradeOptions::default());
        let mut b = Vec::new();
        for v in [
            r.stroke_coverage,
            r.directional_contrast,
            r.directional_contrast_clean,
            r.info_bits_per_frame,
            r.accuracy,
            r.accuracy_own,
            r.mag_accuracy.unwrap_or(f64::NAN),
        ] {
            b.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        b.extend_from_slice(&r.frames.to_le_bytes());
        b.extend_from_slice(&r.trials.to_le_bytes());
        for row in r.confusion {
            for c in row {
                b.extend_from_slice(&c.to_le_bytes());
            }
        }
        for (name, gold) in GOLD_REPORTS {
            if name == r.encoding {
                assert_eq!(sha(&b), gold, "report bytes moved for {name}");
                seen += 1;
            }
        }
    }
    assert_eq!(seen, 3);
}

#[test]
fn golden_pull_renders_unchanged_through_the_caches() {
    // The 0.3 memo + ladder caches must produce EXACTLY the 0.2 bytes:
    // the pull-render hash covers every frame row and two report floats.
    let records = stream();
    let mut d = Digest::new();
    let datum = d.ingest_records(&records);
    let ps = [
        Perspective::new(
            TapShape::new(1, 1, Reduction::Last).with_domain(dom()),
            EncodingId::Hatch2x2,
            Layout::e5(),
        ),
        Perspective::new(
            TapShape::new(24, 24, Reduction::Mean).with_domain(dom()),
            EncodingId::Pulse12,
            Layout::e5(),
        ),
        Perspective::new(
            TapShape::new(12, 4, Reduction::Quartile).with_domain(dom()),
            EncodingId::Glyph3x5,
            Layout::glyph3x5(),
        ),
    ];
    for (i, p) in ps.iter().enumerate() {
        d.register(
            SiteId(i as u64 + 1),
            *p,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        );
        let r = d.pull(datum, SiteId(i as u64 + 1)).unwrap();
        let mut b = Vec::new();
        if let Render::View { frames, report, .. } = &r {
            for fr in frames {
                for w in fr.rows() {
                    b.extend_from_slice(&w.to_le_bytes());
                }
            }
            for v in [report.directional_contrast, report.accuracy_own] {
                b.extend_from_slice(&v.to_bits().to_le_bytes());
            }
        }
        assert_eq!(sha(&b), GOLD_PULLS[i], "pull render {i} moved");
        // And a second pull (cache hit) is byte-identical to the first.
        let r2 = d.pull(datum, SiteId(i as u64 + 1)).unwrap();
        if let (Render::View { frames: f1, .. }, Render::View { frames: f2, .. }) = (&r, &r2) {
            assert_eq!(f1, f2);
        } else {
            panic!("view expected");
        }
    }
    assert_eq!(d.gate_builds(), 3, "one ladder per perspective");
    assert_eq!(d.taps_computed(), 3, "one tap per (datum, view)");
}
