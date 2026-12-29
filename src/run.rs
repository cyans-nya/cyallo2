//! `cyallo run`: loads and checks a component, failing fast: it stops at
//! the first stage with a problem (loading and syntax, then AIR, then MIR)
//! and reports that stage's. With none, it runs `main` on the interpreter
//! and prints what it returned. What it prints through `debug` goes to standard
//! error (Q43.5).

use std::io::Write;
use std::path::Path;
#[cfg(feature = "tracing")]
use std::path::PathBuf;
#[cfg(feature = "tracing")]
use std::time::Instant;

use cyallo_air::{Analysis, ComponentId, Options, Program};
use cyallo_run::{Limits, Ran, Returned, RunError};

use crate::check::{
    CheckError, air, analyze_component, front_end, has_problem, load_component, mir, report,
};
use crate::diagnostics::{Level, label};
#[cfg(feature = "tracing")]
use crate::gc_trace::GcTrace;

/// How a run ended.
pub enum RunOutcome {
    /// `main` returned.
    Returned,
    /// The program has problems, or can't run yet; each was reported.
    NotRun,
    /// The run stopped with a trap, which was reported.
    Stopped,
}

/// A work limit as written after `--work-limit`: a number, with `k`, `M`
/// or `G` after it for thousands, millions or billions.
pub fn parse_work(text: &str) -> Result<u64, NotWork> {
    const SUFFIXES: [(char, u64); 3] = [('k', 1_000), ('M', 1_000_000), ('G', 1_000_000_000)];
    let (digits, scale) = SUFFIXES
        .iter()
        .find_map(|&(suffix, scale)| Some((text.strip_suffix(suffix)?, scale)))
        .unwrap_or((text, 1));
    digits
        .replace('_', "")
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .ok_or_else(|| NotWork {
            text: text.to_owned(),
        })
}

/// Text after `--work-limit` that isn't an amount of work.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{text}` isn't an amount of work, such as `360M` or `2G`")]
pub struct NotWork {
    /// What was written.
    pub text: String,
}

/// How `main` is run.
#[derive(Clone, Debug, Default)]
pub struct Execution {
    /// Stop after this much work.
    pub work_limit: Option<u64>,
    /// Translate hot functions to native code.
    pub jit: bool,
    /// Report what the JIT did, once `main` returns.
    pub jit_stats: bool,
    /// Trace the collector to this file.
    #[cfg(feature = "tracing")]
    pub gc_trace: Option<PathBuf>,
}

/// Runs the component `path` belongs to, as `how` says. What `main` returns goes to `out`; what it prints
/// through `debug`, problems, and why it didn't run or stopped, to `err`.
pub fn run(
    path: &Path,
    color: bool,
    how: Execution,
    out: &mut dyn Write,
    err: &mut dyn Write,
    options: Options,
) -> Result<RunOutcome, CheckError> {
    let Some(loaded) = load_component(path, color, err, options)? else {
        return Ok(RunOutcome::NotRun);
    };
    let mut found = front_end(&loaded);
    let mut analysis = None;
    if !has_problem(&found) {
        analysis = analyze_component(&loaded)?;
        found.extend(analysis.iter().flat_map(|a| air(&loaded.program, a)));
    }
    let failed = has_problem(&found);
    report(&loaded, found, color, err)?;
    if failed {
        return Ok(RunOutcome::NotRun);
    }
    let program = &loaded.program;
    let (Some(analysis), Some(component)) = (analysis, loaded.component) else {
        return Ok(RunOutcome::NotRun);
    };
    let limits = Limits {
        work: how.work_limit.unwrap_or(u64::MAX),
        jit: how.jit,
        ..Limits::default()
    };
    let ran = run_main(program, &analysis, component, limits, &how, err)?;
    match ran {
        Ok(ran) => {
            match ran.result {
                Returned::Unit => {}
                Returned::Value(value) => writeln!(out, "{value}")?,
                Returned::Unshown { ty } => {
                    let note = label(Level::Note, color);
                    writeln!(
                        err,
                        "{note} `main` returned a `{ty}`, which isn't shown yet"
                    )?;
                }
            }
            if how.jit_stats {
                match ran.jit {
                    Some(stats) => writeln!(err, "jit: {stats}")?,
                    None => writeln!(err, "jit: none for this machine")?,
                }
            }
            Ok(RunOutcome::Returned)
        }
        Err(error @ RunError::Trap(_)) => {
            writeln!(err, "{} {error}", label(Level::Error, color))?;
            Ok(RunOutcome::Stopped)
        }
        // MIR's problems are shown in the source, as the others are.
        Err(RunError::Mir(errors)) => {
            report(&loaded, mir(&errors), color, err)?;
            Ok(RunOutcome::NotRun)
        }
        Err(error) => {
            writeln!(err, "{} {error}", label(Level::Error, color))?;
            Ok(RunOutcome::NotRun)
        }
    }
}

