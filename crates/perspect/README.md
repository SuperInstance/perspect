# perspect

Perspectives as measurable values. A crate for grading observation
encodings before you train on them or ship on them: coverage, information
per frame, reader accuracy, gradient contrast, and a verdict —
**decorative / partially legible / legible**.

Zero dependencies, no unsafe, std only. Implements the E5 legibility
battery (`spasim-matrix`) as a reusable library and reproduces E5's
published numbers bit-exactly (`RESULTS-E6.md` at the repository root,
pinned as tests in the companion `perspect-lab`).

Since 0.2 it is also an **engine**: `tick` (a united HLC sequence that
tolerates clock skew without correcting it), `tap` (shaped subscriptions —
window, stride, reduction, domain, fidelity — that turn ground-truth
streams into the existing `Field`), and `digest` (a content-addressed
registry where one datum registers as different perspectives in different
sites and renders materialise lazily, only for present observers, always
riding their `grade` verdict). Additive: the 0.1 surface is untouched.

Since 0.3 the gate measures the *frame*, not only the channel: the
(encoding, layout, noise) ladder is graded once per perspective, `Field`
carries support/staleness/absent/folded channels, a per-frame
`FrameRisk` pass reads them in O(cells), `tick::Watermark` makes `now`
the min over active producers with `allowed_lateness` refusing
past-stamped records into closed windows, and `Digest` dedups by shape
key and garbage-collects by refcount. All of it additive — the 0.2 byte
surface is sha256-pinned in `tests/golden_watch.rs` and passed unchanged
across two rustc toolchains at release.

```rust
use perspect::field::{self, Sample};
use perspect::encode::Hatch2x2;
use perspect::grade::{evaluate, GradeOptions};
use perspect::panel::Layout;

let layout = Layout::e5();
let bandwidth = field::default_bandwidth(&samples, &layout.grid);
let f = field::build(&samples, bandwidth, &layout.grid);
let report = evaluate(&Hatch2x2, &f.labels, &layout, &GradeOptions::default());
println!("{}: {} (accuracy {})", report.encoding, report.verdict, report.accuracy_own);
```

## Prior art & positioning

Most streaming architectures make the server responsible for what each
observer sees and grade nothing; `perspect` computes zero per-observer
state server-side, renders every view as a byte-reproducible pure function
of (tick, perspective-address) observer-side, and lets no view render
unmeasured — the gate scores reader accuracy, confusion matrix and a
decorative / partially legible / legible verdict *before* frames exist.
The pieces have lineages: server-side interest management (Unreal Actor
Relevancy; Liu & Theodoropoulos, ACM CSUR 2014), deterministic lockstep
netcode, Legg et al.'s quasi-Hamming glyph design (IEEE CG&A 2017,
DOI 10.1109/MCG.2016.66), RRDtool consolidation functions, and
WCAG / ISO 18004 / Smartfonts (CHI 2016) measured-legibility gates. The
novelty is the composition as engine invariants (I1–I3) and the legibility
gate as a *runtime* gate — with per-neighbor deltas and verdicts in the
repository README's "Prior art & positioning". Not to be confused with
[`perspective`](https://github.com/perspective-dev/perspective), the
streaming data-grid engine: different crate, no relation.

Full documentation, the measured battery (noise sweeps, the geometry law),
and the E5 reproduction live in the repository README:
<https://github.com/SuperInstance/perspect>.

MIT licensed. Derived from `SuperInstance/spasim-matrix` (E5).
