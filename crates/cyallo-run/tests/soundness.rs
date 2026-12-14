//! The soundness fuzzer: programs about borrowing and lifetimes, made at
//! random, and run in shadow mode when the borrow checker accepts them
//! (`docs/shadow_mode.md`).
//!
//! The checker's word is that an accepted program is sound. The shadow
//! interpreter checks that word from what runs, never from the checker's
//! regions: if an accepted program uses a value after it moved, a
//! reference after its storage ended or another access took its place, or
//! writes through a shared reference, the run stops with `Trap::Unsound`
//! and the test fails, with the program shrunk to a small one.
//!
//! An accepted program that does not lower fails the run too: a program
//! that isn't run proves nothing. The share of programs accepted is
//! reported, and too low a share fails, since a generator whose programs
//! are all rejected finds nothing.
//!
//! A small number of programs runs with `just test`; set `PROPTEST_CASES`
//! for a long run, and `--nocapture` to see the report.

use std::sync::atomic::{AtomicUsize, Ordering};

use cyallo_air::{MemoryLoader, Options, load_with_core};
use cyallo_eval::analyze;
use cyallo_interp::Trap;
use cyallo_run::{Limits, RunError, run, run_rejected};
use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, TestError, TestRunner};

#[path = "soundness/prelude.rs"]
mod prelude;
#[path = "soundness/program.rs"]
mod program;
#[path = "soundness/render.rs"]
mod render;

/// How many programs a run makes unless `PROPTEST_CASES` says.
const DEFAULT_CASES: u32 = 48;

/// The share of programs, in percent, that the checker accepts, below
/// which the generator is taken to find nothing.
const MIN_ACCEPTED_PERCENT: usize = 10;

/// What came of one program.
#[derive(Debug)]
enum Verdict {
    /// The checker accepted it and it ran clean.
    Clean,
    /// The checker rejected it.
    Rejected,
    /// Something before the checker did: the generator made a program that
    /// doesn't type.
    IllTyped,
    /// It ran, and was found unsound, or didn't run when it should have.
    Fails(String),
}

/// Loads `source` as `main.ya` and runs it in shadow mode; `through` runs
/// it past what the borrow checker rejects.
fn judge(source: &str, through: bool) -> Verdict {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let Some(component) = root else {
        return Verdict::Fails("the entry file doesn't load".to_owned());
    };
    let Ok(analysis) = analyze(&program) else {
        return Verdict::Fails("a thread to analyse on doesn't start".to_owned());
    };
    let limits = Limits {
        shadow: true,
        ..Limits::default()
    };
    let sink = &mut std::io::sink();
    let ran = if through {
        run_rejected(&program, &analysis, component, limits, sink)
    } else {
        run(&program, &analysis, component, limits, sink)
    };
    match ran {
        Ok(_) => Verdict::Clean,
        Err(RunError::Mir(_)) => Verdict::Rejected,
        Err(RunError::Unchecked { .. }) => Verdict::IllTyped,
        Err(RunError::Trap(Trap::Unsound(why))) => Verdict::Fails(format!("unsound: {why}")),
        Err(other) => Verdict::Fails(format!("not run: {other}")),
    }
}

/// How the programs of a run came out.
#[derive(Default)]
struct Tally {
    clean: AtomicUsize,
    rejected: AtomicUsize,
    ill_typed: AtomicUsize,
}

impl Tally {
    fn total(&self) -> usize {
        [&self.clean, &self.rejected, &self.ill_typed]
            .iter()
            .map(|n| n.load(Ordering::Relaxed))
            .sum()
    }

    /// The share of programs accepted, in percent.
    fn accepted_percent(&self) -> usize {
        let total = self.total();
        if total == 0 {
            return 100;
        }
        self.clean.load(Ordering::Relaxed) * 100 / total
    }

    fn report(&self) -> String {
        format!(
            "{} programs: {} accepted and clean ({}%), {} rejected by the borrow checker, {} that don't type",
            self.total(),
            self.clean.load(Ordering::Relaxed),
            self.accepted_percent(),
            self.rejected.load(Ordering::Relaxed),
            self.ill_typed.load(Ordering::Relaxed),
        )
    }
}

/// The settings of a run: `PROPTEST_CASES` if it is set.
fn config() -> Config {
    let mut config = Config {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../proptest-regressions/soundness.txt"
        )))),
        ..Config::default()
    };
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = DEFAULT_CASES;
    }
    config
}

#[test]
fn what_the_borrow_checker_accepts_is_sound() {
    let tally = Tally::default();
    let mut runner = TestRunner::new(config());
    let result = runner.run(&program::program(), |generated| {
        let source = render::render(&generated);
        match judge(&source, false) {
            Verdict::Clean => tally.clean.fetch_add(1, Ordering::Relaxed),
            Verdict::Rejected => tally.rejected.fetch_add(1, Ordering::Relaxed),
            Verdict::IllTyped => tally.ill_typed.fetch_add(1, Ordering::Relaxed),
            Verdict::Fails(why) => {
                return Err(TestCaseError::fail(format!("{why}\n{source}")));
            }
        };
        Ok(())
    });
    println!("{}", tally.report());
    if let Err(TestError::Fail(why, generated)) = &result {
        panic!("{why}\n{generated:#?}");
    }
    result.expect("every accepted program is sound");
    assert!(
        tally.accepted_percent() >= MIN_ACCEPTED_PERCENT,
        "too few programs accepted to find anything: {}",
        tally.report()
    );
}

#[test]
fn the_fuzzer_finds_what_the_checker_lets_through() {
    // The same programs, past the checker's rejections: some of them are
    // unsound, and the fuzzer must say so, or it finds nothing at all.
    const CASES: u32 = 256;
    let config = Config {
        cases: CASES,
        failure_persistence: None,
        // What it shrinks to is only shown, so a rough shrink will do.
        max_shrink_iters: 128,
        ..Config::default()
    };
    let mut runner = TestRunner::new(config);
    let found = runner.run(&program::program(), |generated| {
        match judge(&render::render(&generated), true) {
            Verdict::Fails(why) if why.starts_with("unsound") => Err(TestCaseError::fail(why)),
            Verdict::Fails(why) => panic!("{why}"),
            Verdict::Clean | Verdict::Rejected | Verdict::IllTyped => Ok(()),
        }
    });
    let Err(TestError::Fail(why, shrunk)) = found else {
        panic!("no program of {CASES} past the checker was found unsound: {found:?}");
    };
    println!("found, and shrunk to: {why}\n{}", render::render(&shrunk));
}
