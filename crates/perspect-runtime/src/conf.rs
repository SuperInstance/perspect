//! `runtime.conf`: the whole daemon's shape in one spartan file.
//!
//! Format `[design]` — line-based, hand-parsed, no TOML dependency:
//!
//! ```ini
//! # whole-line comments start with '#' or ';'; blank lines are ignored.
//! # a trailing '#', outside double quotes, starts an inline comment on any
//! # line; values that legitimately contain a '#' go in double quotes.
//! [runtime]                      # section headers take trailing comments too
//! node = 1                     # HLC node id (u64) — the daemon's own identity
//! interval_s = 12              # default poll cadence for every source
//! retention = 256              # records kept per source for the taps
//! tape = tape/runtime.jsonl    # hash-chained tick tape (tape.py format)
//! out = out                    # where per-site frames are written
//! pidfile = runtime.pid        # optional: written on start, removed on exit
//! stopfile = STOP              # optional halting convention (default: the
//!                              # file named STOP next to this config —
//!                              # touch it and the daemon exits after its
//!                              # current cycle; remove it to run again)
//!
//! [source.thor]                # NAME is what sites and the tape call it
//! kind = boxstate
//! command = /usr/local/bin/box-state
//! args = json                  # argv, whitespace-split
//! field = watts:rails_uw>VDD_GPU:uw2w:0:40
//! field = temp:thermals_mC>tj-thermal(thermal_zone0)>temp:mc2c:20:110
//! field = freq:freqs_khz>gpu-gpc-0:hz2mhz:0:2000
//!
//! [source.stream]
//! kind = jsonl
//! path = stream.jsonl
//! ts_key = unix_ts             # where time lives; empty = line index
//! field = watts:rails_uw>VDD_GPU:uw2w:0:40
//! field = ship:s0>x:raw:-4500:4500:s0>y   # optional 2nd path feeds vy
//!
//! [site.dashboard]             # an observer that pulls renders
//! source = thor,stream         # which sources' windows this tap sees
//! window = 60                  # tap shape, seconds of past
//! stride = 12                  # tap shape, bucket width, seconds
//! reduction = mean             # mean | max | last | quartile
//! encoding = hatch2x2          # threshold|hatch2x2|hatch3x3|pulse12|glyph3x5
//! layout = e5                  # e5|hatch3x3|glyph3x5|COLS,ROWS,CW,CH
//! presence = presence/dashboard.watch   # absent => no watch file, or stale
//! presence_max_age_s = 30
//! gate = stamp                 # stamp | refuse on a decorative verdict
//! ```
//!
//! Keys repeat only for `field`. Anything unknown, missing, duplicated, or
//! unresolvable is reported — with the line number — instead of guessed.
//!
//! `field = LABEL:PATH:UNIT[:LOW:HIGH][:VY_PATH]` — the optional trailing
//! `VY_PATH` names a second numeric member of the same sample (a north/south
//! position, a second rail, whatever). When present, the field's record
//! carries `vy = Δlevel(VY_PATH)` on the SAME unit and span as `PATH`; when
//! absent, `vy = 0` exactly as in 0.1. One path part may not contain `:` in
//! any form, so a 4th part is unambiguously the vy path and a 6th part can
//! only be the vy path after a `LOW:HIGH` pair.

use std::path::{Path, PathBuf};

use perspect::digest::EncodingId;
use perspect::panel::{CellGrid, Layout};
use perspect::tap::Reduction;

/// A field of a stream: where the number lives, how it is displayed, and what
/// range counts as the full level.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldSpec {
    /// Short name used in the tape payload and in frames' provenance line.
    pub label: String,
    /// `>`-separated JSON key path, e.g. `rails_uw>VDD_GPU`.
    pub path: String,
    /// Unit the producer stores it in and how to convert it for display.
    pub unit: Unit,
    /// `(low, high)` of the field's meaningful range: the level `x` is the
    /// clamped fraction of this span. `None` means x = the raw display value.
    pub span: Option<(f64, f64)>,
    /// Optional second numeric member of the same sample (`>`-path). When
    /// set, the field's record carries `vy = Δlevel(vy_path)` mapped through
    /// the same unit and span as `path` — the north/south half of the
    /// direction channel. `None` (every 0.1 config) keeps `vy = 0`.
    pub vy_path: Option<String>,
}

/// The unit conversions the fleet's `/v1` schemas need, named after the
/// conversion rather than the quantity so a config line is self-describing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// As stored.
    Raw,
    /// Microwatts -> watts (`rails_uw`).
    UwToW,
    /// Millidegrees -> degrees C (`thermals_mC`).
    McToC,
    /// Hertz -> MHz (`freqs_khz`: the map says khz, the payload is Hz —
    /// verified against `box-state`'s own text line, which divides by 1e6).
    HzToMHz,
    /// Hertz -> kHz (`freqs_khz`).
    HzToKHz,
    /// KiB -> GiB (`mem_*_kib`).
    KiBToGiB,
}

impl Unit {
    /// The multiplier from the stored value to the displayed value.
    pub fn divisor(&self) -> f64 {
        match self {
            Unit::Raw => 1.0,
            Unit::UwToW | Unit::HzToMHz => 1e6,
            Unit::McToC | Unit::HzToKHz => 1e3,
            Unit::KiBToGiB => 1_048_576.0,
        }
    }

    /// The display unit's short name, recorded on the tape.
    pub fn label(&self) -> &'static str {
        match self {
            Unit::Raw => "raw",
            Unit::UwToW => "W",
            Unit::McToC => "C",
            Unit::HzToMHz => "MHz",
            Unit::HzToKHz => "kHz",
            Unit::KiBToGiB => "GiB",
        }
    }

    /// Parse a unit token.
    pub fn parse(s: &str) -> Result<Unit, String> {
        Ok(match s {
            "raw" => Unit::Raw,
            "uw2w" => Unit::UwToW,
            "mc2c" => Unit::McToC,
            "hz2mhz" => Unit::HzToMHz,
            "hz2khz" => Unit::HzToKHz,
            "kib2gib" => Unit::KiBToGiB,
            other => {
                return Err(format!(
                    "unknown unit `{other}` (raw|uw2w|mc2c|hz2mhz|hz2khz|kib2gib)"
                ))
            }
        })
    }
}

