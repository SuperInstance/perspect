# Changelog

All notable changes to the workspace: `perspect`, `perspect-lab`, and (from
here on) `perspect-runtime`. Dates are the fleet's. This project keeps
additive releases: the published numbers are acceptance tests and never move.

The three crates are versioned independently now. `perspect` and
`perspect-lab` move together on the workspace version (`0.2.0`, tag `v0.2.0`);
`perspect-runtime` carries its own `0.1.0` and is tagged `runtime-v0.1.0`, so
shipping the daemon never forces a republish of the engine.

## `perspect-runtime` 0.2.0 — 2026-12-30 — the restart-safe daemon

Improvement release driven entirely by the runtime's first two live users
that evening: the overnight fleet dashboard (node 3) and the spasim players
demo (node 5). Every item below is a gap one of those lanes hit or wrote
into its own "honest limits" — same experience-driven pattern as the
engine's 0.2. The engine crates are untouched: `perspect` 0.2.0's
tick/tap/digest/encode/field/grade/panel semantics stay frozen, the
E6.0 acceptance stays bit-exact, and the runtime keeps its dependency
floor (perspect ^0.2 + fleet-cell ^0.2, std only, no unsafe).

- **Persisted tail offsets** (new `offsets` module). Each jsonl tail's
  `(path, byte-offset, clock origin, counters, head-line sha256)` now lives
  in `<tape>.offsets.json`, written atomically (`.part` + rename — the
  renders' convention) whenever a tail moves. A restart adopts a position
  only after the rotation checks pass: same path, the file has not shrunk
  below the offset, and the file's first line still hashes to the recorded
  head digest. Anything else logs a WARN and re-reads from genesis — a
  re-read is recoverable, a mis-tail is not. What resumes: position, stream
  clock, counters; the in-memory trend chains do not, so a field's first
  post-restart sample carries no delta (the same no-direction convention as
  a stream's very first sample). The dashboard's "a restart re-reads the
  fleet-state tape from byte 0" limit is closed.
- **STOP-file halting** (std-only). std cannot catch SIGINT/SIGTERM without
  an external crate or `unsafe`; 0.2 chose neither and adopted the grid-poc
  collector's proven convention instead: a `STOP` file next to the config
  (relocatable with `stopfile = F`) ends the run at the next cycle boundary
  or within one second inside the inter-cycle sleep. A STOP halt is a clean
  exit: per-site counters, `RESULT` line, pidfile removed, tape verified.
  The file is left in place — clearing it is the operator's call, exactly
  like the collector. `check` reports a present STOP file.
- **A second direction channel** (the players lane's `vy = 0 by law` gap).
  Field specs gain an optional trailing path:
  `field = LABEL:PATH:UNIT[:LOW:HIGH][:VY_PATH]`. When set, the field's
  records carry `vy = Δlevel` of that second numeric stream, mapped through
  the same unit and span as the first — the players law can now read
  `field = s0:s0>x:raw:-4500:4500:s0>y` and the panels see north/south.
  Absent, `vy = 0.0` exactly as in 0.1: existing configs are bit-identical.
  Both adapters honour it; the tape carries the second channel's raw and
  level beside the first.
- **Inline comments in `runtime.conf`** (three config lines the players lane
  had to pre-fix). A `#` outside double quotes starts a comment on any
  line, values and section headers included (`node = 7 # HLC id`). A value
  containing a literal `#` goes in double quotes — the only quoting the
  grammar grows; keys are never quoted, `;` comments stay whole-line, and
  an unterminated quote is an error with its line number, not a guess.
- **O(1) tape appends** (0.1 paid fleet-cell's re-count-per-append: O(file)
  per line). `tape::Tape` now composes each record against its cached head
  from fleet-cell's public format primitives (`GENESIS`, `record_hash`,
  canonical JSON) — the bytes are what `append_record` writes, pinned by a
  parity test — and touches the file only at open, per-append via one
  `metadata` call, and in a resync re-walk when an out-of-band writer is
  spotted (seqs stay monotone, the chain keeps verifying). The jsonl
  poll's full-file re-read went the same way: tails `seek` to their offset.
- Version `0.1.1` → `0.2.0`, tag `runtime-v0.2.0` (per-crate versioning,
  the 0.1.1 precedent: the engine and lab stay 0.2.0). README's
  "Deliberate limits" updated: three items resolved, the rest kept honest.
  125 tests workspace-wide (was 110), fmt/clippy/CI green.


## `perspect-runtime` 0.1.1 — 2026-12-30 — fleet-cell 0.2, CI green, positioning docs

Patch release; no runtime behavior change.

- **`fleet-cell` `^0.1.1` → `^0.2`.** 0.2.0 is strictly additive per its own
  CHANGELOG (persisted `cell_kind`, canonical `--cell`, exact `command_argv`),
  and every signature this crate calls was diffed side by side against both
  versions' sources — `tape::append_record`, `tape::verify_tape`,
  `tape::read_last`, `cell::now_ts_token`, `sha256::sha256_hex`, `json::Value`
  — unchanged. The runtime builds its own `measurement` and never touches the
  ingest/envelope path, so the tape bytes it writes are identical; the full
  gate re-ran green on 0.2.0 (110 tests, E6.0 acceptance bit-exact, tape
  chain verify).
- Carries the doc-string fix that landed after the 0.1.0 publish (`f13cb8c`:
  exit 3 = every poll refused), closing the main-vs-registry gap.
- Repo-wide, riding the same ship: `cargo fmt` applied across engine/lab/tests
  (formatting only — E6 numbers untouched), and CI is green without touching
  published API or frozen semantics: `digest::Render` keeps `report: Report`
  unboxed (boxing would break 0.2.0's public surface — documented
  `#[allow(clippy::large_enum_variant)]`), `tap::cell_of` keeps its
  frozen-module signature (`#[allow(clippy::too_many_arguments)]`), plus two
  mechanical fixes clippy unmasked once the engine compiled (`needless_borrow`
  in the lab demo, `clone_on_copy` in an engine test). `RESULTS-E6.md`
  regenerated: the only diff was its provenance footer's test count.
- Docs: **Prior art & positioning** from the 2026-12-30 prior-art scan — root
  README (novelty statement, top-5 neighbors with PARTIAL/ESTABLISHED verdicts
  and per-neighbor deltas, the `perspective-dev/perspective` disambiguation,
  the `hlc-kit` drift-quarantine inversion), `crates/perspect`, and this
  crate's README (the daemon as I3-at-runtime: stamp/refuse on a measured
  verdict, thermal-guard refusals as tape data).

## `perspect-runtime` 0.1.0 — 2026-12-30 — the daemon

The runtime item of `perspect-engine-design.md` §6 and the
"connected to ground-truth streams" box of §3, as a workspace sibling crate.
Std only apart from `perspect` 0.2 and `fleet-cell` 0.1.1 (the tape format
owner); no async runtime, no unsafe, `forbid(unsafe_code)` like the engine.
31 tests (15 unit, 14 integration, 2 doctests), zero warnings, clippy clean.

- **Adapters** — `Source::poll` -> `TimestampedRecord`s: `boxstate` runs the
  fleet's own `box-state json` on an interval (never `energy`: that is a burn),
  maps watts/temp/freq by one documented rule, and treats a nonzero exit —
  including the thermal guard's 3 — as a recorded refusal plus a doubling
  backoff capped by `backoff_cap_s`; `jsonl` tails a file by byte offset
  (complete lines only, `#` comments counted, restart-on-shrink declared).
- **The tick loop** — one `Tick` per source per cycle, the daemon's own HLC
  line kept strictly monotone by `HlcStamp::merge`, `tick::unite` for the
  united order, `united_digest` on every line, each tick appended as one
  `tape.py`-shaped record (sha256 + `prev_hash` chain) written and verified
  through `fleet-cell`, with all new fields inside `measurement`.
- **Sites** — `TapShape` + encoding + layout registered per site; presence is
  a watch file with an mtime freshness window; present sites get
  `out/<site>/latest.txt` (frames, always graded) and a canonical-JSON line in
  `out/<site>/renders.jsonl`; absent sites get nothing at all — no directory,
  no bytes, one counter. A decorative verdict is stamped or refused per site
  (`gate = stamp|refuse`). An unchanged datum never re-renders.
- **CLI** — `run --config F [--cycles N|--once] [--interval S]`,
  `check --config F [--no-probe]`, `tape-verify F`, `--version`; exit codes
  0/1/2/3 per family convention; `RESULT` lines for cycles, polls, records,
  ticks, renders, skips and the tape head.
- **Config** — hand-parsed line-based `runtime.conf` (`[runtime]`,
  `[source.NAME]`, `[site.NAME]`), no TOML dependency; relative paths resolve
  against the file; every unknown key, bad enum, bad span, dangling source
  reference and encoding/layout cell mismatch is reported with its line number
  rather than guessed. `example/` ships a runnable demo on 13 real
  `box-state/v1` Thor snapshots.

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
