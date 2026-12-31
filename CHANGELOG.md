# Changelog

All notable changes to `perspect` and `perspect-lab`. Dates are the
fleet's. This project keeps additive releases: the published numbers are
acceptance tests and never move.

## 0.2.0 — 2026-12-30 — the engine

Additive engine release (`perspect-engine-design.md` §3/§6/§7): the
battery gains a runtime. The 0.1 surface — field, encode, grade, panel,
noise, reader, sheet, rng — is untouched; the E6.0 acceptance stays
bit-exact. 73 → 78 tests, zero deps, std only.

### `perspect` — new modules

- **`tick`** — the united tick. `HlcStamp { wall_hint, counter, node }` with
  `now`/`merge` (total lexicographic order, strictly-greater merges, no wall
  authority — experiment #8's −474.7 d factory epoch is legal input);
  `Tick { hlc, seq, state_digest }`; `unite` (arrival-free total order);
  `united_digest` (sha256 hash chain over the united sequence,
  permutation-invariant).
- **`tap`** — shaped taps. `TimestampedRecord (t, x, y, vx, vy)`; `Reduction`
  (Mean/Max/Last/Quartile); `TapShape { window, stride, reduction, domain,
  fidelity }` with `with_domain`/`with_fidelity`; `tap(records, shape, grid)
  -> Field` — the engine's only new public conversion; the shape of the tap
  determines the presentation of the flow.
- **`digest`** — intra-agent digestion. `sha256` (std-only, KAT-pinned);
  `Digest` (`ingest`/`ingest_records` — one datum, one content address;
  `register`/`withdraw`/`pull`/`site_frames`/`contains`); `Perspective`
  (tap shape + `EncodingId` + `Layout`); `SiteId`; presence handles
  (`Arc<AtomicBool>`, explicit open/close); `Render::View` (frames + the
  gate's `Report`, always riding) / `Render::NotPresent` (zero frames
  materialised for absent observers).
- **`tests/engine.rs`** — the spike's four pinned proofs: T1 tap
  determinism (byte-identical Fields), T2 shape-determines-presentation
  (one stream, five shapes → distinct label grids, ≥ 2 graded verdicts),
  T3 lazy digestion (absent site materialises zero frames), T4 united tick
  under experiment #8's extreme skew (no wall rewrite, permutation-stable
  digest).

### `perspect-lab` — engine demos on real fleet streams

- `digest [samples-dir [rail]]` — ONE real box-state/v1 power-rail stream
  (default: the grid-poc Thor samples, 60 × 30 s), THREE perspectives
  (dashboard mean-tap, watcher event-tap, auditor quartile-tap), ONE absent
  observer: prints each present site's frames + verdict + accuracy + frame
  digest and the absent site's `NotPresent` + zero-frames counter.
- `players` — one spasim-style tick of the pinned E5 universe, three
  observers at the E6 geometry-law rows (8×13 hatched, 12×18 hatch3x3,
  12×30 glyph3x5): per-player gate verdicts side by side — the geometry
  law is the price list.
- `tick [results-jsonl]` — experiment #8's three measured clocks united
  live: united order, `united_digest`, zero wall-hint rewrites, arrival-
  order freedom, merged-head guarantee, plus the measured 18/18 exp8
  provenance line read from `results.jsonl`.
- The 0.1 pipeline digest subcommand is renamed `pipeline-digest` (the
  digest *demo* took `digest`); the pinned `pipeline_digest()` library
  function and its acceptance test are unchanged.
- Fleet-data paths are argv-overridable; when absent, the digest demo
  falls back to an embedded 13-sample excerpt of the same real stream
  (provenance documented in `src/engine.rs`) and says so.

## 0.1.0 — 2026-12-30 — the battery

Initial release: the E5 legibility battery as a library — `field`,
`encode` (threshold / hatched-2x2 / hatch3x3 / pulse12 / glyph3x5),
`grade` (coverage, bits/frame, reader accuracy, confusion matrix,
gradient contrast, verdict), `panel`, `noise`, `reader`, `sheet`, `rng`.
E5's published numbers and confusion matrix reproduce bit-exactly, pinned
as tests; `perspect-lab` 0.1.0 carries the E6.0–E6.3 runs and the
geometry/contact-sheet experiments. 54 tests.