/// `LABEL:PATH:UNIT[:LOW:HIGH][:VY_PATH]` — 3, 4, 5 or 6 parts:
/// `L:P:U`, `L:P:U:VYP`, `L:P:U:LO:HI`, `L:P:U:LO:HI:VYP`.
pub fn field_spec(value: &str) -> Result<FieldSpec, String> {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() < 3 || parts.len() > 6 {
        return Err(format!(
            "field `{value}`: want LABEL:PATH:UNIT[:LOW:HIGH][:VY_PATH] (3, 4, 5 or 6 `:`-parts)"
        ));
    }
    // 4th/6th part is the vy path; a 5-part spec is the frozen 0.1 span form.
    let vy_part = match parts.len() {
        4 | 6 => Some(parts[parts.len() - 1]),
        _ => None,
    };
    let label = parts[0];
    if label.is_empty()
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "field label `{label}`: use [A-Za-z0-9._-] (it becomes a tape key)"
        ));
    }
    if !label
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
    {
        return Err(format!("field label `{label}`: start it with a letter"));
    }
    let path = parts[1];
    if path.is_empty() || path.contains(':') {
        return Err(format!("field path `{path}`: empty"));
    }
    let unit = Unit::parse(parts[2])?;
    let vy_path = match vy_part {
        Some(v) => {
            if v.is_empty() || v.contains(':') {
                return Err(format!(
                    "field `{value}`: VY_PATH must be one non-empty `>`-path, no `:`"
                ));
            }
            Some(v.to_string())
        }
        None => None,
    };
    let span = if parts.len() >= 5 {
        // A 5- or 6-part spec carries LOW:HIGH at parts[3..5]; the 6th part,
        // when present, is the vy path (checked above).
        let low: f64 = parts[3]
            .parse()
            .map_err(|_| format!("field `{value}`: LOW is not a number: `{}`", parts[3]))?;
        let high: f64 = parts[4]
            .parse()
            .map_err(|_| format!("field `{value}`: HIGH is not a number: `{}`", parts[4]))?;
        // NaN-safe on purpose: an unordered span is rejected, not silently kept.
        if !matches!(high.partial_cmp(&low), Some(core::cmp::Ordering::Greater)) {
            return Err(format!("field `{value}`: span needs HIGH > LOW"));
        }
        Some((low, high))
    } else {
        None
    };
    Ok(FieldSpec {
        label: label.to_string(),
        path: path.to_string(),
        unit,
        span,
        vy_path,
    })
}

/// `[runtime]`: how the loop runs and where it writes.
#[derive(Clone, Debug, PartialEq)]
pub struct Runtime {
    /// The HLC node id (tick totality: no two producers may share it).
    pub node: u64,
    /// Default seconds between poll cycles.
    pub interval_s: u64,
    /// Records retained per source for the taps to look back over.
    pub retention: usize,
    /// Tape path (created if missing; appended, never rewritten).
    pub tape: PathBuf,
    /// Output root: frames go to `out/<site>/`.
    pub out: PathBuf,
    /// Optional pid file, written at start and removed at clean exit.
    pub pidfile: Option<PathBuf>,
    /// Halting convention: while this file exists the daemon exits after its
    /// current cycle (std cannot catch signals — see the module docs of
    /// `crate::run`). `Conf::load` defaults it to `STOP` next to the config
    /// file. The daemon never removes it: clearing STOP is the operator's
    /// call, the family precedent from the grid-poc collector.
    pub stopfile: Option<PathBuf>,
}

impl Default for Runtime {
    fn default() -> Self {
        Runtime {
            node: 1,
            interval_s: 10,
            retention: 256,
            tape: PathBuf::from("tape/runtime.jsonl"),
            out: PathBuf::from("out"),
            pidfile: None,
            stopfile: None,
        }
    }
}

/// A configured stream adapter.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceConf {
    /// Poll the preserved `box-state` instrument (or any command that prints
    /// one JSON document on stdout).
    BoxState(BoxStateConf),
    /// Tail a JSON-lines file from a byte offset.
    Jsonl(JsonlConf),
}

impl SourceConf {
    /// The configured name.
    pub fn name(&self) -> &str {
        match self {
            SourceConf::BoxState(c) => &c.name,
            SourceConf::Jsonl(c) => &c.name,
        }
    }

    /// The per-source poll interval override (`None` = the runtime default).
    pub fn interval_s(&self) -> Option<u64> {
        match self {
            SourceConf::BoxState(c) => c.interval_s,
            SourceConf::Jsonl(c) => c.interval_s,
        }
    }

    /// The fields this source maps.
    pub fn fields(&self) -> &[FieldSpec] {
        match self {
            SourceConf::BoxState(c) => &c.fields,
            SourceConf::Jsonl(c) => &c.fields,
        }
    }
}

/// `[source.NAME]` with `kind = boxstate`.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxStateConf {
    /// Section name.
    pub name: String,
    /// Program to run.
    pub command: PathBuf,
    /// Its argv.
    pub args: Vec<String>,
    /// Poll interval; `None` = the runtime default.
    pub interval_s: Option<u64>,
    /// Fields to map.
    pub fields: Vec<FieldSpec>,
    /// Ceiling on the refusal backoff: after a refusal the source waits this
    /// long instead of its interval ("do not hammer the guard").
    pub backoff_cap_s: u64,
}

/// `[source.NAME]` with `kind = jsonl`.
#[derive(Clone, Debug, PartialEq)]
pub struct JsonlConf {
    /// Section name.
    pub name: String,
    /// The file to tail.
    pub path: PathBuf,
    /// Poll interval; `None` = the runtime default.
    pub interval_s: Option<u64>,
    /// Where the record's time comes from (`>`-path). Empty = line index
    /// since the first accepted line, which is honest for files with no clock.
    pub ts_key: String,
    /// Fields to map.
    pub fields: Vec<FieldSpec>,
    /// The watermark's lateness allowance for this tail, in the stream's own
    /// time units (whole seconds since the first accepted sample, or the line
    /// index for a clockless file). `None` = UNGOVERNED: every record enters
    /// exactly as in 0.2, and the tail's `perspect::tick::Watermark` only
    /// tracks its head (single producer today — the min-over-producers
    /// semantics arm themselves when a multi-producer source exists).
    /// `Some(n)` arms the arrival gate (`Watermark::ingest`): a record
    /// stamped more than `n` behind the tail's watermark is refused entry —
    /// dropped-with-metric (`late_dropped` rides the tape line), never
    /// silently inserted into history (the −474.7 d shape, M4 review B1/A3).
    pub allowed_lateness: Option<u64>,
}

