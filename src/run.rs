//! `cyallo run`: loads and checks a component, failing fast: it stops at
//! the first stage with a problem (loading and syntax, then AIR, then MIR)
//! and reports that stage's. With none, it runs `main` on the interpreter
//! and prints what it returned. What it prints through `debug` goes to standard
//! error (Q43.5).

use std::io::Write;
use std::path::Path;

use cyallo_air::Options;
use cyallo_run::{Limits, Returned, RunError};

use crate::check::{
    CheckError, Reported, air, analyze_component, front_end, has_problem, load_component, mir,
    report,
};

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
#[derive(Debug, PartialEq, Eq)]
pub struct NotWork {
    /// What was written.
    pub text: String,
}

impl std::fmt::Display for NotWork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`{}` isn't an amount of work, such as `360M` or `2G`",
            self.text
        )
    }
}

impl std::error::Error for NotWork {}

/// How `main` is run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Execution {
    /// Stop after this much work.
    pub work_limit: Option<u64>,
    /// Translate hot functions to native code.
    pub jit: bool,
    /// Report what the JIT did, once `main` returns.
    pub jit_stats: bool,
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
    let Some(loaded) = load_component(path, err, options)? else {
        return Ok(RunOutcome::NotRun);
    };
    let mut found = front_end(&loaded);
    let mut analysis = None;
    if !has_problem(&found) {
        analysis = analyze_component(&loaded)?;
        found.extend(analysis.iter().flat_map(|a| air(&loaded.program, a)));
    }
    let failed = has_problem(&found);
    let Reported { problems, .. } = report(&loaded, found, color, err)?;
    if failed {
        let error = RunError::Unchecked { errors: problems };
        writeln!(err, "error: {error}")?;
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
    match cyallo_run::run(program, &analysis, component, limits, err) {
        Ok(ran) => {
            match ran.result {
                Returned::Unit => {}
                Returned::Value(value) => writeln!(out, "{value}")?,
                Returned::Unshown { ty } => {
                    writeln!(err, "note: `main` returned a `{ty}`, which isn't shown yet")?;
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
            writeln!(err, "error: {error}")?;
            Ok(RunOutcome::Stopped)
        }
        // MIR's problems are shown in the source, as the others are.
        Err(RunError::Mir(errors)) => {
            let Reported { problems, .. } = report(&loaded, mir(&errors), color, err)?;
            let error = RunError::Unchecked { errors: problems };
            writeln!(err, "error: {error}")?;
            Ok(RunOutcome::NotRun)
        }
        Err(error) => {
            writeln!(err, "error: {error}")?;
            Ok(RunOutcome::NotRun)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use cyallo_air::Options;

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
        assert!(err.contains("not run: the program has an error"), "{err}");
        let (outcome, _, err) = run_at(&root.join("trap.ya"));
        assert!(matches!(outcome, RunOutcome::Stopped));
        assert!(err.contains("overflowed"), "{err}");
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
        assert!(err.contains("an error to fix first"), "{err}");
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
}
