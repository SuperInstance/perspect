//! Observer sites: a registered perspective, a presence handle, and the two
//! files a present observer gets.
//!
//! The engine's economy, at daemon level: presence is a **watch file**, not a
//! flag in the config. A site is present iff its file exists and its mtime is
//! within `presence_max_age_s` — the design's explicit-open/close handle rule
//! expressed in the filesystem, which is what a watcher script, a quest runner
//! or a human pane can touch without talking to the daemon at all. No file, or
//! a stale one: [`perspect::digest::Render::NotPresent`], zero frames, zero
//! bytes, and no `out/<site>/` directory.
//!
//! A present site gets two files:
//!
//! * `out/<site>/latest.txt` — provenance header, the gate verdict beside the
//!   frame digest, then the ASCII panels. Staged as `.part` and renamed, so a
//!   reader never sees half a panel.
//! * `out/<site>/renders.jsonl` — one canonical-JSON line per materialised
//!   render: verdict, both accuracies, contrast, bits/frame, frame count, frame
//!   digest, datum, tick seq. This is the tape's counterpart on the view side:
//!   what was shown, to whom, and what it was measured to carry.
//!
//! A decorative verdict follows `gate = stamp | refuse`: the design allows
//! either ("refused — or rendered with an honest decorative stamp"), so the
//! daemon does not pick one silently.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fleet_cell::json::Value;
use perspect::digest::{Address, Digest, Perspective, Render, SiteId};
use perspect::grade::{FrameRisk, FrameState, Verdict};
use perspect::rng::fnv1a64_words;
use perspect::sheet::ascii_panel;
use perspect::tap::Reduction;

use crate::conf::{Gate, SiteConf};
use crate::tape::hex;

/// Which commit this render belongs to.
#[derive(Clone, Debug)]
pub struct RenderContext {
    /// Cycle index (0-based).
    pub cycle: u64,
    /// Wall clock as the tape renders it (unix seconds, Python-`repr` float).
    pub ts_token: String,
    /// Tape `seq` of the last tick committed this cycle; -1 when none was.
    pub tick_seq: i64,
    /// The daemon's HLC node id.
    pub node: u64,
}

/// The 0.3 per-frame risk pass, flattened to plain values so the verdict
/// surfaces (renders.jsonl, latest.txt) can print it without carrying the
/// engine type. Present only when the site sets `risk_fields = on` — the
/// 0.2 render surfaces stay byte-identical with the flag off, because the
/// dashboard's legible/DECORATIVE/refused vocabulary is load-bearing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiskInfo {
    /// Mean over confusion rows of (own-class minus best-wrong-class):
    /// the channel's discrimination margin.
    pub margin_fraction: f64,
    /// Fraction of cells carrying the explicit absent symbol (support 0).
    pub absent_fraction: f64,
    /// Oldest freshest record among measured cells, stream ticks; `None`
    /// when the field carries no time channel or every cell is absent.
    pub max_staleness: Option<u64>,
    /// Smallest per-cell support (the e-value sample-size floor).
    pub min_support: u32,
    /// Fraction of cells where the stride folded two or more records into
    /// one vector (sub-stride phase collapse, E1/A5).
    pub alias_fold_fraction: f64,
    /// The engine's alias caution (fold measured, or stride can fold).
    pub warn_aliasing: bool,
    /// `absent` / `sparse` / `dense` — the coarse measurement state.
    pub frame_state: &'static str,
    /// True when the verdict cannot be read as a measurement of this
    /// frame at all (support 0 everywhere — the heartbeat-goes-quiet case).
    pub silent: bool,
}

impl From<FrameRisk> for RiskInfo {
    fn from(r: FrameRisk) -> Self {
        RiskInfo {
            margin_fraction: r.margin_fraction,
            absent_fraction: r.absent_fraction,
            max_staleness: r.max_staleness,
            min_support: r.min_support,
            alias_fold_fraction: r.alias_fold_fraction,
            warn_aliasing: r.warn_aliasing,
            frame_state: match r.frame_state() {
                FrameState::Absent => "absent",
                FrameState::Sparse => "sparse",
                FrameState::Dense => "dense",
            },
            silent: r.silent(),
        }
    }
}

