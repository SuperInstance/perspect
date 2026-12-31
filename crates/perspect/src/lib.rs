#![forbid(unsafe_code)]
#![warn(missing_docs)]
//! `perspect` — perspectives as measurable values.
//!
//! A *perspective* is what an observer can actually see: a window onto the
//! world (`Layout` — which cells, at what pixel geometry) plus an
//! encoding (`CellEncoding` — how the state in those cells becomes lit
//! pixels). `perspect` grades perspectives instead of decorating with
//! them: coverage, information per frame, reader accuracy, gradient
//! contrast, a verdict — **decorative / partially legible / legible**.
//!
//! It grew out of `spasim-matrix` (E5), which asked whether a real `spasim`
//! vector field was legible on the 8 x 13 matrix; the field sampler, the
//! three encodings, the reader protocol and the verdict rule are E5's,
//! ported faithfully (see `RESULTS-E6.md` in the repository root for the
//! reproduction of E5's published numbers). What `perspect` adds:
//!
//! * geometry as data — cells of 3 x 3 and 3 x 5 pixels, panels of any size,
//!   so the geometry law ("eight classes in four bits top out at Hamming
//!   distance 2") can be *measured* instead of stated;
//! * the magnitude channel — E5 graded direction only, which hid
//!   `threshold`'s one faithful bit;
//! * a battery that runs on any field you bring, at any noise level.
//!
//! # The one-minute version
//!
//! ```
//! use perspect::field::{self, Sample};
//! use perspect::encode::Hatch2x2;
//! use perspect::grade::{evaluate, GradeOptions};
//! use perspect::panel::Layout;
//!
//! // Eight points on a ring, each moving along the tangent.
//! let samples: Vec<Sample> = (0..8).map(|i| {
//!     let phi = 2.0 * core::f64::consts::PI * i as f64 / 8.0;
//!     Sample {
//!         x: 4000.0 * phi.cos(),
//!         y: 4000.0 * phi.sin(),
//!         vx: -4000.0 * phi.sin(),
//!         vy: 4000.0 * phi.cos(),
//!     }
//! }).collect();
//!
//! let layout = Layout::e5();                       // 4 x 6 cells of 2 x 2 on the 8 x 13 panel
//! let bandwidth = field::default_bandwidth(&samples, &layout.grid);
//! let f = field::build(&samples, bandwidth, &layout.grid);
//! let report = evaluate(&Hatch2x2, &f.labels, &layout, &GradeOptions::default());
//!
//! println!("{}: accuracy {:.3}, verdict {}", report.encoding, report.accuracy_own, report.verdict);
//! ```
//!
//! # Evidence labels
//!
//! Numbers in the reports carry E5's epistemic tags: `[real]` for data
//! read out of the actual `spasim` universe, `[design]` for the sampling,
//! encodings and metrics, `[unverified]` for the human judgement that has
//! not been made.

pub mod encode;
pub mod field;
/// Intra-agent digestion: a content-addressed registry (private sha256)
/// where one datum enters once, registers as different perspectives in
/// different sites, and materialises renders only for present observers —
/// each render carrying its `grade` verdict as the gate. `[design]` —
/// engine-0.2 spike, `perspect-engine-design.md` §3.4/§7.
pub mod digest;
pub mod glyph;
pub mod grade;
pub mod noise;
pub mod panel;
pub mod reader;
pub mod rng;
pub mod sheet;
/// Shaped taps: timestamped ground-truth records -> the existing `Field`
/// pipeline. The shape of the tap (window, stride, reduction, domain,
/// fidelity) determines the presentation of the flow. `[design]` —
/// engine-0.2 spike, §3.3/§7.
pub mod tap;
/// The united tick: HLC stamps, a skew-tolerant total order, and a
/// hash-chained sequence digest — one timeline for all observers, no
/// wall-clock authority. `[design]` — engine-0.2 spike, §3.1/§7.
pub mod tick;

pub use encode::{CellEncoding, Glyph3x5, Hatch2x2, Hatch3x3, Pulse12, Threshold};
pub use field::{Field, Labels, Sample};
pub use grade::{evaluate, GradeOptions, Report, Verdict};
pub use panel::{CellGrid, Frame, Layout, Panel};

/// The per-pixel bit-flip probability of the default battery (E5's).
pub const NOISE_LEVEL: f64 = grade::NOISE;
