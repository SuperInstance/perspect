//! `perspect-runtime` — the daemon's command line.
//!
//! ```text
//! perspect-runtime run   --config runtime.conf [--cycles N] [--once] [--interval S]
//! perspect-runtime check --config runtime.conf [--no-probe]
//! perspect-runtime tape-verify <tape.jsonl>
//! perspect-runtime --version | --help
//! ```
//!
//! Exit codes: `0` ok, `1` findings (a tape that does not verify), `2` usage or
//! IO error, `3` every poll refused — nothing was observed (the box-state
//! thermal-guard case: refusals are still committed to the tape).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use perspect_runtime::run::{self, Options};
use perspect_runtime::{tape, NAME, VERSION};

fn usage() -> String {
    format!(
        r#"{NAME} {VERSION} — the perspect engine, connected to ground truth

usage:
  perspect-runtime run   --config runtime.conf [--cycles N] [--once] [--interval S]
                         poll the configured streams, append united ticks to the
                         tape, and render frames for present observers.
                         --cycles 0 (the default) runs until the STOP file next
                         to the config appears (touch it, then remove it to run
                         again) — std has no signal handler.
  perspect-runtime check --config runtime.conf [--no-probe]
                         validate the config and print the plan: sources, field
                         mappings, tap shapes, presence state of every site.
                         Probes each stream once (box-state reads a snapshot).

  perspect-runtime tape-verify <tape.jsonl>
                         re-walk the hash chain (fleet-cell / tape.py semantics)
                         and print the head digest and YES/NO.

  perspect-runtime --version | --help

                         jsonl streams resume from persisted offsets
                         (<tape>.offsets.json).

exit codes: 0 ok, 1 findings (tape does not verify), 2 usage/IO error,
            3 every poll refused, nothing observed (thermal guard).
"#,
    )
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let cmd = argv.get(1).map(|s| s.as_str()).unwrap_or("");
    match cmd {
        "--version" | "-V" => {
            println!("{NAME} {VERSION}");
            ExitCode::SUCCESS
        }
        "--help" | "-h" | "help" | "" => {
            print!("{}", usage());
            if cmd.is_empty() {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        "run" => match run_cmd(&argv[2..]) {
            Ok(code) => code,
            Err(msg) => {
                eprintln!("{NAME}: {msg}");
                ExitCode::from(2)
            }
        },
        "check" => match check_cmd(&argv[2..]) {
            Ok(code) => code,
            Err(msg) => {
                eprintln!("{NAME}: {msg}");
                ExitCode::from(2)
            }
        },
        "tape-verify" => tape_verify_cmd(&argv[2..]),
        other => {
            eprintln!("{NAME}: unknown command `{other}`\n\n{}", usage());
            ExitCode::from(2)
        }
    }
}

/// `--config` reader shared by run and check.
struct Common {
    conf_path: PathBuf,
}

/// `--config` plus the flags this command accepts; anything else is a usage
/// error rather than a silent ignore.
fn need_config(args: &[String], allowed: &[&str]) -> Result<Common, String> {
    let mut path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if allowed.contains(&args[i].as_str()) {
            // Values of flag pairs are consumed by the command itself; skip the
            // flag and, when it carries one, its value.
            let takes_value = matches!(args[i].as_str(), "--cycles" | "--interval");
            i += if takes_value { 2 } else { 1 };
            continue;
        }
        match args[i].as_str() {
            "--config" | "-c" => {
                let v = args.get(i + 1).ok_or("--config needs a path")?.clone();
                path = Some(v);
                i += 2;
            }
            other if other.starts_with("--config=") => {
                path = Some(other["--config=".len()..].to_string());
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    let p = path.ok_or(format!("--config is required\n\n{}", usage()))?;
    Ok(Common {
        conf_path: PathBuf::from(p),
    })
}

fn load(conf_path: &Path) -> Result<perspect_runtime::conf::Conf, Vec<String>> {
    perspect_runtime::conf::Conf::load(conf_path)
}

fn run_cmd(args: &[String]) -> Result<ExitCode, String> {
    let common = need_config(args, &["--once", "--cycles", "--interval"])?;
    let mut opts = Options {
        cycles: 0,
        interval_s: 0,
        probe_sources: false,
    };
    let mut once = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--once" => {
                once = true;
                i += 1;
            }
            "--cycles" => {
                let v = args.get(i + 1).ok_or("--cycles needs a number")?;
                opts.cycles = v.parse::<u64>().map_err(|e| format!("--cycles: {e}"))?;
                i += 2;
            }
            "--interval" => {
                let v = args.get(i + 1).ok_or("--interval needs a number")?;
                opts.interval_s = v.parse::<u64>().map_err(|e| format!("--interval: {e}"))?;
                i += 2;
            }
            _ => i += 1,
        }
    }
    if once {
        opts.cycles = 1;
    }
    let conf = load(&common.conf_path).map_err(|e| e.join("\n"))?;
    if opts.interval_s == 0 {
        opts.interval_s = conf.runtime.interval_s;
    }
    let mut log = |line: &str| println!("{line}");
    let report = run::run(&conf, &opts, &mut log).map_err(|e| e.join("\n"))?;
    let v = tape::verify(&report.tape).map_err(|e| format!("{}: {e}", report.tape.display()))?;
    print!("{}", v.text());
    // 3 = the run observed nothing: every poll was refused. Refusals are
    // still committed as ticks (absence is witnessed, not hidden), so the test
    // is on what the streams produced, not on whether the tape grew.
    if report.counters.polls_ok == 0 && report.counters.polls_refused > 0 {
        eprintln!("{NAME}: every poll refused — refusals committed, no records observed");
        return Ok(ExitCode::from(3));
    }
    if !v.verified {
        eprintln!("{NAME}: the tape this run wrote does not verify");
    }
    Ok(ExitCode::SUCCESS)
}

fn check_cmd(args: &[String]) -> Result<ExitCode, String> {
    let common = need_config(args, &["--no-probe"])?;
    let probe = !args.iter().any(|a| a == "--no-probe");
    let conf = match load(&common.conf_path) {
        Ok(c) => c,
        Err(errs) => {
            for e in &errs {
                eprintln!("{NAME}: {e}");
            }
            eprintln!("RESULT plan_valid=NO plan_errors={}", errs.len());
            return Ok(ExitCode::from(2));
        }
    };
    let (text, warns) = run::plan(&conf, probe);
    print!("{text}");
    let _ = warns;
    Ok(ExitCode::SUCCESS)
}

fn tape_verify_cmd(args: &[String]) -> ExitCode {
    let path = match args.first() {
        Some(p) => PathBuf::from(p),
        None => {
            eprintln!("usage: {NAME} tape-verify <tape.jsonl>");
            return ExitCode::from(2);
        }
    };
    if args.len() > 1 {
        eprintln!("{NAME}: tape-verify takes one path (got {:?})", &args[1..]);
        return ExitCode::from(2);
    }
    match tape::verify(&path) {
        Ok(r) => {
            print!("{}", r.text());
            if r.verified {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(e) => {
            eprintln!("{NAME}: {}: {e}", path.display());
            ExitCode::from(2)
        }
    }
}