/// How a decorative verdict is handled: the design allows either
/// ("refused — or rendered with an honest decorative stamp").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Write the frames, stamped as decorative on every surface.
    Stamp,
    /// Write nothing at all: the gate withholds the view.
    Refuse,
}

/// A configured layout, by preset name or explicit geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutConf {
    /// E5's: 4x6 cells of 2x2 on the 8x13 panel.
    E5,
    /// 4x6 of 3x3, tight.
    Hatch3x3,
    /// 4x6 of 3x5, tight.
    Glyph3x5,
    /// `COLS,ROWS,CW,CH` on a tight panel.
    Custom {
        /// Cell columns.
        cols: usize,
        /// Cell rows.
        rows: usize,
        /// Pixels across a cell.
        cw: usize,
        /// Pixels down a cell.
        ch: usize,
    },
}

impl LayoutConf {
    /// The `perspect::panel::Layout` this names.
    pub fn resolve(&self) -> Layout {
        match self {
            LayoutConf::E5 => Layout::e5(),
            LayoutConf::Hatch3x3 => Layout::hatch3x3(),
            LayoutConf::Glyph3x5 => Layout::glyph3x5(),
            LayoutConf::Custom { cols, rows, cw, ch } => Layout::tight(CellGrid {
                cols: *cols,
                rows: *rows,
                cell_w: *cw,
                cell_h: *ch,
            }),
        }
    }

    /// A short description for `check` and the frames header.
    pub fn describe(&self) -> String {
        let l = self.resolve();
        format!(
            "{}x{} cells {}x{}px on {}x{}",
            l.grid.cols, l.grid.rows, l.grid.cell_w, l.grid.cell_h, l.panel.width, l.panel.height
        )
    }

    /// Parse `e5 | hatch3x3 | glyph3x5 | COLS,ROWS,CW,CH`.
    pub fn parse(s: &str) -> Result<LayoutConf, String> {
        match s {
            "e5" => return Ok(LayoutConf::E5),
            "hatch3x3" => return Ok(LayoutConf::Hatch3x3),
            "glyph3x5" => return Ok(LayoutConf::Glyph3x5),
            _ => {}
        }
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() != 4 {
            return Err(format!(
                "layout `{s}`: want e5|hatch3x3|glyph3x5|COLS,ROWS,CW,CH"
            ));
        }
        let num = |v: &str| -> Result<usize, String> {
            v.trim()
                .parse::<usize>()
                .map_err(|_| format!("layout `{s}`: `{v}` is not a positive integer"))
        };
        let (cols, rows, cw, ch) = (
            num(parts[0])?,
            num(parts[1])?,
            num(parts[2])?,
            num(parts[3])?,
        );
        if cols == 0 || rows == 0 || cw == 0 || ch == 0 {
            return Err(format!("layout `{s}`: all four numbers must be >= 1"));
        }
        if cols * rows > 4096 || cw * ch > 4096 {
            return Err(format!(
                "layout `{s}`: unreasonably large for a last-mile panel"
            ));
        }
        Ok(LayoutConf::Custom { cols, rows, cw, ch })
    }
}

/// `[site.NAME]`: a registered perspective plus its presence handle.
#[derive(Clone, Debug, PartialEq)]
pub struct SiteConf {
    /// Section name; also the `out/<name>/` directory.
    pub name: String,
    /// Source names whose retained windows this tap sees.
    pub sources: Vec<String>,
    /// `TapShape::window`, in seconds.
    pub window: u64,
    /// `TapShape::stride`, in seconds.
    pub stride: u64,
    /// `TapShape::reduction`.
    pub reduction: Reduction,
    /// `TapShape::domain`; `None` derives it from the records.
    pub domain: Option<(f64, f64, f64, f64)>,
    /// `TapShape::fidelity` (0.0 = no precision floor).
    pub fidelity: f64,
    /// The encoding to render through.
    pub encoding: EncodingId,
    /// The panel geometry.
    pub layout: LayoutConf,
    /// The presence watch file; `None` = handle permanently open.
    pub presence: Option<PathBuf>,
    /// How stale the watch file may be and still count as present.
    pub presence_max_age_s: u64,
    /// What to do with a decorative verdict.
    pub gate: Gate,
    /// Expose the 0.3 `FrameRisk` channels on the verdict path
    /// (`risk_fields = on`, default `off`): `renders.jsonl` lines gain
    /// additive `risk_*` keys and the `latest.txt` verdict line gains its
    /// risk tokens (plus a SILENT banner when the frame measured nothing —
    /// `FrameRisk::silent`). With the flag off every byte of the 0.2
    /// verdict surface is unchanged: the legible/DECORATIVE/refused
    /// vocabulary is load-bearing for live consumers.
    pub risk_fields: bool,
}

impl SiteConf {
    /// The tap shape this site registered.
    pub fn shape(&self) -> perspect::tap::TapShape {
        let base = perspect::tap::TapShape::new(self.window, self.stride, self.reduction);
        let with_domain = match self.domain {
            Some(d) => base.with_domain(d),
            None => base,
        };
        with_domain.with_fidelity(self.fidelity)
    }
}

/// A parsed, validated configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct Conf {
    /// The loop.
    pub runtime: Runtime,
    /// The streams, in file order.
    pub sources: Vec<SourceConf>,
    /// The observers, in file order.
    pub sites: Vec<SiteConf>,
}

