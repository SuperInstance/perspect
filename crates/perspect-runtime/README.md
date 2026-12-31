# perspect-runtime

The daemon between the [`perspect`](https://crates.io/crates/perspect) engine
and the ground truth: tail real streams, append **united ticks** to a
hash-chained tape, serve **shaped taps**, and render frames **only for the
observers that are actually there**.

`perspect` 0.2 shipped the engine — `tick`, `tap`, `digest`, and the E5
legibility battery as the gate. It had no wires. This crate is the
"connected to ground-truth streams" box of
`perspect-engine-design.md` §3 and the `perspect-runtime` item of §6.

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
    of the configured fields is counted `malformed`, never fatal.
* **One mapping, both adapters** (`[design]`). For a field with a declared
  span `LOW:HIGH`: `x = (display - low)/(high - low)` clamped to `[0,1]`,
  `y = the field's slot` in `field =` order, `vx = Δlevel`, `vy = 0`,
  `t = whole seconds since that stream's first accepted sample`. So on a panel
  the **column is the level**, the **row is the field**, and **E/W is the
  trend**. Raw values ride on every tape line, so a re-tap with other spans is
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
  src/jsonl.rs     jsonl tail adapter, offset semantics
  src/tape.rs      tape appends + chain verify, via fleet-cell
  src/site.rs      presence watch files, frames, renders.jsonl, the gate
  src/run.rs       the loop and the `check` plan
  src/main.rs      the CLI
  src/fixtures.rs  the embedded real fixture stream
  example/         runtime.conf + stream.jsonl + README (a runnable demo)
  tests/runtime.rs integration: tails, chain, presence, gate, CLI exit codes
```

## Deliberate limits of 0.1.0

* **No async, no threads.** A daemon that wakes every few seconds to read a
  snapshot does not need an executor; `perspect` 0.2's own rule was no async
  runtime, and a single-threaded loop keeps the tape writer's ordering trivial.
* **Presence is a watch file**, not a socket or a pid table — the design's
  explicit-handle rule, and it works across users and machines as long as the
  file is on a shared path.
* **`retention` bounds the tap window**, so `window`/`stride` beyond it see
  everything there is. Memory is `sources x retention` records.
* **A tape append re-reads the tape's last line** (fleet-cell's
  `read_last` + a line count), so appends are O(file) per line. For a daemon
  writing every few seconds that is invisible; for millions of lines, batch.
* **No signal handler**: bounded runs by `--cycles`, and an unbounded run stops
  on `SIGINT`/`SIGTERM` with its pidfile left behind (which `check` shows).
* **One JSON scanner**, schema-targeted, exactly as `perspect-lab` reads
  `box-state/v1`. It will misread a document that quotes a key name inside a
  string value, and it does not interpret `\` escapes. Both are stated in
  `scan.rs` rather than papered over.

## Lineage

`perspect-engine-design.md` §3 (the five modules), §6 (this crate's roadmap
item), §7 (the engine spike that landed `tick`/`tap`/`digest`). Tape format:
`fleet-cell` 0.1.1 and `unoq-witness/tape.py`. Real stream provenance:
`~/fleet-handoff/data/grid-poc-2026-12-30/samples/`.

## License

MIT.