/// The measured facts about one materialised render.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderInfo {
    /// `legible` / `partially legible` / `decorative`, the engine's own words.
    pub verdict: String,
    /// Reader accuracy against the eight-class truth.
    pub accuracy: f64,
    /// Reader accuracy against the truth the encoding can express.
    pub accuracy_own: f64,
    /// Gradient contrast.
    pub contrast: f64,
    /// Field bits carried per frame.
    pub bits_per_frame: f64,
    /// Frames the encoding emits for this layout.
    pub frames: usize,
    /// FNV-1a over the render bits — what was actually materialised.
    pub frame_digest: String,
    /// 0.3: the per-frame risk pass, when the site asked for it
    /// (`risk_fields = on`). `None` keeps every 0.2 byte intact.
    pub risk: Option<RiskInfo>,
}

/// What one site did with one cycle.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The observer was absent: nothing rendered, nothing written.
    NotPresent,
    /// Present, but this datum was already rendered for this site.
    Unchanged,
    /// Present, but the window had no records: nothing to render.
    NoData,
    /// The gate withheld the view (`gate = refuse`, decorative).
    GateRefused(RenderInfo),
    /// Rendered and graded legible / partially legible.
    Rendered(RenderInfo),
    /// Rendered, graded decorative, stamped as such.
    Stamped(RenderInfo),
    /// A write failed; the daemon counted it and carried on.
    Failed(String),
}

impl Outcome {
    /// The render this outcome produced, if any.
    pub fn info(&self) -> Option<&RenderInfo> {
        match self {
            Outcome::Rendered(i) | Outcome::Stamped(i) | Outcome::GateRefused(i) => Some(i),
            _ => None,
        }
    }
}

/// One configured observer.
#[derive(Clone, Debug)]
pub struct Site {
    conf: SiteConf,
    id: SiteId,
    handle: Arc<AtomicBool>,
    out_dir: PathBuf,
    last: Option<Address>,
    present: bool,
    /// Renders materialised and written.
    pub renders: u64,
    /// Cycles skipped because the observer was absent.
    pub absent_skips: u64,
    /// Cycles skipped because the datum had not changed.
    pub unchanged_skips: u64,
    /// Cycles with no records behind the datum.
    pub no_data_skips: u64,
    /// Renders the site's own gate withheld.
    pub gate_refusals: u64,
    /// Write failures.
    pub errors: u64,
}

impl Site {
    /// Bind a config section to an engine site id under `out_root`.
    pub fn new(conf: &SiteConf, id: SiteId, out_root: &Path) -> Site {
        Site {
            conf: conf.clone(),
            id,
            handle: Arc::new(AtomicBool::new(false)),
            out_dir: out_root.join(&conf.name),
            last: None,
            present: false,
            renders: 0,
            absent_skips: 0,
            unchanged_skips: 0,
            no_data_skips: 0,
            gate_refusals: 0,
            errors: 0,
        }
    }

    /// The engine-side id.
    pub fn id(&self) -> SiteId {
        self.id
    }

    /// The site name.
    pub fn name(&self) -> &str {
        &self.conf.name
    }

    /// The config behind it, for `check`.
    pub fn conf(&self) -> &SiteConf {
        &self.conf
    }

    /// Where this site's frames go.
    pub fn out_dir(&self) -> &Path {
        &self.out_dir
    }

    /// The perspective this site registered: shape + encoding + layout.
    pub fn perspective(&self) -> Perspective {
        Perspective::new(
            self.conf.shape(),
            self.conf.encoding,
            self.conf.layout.resolve(),
        )
    }

