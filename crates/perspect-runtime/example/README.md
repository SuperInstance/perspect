# The example run

This directory is a complete, runnable demonstration of the daemon on real
data — it needs no box telemetry to work, only the shipped fixture.

```bash
cd crates/perspect-runtime/example
cargo run --release -p perspect-runtime -- check --config runtime.conf
cargo run --release -p perspect-runtime -- run   --config runtime.conf --cycles 3
```

* `stream.jsonl` — 13 real `box-state/v1` snapshots from the Jetson Thor,
  2026-12-30, taken every 30 s by the grid-poc lane
  (`~/fleet-handoff/data/grid-poc-2026-12-30/samples`, box-000/005/…/055/059).
  `VDD_GPU` idles near 13 W and steps to 23–27 W when GPU work starts, so the
  stream carries a real transition rather than a synthetic ramp. The provenance
  is also the file's own header comment, which the jsonl tail skips and counts.
* `runtime.conf` — two sources (the fixture, plus the live `box-state`
  instrument if its path exists) and five sites: two present hatched views,
  a `pulse12` view, an absent auditor (no watch file), and two threshold views
  that the battery grades **decorative** — one stamped, one refused.
* `tape/`, `out/`, `presence/` are what the run creates. `out/` and `tape/` are
  gitignored at the repository root (`/out`).

The verdicts the example asserts in `tests/runtime.rs` were measured on this
fixture: `hatch2x2` on the E5 layout is legible (own-accuracy 0.865),
`hatch3x3` 0.968, `glyph3x5` 0.996, `pulse12` 0.818 with its contrast moving
0.789 → 0.868 between the `mean` and `quartile` shapes, and `threshold` is
decorative at contrast 0.000 — the gate's refusal is a measurement, not a
preference.