impl Conf {
    /// Read and parse a config file.
    pub fn load(path: &Path) -> Result<Conf, Vec<String>> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| vec![format!("{}: {}", path.display(), e)])?;
        let mut conf = parse(&text)?;
        // Relative paths in the file mean "next to this file", so the daemon can
        // be started from anywhere and still find its tape and its streams.
        if let Some(base) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            conf.resolve_against(base);
        }
        // The halting convention defaults to a `STOP` file next to the
        // config (a bare relative config name: in the current directory).
        if conf.runtime.stopfile.is_none() {
            let base = match path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => PathBuf::from("."),
            };
            conf.runtime.stopfile = Some(base.join("STOP"));
        }
        Ok(conf)
    }

    /// Make every relative path in the config resolve against `base` — the
    /// directory the config file lives in, so a daemon can be started from
    /// anywhere and still find its tape, its streams and its watch files.
    /// Absolute paths are left exactly as written.
    pub fn resolve_against(&mut self, base: &Path) {
        let join = |p: &PathBuf| -> PathBuf {
            if p.is_absolute() {
                p.clone()
            } else {
                base.join(p)
            }
        };
        self.runtime.tape = join(&self.runtime.tape);
        self.runtime.out = join(&self.runtime.out);
        self.runtime.pidfile = self.runtime.pidfile.as_ref().map(join);
        self.runtime.stopfile = self.runtime.stopfile.as_ref().map(join);
        for s in &mut self.sources {
            match s {
                // A bare program name (no '/') is a PATH lookup, not a file
                // relative to the config, so it is left alone.
                SourceConf::BoxState(b) => {
                    if b.command.display().to_string().contains('/') {
                        b.command = join(&b.command);
                    }
                }
                SourceConf::Jsonl(j) => j.path = join(&j.path),
            }
        }
        for site in &mut self.sites {
            site.presence = site.presence.as_ref().map(join);
        }
    }

    /// Look up a source by section name.
    pub fn source(&self, name: &str) -> Option<&SourceConf> {
        self.sources.iter().find(|s| s.name() == name)
    }
}

/// One section of the file: its kind, name, and `key = value` occurrences.
type Keys<'a> = Vec<(&'a str, &'a str, usize)>;

/// The parsed-but-unvalidated file: `(section kind, section name, keys)`.
type Sections = Vec<(String, String, Vec<(String, String, usize)>)>;

/// Parse config text into a validated [`Conf`], or every problem found.
///
/// ```
/// use perspect_runtime::conf;
///
/// let good = concat!(
///     "[runtime]\n",
///     "node = 3\ninterval_s = 5\nretention = 64\n",
///     "tape = t.jsonl\nout = o\n\n",
///     "[source.s]\nkind = jsonl\npath = s.jsonl\n",
///     "field = w:rails_uw>VDD_GPU:uw2w:0:40\n\n",
///     "[site.x]\nsource = s\nwindow = 60\nstride = 12\nreduction = mean\n",
///     "encoding = hatch2x2\nlayout = e5\ngate = stamp\n",
/// );
/// let c = conf::parse(good).expect("the documented grammar parses");
/// assert_eq!(c.runtime.node, 3);
/// assert_eq!(c.sources.len(), 1);
/// assert_eq!(c.sites[0].name, "x");
///
/// // A bad enum or a dangling source reference is reported, never guessed:
/// let bad = good.replace("kind = jsonl", "kind = toml").replace("source = s", "source = q");
/// let errs = conf::parse(&bad).unwrap_err();
/// assert!(errs.iter().any(|e| e.contains("unknown kind `toml`")), "{errs:?}");
/// assert!(errs.iter().any(|e| e.contains("not a declared [source.NAME]")), "{errs:?}");
/// ```
///
pub fn parse(text: &str) -> Result<Conf, Vec<String>> {
    let mut errs: Vec<String> = Vec::new();
    // (kind, name, keys)
    let mut sections: Sections = Vec::new();

    for (idx, raw) in text.lines().enumerate() {
        let line = idx + 1;
        // Cut inline `#` comments (outside double quotes) before anything
        // else, so `[runtime]  # loop` and `node = 7 # id` are legal. A
        // quote opened and never closed is an error, not a guessed comment.
        let (cut, quote_open) = strip_inline_comment(raw);
        if quote_open {
            errs.push(format!(
                "line {line}: unterminated `\"` — close the quote or move the `#`"
            ));
            continue;
        }
        let t = cut.trim();
        if t.is_empty() || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') {
            let end = match t.find(']') {
                Some(e) => e,
                None => {
                    errs.push(format!("line {line}: unterminated section header `{t}`"));
                    continue;
                }
            };
            let head = t[1..end].trim();
            let (kind, name) = match head.split_once('.') {
                Some((k, n)) => (k.trim().to_string(), n.trim().to_string()),
                None => (head.trim().to_string(), String::new()),
            };
            let known = match kind.as_str() {
                "runtime" => name.is_empty(),
                "source" | "site" => !name.is_empty(),
                _ => {
                    errs.push(format!(
                        "line {line}: unknown section `[{head}]` (runtime|source|site)"
                    ));
                    continue;
                }
            };
            if !known {
                errs.push(format!(
                    "line {line}: `[{head}]` needs the opposite shape: runtime takes no name, source/site take one"
                ));
                continue;
            }
            if sections.iter().any(|(k, n, _)| *k == kind && *n == name) {
                errs.push(format!("line {line}: duplicate section `[{head}]`"));
                continue;
            }
            sections.push((kind, name, Vec::new()));
            continue;
        }
        let (k, v) = match t.split_once('=') {
            Some(kv) => match unquote_value(kv.1.trim()) {
                Ok(v) => (kv.0.trim().to_string(), v),
                Err(e) => {
                    errs.push(format!("line {line}: {e}"));
                    continue;
                }
            },
            None => {
                errs.push(format!("line {line}: not a `key = value` line: `{t}`"));
                continue;
            }
        };
        match sections.last_mut() {
            Some(sec) => sec.2.push((k, v, line)),
            None => errs.push(format!("line {line}: `{t}` outside any section")),
        }
    }

    let borrow: Vec<(String, String, Keys<'_>)> = sections
        .iter()
        .map(|(k, n, keys)| {
            (
                k.clone(),
                n.clone(),
                keys.iter()
                    .map(|(a, b, l)| (a.as_str(), b.as_str(), *l))
                    .collect(),
            )
        })
        .collect();

    let declared: Vec<String> = sections
        .iter()
        .filter(|(k, _, _)| k == "source")
        .map(|(_, n, _)| n.clone())
        .collect();
    let mut runtime = Runtime::default();
    let mut sources: Vec<SourceConf> = Vec::new();
    let mut sites: Vec<SiteConf> = Vec::new();
    // (site, referenced source, line) for every site section, valid or not, so a
    // dangling reference is reported even when the site has other problems.
    let mut site_refs: Vec<(String, String, usize)> = Vec::new();

    for (kind, name, keys) in &borrow {
        match kind.as_str() {
            "runtime" => runtime = runtime_section(keys, &mut errs),
            "source" => {
                if let Some(s) = source_section(name, keys, &mut errs) {
                    sources.push(s);
                }
            }
            "site" => {
                if let Some(s) = site_section(name, keys, &mut errs, &mut site_refs) {
                    sites.push(s);
                }
            }
            _ => {}
        }
    }

    if sources.is_empty() {
        errs.push("no [source.NAME] sections: the daemon needs at least one stream".to_string());
    }
    if sites.is_empty() {
        errs.push("no [site.NAME] sections: the daemon needs at least one observer".to_string());
    }
    for (site, want, line) in &site_refs {
        if !declared.iter().any(|n| n == want) {
            errs.push(format!(
                "line {line}: site `{site}`: source `{want}` is not a declared [source.NAME]"
            ));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for s in &sources {
        if !seen.insert(s.name().to_string()) {
            // `sections` already rejects duplicate headers; kept as a guard.
            errs.push(format!("duplicate source `{}`", s.name()));
        }
    }
    if errs.is_empty() {
        Ok(Conf {
            runtime,
            sources,
            sites,
        })
    } else {
        Err(errs)
    }
}

/// Cut an inline comment: everything up to the first `#` that appears outside
/// a double-quoted span is kept; the flag says whether a quote was left open
/// at end of line (an error the caller reports). `;` stays whole-line only.
fn strip_inline_comment(line: &str) -> (String, bool) {
    let mut out = String::with_capacity(line.len());
    let mut quoted = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                out.push(ch);
            }
            '#' if !quoted => return (out, false),
            _ => out.push(ch),
        }
    }
    (out, quoted)
}