    /// The presence handle to register with the digest table.
    pub fn handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.handle)
    }

    /// The presence rule: no watch file configured means the handle is
    /// permanently open (a site that is always looking). Otherwise the file
    /// must exist and its mtime must be within `presence_max_age_s`. A watch
    /// file stamped in the future counts as fresh — the daemon does not
    /// correct anyone else's clock, which is the same rule the tick's HLC runs
    /// on (a hint, never an authority).
    pub fn presence_open(&self) -> bool {
        let path = match &self.conf.presence {
            None => return true,
            Some(p) => p,
        };
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(_) => return false,
        };
        let modified = match meta.modified() {
            Ok(v) => v,
            Err(_) => return false,
        };
        let max = Duration::from_secs(self.conf.presence_max_age_s);
        match SystemTime::now().duration_since(modified) {
            Ok(age) => age <= max,
            // Future mtime: fresh by definition.
            Err(_) => true,
        }
    }

    /// Re-read the watch file and set the handle; returns the new presence.
    pub fn sync_presence(&mut self) -> bool {
        self.present = self.presence_open();
        self.handle.store(self.present, Ordering::SeqCst);
        self.present
    }

    /// Presence as last synced (for `check` and the log).
    pub fn present(&self) -> bool {
        self.present
    }

    /// Has this site already rendered this exact datum?
    pub fn saw(&self, datum: &Address) -> bool {
        self.last == Some(*datum)
    }

    /// Pull this site's view of `datum` and write what the gate allows.
    ///
    /// Presence and grading are decided by the engine (`Digest::pull`); this
    /// method decides where the bytes go, and counts what happened.
    pub fn render(&mut self, digest: &mut Digest, datum: Address, ctx: &RenderContext) -> Outcome {
        if !self.sync_presence() {
            self.absent_skips += 1;
            return Outcome::NotPresent;
        }
        if self.saw(&datum) {
            self.unchanged_skips += 1;
            return Outcome::Unchanged;
        }
        let render = match digest.pull(datum, self.id) {
            Some(r) => r,
            None => {
                self.errors += 1;
                return Outcome::Failed(format!("site {}: datum unknown", self.conf.name));
            }
        };
        let (frames, report) = match &render {
            Render::View { frames, report, .. } => (frames, report),
            Render::NotPresent { .. } => {
                self.absent_skips += 1;
                return Outcome::NotPresent;
            }
        };
        // 0.3, opt-in: the engine computes FrameRisk on every View pull;
        // the daemon EXPOSES it only when the site asks. Verdict strings
        // and gate semantics are never touched by this.
        let risk = if self.conf.risk_fields {
            render.risk().map(RiskInfo::from)
        } else {
            None
        };
        let info = RenderInfo {
            verdict: report.verdict.to_string(),
            accuracy: report.accuracy,
            accuracy_own: report.accuracy_own,
            contrast: report.directional_contrast,
            bits_per_frame: report.info_bits_per_frame,
            frames: frames.len(),
            frame_digest: format!("{:016x}", fnv1a64_words(&frame_words(&render))),
            risk,
        };
        let decorative = report.verdict == Verdict::Decorative;
        if decorative && self.conf.gate == Gate::Refuse {
            self.gate_refusals += 1;
            self.last = Some(datum);
            return Outcome::GateRefused(info);
        }
        let text = self.frames_text(&render, &info, &datum, ctx, decorative);
        if let Err(e) = write_atomic(&self.out_dir.join("latest.txt"), text.as_bytes()) {
            self.errors += 1;
            return Outcome::Failed(format!("latest.txt: {e}"));
        }
        let line = self.log_line(&info, &datum, ctx, decorative);
        if let Err(e) = append_line(&self.out_dir.join("renders.jsonl"), line.as_bytes()) {
            self.errors += 1;
            return Outcome::Failed(format!("renders.jsonl: {e}"));
        }
        self.renders += 1;
        self.last = Some(datum);
        if decorative {
            Outcome::Stamped(info)
        } else {
            Outcome::Rendered(info)
        }
    }

    /// The `renders.jsonl` line: canonical JSON, so the chain tools' number
    /// parity rules apply to its `ts` as well.
    fn log_line(
        &self,
        info: &RenderInfo,
        datum: &Address,
        ctx: &RenderContext,
        stamped: bool,
    ) -> String {
        let mut v = Value::Obj(vec![
            ("site".to_string(), Value::Str(self.conf.name.clone())),
            ("ts".to_string(), Value::Num(ctx.ts_token.clone())),
            ("cycle".to_string(), Value::num_u(ctx.cycle)),
            ("node".to_string(), Value::num_u(ctx.node)),
            (
                "tick_seq".to_string(),
                Value::num_u(ctx.tick_seq.max(0) as u64),
            ),
            ("datum".to_string(), Value::Str(hex(datum))),
            (
                "sources".to_string(),
                Value::Arr(
                    self.conf
                        .sources
                        .iter()
                        .map(|s| Value::Str(s.clone()))
                        .collect(),
                ),
            ),
            ("tap".to_string(), Value::Str(describe_shape(&self.conf))),
            (
                "encoding".to_string(),
                Value::Str(self.conf.encoding.name().to_string()),
            ),
            (
                "layout".to_string(),
                Value::Str(self.conf.layout.describe()),
            ),
            ("verdict".to_string(), Value::Str(info.verdict.clone())),
            ("accuracy".to_string(), Value::num_f(info.accuracy)),
            ("accuracy_own".to_string(), Value::num_f(info.accuracy_own)),
            ("contrast".to_string(), Value::num_f(info.contrast)),
            (
                "bits_per_frame".to_string(),
                Value::num_f(info.bits_per_frame),
            ),
            ("frames".to_string(), Value::num_u(info.frames as u64)),
            (
                "frame_digest".to_string(),
                Value::Str(info.frame_digest.clone()),
            ),
            ("stamped".to_string(), Value::Bool(stamped)),
        ]);
        // 0.3 additive tail, `risk_fields = on` sites only: the flag-off
        // lines are byte-identical to 0.2 (key order included). The risk
        // keys are a prefix-spaced namespace so no consumer confuses them
        // with the channel metrics above.
        if let Some(ri) = &info.risk {
            if let Value::Obj(pairs) = &mut v {
                pairs.push((
                    "risk_margin_fraction".to_string(),
                    Value::num_f(ri.margin_fraction),
                ));
                pairs.push((
                    "risk_absent_fraction".to_string(),
                    Value::num_f(ri.absent_fraction),
                ));
                pairs.push((
                    "risk_max_staleness".to_string(),
                    ri.max_staleness.map(Value::num_u).unwrap_or(Value::Null),
                ));
                pairs.push((
                    "risk_min_support".to_string(),
                    Value::num_u(u64::from(ri.min_support)),
                ));
                pairs.push((
                    "risk_alias_fold_fraction".to_string(),
                    Value::num_f(ri.alias_fold_fraction),
                ));
                pairs.push((
                    "risk_warn_aliasing".to_string(),
                    Value::Bool(ri.warn_aliasing),
                ));
                pairs.push((
                    "risk_frame_state".to_string(),
                    Value::Str(ri.frame_state.to_string()),
                ));
                pairs.push(("risk_silent".to_string(), Value::Bool(ri.silent)));
            }
        }
        v.canonical() + "\n"
    }

    /// `latest.txt`: provenance, the grade, then the panels.
    fn frames_text(
        &self,
        render: &Render,
        info: &RenderInfo,
        datum: &Address,
        ctx: &RenderContext,
        decorative: bool,
    ) -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "{} {} — site {}\n",
            crate::NAME,
            crate::VERSION,
            self.conf.name
        ));
        s.push_str(&format!(
            "cycle {}  ts {}  node {}  tick_seq {}\n",
            ctx.cycle, ctx.ts_token, ctx.node, ctx.tick_seq
        ));
        s.push_str(&format!(
            "sources {}  datum sha256 {}\n",
            self.conf.sources.join(","),
            hex(datum)
        ));
        s.push_str(&format!(
            "tap {}  encoding {}  layout {}\n",
            describe_shape(&self.conf),
            self.conf.encoding.name(),
            self.conf.layout.describe()
        ));
        s.push_str(&format!(
            "verdict {}  own-accuracy {:.3}  accuracy {:.3}  contrast {:.3}  bits/frame {:.2}  frames {}  render {}",
            info.verdict,
            info.accuracy_own,
            info.accuracy,
            info.contrast,
            info.bits_per_frame,
            info.frames,
            info.frame_digest
        ));
        // 0.3: with `risk_fields = on` the verdict line gains its DATA-side
        // companion tokens (the verdict words above stay exactly 0.2's);
        // with the flag off this branch writes nothing and the line ends
        // with the 0.2 newline.
        if let Some(ri) = &info.risk {
            s.push_str(&format!(
                "\nrisk frame-state {}  absent {:.3}  min-support {}  max-staleness {}  alias-fold {:.3}  margin {:.3}  alias-warn {}",
                ri.frame_state,
                ri.absent_fraction,
                ri.min_support,
                ri.max_staleness
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                ri.alias_fold_fraction,
                ri.margin_fraction,
                ri.warn_aliasing,
            ));
        }
        s.push('\n');
        if decorative {
            s.push_str("*** DECORATIVE at the battery's noise - DO NOT ACT ON THIS VIEW (gate = stamp) ***\n");
        }
        if info.risk.is_some_and(|ri| ri.silent) {
            s.push_str("*** SILENT WINDOW: support 0 everywhere - the verdict grades the CHANNEL; this frame measured NOTHING (FrameRisk) ***\n");
        }
        let total = render.frames().len();
        for (i, frame) in render.frames().iter().enumerate() {
            s.push_str(&format!("--- frame {}/{} ---\n", i + 1, total));
            s.push_str(&ascii_panel(frame));
        }
        s.push_str("mapping: x = field level within its declared span, y = field slot, E/W = level rose/fell\n");
        s
    }
}

