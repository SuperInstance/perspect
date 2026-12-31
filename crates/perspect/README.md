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

Full documentation, the measured battery (noise sweeps, the geometry law),
and the E5 reproduction live in the repository README:
<https://github.com/SuperInstance/perspect>.

MIT licensed. Derived from `SuperInstance/spasim-matrix` (E5).