/// Runs `main`, tracing the collector if `how` says to.
#[cfg(feature = "tracing")]
fn run_main(
    program: &Program,
    analysis: &Analysis,
    component: ComponentId,
    limits: Limits,
    how: &Execution,
    debug: &mut dyn Write,
) -> Result<Result<Ran, RunError>, CheckError> {
    let Some(path) = &how.gc_trace else {
        return Ok(cyallo_run::run(program, analysis, component, limits, debug));
    };
    let failed = |source| CheckError::GcTrace {
        path: path.clone(),
        source,
    };
    let mut trace = GcTrace::create(path).map_err(failed)?;
    let ran = cyallo_run::run_watched(program, analysis, component, limits, debug, &mut |event| {
        trace.see(event, Instant::now());
    });
    trace.finish().map_err(failed)?;
    Ok(ran)
}

/// Runs `main`: a build without the `tracing` feature traces nothing, and
/// refuses `--gc-trace` before it gets here.
#[cfg(not(feature = "tracing"))]
fn run_main(
    program: &Program,
    analysis: &Analysis,
    component: ComponentId,
    limits: Limits,
    _how: &Execution,
    debug: &mut dyn Write,
) -> Result<Result<Ran, RunError>, CheckError> {
    Ok(cyallo_run::run(program, analysis, component, limits, debug))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use cyallo_air::Options;

    #[cfg(feature = "tracing")]
    use super::CheckError;
    use super::{Execution, RunOutcome, parse_work, run};

    /// A fresh directory for one test, under the system's temporary
    /// directory.
    fn tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("cyallo-run-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a file has a folder"))
                .expect("the folder is made");
            std::fs::write(path, text).expect("the file is written");
        }
        root
    }

    /// Runs `path`, giving how it ended, stdout and stderr.
    fn run_at(path: &Path) -> (RunOutcome, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let outcome = run(
            path,
            false,
            Execution::default(),
            &mut out,
            &mut err,
            Options::default(),
        )
        .unwrap_or_else(|_| panic!("{} runs", path.display()));
        let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
        (outcome, text(out), text(err))
    }

    #[test]
    fn a_component_runs_from_its_entry_file() {
        let root = tree(
            "component",
            &[
                ("cyallo.toml", "[component]\nname = \"demo\"\n"),
                (
                    "main.ya",
                    "mod math;\nproc main() -> i64 { math::square(7) }\n",
                ),
                ("math.ya", "pub fn square(x: i64) -> i64 { x * x }\n"),
            ],
        );
        let (outcome, out, err) = run_at(&root.join("math.ya"));
        assert!(matches!(outcome, RunOutcome::Returned), "{err}");
        assert_eq!(out, "49\n");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_program_with_problems_or_a_trap_says_so() {
        let root = tree(
            "problems",
            &[
                ("bad.ya", "proc main() -> i64 { true }\n"),
                ("trap.ya", "proc main() -> u8 { let x: u8 = 255; x + 1 }\n"),
            ],
        );
        let (outcome, out, err) = run_at(&root.join("bad.ya"));
        assert!(matches!(outcome, RunOutcome::NotRun));
        assert_eq!(out, "");
        assert!(err.contains("×"), "{err}");
        assert!(!err.contains("not run"), "{err}");
        let (outcome, _, err) = run_at(&root.join("trap.ya"));
        assert!(matches!(outcome, RunOutcome::Stopped));
        assert!(
            err.contains("error: program terminated: integer arithmetic overflowed"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_run_stops_at_the_first_stage_with_a_problem() {
        // `check` would report each of these; `run` only the earliest.
        let root = tree(
            "failfast",
            &[
                ("syntax.ya", "proc main() { nope; } fn broken( {}\n"),
                (
                    "air.ya",
                    "proc main() { nope; } fn f() { let x: i64; let y = x; }\n",
                ),
            ],
        );
        let (outcome, _, err) = run_at(&root.join("syntax.ya"));
        assert!(matches!(outcome, RunOutcome::NotRun));
        assert!(!err.contains("cannot find this name"), "{err}");
        let (outcome, _, err) = run_at(&root.join("air.ya"));
        assert!(matches!(outcome, RunOutcome::NotRun));
        assert!(err.contains("cannot find this name"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_work_limit_takes_a_scale_and_stops_a_run() {
        assert_eq!(parse_work("360M"), Ok(360_000_000));
        assert_eq!(parse_work("2G"), Ok(2_000_000_000));
        assert_eq!(parse_work("1_500k"), Ok(1_500_000));
        assert_eq!(parse_work("42"), Ok(42));
        assert!(parse_work("fast").is_err());
        assert!(parse_work("99999999999G").is_err());
        let root = tree("limit", &[("spin.ya", "proc main() { loop {} }\n")]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let path = root.join("spin.ya");
        let outcome = run(
            &path,
            false,
            Execution {
                work_limit: Some(1_000),
                ..Execution::default()
            },
            &mut out,
            &mut err,
            Options::default(),
        )
        .unwrap_or_else(|_| panic!("{} runs", path.display()));
        assert!(matches!(outcome, RunOutcome::Stopped));
        assert!(String::from_utf8_lossy(&err).contains("work limit"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(feature = "tracing")]
    #[test]
    fn a_run_traces_its_collector_to_a_file() {
        let source = "
            const Link = enum { End, To: gc Node };
            const Node = record { val: i64, next: Link };
            proc main() -> i64 {
                let mut i: i64 = 0;
                while i < 50000 {
                    let a = gc Node { val: i, next: Link::End };
                    let b = gc Node { val: i, next: Link::To(a) };
                    a.next = Link::To(b);
                    i = i + 1;
                }
                i
            }";
        let root = tree("gc-trace", &[("churn.ya", source)]);
        let (path, trace) = (root.join("churn.ya"), root.join("gc.log"));
        for jit in [false, true] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let how = Execution {
                jit,
                gc_trace: Some(trace.clone()),
                ..Execution::default()
            };
            let outcome = run(&path, false, how, &mut out, &mut err, Options::default())
                .unwrap_or_else(|_| panic!("{} runs", path.display()));
            assert!(matches!(outcome, RunOutcome::Returned), "jit: {jit}");
            let traced = std::fs::read_to_string(&trace).expect("the trace is written");
            let lines: Vec<&str> = traced.lines().collect();
            let (last, cycles) = lines.split_last().expect("a line for the run");
            assert!(cycles.len() > 1, "jit: {jit}: {traced}");
            assert!(cycles.iter().all(|l| l.starts_with("gc ")), "{traced}");
            let summary = format!("gc: {} cycles, paused ", cycles.len());
            assert!(last.starts_with(&summary), "jit: {jit}: {traced}");
        }
        let how = Execution {
            gc_trace: Some(root.clone()),
            ..Execution::default()
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let failed = run(&path, false, how, &mut out, &mut err, Options::default());
        assert!(matches!(failed, Err(CheckError::GcTrace { .. })));
        let _ = std::fs::remove_dir_all(root);
    }
}