/// The render bits as words, for the frame digest: identifies what was
/// materialised, not what was configured.
fn frame_words(render: &Render) -> Vec<u64> {
    let mut words = Vec::new();
    for frame in render.frames() {
        words.extend(frame.rows().iter().copied());
    }
    words
}

/// `window/stride reduction [domain=…|derived] [fidelity=…]` — the shape, in
/// the same shorthand the lab's tables use.
pub fn describe_shape(site: &SiteConf) -> String {
    let red = match site.reduction {
        Reduction::Mean => "mean",
        Reduction::Max => "max",
        Reduction::Last => "last",
        Reduction::Quartile => "quartile",
    };
    let dom = match site.domain {
        Some((x0, y0, x1, y1)) => format!("domain {},{},{},{}", fmt(x0), fmt(y0), fmt(x1), fmt(y1)),
        None => "domain derived".to_string(),
    };
    let fid = if site.fidelity > 0.0 {
        format!(" fidelity {}", fmt(site.fidelity))
    } else {
        String::new()
    };
    format!("{}/{} {} {dom}{fid}", site.window, site.stride, red)
}

fn fmt(v: f64) -> String {
    if v == v.trunc() {
        format!("{}", v as i64)
    } else {
        format!("{v:.4}")
    }
}

/// Write `path` atomically through a `.part` sibling, creating the directory.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let stage = path.with_extension("txt.part");
    fs::write(&stage, bytes)?;
    fs::rename(&stage, path)
}

/// Append one line, creating the directory and the file as needed.
fn append_line(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(bytes)
}

/// Stamp a file's mtime (test helper: presence freshness has to be testable
/// without sleeping for the whole `presence_max_age_s`).
pub fn set_mtime(path: &Path, when: SystemTime) -> std::io::Result<()> {
    use std::fs::FileTimes;
    let f = OpenOptions::new().write(true).open(path)?;
    f.set_times(FileTimes::new().set_modified(when))?;
    Ok(())
}

/// `UNIX_EPOCH` re-exported so tests do not need the std import dance.
pub const EPOCH: SystemTime = UNIX_EPOCH;