/// Unwrap a fully double-quoted value, so `path = "odd # name.json"` keeps
/// its `#`. This grammar has no escapes: a value that starts with `"` must
/// end with one, and everything between is literal.
fn unquote_value(v: &str) -> Result<String, String> {
    if v.starts_with('"') {
        let b = v.as_bytes();
        if b.len() >= 2 && b[b.len() - 1] == b'"' {
            Ok(v[1..v.len() - 1].to_string())
        } else {
            Err(format!(
                "value `{v}`: starts with a quote but does not end with one"
            ))
        }
    } else {
        Ok(v.to_string())
    }
}

/// `keys.get(k)`-ish helpers over the borrowed section.
fn one<'a>(keys: &Keys<'a>, want: &str) -> Option<(&'a str, usize)> {
    keys.iter()
        .find(|(k, _, _)| *k == want)
        .map(|(_, v, l)| (*v, *l))
}

fn all<'a>(keys: &Keys<'a>, want: &str) -> Vec<(&'a str, usize)> {
    keys.iter()
        .filter(|(k, _, _)| *k == want)
        .map(|(_, v, l)| (*v, *l))
        .collect()
}

fn reject_unknown(keys: &Keys<'_>, allowed: &[&str], where_: &str, errs: &mut Vec<String>) {
    for (k, _, line) in keys {
        if !allowed.contains(k) {
            errs.push(format!(
                "line {line}: unknown key `{k}` in {where_} (allowed: {})",
                allowed.join(", ")
            ));
        }
    }
}

fn req_num<T: std::str::FromStr>(
    keys: &Keys<'_>,
    key: &str,
    where_: &str,
    errs: &mut Vec<String>,
) -> Option<T>
where
    T::Err: std::fmt::Display,
{
    match one(keys, key) {
        Some((v, line)) => match v.parse::<T>() {
            Ok(n) => Some(n),
            Err(e) => {
                errs.push(format!("line {line}: {where_} `{key} = {v}`: {e}"));
                None
            }
        },
        None => {
            errs.push(format!("{where_}: missing required key `{key}"));
            None
        }
    }
}

fn opt_num<T: std::str::FromStr>(
    keys: &Keys<'_>,
    key: &str,
    where_: &str,
    errs: &mut Vec<String>,
) -> Option<Option<T>>
where
    T::Err: std::fmt::Display,
{
    match one(keys, key) {
        Some((v, line)) => match v.parse::<T>() {
            Ok(n) => Some(Some(n)),
            Err(e) => {
                errs.push(format!("line {line}: {where_} `{key} = {v}`: {e}"));
                None
            }
        },
        None => Some(None),
    }
}

fn fields_of(name: &str, keys: &Keys<'_>, errs: &mut Vec<String>) -> Vec<FieldSpec> {
    let mut out = Vec::new();
    for (v, line) in all(keys, "field") {
        match field_spec(v) {
            Ok(f) => {
                if out.iter().any(|e: &FieldSpec| e.label == f.label) {
                    errs.push(format!(
                        "line {line}: source `{name}`: duplicate field label `{}`",
                        f.label
                    ));
                }
                out.push(f);
            }
            Err(e) => errs.push(format!("line {line}: {e}")),
        }
    }
    if out.is_empty() {
        errs.push(format!(
            "source `{name}`: needs at least one `field = LABEL:PATH:UNIT[:LOW:HIGH]`"
        ));
    }
    out
}

fn runtime_section(keys: &Keys<'_>, errs: &mut Vec<String>) -> Runtime {
    reject_unknown(
        keys,
        &[
            "node",
            "interval_s",
            "retention",
            "tape",
            "out",
            "pidfile",
            "stopfile",
        ],
        "[runtime]",
        errs,
    );
    let mut out = Runtime::default();
    out.node = req_num::<u64>(keys, "node", "[runtime]", errs).unwrap_or(out.node);
    out.interval_s =
        req_num::<u64>(keys, "interval_s", "[runtime]", errs).unwrap_or(out.interval_s);
    out.retention = req_num::<usize>(keys, "retention", "[runtime]", errs).unwrap_or(out.retention);
    out.tape = req_num::<String>(keys, "tape", "[runtime]", errs)
        .map(PathBuf::from)
        .unwrap_or(out.tape);
    out.out = req_num::<String>(keys, "out", "[runtime]", errs)
        .map(PathBuf::from)
        .unwrap_or(out.out);
    out.pidfile = opt_num::<String>(keys, "pidfile", "[runtime]", errs)
        .flatten()
        .map(PathBuf::from);
    out.stopfile = opt_num::<String>(keys, "stopfile", "[runtime]", errs)
        .flatten()
        .map(PathBuf::from);
    if out.retention == 0 {
        errs.push("[runtime]: retention must be >= 1".to_string());
    }
    if out.tape.as_os_str().is_empty() || out.out.as_os_str().is_empty() {
        errs.push("[runtime]: tape and out must not be empty".to_string());
    }
    out
}

