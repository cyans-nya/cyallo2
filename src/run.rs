//! `cyallo run`: loads and checks a component as `cyallo check` does, and
//! if it has no problems, runs its `main` on the interpreter and prints
//! what it returned. What it prints through `debug` goes to standard
//! error (Q43.5).

use std::io::Write;
use std::path::Path;

use cyallo_air::Options;
use cyallo_run::{Limits, Returned, RunError};

use crate::check::{Analyzed, CheckError, Reported, load_and_analyze, report};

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
pub fn parse_work(text: &str) -> Result<u64, String> {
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
        .ok_or_else(|| format!("`{text}` isn't an amount of work, such as `360M` or `2G`"))
}

/// Runs the component `path` belongs to, stopping it after `work_limit`
/// if one is given. What `main` returns goes to `out`; what it prints
/// through `debug`, problems, and why it didn't run or stopped, to `err`.
pub fn run(
    path: &Path,
    color: bool,
    work_limit: Option<u64>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    options: Options,
) -> Result<RunOutcome, CheckError> {
    let Some(Analyzed { loaded, analysis }) = load_and_analyze(path, err, options)? else {
        return Ok(RunOutcome::NotRun);
    };
    let Reported { problems, .. } = report(&loaded, analysis.as_ref(), color, err)?;
    let program = &loaded.program;
    let (Some(analysis), Some(component)) = (analysis, loaded.component) else {
        return Ok(RunOutcome::NotRun);
    };
    if problems > 0 {
        let error = RunError::Unchecked { errors: problems };
        writeln!(err, "error: {error}")?;
        return Ok(RunOutcome::NotRun);
    }
    let limits = Limits {
        work: work_limit.unwrap_or(u64::MAX),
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
            Ok(RunOutcome::Returned)
        }
        Err(error @ RunError::Trap(_)) => {
            writeln!(err, "error: {error}")?;
            Ok(RunOutcome::Stopped)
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

    use super::{RunOutcome, parse_work, run};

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
        let outcome = run(path, false, None, &mut out, &mut err, Options::default())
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
            Some(1_000),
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
