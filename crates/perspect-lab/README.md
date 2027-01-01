# perspect-lab

The experiment companion to [`perspect`](https://crates.io/crates/perspect).
Published so the E6 runs in `RESULTS-E6.md` are reproducible from
crates.io sources; the numbers it emits are pinned as tests in
`tests/e5_acceptance.rs`.

The library surface is the probe and the pipeline the binary and the
acceptance tests share:

* `probe` — the pinned ring probe and the family of real probes it
  belongs to, sampled from `spasim` runs.
* `engine` — the 0.2/0.3 demos: one real box-state stream, one
  `spasim` tick, the absent observer, the frame risk and the watermark.
* `field_of`, `e5_field`, `pipeline_digest` — sample a probe onto a
  layout, the E5 field itself, and a stable digest of the whole pipeline
  (probe → field → renders → metrics) that two runs must agree on
  bit-for-bit.

```rust
use perspect_lab::{e5_field, pipeline_digest};

let f = e5_field();
println!("{} cells, digest {:016x}", f.dir.len(), pipeline_digest());
```

The binary is the experiment runner. Every subcommand is deterministic:
pin the seeds, rerun, get the same bytes.

```text
perspect-lab e5            E6.0: the E5 reproduction (the acceptance run)
perspect-lab noise-sweep   E6.1: legibility vs per-pixel noise
perspect-lab fields        E6.2: the battery on a family of real probes
perspect-lab geometry      E6.3: the geometry law, measured
perspect-lab sheet         the contact sheet (out/contact-sheet.ppm)
perspect-lab digest [samples-dir [rail]]  one real box-state stream, three
                                          perspectives, one absent observer
perspect-lab players       one spasim tick, three panel geometries, per-player verdicts
perspect-lab tick [results.jsonl]          experiment #8's measured clocks, united live
perspect-lab pipeline-digest              a stable digest of the whole pipeline
perspect-lab absent [fleet-tape]          the heartbeat goes quiet: the fleet-state
                                          tape's own silence, rendered with the
                                          explicit absent symbol (E2/A6)
perspect-lab risk [samples-dir]           FrameRisk catches the aliased, folded field
                                          the channel gate passed as good as the data
                                          (E1/A5, real VDD_GPU idle)
perspect-lab watermark                    the record refused at the closed line:
                                          watermark-as-now + tap_governed on exp #8's
                                          measured clocks (B1/A3)
```

Each subcommand emits a markdown section that `tools/gen_results.py`
stitches into `RESULTS-E6.md`, and each render is graded — there are no
ungraded renders anywhere. The honest label travels with the number:
`[real]` for a field sampled from a real `spasim` run, `[design]` for
the battery.

Depends on `perspect` and `spasim` 0.5.0 — the published universe the
E5 field came out of, pinned to the version E5's lockfile held.

MIT licensed.