fn source_section(name: &str, keys: &Keys<'_>, errs: &mut Vec<String>) -> Option<SourceConf> {
    let where_ = format!("[source.{name}]");
    let kind = match one(keys, "kind") {
        Some((v, _)) => v.to_string(),
        None => {
            errs.push(format!(
                "{where_}: missing required key `kind` (boxstate|jsonl)"
            ));
            return None;
        }
    };
    let interval = opt_num::<u64>(keys, "interval_s", &where_, errs).flatten();
    let fields = fields_of(name, keys, errs);
    match kind.as_str() {
        "boxstate" => {
            reject_unknown(
                keys,
                &[
                    "kind",
                    "command",
                    "args",
                    "interval_s",
                    "field",
                    "backoff_cap_s",
                ],
                &where_,
                errs,
            );
            let command = match one(keys, "command") {
                Some((v, _)) if !v.is_empty() => PathBuf::from(v),
                _ => {
                    errs.push(format!("{where_}: boxstate needs `command`"));
                    return None;
                }
            };
            let args = match one(keys, "args") {
                Some((v, _)) => v.split_whitespace().map(|s| s.to_string()).collect(),
                None => vec!["json".to_string()],
            };
            let backoff_cap_s = opt_num::<u64>(keys, "backoff_cap_s", &where_, errs).flatten();
            let cap =
                backoff_cap_s.unwrap_or_else(|| interval.unwrap_or(10).saturating_mul(4).max(1));
            Some(SourceConf::BoxState(BoxStateConf {
                name: name.to_string(),
                command,
                args,
                interval_s: interval,
                fields,
                backoff_cap_s: cap,
            }))
        }
        "jsonl" => {
            reject_unknown(
                keys,
                &[
                    "kind",
                    "path",
                    "ts_key",
                    "interval_s",
                    "field",
                    "allowed_lateness",
                ],
                &where_,
                errs,
            );
            let path = match one(keys, "path") {
                Some((v, _)) if !v.is_empty() => PathBuf::from(v),
                _ => {
                    errs.push(format!("{where_}: jsonl needs `path`"));
                    return None;
                }
            };
            let ts_key = one(keys, "ts_key")
                .map(|(v, _)| v.to_string())
                .unwrap_or_else(|| "unix_ts".to_string());
            let allowed_lateness =
                opt_num::<u64>(keys, "allowed_lateness", &where_, errs).flatten();
            Some(SourceConf::Jsonl(JsonlConf {
                name: name.to_string(),
                path,
                interval_s: interval,
                ts_key,
                fields,
                allowed_lateness,
            }))
        }
        other => {
            errs.push(format!("{where_}: unknown kind `{other}` (boxstate|jsonl)"));
            None
        }
    }
}

fn reduction_of(v: &str, line: usize, errs: &mut Vec<String>) -> Reduction {
    match v {
        "mean" => Reduction::Mean,
        "max" => Reduction::Max,
        "last" => Reduction::Last,
        "quartile" => Reduction::Quartile,
        other => {
            errs.push(format!(
                "line {line}: reduction `{other}`: want mean|max|last|quartile"
            ));
            Reduction::Mean
        }
    }
}

fn encoding_of(v: &str, line: usize, errs: &mut Vec<String>) -> Option<EncodingId> {
    match v {
        "threshold" => Some(EncodingId::Threshold),
        "hatch2x2" => Some(EncodingId::Hatch2x2),
        "hatch3x3" => Some(EncodingId::Hatch3x3),
        "pulse12" => Some(EncodingId::Pulse12),
        "glyph3x5" => Some(EncodingId::Glyph3x5),
        other => {
            errs.push(format!(
                "line {line}: encoding `{other}`: want threshold|hatch2x2|hatch3x3|pulse12|glyph3x5"
            ));
            None
        }
    }
}

fn domain_of(v: &str, line: usize, errs: &mut Vec<String>) -> Option<(f64, f64, f64, f64)> {
    let parts: Vec<&str> = v.split(',').collect();
    if parts.len() != 4 {
        errs.push(format!("line {line}: domain `{v}`: want X0,Y0,X1,Y1"));
        return None;
    }
    let nums: Vec<f64> = parts
        .iter()
        .filter_map(|p| p.trim().parse::<f64>().ok())
        .collect();
    if nums.len() != 4 {
        errs.push(format!("line {line}: domain `{v}`: four numbers expected"));
        return None;
    }
    if !(nums[2] > nums[0] && nums[3] > nums[1]) {
        errs.push(format!(
            "line {line}: domain `{v}`: needs X1 > X0 and Y1 > Y0"
        ));
        return None;
    }
    Some((nums[0], nums[1], nums[2], nums[3]))
}

/// The cell geometry an encoding's alphabet was drawn for (`encode.rs`/// `expect_cells`): `None` means any cell size is legal.
pub fn cell_requirement(encoding: EncodingId) -> Option<(usize, usize)> {
    match encoding {
        EncodingId::Threshold => None,
        EncodingId::Hatch2x2 => Some((2, 2)),
        EncodingId::Hatch3x3 => Some((3, 3)),
        EncodingId::Pulse12 => None,
        EncodingId::Glyph3x5 => Some((3, 5)),
    }
}

