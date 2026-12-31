# perspect

**Perspectives as measurable values.** A perspective is what an observer
can actually see — a window onto the world, plus the encoding that turns
state into lit pixels. `perspect` grades perspectives instead of guessing
at them: coverage, information per frame, reader accuracy, gradient
contrast, and a verdict — **decorative / partially legible / legible**.

It grew out of [`spasim-matrix`](https://github.com/SuperInstance/spasim-matrix)
(E5), which asked whether a real vector field from the
[`spasim`](https://crates.io/crates/spasim) universe was legible on an
8×13 matrix. E5's answer was one field, one noise level, three encodings.
`perspect` is that instrument rebuilt as a library — and it *reproduces E5
bit-exactly* before generalizing it: the same field, the same numbers, the
same confusion matrix, cell for cell (see `RESULTS-E6.md`, E6.0).

```
encoding     panel   px/frame  d-min   own acc  verdict
hatched-2x2  8×13    104       2       0.865    partially legible
hatch3x3     12×18   216       4       0.968    legible
glyph3x5     12×30   360       5       0.996    legible
```

That is the geometry law, measured: noise tolerance is bought with pixels,
and the accuracy you buy follows the alphabet's minimum Hamming distance —
2, 4, 5 across the three rows.

## The engine (0.2)

0.1 measured a perspective once, offline. 0.2 is the runtime around the
instrument — three invariants:

- **Viewpoint-free kernel (I1).** A `Tick` carries world state and its
  digest only — no cameras, no traces, no per-observer state. A server that
  never computes a viewpoint can neither leak one nor pay per observer.
- **United tick (I2).** One hash-chained HLC sequence for all observers;
  `tick::unite` orders skew without correcting it (experiment #8's −474.7 d
  factory epoch is legal input) and `united_digest` is arrival-free.
- **Legibility gate (I3).** No perspective renders unmeasured: every frame
  a `Digest::pull` materialises rides its battery report, and a site whose
  presence handle is closed materialises zero frames.

The workspace now has a third crate: **`perspect-runtime` 0.3.0** is the daemon
that connects this engine to live ground-truth streams — it tails `box-state`
and JSON-lines sources (restart-safe: persisted tail offsets with rotation
checks), appends united ticks to a hash-chained tape (O(1) cached-head
appends), and writes frames only for observers whose presence file is fresh.
A `touch STOP` halts a run cleanly — std signals need a dependency, so the
family's STOP-file convention stands in. Its 0.3.0 (tag `runtime-v0.3.0`)
drinks from the new engine, opt-in and byte-compatible for every 0.2 config:
jsonl tails carry a live `tick::Watermark` and an `allowed_lateness` arrival
gate (past-stamped records refused-at-the-door with a tape metric — the
−474.7 d shape, handled), and `risk_fields = on` sites publish the engine's
per-frame `FrameRisk` beside the unchanged verdict. `perspect-lab` 0.3.0 (tag
`lab-v0.3.0`) ships the three new-channel demos. See
`crates/perspect-runtime/README.md`.

Ground-truth streams are tapped on demand — the `TapShape` (window, stride,
reduction, domain, fidelity) determines the presentation of the flow.
Renders are last-mile, and only for observers that are there:

```rust
use perspect::digest::{Digest, EncodingId, Perspective, Render, SiteId};
use perspect::panel::Layout;
use perspect::tap::{Reduction, TapShape, TimestampedRecord};
use std::sync::{atomic::AtomicBool, Arc};

let records: Vec<TimestampedRecord> = your_ground_truth_stream();
let mut digest = Digest::new();
let datum = digest.ingest_records(&records);   // ONE address (sha256), once

digest.register(SiteId(1), Perspective::new(    // human dashboard: smooth read
    TapShape::new(150, 30, Reduction::Mean),
    EncodingId::Hatch2x2, Layout::e5()), Arc::new(AtomicBool::new(true)));
digest.register(SiteId(2), Perspective::new(    // watcher: event-shaped
    TapShape::new(1, 1, Reduction::Last),
    EncodingId::Hatch2x2, Layout::e5()), Arc::new(AtomicBool::new(true)));
digest.register(SiteId(3), Perspective::new(    // auditor: not there tonight
    TapShape::new(360, 120, Reduction::Quartile),
    EncodingId::Glyph3x5, Layout::glyph3x5()), Arc::new(AtomicBool::new(false)));

assert!(matches!(digest.pull(datum, SiteId(3)),
    Some(Render::NotPresent { .. })));          // zero frames, zero battery work
if let Some(Render::View { frames, report, .. }) = digest.pull(datum, SiteId(1)) {
    println!("{} frames — {} (acc {:.3})",
             frames.len(), report.verdict, report.accuracy_own); // the gate rides along
}
```

The lab makes it visible on real data — `perspect-lab digest`, `players`,
`tick` print per-site verdicts, the absent site's zero-frames counter, and
the geometry price list, measured (`crates/perspect-lab/src/engine.rs`).
## The engine (0.3): the gate measures the data too

0.2 proved the gate certifies the **channel** — and an M4 adversarial
review (fleet, 2026-12-31) put its finger on the hole that left: a channel
verdict says nothing about an empty window, a stale cell, or a frame whose
stride folded the signal away. 0.3 closes the adoption list that triage
produced, entirely additively — every 0.2 golden byte, the E5 reproduction
and the pinned pipeline digest survived unchanged (`tests/golden_watch.rs`
pins the whole pre-0.3 byte surface by sha256):

- **The ladder is graded once per perspective, not per pull.**
  `grade::Ladder` runs the 32 + 64-field protocol for one
  (encoding, layout, noise); `Digest::pull` reuses it via a cache keyed by
  `Perspective::address()` (`invalidate_gate` for the manual seam). One
  battery per distinct registration, and `grade::measure` + the cached
  ladder produce reports bit-identical to `evaluate` (pinned by test and
  by `golden_reports_unchanged`).
- **Fields carry sample sizes now.** `Field.support`, `staleness`,
  `absent` and `folded` are parallel channels the tap fills for free on
  the walk it already does: an empty window carries the **explicit absent
  symbol** instead of grading trivially fine, per-cell statistics and
  e-values have their `n` back, and sub-stride fold depth is measured per
  cell — so an aliased field can no longer be *silently* legible.
- **Per-frame risk in O(cells).** `grade::FrameRisk::assess(report, field,
  shape)` reports the confusion-margin fraction, absent fraction, max
  staleness, support floor and an alias warning — the numbers a consumer
  needs to refuse a frame the channel verdict alone would license.
- **Watermark-as-now.** `tick::Watermark` defines `now` as the **min over
  active producers** of their last acknowledged tick (not the chain head,
  not any wall clock); `TapShape::allowed_lateness` +
  `tap::tap_governed` + `tick::admit`/`ingest` give past-stamped records
  (experiment #8's −474.7 d shape) two legal fates — dropped-with-metric
  or superseded — and never silent entry into a closed window. T4's
  permutation-stability proofs still stand, unmodified, beside the new
  `t4b_closed_window_excludes_past_stamped_records`.
- **M shapes = M computations.** `Digest` memoizes taps by
  (datum, view key): sites sharing a shape on a datum share one tap, and
  sites sharing a perspective share one ladder. Output bytes are
  unchanged by construction — the functions are pure.
- **Retention.** Entries are pin-refcounted (`ingest` pins,
  `release_datum`/`retain_datum`/`gc`): a datum absent from every live
  perspective becomes evictable. The tape one floor up is
  append-only by law — its bound is snapshot/checkpoint compaction
  anchored by a fleet-cert attestation of the head it replaces, never a
  forgotten prefix.

**Determinism, scoped to the test that proves it.** `t1b` runs the field
pipeline in a *second process* over fresh stdin (canonical record bytes)
and demands a bit-identical digest; `golden_watch` and the E5 acceptance
additionally passed on a second toolchain (1.99 vs 1.100.1) on this box.
The label path contains libm calls (`exp`, `atan2`, `sqrt`), so the claim
is **byte-identical for a pinned toolchain**, cross-process, cross-run —
machine-universal claims would need the cross-arch probe, which is
honestly still open. The claim follows the test, never ahead of it.

**What the adoption triage deferred (not oversights — calls):**
server-side capability-scoped taps and per-producer hash chains (both
0.4+), the full Nyquist-aware anti-alias certification (the support +
fold channels *detect* collapse; stride warnings against the producer's
real rate stay open), reconciliation/interpolation policy, and any
human-subject "need" model.

## What a render proves (attestation, honestly scoped)

A `(tick, perspective)` replay proves what the perspective **computed** at
that tick — content-addressed inclusion of `state_digest` plus a
deterministic recompute, verifiable by anyone holding the tape and the
address. It does **not** prove what anyone was **shown**: shown-ness is an
observation about a physical display and a mind, and needs its own witness
(fleet-evidence's display-log line — separate tech, separate claim). The
0.1-era design note's "players can prove what they were shown, without
the server having computed it" was unsound as written (M4 review A11, and
the "attestation trilemma" built on it is a false premise: presence gates
*whether* frames exist, never *what they are* — T3 keeps views
byte-identical across pulls, so the trilemma's second horn does not bite).

## Who this is for

**Agent developers** — anyone choosing an observation function for partial
observability. The battery tells you what a policy *can* learn through an
encoding before you spend a training run on it: the confusion matrix is the
error structure your learner inherits; the `own acc` column is its ceiling.
Don't train on decorative observations.

**Panel and device engineers** — tiny displays (LED matrices, badges, HUDs)
carrying real telemetry. The noise sweep is the ageing/PWM sensitivity
analysis: `hatched-2x2` falls off a cliff (legible at 2% per-pixel flips,
decorative by 15%) while `pulse12`'s duty-cycle redundancy stays legible to
15% — pick your encoding against *your* channel, not against a headline
number. The geometry table is your panel-size purchase order.

**The fleet** — this ecosystem's edge tooling. `csfl-sync` recipes are
encodings on a wire; `plato-tile-encoder` tile codes are perspectives; the
same battery grades them all. The long thread is the design note's thesis:
*the universe is the embedding, the perspective is an address, the mind is
an index* — and a perspective worth holding is one measured to be legible.

## Quickstart

The library has no dependencies; the lab drives the real `spasim` universe.

```console
$ cargo test                                   # 156 tests (0.3 family): engine 86 incl. E5 acceptance, T1–T4b + golden_watch, lab 16, runtime 54
$ cargo run --release -p perspect-lab -- e5     # the E5 reproduction
$ cargo run --release -p perspect-lab -- noise-sweep
$ cargo run --release -p perspect-lab -- fields
$ cargo run --release -p perspect-lab -- geometry
$ cargo run --release -p perspect-lab -- sheet # out/contact-sheet.ppm
$ cargo run --release -p perspect-lab -- digest   # engine demo: one real fleet stream,
$                                                 # 3 perspectives, 1 absent observer
$ cargo run --release -p perspect-lab -- players  # engine demo: one tick, three geometries
$ cargo run --release -p perspect-lab -- tick     # engine demo: exp #8 clocks, united live
$ cargo run --release -p perspect-lab -- absent    # 0.3 demo: the fleet tape goes quiet —
$                                                  # support/staleness/absent, honestly drawn
$ cargo run --release -p perspect-lab -- risk      # 0.3 demo: FrameRisk catches the fold
$                                                  # the channel gate passes as legible
$ cargo run --release -p perspect-lab -- watermark # 0.3 demo: the −474.7 d record, refused
$ cargo run --release -p perspect-runtime -- check --config crates/perspect-runtime/example/runtime.conf
$                                                 # the daemon: validate the plan, probe every stream
$ cargo run --release -p perspect-runtime -- run   --config crates/perspect-runtime/example/runtime.conf --cycles 3
$                                                 # ticks -> tape, frames -> present sites only
$ cargo run --release -p perspect-runtime -- tape-verify <tape.jsonl>
$ python3 tools/gen_results.py                  # regenerates RESULTS-E6.md
```

Grade an encoding against your own samples in ~15 lines:

```rust
use perspect::field::{self, Sample};
use perspect::encode::Hatch2x2;
use perspect::grade::{evaluate, GradeOptions};
use perspect::panel::Layout;

// Any (x, y, vx, vy) points: sim states, radio traffic, sensor deltas.
let samples: Vec<Sample> = your_samples();

let layout = Layout::e5();
let bandwidth = field::default_bandwidth(&samples, &layout.grid);
let f = field::build(&samples, bandwidth, &layout.grid);
let report = evaluate(&Hatch2x2, &f.labels, &layout, &GradeOptions::default());
println!("{}: {} (accuracy {})", report.encoding, report.verdict, report.accuracy_own);
```

Different question, same instrument:

```rust
// How does legibility decay as the panel ages?
let mut opts = GradeOptions::default();
opts.noise = 0.15;
let r = evaluate(&Hatch2x2, &f.labels, &layout, &opts);   // -> 0.618, decorative

// Does a bigger panel fix it?
let r = evaluate(&Hatch3x3, &f.labels, &Layout::hatch3x3(), &GradeOptions::default());
```

## The battery

One `evaluate` call measures, per encoding, against a labelled field:

| metric | meaning |
|---|---|
| `frames` | frames the encoding needs per field state |
| `stroke_coverage` | fraction of panel pixels lit, averaged over frames |
| `info_bits_per_frame` | field state the encoding can carry per frame |
| `accuracy` | 8-class direction accuracy of a nearest-centroid reader, trained on 32 clean random fields, tested on 64 noisy ones |
| `accuracy_own` | the same against the classes the encoding can express |
| `mag_accuracy` | magnitude accuracy against the groups it can express — the channel E5 never graded |
| `directional_contrast` | agreement of true vs decoded adjacent-cell gradients, signed so a global inversion is penalised |
| `directional_contrast_clean` | the same with noise off — separates the encoding's loss from the channel's |
| `verdict` | **legible**: ≥70% own classes *and* ≥0.60 contrast; **partially legible**: one; **decorative**: neither |

The reader protocol, the seeds, the draw order and the verdict rule are
E5's, unchanged — that is what makes E6.0 an acceptance test rather than a
vibe. `GradeOptions` parameterizes noise, trial counts and seeds; nothing
else moves.

## Measured highlights

From `RESULTS-E6.md` (regenerate any time; every number is deterministic):

- **E6.0 — the reproduction.** E5's whole published table and confusion
  matrix reproduce exactly. The instrument generalizes *because* it first
  regenerates.
- **E6.1 — alphabet distance is the noise budget.** `hatched-2x2` (d=2):
  1.000 → 0.865 → 0.618, decorative by 15% noise. `hatch3x3` (d=4):
  decorative only at 20%. `glyph3x5` (d=5): *still legible at 20%*. And
  `pulse12` — no distance at all, but massively redundant duty cycles —
  legible to 15%. Two noise strategies: buy distance with pixels, or
  redundancy with frames.
- **E6.2 — the verdict generalizes across real fields.** Twin
  counter-rotating rings, an incoherent scatter, an approaching duel: all
  legible to `hatched-2x2` (contrast 0.605–0.789). E5's friendly ring,
  at 0.579, was the *worst* of the four cases for hatching.
- **E6.3 — the geometry law, as a purchase.** Distance 2→4→5 for
  104→216→360 pixels buys 0.865→0.968→0.996 accuracy; delivered bits
  62.2→69.7→71.7 against a 72-bit ceiling. The first doubling buys most
  of what there is; the last one buys almost nothing.
- **`threshold` was never useless.** Its magnitude channel reads at 0.997
  at 5% noise — a nearly perfect 1-bit magnitude map, direction-blind.
  E5's "decorative" verdict was true but incomplete; the battery now
  grades both channels.

## Layout

```
crates/perspect        the library — zero dependencies, no unsafe
  rng        xorshift64* + FNV-1a (E5's, so the streams match)
  panel      Panel / Frame / CellGrid / Layout — geometry as data
  glyph      compass classes + alphabets: HATCH (d=2), HATCH3 (d=4), GLYPH_3X5 (d=5)
  field      the sampler: point velocities -> per-cell labels
  encode     the CellEncoding trait + five encodings + decoders
  noise      the channel: per-pixel bit-flips in a fixed scan order
  reader     the nearest-centroid classifier under test
  grade      the battery: Report, Verdict, evaluate, sweeps
  sheet      PPM contact sheets + ASCII panels + arrow grids
  tick       the united tick: HlcStamp, unite, united_digest (0.2, [design])
  tap        shaped taps: TimestampedRecord x TapShape -> Field (0.2, [design])
  digest     digestion table: addresses, perspectives, lazy gated renders (0.2, [design])
crates/perspect-lab    the experiments — depends on spasim 0.5.0 (the E5 field source)
  probe      E5's ring, ported line-for-line + twin-rings, scatter, duel
  engine     the engine demos on real fleet streams (digest/players/tick; 0.3:
             absent/risk/watermark on the support/FrameRisk/watermark channels)
  main       the E6.x experiment subcommands
crates/perspect-runtime the daemon (0.2.0, own version) — depends on perspect + fleet-cell
  source     the Source trait, the one shared record mapping (level/slot/delta,
             optional second channel -> vy)
  boxstate   box-state snapshot adapter, refusal backoff (never runs `energy`)
  jsonl      jsonl tail adapter, persisted byte-offset semantics
  offsets    <tape>.offsets.json: atomic tail positions + rotation checks
  conf       runtime.conf grammar, hand-parsed (no TOML), field specs
  tape       united ticks appended as tape.py-shaped records, via fleet-cell
  site       presence watch files, frames, renders.jsonl, the gate
  run        the poll loop and the `check` plan
  fixtures   the embedded 13-snapshot real stream the tests replay
tools/gen_results.py   regenerates RESULTS-E6.md from the pinned runs
tests/e5_acceptance.rs  the E5 numbers as permanent tests
```

## Extending: your own encoding

Implement one trait; the battery, the sweeps and the verdicts work on it
unchanged. `docs/ENCODINGS.md` walks through `Hatch3x3` — an eight-word
code of lattice lines designed to double the noise tolerance of E5's
alphabet — including the geometry check that keeps alphabets honest.

## Evidence discipline

E5's tags, kept: `[real]` for data out of the actual `spasim` universe,
`[design]` for the sampling, encodings and metrics, `[unverified]` for the
human judgement that has not been made. The ASCII previews and contact
sheet make that judgement cheap to attempt; they do not make it. Every
table in `RESULTS-E6.md` is regenerable from pinned seeds.

## Prior art & positioning

Most streaming architectures make the server responsible for what each
observer sees — per-client relevancy sets, per-reader projections,
per-viewer payloads — and grade nothing. `perspect` inverts both halves:
the engine holds only a hash-chained, HLC-ordered tape of world-state
ticks and computes **zero per-observer state**, while every view is a
byte-reproducible pure function of *(tick, perspective-address)* evaluated
observer-side — and no view renders unmeasured. The legibility gate scores
a perspective under the observer's own noise channel *before* drawing
(reader accuracy, confusion matrix, decorative / partially legible /
legible), the shape of a tap (window, stride, reduction, fidelity budget)
is the declared mechanism by which one datum legitimately looks like
different things in different places, and absent observers cost exactly
zero bytes.

A 2026-12-30 prior-art scan found no system combining these moves as
engine invariants. Every individual move has a lineage, and the honest
deltas — the five closest neighbors — are:

| Nearest neighbor | Verdict | The delta vs perspect |
|---|---|---|
| **Server-side interest management / relevancy** — [Unreal Actor Relevancy](https://dev.epicgames.com/documentation/unreal-engine/actor-relevancy-in-unreal-engine); Liu & Theodoropoulos, [ACM CSUR 46(4), 2014](https://dl.acm.org/doi/10.1145/2535417) | PARTIAL prior art | The shipped alternative to I1 — and its inverse: every technique in the survey computes per-client delivery sets server-side, every tick. perspect's server holds no per-connection sets at all; filtering happens observer-side inside the tap/render. |
| **Deterministic lockstep netcode** — RTS practice, e.g. [Yet Another Sim docs](https://docs.yetanothersim.com/developer/deterministic-lockstep/) | PARTIAL prior art | The closest whole-system cousin of I1+I2: a viewpoint-free server that never simulates, byte-identical clients. But clients replicate the *whole* simulation, not a chosen measured view — no perspective addressing, no legibility gate, and divergence is a bug to avoid rather than a measured property. |
| **Snapshot–delta netcode: Quake (1996) → QuakeWorld, then Valve's Source** — id Tech's snapshot model; Valve's client-side interpolation lineage (Fiedler & Newell, "The Engineering of Server Side Latency", GDC 2010) | PARTIAL prior art | The engineering lineage of "authoritative snapshots + client-side view shaping" the tap/digest model sits in — but snapshots there are *delivered*, per-client; none of it grades whether the receiver's rendering of a snapshot is legible at all. perspect ships the superset and makes the perspective (not the delivery set) the addressable unit. |
| **CRDTs & deterministic merge** — [Shapiro, Preguiça, Baquero & Zawirski, INRIA RR-7687, 2011](https://hal.inria.fr/inria-00555588) | PARTIAL prior art | `unite`'s "same set, any arrival order, one order" is exactly deterministic-merge territory; the family difference is HLC-without-correction over a hash-chained tape (SEC-shaped: a chain, not a merge semilattice) + the local-first position that replicas compute UI-quality views offline. |
| **Certificate Transparency + RATS** — [RFC 6962](https://www.rfc-editor.org/rfc/rfc6962) (Laurie et al. 2013), [RFC 9334](https://www.rfc-editor.org/rfc/rfc9334) (Berkay et al. 2023) | PARTIAL prior art | A Merkle log proves *inclusion*, never *truth* — the same boundary `perspect` draws: the tape proves what entered, the gate certifies what a perspective computes, and attestation ("computed", not "shown") needs a witness layer (fleet-cert / fleet-evidence), not more hashing. |
| **Provenance standards** — [W3C PROV-O](https://www.w3.org/TR/prov-o/), Buneman–Khanna–Tan 2001, Spark RDD lineage | PARTIAL prior art | The datum→tap→field→frame lineage `Digest` carries implicitly (perspective address + content address) is exactly the model these formalize; perspect's delta is that lineage rides *with* a graded verdict, not just with a name. |
| **Uncertainty rendering** — [Correll, IEEE TVCG 24(1), 2018 (value-suppressing palettes)](https://doi.org/10.1109/TVCG.2017.2744983); MacEachren et al. 2012 | PARTIAL prior art | What legible honesty *looks like* when a channel goes absent/stale — the visual half of the support/staleness channels `Field` now carries; perspect measures the threshold instead of styling it. |
| **Mixed-initiative** — [Horvitz, CHI 1999](https://doi.org/10.1145/302979.303048) | PARTIAL prior art | "Render only when needed" — presence gates renders here; *need* (expected value of showing) remains unmodeled (stays open, triage §4). |
| **Wisdom-of-crowds dependence** — [Condorcet 1785](https://archive.org/details/essaisurlappli00cond); [Lorenz, Rauhut, Schweitzer & Helbing, PNAS 108(12), 2011](https://doi.org/10.1073/pnas.1013322108) | PARTIAL prior art | Multiple perspectives agreeing can be maximal *dependence*, not consensus: content-addressed data makes identical perspectives byte-identical (T3 — a determinism argument, simpler than the jury-theorem framing). (The M4 review cited "Lorenz, Rosenthal & Jadbabaie" — that attribution was wrong; the PNAS paper's authors are Lorenz, Rauhut, Schweitzer and Helbing.) |
| **Prometheus staleness markers** — [querying-basics](https://prometheus.io/docs/prometheus/latest/querying/basics/) | ESTABLISHED practice | Absent-and-say-so as a first-class sample state; the `absent`/`staleness` channels give the engine the same refusal the Prometheus layer learned the hard way. |
| **Flink watermarks + allowed lateness** — [Apache Flink](https://flink.apache.org), DataStream API window semantics (watermarks as event-time progress estimates, `allowedLateness` + late-data side outputs) | PARTIAL prior art | `now` = min-over-producers and bounded lateness policy are streaming's textbook answer to clock skew; `Watermark`/`tap_governed` are the engine's std-only, tape-friendly form of the same discipline. |
| **Legg et al., "Glyph Visualization: A Fail-Safe Design Scheme Based on Quasi-Hamming Distances"** — IEEE CG&A 37(2), 2017, [DOI 10.1109/MCG.2016.66](https://doi.org/10.1109/MCG.2016.66) | PARTIAL prior art | The nearest published theory to the geometry law (accuracy ↔ the alphabet's minimum Hamming distance). A design-time fail-safe guideline, though — not a runtime gate over a rendering pipeline with channel-noise models and issued verdicts. |
| **RRDtool consolidation functions** — [rrdcreate(1)](https://manpages.debian.org/unstable/rrdtool/rrdcreate.1.en.html), 1997– | ESTABLISHED practice | AVERAGE/MIN/MAX/LAST over an interpolation window is almost isomorphic to `TapShape { window, reduction }`, decades older. It shapes values for plotting and never grades what a reader can learn from the resulting display. |
| **Measured-legibility research + standards gates** — Smartfonts ([CHI 2016](https://dl.acm.org/doi/10.1145/2984511.2984554)); [WCAG 1.4.3](https://www.w3.org/TR/WCAG22/#contrast-minimum) gated in CI via axe/Lighthouse; [ISO/IEC 18004](https://law.resource.org/pub/us/cfr/ibr/inc/iec/iec.18004.2006.pdf) symbol grading | ESTABLISHED (measurement and gating, separately) | Reader-accuracy-under-noise as the measure, and pass/fail gates on legibility, are both established — offline, pre-deployment, on heuristics (contrast ratio, machine-decode grade). perspect unifies them as a per-tick, per-perspective, confusion-matrix-valued verdict riding every render. |

The defensible novelty is therefore not any single piece — the pieces all
have the lineages cited above — but (a) the **composition**: viewpoint-free
tick tape + measured legibility gate on render + shaped taps +
presence-gated digestion as engine invariants (I1–I3), and (b) **I3 as a
*runtime* gate** whose error structure is a reader confusion matrix issued
as a graded verdict before frames exist. All "no prior art found" claims
here are scan outcomes, not proofs of non-existence.

Two clarifications the same scan surfaced:

- **Name space.** `perspect` is not
  [`perspective`](https://github.com/perspective-dev/perspective)
  (perspective-dev) — that is the well-known streaming data-grid /
  WebAssembly visualization engine (~31.5k crates.io downloads at scan
  time) sharing the namespace. No relation: this project grades
  observation encodings and gates renders; it is not a data grid.
- **HLC inversion.** Rust HLC crates already exist

  ([hlc-kit](https://crates.io/crates/hlc-kit),
  [hlc_clock](https://crates.io/crates/hlc_clock)), and standard HLC keeps
  the physical component "close to wall time" as a design goal — `hlc-kit`
  even *quarantines* remote timestamps past a drift bound.
  `perspect::tick` inverts the priority: the physical component is a
  `wall_hint` and ordering is logical-first, so extreme skew — experiment
  #8's −474.7-day factory epoch — is *legal input*, merged and ordered,
  never corrected and never rejected.

## Status and roadmap

- [x] E5 reproduced bit-exactly and pinned as tests (field, battery, confusion, digest)
- [x] Noise sweep, field family, geometry law — E5's four caveats, answered
- [x] Magnitude channel graded (threshold's hidden 0.997)
- [x] ASCII previews + contact sheets — the [unverified] judgement, made inspectable
- [x] The engine (0.2): united tick, shaped taps, lazy digestion — T1–T4 pinned,
      lab demos on real fleet streams
- [x] The engine (0.3): gate ladder cached per perspective, field support/staleness/
      absent/folded channels, FrameRisk, watermark-as-now + allowed_lateness (T4
      semantics extended, goldens bit-identical), shape-keyed dedup, pin/refcount GC —
      the M4 review's adoption list, additive-first
- [x] The daemon (perspect-runtime 0.2.0): ground-truth streams → hash-chained
      tick tape → shaped taps → present observers only, with a live `box-state`
      adapter, two real overnight production runs, restart-safe tails and a
      clean STOP-file halt
- [x] The 0.3 follow-on train: perspect-runtime 0.3.0 (watermark-as-now at the
      tail + `allowed_lateness` gate + opt-in `risk_fields` FrameRisk surface —
      0.2 configs byte-identical) and perspect-lab 0.3.0 (absent/risk/watermark
      demos on the fleet tape, the real rail, and exp #8's measured clocks)
- [ ] A battlefield probe (phasors, damage, planetary economy) — real stress for the sampler
- [ ] Grading wire encodings (csfl-sync recipes, plato-tile-encoder tiles) — the same battery, byte budgets instead of pixel budgets
- [ ] A `lens` mode: search the encoding gene family for the max-legible encoding under a given budget
- [ ] A human legibility study — the judgement itself, finally made

## License

MIT (see `LICENSE`). Derived from `SuperInstance/spasim-matrix` (E5,
MIT, © SuperInstance / Casey Digennaro) — its sampler, encodings, reader
protocol and verdict rule are ported with lineage documented throughout;
its published numbers are this crate's acceptance tests.
