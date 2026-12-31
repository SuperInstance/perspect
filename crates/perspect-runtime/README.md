# perspect-runtime

The daemon between the [`perspect`](https://crates.io/crates/perspect) engine
and the ground truth: tail real streams, append **united ticks** to a
hash-chained tape, serve **shaped taps**, and render frames **only for the
observers that are actually there**.

`perspect` 0.2 shipped the engine — `tick`, `tap`, `digest`, and the E5
legibility battery as the gate. It had no wires. This crate is the
"connected to ground-truth streams" box of
`perspect-engine-design.md` §3 and the `perspect-runtime` item of §6.
`perspect` 0.3 added the data-side channels (per-frame `FrameRisk`, `Field`
support/staleness/absent, the watermark-as-now) purely additively; this 0.3.0
follow-on consumes them — opt-in, so every existing 0.2 config keeps its exact
bytes on every surface (the fleet dashboard's verdict vocabulary is
load-bearing).

```text
 sources                     RUNTIME                        sites
 --------      -----------------------------------      ------------------
 box-state  --┐  (a) poll -> TimestampedRecord stream   ┌─ present site:
 jsonl file   ├──► (b) Tick + unite -> tape line        │  latest.txt,
 (any /v1     │  (c) content-address the window         │  renders.jsonl
  jsonl)     ─┘  (d) pull renders for PRESENT sites  ───┘  (graded, always)
                   (e) absent sites: zero frames, zero bytes  └─ absent site:
                                                                  nothing at all
```

Zero async, zero threads beyond the poll loop, std only for everything except
`perspect` and the tape-format owner `fleet-cell`.

## What it does

* **Adapters** ([`source`], [`boxstate`], [`jsonl`]). `Source::poll` returns
  records plus what the stream said about itself:
  * `boxstate` runs a snapshot command — the fleet's own `box-state json` — on
    an interval and maps the chosen members (watts, temperature, clock) to
    records. It never calls `box-state energy` (that is a burn, not a reading).
    A nonzero exit — including the thermal guard's `3` — is recorded as a
    refusal on the tape, and the source asks **less often** afterwards
    (interval doubled per consecutive refusal, capped by `backoff_cap_s`).
  * `jsonl` tails a JSON-lines file from a byte offset: complete lines only, so
    a half-written line waits; `#` comments and blanks are skipped and counted;
    a shrunken file restarts from genesis and says so; a line that carries none
    of the configured fields is counted `malformed`, never fatal. Only the
    unread region is read (a `seek`, not a full re-read), and the position is
    **persisted** next to the tape (`<tape>.offsets.json`, atomic writes):
    a restart resumes each tail from its saved offset — but only after the
    rotation checks pass (file not shrunk, first line re-hashes to the
    recorded head digest); a replaced or truncated file logs a WARN and
    restarts from genesis. A re-read is recoverable; a mis-tail is not.
  * 0.3: each tail carries a live `perspect::tick::Watermark` of its own
    stream time (head persisted in `<tape>.offsets.json`, so the closed line
    survives a restart). With `allowed_lateness = SECONDS` the watermark also
    GATES arrivals: a record stamped further behind the tail's `now` than the
    grace is refused at the door, counted (`late_dropped`, with
    `watermark_now`, on the tape line), and kept out of the trend chain —
    the −474.7 d shape (M4 review B1/A3) as the tail actually handles it.
    Without the key every record enters exactly as in 0.2 and no extra keys
    are written; the min-over-ACTIVE-PRODUCERS definition of `now` is
    inert-but-correct while every source is single-producer (a one-member
    min is that member's head), and arms itself the day a source gains a
    second writer.
* **One mapping, both adapters** (`[design]`). For a field with a declared
  span `LOW:HIGH`: `x = (display - low)/(high - low)` clamped to `[0,1]`,
  `y = the field's slot` in `field =` order, `vx = Δlevel`,
  `t = whole seconds since that stream's first accepted sample`, and
  `vy = 0` — unless the field declares a second numeric path
  (`field = LABEL:PATH:UNIT[:LOW:HIGH][:VY_PATH]`), in which case
  `vy = Δlevel(VY_PATH)` on the same unit and span. So on a panel the
  **column is the level**, the **row is the field**, **E/W is the first
  channel's trend**, and a declared second channel adds the north/south
  half (the players demo's `vy = 0 by law` gap, closed at config level in
  0.2; absent, the 0.1 mapping is bit-identical). Raw values ride on every
  tape line — second channel included — so a re-tap with other spans is
  possible from the tape alone.
* **The tape is the tick store.** Each poll cycle commits one
  `perspect::tick::Tick` per source, united with `tick::unite` (HLC order, no
  wall-clock authority, the daemon's own line kept strictly monotone by
  `HlcStamp::merge`), and appended as one `tape.py`-shaped line each — written
  and verified through `fleet-cell`, whose chain writer is the byte-exact Rust
  twin of `unoq-witness/tape.py` (sha256 over the canonical
  `{seq, ts, measurement, prev_hash}`, genesis = 64 zeros, Python-`repr` number
  parity). Everything the runtime adds lives inside `measurement`, so the
  format stays untouched and `verify_tape.py` still reads it.
* **Sites and presence** ([`site`]). A site registers a full perspective —
  `TapShape` + encoding + layout — and a **presence watch file**. It is present
  iff that file exists and its mtime is within `presence_max_age_s`. Present
  and a changed datum: `Digest::pull` runs, frames and the gate verdict go to
  `out/<site>/latest.txt`, and one canonical line lands in
  `out/<site>/renders.jsonl`. Absent: the engine materialises **zero frames**
  and the daemon writes **no bytes at all** — no directory, no log line, one
  counter. Same datum twice: no re-render (the tap window is content-addressed,
  so an idle stream cannot make the daemon spin).
* **The gate is enforced at the surface.** A decorative verdict is either
  stamped — `latest.txt` opens with
  `*** DECORATIVE … DO NOT ACT ON THIS VIEW ***` — or withheld entirely
  (`gate = refuse`: the site's directory never appears). Which one is your
  choice per site, not the engine's silence.

## Build and run

```bash
cargo build --release -p perspect-runtime
# crates/perspect-runtime/example/ holds a runnable demo:
cd crates/perspect-runtime/example
cargo run --release -p perspect-runtime -- check --config runtime.conf
cargo run --release -p perspect-runtime -- run   --config runtime.conf --cycles 3
```

```text
perspect-runtime run   --config runtime.conf [--cycles N] [--once] [--interval S]
perspect-runtime check --config runtime.conf [--no-probe]
perspect-runtime tape-verify <tape.jsonl>
perspect-runtime --version
```

Exit codes, the family convention: `0` ok, `1` findings (a tape that does not
verify), `2` usage/IO error, `3` every stream refused the run — the thermal
 guard case, where the daemon recorded refusals and observed nothing.

Key `RESULT` lines from a run:

```text
RESULT cycles=5 polls=10 ok=9 empty=1 refused=0 records=27 ticks=10 renders=20 …
RESULT tape_records=10 tape_verified=YES tape_head=<64 hex>
```

## Example `runtime.conf`

```ini
[runtime]
node = 1                     # HLC node id — one per producer, no exceptions
interval_s = 12              # the daemon's heartbeat
retention = 256              # records kept per source for the taps
tape = tape/runtime.jsonl    # tape.py-shaped chain (relative to this file)
out = out                    # out/<site>/latest.txt, out/<site>/renders.jsonl
pidfile = runtime.pid        # written on start, removed on clean exit
stopfile = STOP              # optional; default: STOP next to this file.
                             # touch it and the run halts cleanly (std has
                             # no signals); remove it to run again

[source.thor]
kind = boxstate
command = box-state          # a bare name is a PATH lookup; a path is relative to this file
args = json
interval_s = 12
backoff_cap_s = 60
field = watts:rails_uw>VDD_GPU:uw2w:0:40
field = temp:thermals_mC>tj-thermal(thermal_zone0)>temp:mc2c:20:110
field = freq:freqs_khz>gpu-gpc-0:hz2mhz:0:2000

[source.stream]
kind = jsonl
path = stream.jsonl
ts_key = unix_ts             # empty = order by accepted-line index
field = watts:rails_uw>VDD_GPU:uw2w:0:40
field = ship:s0>x:raw:-4500:4500:s0>y  # trailing path feeds vy (0.2)
# allowed_lateness = 60      # 0.3, optional: arm the watermark arrival gate
                             # (stream seconds). Unset = 0.2 behaviour: every
                             # record enters, past-stamped ones included.

[site.dashboard]
source = thor,stream
window = 1800                # seconds of past the tap reaches
stride = 300                 # bucket width
reduction = mean             # mean | max | last | quartile
encoding = hatch2x2          # threshold|hatch2x2|hatch3x3|pulse12|glyph3x5
layout = e5                  # e5|hatch3x3|glyph3x5|COLS,ROWS,CW,CH
presence = presence/dashboard.watch
presence_max_age_s = 30
gate = stamp                 # stamp | refuse on a decorative verdict
# risk_fields = on           # 0.3, optional (default off): renders.jsonl
                             # gains additive risk_* keys and latest.txt gains
                             # a FrameRisk line (+ a SILENT banner when the
                             # window measured nothing). With the key absent
                             # every render byte is the 0.2 surface.
```

`>` separates a JSON key path (`rails_uw>VDD_GPU`) because the fleet's own keys
contain dots (`freqs_khz` has a member `8188050000.vic`). Units are named after
the conversion — `uw2w`, `mc2c`, `hz2mhz`, `hz2khz`, `kib2gib`, `raw` — because
`box-state/v1` is inconsistent about them: `freqs_khz` carries **Hz** (verified
against `box-state`'s own text line, which divides by 1e6 to print MHz), and
`thermals_mC` holds objects `{'temp': m°C, 'trip': m°C}`, so a thermal path ends
in `>temp`.

## What the demo measured

`example/stream.jsonl` is 13 real `box-state/v1` snapshots from the Jetson Thor
(2026-12-30, 30 s cadence, the grid-poc lane's `samples/box-*.json`, every 5th
sample plus the last). `VDD_GPU` sits at ~13.38 W and steps to 23–27 W when GPU
work starts, so the tap is reading a real transition. Measured on that fixture:

| perspective | verdict | own-accuracy | contrast |
|---|---|---|---|
| `hatch2x2` / e5 | legible | 0.865 | 1.000 |
| `hatch3x3` / 4x6 of 3x3 | legible | 0.968 | 1.000 |
| `glyph3x5` / 4x6 of 3x5 | legible | 0.996 | 1.000 |
| `pulse12` / 4x6 of 3x3, `mean` | legible | 0.816 | 0.789 |
| `pulse12` / 4x6 of 3x3, `quartile` | legible | 0.816 | **0.868** |
| `threshold` / e5 | **decorative** | 0.000 | 0.000 |

Same datum, same encoding, different reduction: the contrast moved 0.789 →
0.868. That is the thesis — *the shape of the tap determines the presentation
of the flow* — with a number on it. And `threshold` has no direction channel, so
the gate calls it decorative: `gate = stamp` says so on the panel, `gate = refuse`
writes nothing.

## Prior art & positioning

The engine's full prior-art scan lives in the repository README ("Prior art
& positioning"); the five closest neighbors are server-side interest
management (Unreal Actor Relevancy; Liu & Theodoropoulos, ACM CSUR 2014 —
PARTIAL: per-observer state computed server-side, exactly what this daemon
refuses to hold), deterministic lockstep (PARTIAL: viewpoint-free server,
but full-sim replication instead of measured views), Legg et al.'s
quasi-Hamming glyph design (IEEE CG&A 2017, DOI 10.1109/MCG.2016.66 —
PARTIAL: design-time guideline, not a runtime gate), RRDtool consolidation
functions (ESTABLISHED: `TapShape { window, reduction }` has decades-old
twins that never grade the reader), and measured-legibility standards
(Smartfonts CHI 2016; WCAG 1.4.3 via axe/Lighthouse CI; ISO/IEC 18004 —
ESTABLISHED: measurement and pass/fail gating, separately, pre-deployment).

This crate is where one scan finding stops being a claim: **I3 as a
runtime gate**. No scanned system stamps or refuses renders of a *running
daemon* on a pre-measured human-reader verdict — and the demo above
measured exactly that: `threshold` graded decorative at runtime,
`gate = refuse` writing zero bytes, `gate = stamp` printing
`*** DECORATIVE … ***` on the panel, and the thermal guard's refusal
(exit `3`) landing on the tape as recorded data rather than an error.
Presence, not relevancy, decides who gets frames; the server keeps zero
per-observer state; the tape stays hash-chained and viewpoint-free.

## Layout

```text
crates/perspect-runtime
  src/lib.rs       the counters, the exit-code contract, the module map
  src/conf.rs      runtime.conf grammar (hand-parsed, no TOML), field specs
  src/scan.rs      the tiny JSON scanner (not a parser — the family rule)
  src/source.rs    the Source trait and the shared record mapping
  src/boxstate.rs  box-state snapshot adapter, refusal backoff
  src/jsonl.rs     jsonl tail adapter, persisted-offset semantics
  src/offsets.rs   <tape>.offsets.json: atomic tail positions + rotation checks
  src/tape.rs      cached-head (O(1)) tape appends + chain verify, via fleet-cell
  src/site.rs      presence watch files, frames, renders.jsonl, the gate
  src/run.rs       the loop and the `check` plan
  src/main.rs      the CLI
  src/fixtures.rs  the embedded real fixture stream
  example/         runtime.conf + stream.jsonl + README (a runnable demo)
  tests/runtime.rs integration: tails, chain, presence, gate, CLI exit codes
```

## Deliberate limits (0.2, still standing at 0.3)

* **No async, no threads.** A daemon that wakes every few seconds to read a
  snapshot does not need an executor; `perspect` 0.2's own rule was no async
  runtime, and a single-threaded loop keeps the tape writer's ordering trivial.
* **Presence is a watch file**, not a socket or a pid table — the design's
  explicit-handle rule, and it works across users and machines as long as the
  file is on a shared path. Watch files age: a long unattended run needs a
  `presence_max_age_s` that outlasts it (or a keeper touching them).
* **`retention` bounds the tap window**, so `window`/`stride` beyond it see
  everything there is. Memory is `sources x retention` records.
* **Halting is the STOP file, not a signal.** std cannot catch SIGINT/SIGTERM
  without an external crate or `unsafe` — both refused — so 0.2 took the
  grid-poc collector's convention: `touch STOP` next to the config halts the
  run cleanly (pidfile removed, tape verified) at the next cycle boundary or
  within a second inside the sleep. A plain `kill` still ends the process the
  OS way — mid-write at worst, pidfile left behind — which `check` shows.
  True signal handling stays a dependency decision.
* **Restarts resume tails, not trend chains.** Persisted positions restore
  offset, clock origin and counters; the per-field previous level lives in
  memory, so a field's first post-restart sample carries no delta — the same
  no-direction convention as any stream's first sample ever.
* **The cached tape head trusts length, not content.** Out-of-band appends
  and truncations are caught by a per-append size check and resynced;
  a same-size rewrite by another writer is only caught by the chain walk —
  which is exactly why every run ends with `tape-verify` and a failure exit.
* **One JSON scanner**, schema-targeted, exactly as `perspect-lab` reads
  `box-state/v1`. It will misread a document that quotes a key name inside a
  string value, and it does not interpret `\` escapes. Both are stated in
  `scan.rs` rather than papered over.

## Resolved in 0.3 (the engine follow-on train)

* **`now` exists at the tail.** Every jsonl source tracks its stream
  watermark live and persists it across restarts; a governed tail
  (`allowed_lateness`) refuses past-stamped records with a counted metric
  instead of silently inserting them into history. What is still
  deliberately single-producer: the daemon tails one file per source, so the
  watermark's min-over-active-producers never has two members to take — the
  semantics are wired, the multi-producer stress case waits for a real
  second producer (per triage §4: partitioned merge semantics are testable
  only then).
* **The gate's data-side companion is visible.** `risk_fields = on` sites
  publish the engine's per-frame `FrameRisk` — absent fraction, support
  floor, staleness, alias-fold evidence, and the SILENT verdict-of-nothing
  banner — beside the unchanged channel verdict. Off by default: no existing
  consumer sees a byte change.
* Everything the engine added for 0.3 (gate cache per perspective address,
  shape-keyed tap memo, pin/refcount entry GC) runs underneath the unchanged
  `Digest::pull`/`ingest_records` calls — free at this level, pinned by the
  engine's own tests.

## Resolved in 0.2 (from live use the same night 0.1 shipped)

* **Tail offsets are persisted** (`<tape>.offsets.json`, atomic, with
  shrink/head-hash rotation checks): the dashboard's and players demo's
  "a restart re-reads the stream from byte 0" is closed; polls read only the
  unread region now (seek), so idle-file cost is O(1) per cycle.
* **Clean halts exist**: the STOP file above — pidfile removed, counters and
  `RESULT` logged, tape verified — replacing "bounded runs only, kill leaves
  a stale pidfile".
* **Tape appends are O(1)** via the cached head composed from fleet-cell's
  public format primitives (byte-parity pinned by test, out-of-band resync
  included): no more `read_last` + full line count per append.
* **`vy = 0 by law` has a config path**: the `[:VY_PATH]` second direction
  channel above, so the players' north/south truth reaches panels.
* **`runtime.conf` takes inline comments** (`value # note`, headers too,
  quoted values for literal `#`): the players lane's three pre-fixed lines
  would have worked as written.

## Lineage

`perspect-engine-design.md` §3 (the five modules), §6 (this crate's roadmap
item), §7 (the engine spike that landed `tick`/`tap`/`digest`). Tape format:
`fleet-cell` 0.2 and `unoq-witness/tape.py`. Real stream provenance:
`~/fleet-handoff/data/grid-poc-2026-12-30/samples/`.

## License

MIT.