fn site_section(
    name: &str,
    keys: &Keys<'_>,
    errs: &mut Vec<String>,
    refs: &mut Vec<(String, String, usize)>,
) -> Option<SiteConf> {
    let where_ = format!("[site.{name}]");
    reject_unknown(
        keys,
        &[
            "source",
            "window",
            "stride",
            "reduction",
            "domain",
            "fidelity",
            "encoding",
            "layout",
            "presence",
            "presence_max_age_s",
            "gate",
            "risk_fields",
        ],
        &where_,
        errs,
    );
    let sources: Vec<String> = one(keys, "source")
        .map(|(v, _)| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if sources.is_empty() {
        errs.push(format!("{where_}: needs `source = NAME[,NAME]`"));
    }
    for (line_idx, want) in sources.iter().enumerate() {
        refs.push((
            name.to_string(),
            want.clone(),
            one(keys, "source").map(|(_, l)| l).unwrap_or(line_idx + 1),
        ));
    }
    for (k, v, line) in keys {
        if k == &"source" && v.contains('=') {
            errs.push(format!("line {line}: source `{v}` looks malformed"));
        }
    }
    let window = req_num::<u64>(keys, "window", &where_, errs);
    let stride = req_num::<u64>(keys, "stride", &where_, errs);
    if matches!(stride, Some(0)) {
        errs.push(format!(
            "{where_}: stride must be >= 1 (a zero-width bucket taps nothing)"
        ));
    }
    let reduction = one(keys, "reduction").map(|(v, l)| reduction_of(v, l, errs));
    let encoding = one(keys, "encoding").and_then(|(v, l)| encoding_of(v, l, errs));
    let layout = match one(keys, "layout") {
        Some((v, line)) => match LayoutConf::parse(v) {
            Ok(l) => Some(l),
            Err(e) => {
                errs.push(format!("line {line}: {e}"));
                None
            }
        },
        None => {
            errs.push(format!("{where_}: missing required key `layout`"));
            None
        }
    };
    let domain = match one(keys, "domain") {
        Some((v, line)) => domain_of(v, line, errs),
        None => None,
    };
    let fidelity = opt_num::<f64>(keys, "fidelity", &where_, errs)
        .flatten()
        .unwrap_or(0.0);
    if !matches!(
        fidelity.partial_cmp(&0.0),
        Some(core::cmp::Ordering::Greater) | Some(core::cmp::Ordering::Equal)
    ) {
        errs.push(format!("{where_}: fidelity must be >= 0.0"));
    }
    let presence = one(keys, "presence").map(|(v, _)| PathBuf::from(v));
    let presence_max_age_s = opt_num::<u64>(keys, "presence_max_age_s", &where_, errs)
        .flatten()
        .unwrap_or(30);
    let gate = match one(keys, "gate") {
        Some((v, line)) => match v {
            "stamp" => Gate::Stamp,
            "refuse" => Gate::Refuse,
            other => {
                errs.push(format!("line {line}: gate `{other}`: want stamp|refuse"));
                Gate::Stamp
            }
        },
        None => Gate::Stamp,
    };
    // 0.3, default OFF: the FrameRisk exposure is opt-in so the 0.2 verdict
    // surface (the dashboard's legible/DECORATIVE/refused vocabulary) stays
    // byte-identical for every config that does not ask for the new keys.
    let risk_fields = match one(keys, "risk_fields") {
        Some((v, line)) => match v {
            "on" => true,
            "off" => false,
            other => {
                errs.push(format!("line {line}: risk_fields `{other}`: want on|off"));
                false
            }
        },
        None => false,
    };
    if let (Some(enc), Some(lay)) = (encoding, layout) {
        if let Some((cw, ch)) = cell_requirement(enc) {
            let g = lay.resolve().grid;
            if g.cell_w != cw || g.cell_h != ch {
                errs.push(format!(
                    "{where_}: encoding `{}` needs {cw}x{ch} cells, layout gives {}x{} - the battery refuses a truncated alphabet, so this is a config error, not a render",
                    enc.name(),
                    g.cell_w,
                    g.cell_h
                ));
            }
        }
    }
    let (window, stride, reduction, encoding, layout) =
        match (window, stride, reduction, encoding, layout) {
            (Some(w), Some(s), Some(r), Some(e), Some(l)) => (w, s, r, e, l),
            _ => return None,
        };
    Some(SiteConf {
        name: name.to_string(),
        sources,
        window,
        stride,
        reduction,
        domain,
        fidelity,
        encoding,
        layout,
        presence,
        presence_max_age_s,
        gate,
        risk_fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
[runtime]
node = 7
interval_s = 5
retention = 64
tape = t/rt.jsonl
out = o
pidfile = run.pid

[source.thor]
kind = boxstate
command = /opt/bin/box-state
args = json
interval_s = 12
field = watts:rails_uw>VDD_GPU:uw2w:0:40
field = temp:thermals_mC>tj-thermal(thermal_zone0)>temp:mc2c:20:110
field = freq:freqs_khz>gpu-gpc-0:hz2mhz:0:2000

[source.stream]
kind = jsonl
path = example/stream.jsonl
ts_key = unix_ts
field = watts:rails_uw>VDD_GPU:uw2w:0:40

[site.dashboard]
source = thor,stream
window = 60
stride = 12
reduction = mean
encoding = hatch2x2
layout = e5
presence = presence/dashboard.watch
presence_max_age_s = 30

[site.watcher]
source = stream
window = 1
stride = 1
reduction = last
encoding = hatch2x2
layout = 6,4,2,2
gate = refuse

[site.auditor]
source = stream
window = 120
stride = 30
reduction = quartile
encoding = glyph3x5
layout = glyph3x5
presence = presence/auditor.watch
"#;

    #[test]
    fn parses_the_documented_grammar() {
        let c = parse(GOOD).expect("good config must parse");
        assert_eq!(c.runtime.node, 7);
        assert_eq!(c.runtime.interval_s, 5);
        assert_eq!(c.runtime.retention, 64);
        assert_eq!(c.runtime.pidfile, Some(PathBuf::from("run.pid")));
        assert_eq!(c.sources.len(), 2);
        assert_eq!(c.sites.len(), 3);
        let bs = match &c.sources[0] {
            SourceConf::BoxState(b) => b,
            other => panic!("expected boxstate, got {other:?}"),
        };
        assert_eq!(bs.args, vec!["json".to_string()]);
        assert_eq!(bs.fields.len(), 3);
        assert_eq!(bs.fields[0].unit, Unit::UwToW);
        assert_eq!(bs.fields[0].span, Some((0.0, 40.0)));
        assert_eq!(bs.backoff_cap_s, 48);
        let jsonl = match &c.sources[1] {
            SourceConf::Jsonl(j) => j,
            other => panic!("expected jsonl, got {other:?}"),
        };
        assert_eq!(jsonl.ts_key, "unix_ts");
        assert_eq!(c.sites[0].sources, vec!["thor", "stream"]);
        assert_eq!(c.sites[0].window, 60);
        assert_eq!(
            c.sites[1].layout,
            LayoutConf::Custom {
                cols: 6,
                rows: 4,
                cw: 2,
                ch: 2
            }
        );
        assert_eq!(c.sites[1].gate, Gate::Refuse);
        assert_eq!(c.sites[2].presence_max_age_s, 30);
        // A tap shape comes out of the site, ready for the engine.
        let shape = c.sites[0].shape();
        assert_eq!(
            (shape.window, shape.stride, shape.reduction),
            (60, 12, Reduction::Mean)
        );
        assert_eq!(shape.fidelity, 0.0);
    }

    #[test]
    fn reports_every_problem_with_its_line() {
        let bad = "\n[runtime]\nnode = x\ninterval_s = 5\nretention = 64\ntape = t\nout = o\nbogus = 1\n\n[source.a]\nkind = syslog\nfield = watts:rails_uw>VDD_GPU:uw2w\n\n[site.s]\nsource = missing\nwindow = 10\nstride = 0\nreduction = median\nencoding = hatch9x9\nlayout = e5\n\n[site.s]\nsource = a\nwindow = 1\nstride = 1\nreduction = mean\nencoding = hatch2x2\nlayout = e5\n";
        let errs = parse(bad).expect_err("must not parse");
        let joined = errs.join("\n");
        for want in [
            "line 3: [runtime] `node = x`",
            "unknown key `bogus`",
            "unknown kind `syslog`",
            "stride must be >= 1",
            "reduction `median`",
            "encoding `hatch9x9`",
            "is not a declared [source.NAME]",
            "duplicate section `[site.s]`",
        ] {
            assert!(joined.contains(want), "missing {want:?} in:\n{joined}");
        }
    }

    #[test]
    fn field_specs_and_units_are_strict() {
        let f = field_spec("w:rails_uw>VDD_GPU:uw2w:0:40").unwrap();
        assert_eq!(
            (f.label.as_str(), f.path.as_str(), f.unit.divisor()),
            ("w", "rails_uw>VDD_GPU", 1e6)
        );
        assert!(field_spec("w:rails_uw>VDD_GPU:uw2w:40:0").is_err());
        assert!(field_spec("w:rails_uw>VDD_GPU:nope").is_err());
        assert!(field_spec("1bad:a:b").is_err());
        // 0.2: a 4th part is now the vy path (0.1 rejected 4-part specs).
        assert_eq!(
            field_spec("a:b:raw:1").unwrap().vy_path.as_deref(),
            Some("1")
        );
        assert!(field_spec("a:b:raw:1:2:3:4").is_err());
        assert_eq!(field_spec("a:b:raw").unwrap().span, None);
        assert_eq!(Unit::KiBToGiB.divisor(), 1_048_576.0);
    }

    #[test]
    fn layouts_resolve_to_engine_geometry() {
        assert_eq!(LayoutConf::E5.resolve().panel.width, 8);
        let custom = LayoutConf::parse("4,6,3,5").unwrap();
        assert_eq!(custom.resolve().panel.height, 30);
        assert!(LayoutConf::parse("4,6,3").is_err());
        assert!(LayoutConf::parse("0,6,3,5").is_err());
        assert!(LayoutConf::parse("999,999,9,9").is_err());
    }

    #[test]
    fn inline_comments_are_cut_and_quoted_values_keep_their_hash() {
        let text = "\n[runtime]  # the loop\nnode = 7 # HLC id\ninterval_s = 5\nretention = 64\ntape = t\nout = o\npidfile = \"run#1.pid\" # a quoted hash is content\n; whole-line semicolons stay whole-line\n\n[source.s]\nkind = jsonl  # the stream\npath = s.jsonl\nfield = w:a>b:raw # field specs cut cleanly\n\n[site.x]\nsource = s\nwindow = 10\nstride = 1\nreduction = mean\nencoding = hatch2x2\nlayout = e5\n";
        let c = parse(text).expect("inline comments must parse");
        assert_eq!(c.runtime.node, 7);
        assert_eq!(c.runtime.pidfile, Some(PathBuf::from("run#1.pid")));
        assert_eq!(c.sources.len(), 1);
        let j = match &c.sources[0] {
            SourceConf::Jsonl(j) => j,
            _ => panic!("expected jsonl"),
        };
        assert_eq!(j.fields[0].path, "a>b");
        // An unterminated quote is reported, not guessed around.
        let bad = "[runtime]\nnode = 1\ninterval_s = 1\nretention = 1\ntape = t\nout = o\n[source.s]\nkind = jsonl\npath = \"oops.jsonl\nfield = w:a>b:raw\n";
        let errs = parse(bad).expect_err("must not parse");
        let joined = errs.join("\n");
        assert!(joined.contains("unterminated"), "{joined}");
    }

    #[test]
    fn field_specs_take_an_optional_vy_path() {
        let f = field_spec("s:s0>x:raw:-4500:4500:s0>y").unwrap();
        assert_eq!(f.vy_path.as_deref(), Some("s0>y"));
        assert_eq!(f.span, Some((-4500.0, 4500.0)));
        let g = field_spec("s:s0>x:raw:s0>y").unwrap();
        assert_eq!(g.vy_path.as_deref(), Some("s0>y"));
        assert_eq!(g.span, None);
        // The 0.1 forms parse exactly as before: no vy path.
        assert_eq!(
            field_spec("w:rails_uw>VDD_GPU:uw2w:0:40").unwrap().vy_path,
            None
        );
        assert_eq!(field_spec("w:rails_uw>VDD_GPU:uw2w").unwrap().vy_path, None);
        // Bad shapes stay errors: empty vy paths, a non-numeric span, 7 parts.
        assert!(field_spec("a:b:raw:").is_err());
        assert!(field_spec("a:b:raw:0:1:").is_err());
        assert!(field_spec("a:b:raw:x:y:z").is_err());
        assert!(field_spec("a:b:raw:a:b:c:d").is_err());
    }

    #[test]
    fn load_defaults_the_stop_file_next_to_the_config() {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "perspect-runtime-conf-{}-stopfile",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("runtime.conf");
        std::fs::write(&p, GOOD).unwrap();
        let c = Conf::load(&p).expect("GOOD loads");
        assert_eq!(c.runtime.stopfile, Some(dir.join("STOP")));
        // An explicit key wins, resolved against the config directory.
        std::fs::write(&p, GOOD.replace("out = o\n", "out = o\nstopfile = HALT\n")).unwrap();
        let c = Conf::load(&p).expect("explicit stopfile loads");
        assert_eq!(c.runtime.stopfile, Some(dir.join("HALT")));
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn the_shipped_example_config_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("example/runtime.conf");
        let c = Conf::load(&path).unwrap_or_else(|e| panic!("{}: {:?}", path.display(), e));
        assert!(!c.sources.is_empty() && !c.sites.is_empty());
        // The example taps both adapters: a live instrument and the fixture.
        assert!(c
            .sources
            .iter()
            .any(|s| matches!(s, SourceConf::BoxState(_))));
        assert!(c.sources.iter().any(|s| matches!(s, SourceConf::Jsonl(_))));
        // And it declares an absent site, so the zero-render law is visible.
        assert!(c.sites.iter().any(|s| s.presence.is_some()));
    }
}
