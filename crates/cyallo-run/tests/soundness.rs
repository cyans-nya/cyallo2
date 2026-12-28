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

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, TestError};

use escape::{Escape, Owner};
use harness::{Verdict, judge};

#[path = "soundness/escape.rs"]
mod escape;
#[path = "soundness/harness.rs"]
mod harness;
#[path = "soundness/keep.rs"]
mod keep;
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

/// Makes the programs of `seed`, runs `judging` on each, and says what
/// to do to make the first failure again. Returns the failure, shrunk, as
/// its source and why.
fn fuzz(config: Config, seed: u64, through: bool, tally: &Tally) -> Result<(), (String, String)> {
    let mut runner = harness::runner(config, seed);
    let case = Cell::new(0usize);
    let first_failure = Cell::new(None);
    let result = runner.run(&program::program(), |generated| {
        case.set(case.get() + 1);
        let source = render::render(&generated);
        match judge(&source, through) {
            Verdict::Clean => tally.clean.fetch_add(1, Ordering::Relaxed),
            Verdict::Rejected => tally.rejected.fetch_add(1, Ordering::Relaxed),
            Verdict::IllTyped => tally.ill_typed.fetch_add(1, Ordering::Relaxed),
            Verdict::Fails(why) => {
                // The first failure is the program the seed made; what
                // follows is it shrinking.
                if first_failure.get().is_none() {
                    first_failure.set(Some(case.get() - 1));
                }
                return Err(TestCaseError::fail(why));
            }
        };
        Ok(())
    });
    match result {
        Ok(()) => Ok(()),
        Err(TestError::Fail(why, shrunk)) => {
            let source = render::render(&shrunk);
            let kept = harness::keep_failure(seed, &source);
            let at = first_failure.get().unwrap_or(0);
            let mut report = format!(
                "A property failed: {why}\nseed: {seed} (PROPTEST_RNG_SEED={seed}), program number {at} of the run\n"
            );
            report.push_str(&harness::replay_hint(seed, at));
            match kept {
                Some(path) => {
                    report.push_str(&format!("\nthe shrunk source is in {}", path.display()))
                }
                None => report.push_str("\nthe shrunk source could not be kept"),
            }
            Err((report, source))
        }
        Err(TestError::Abort(why)) => Err((format!("the run was aborted: {why}"), String::new())),
    }
}

#[test]
fn what_the_borrow_checker_accepts_is_sound() {
    let tally = Tally::default();
    let seed = harness::seed_of_run();
    let result = fuzz(config(), seed, false, &tally);
    println!("seed {seed}: {}", tally.report());
    if let Err((report, source)) = result {
        panic!("{report}\n{source}");
    }
    assert!(
        tally.accepted_percent() >= MIN_ACCEPTED_PERCENT,
        "too few programs accepted to find anything (seed {seed}): {}",
        tally.report()
    );
}

/// Every way a reference into a `gc` object, or to what a closure holds,
/// can leave the routine that made it is rejected (B5.4, B4.8), and is
/// unsound when run anyway: the oracle says each one is a real hole.
#[test]
fn no_reference_escapes_the_routine_that_made_it() {
    let mut wrong = Vec::new();
    for escape in (0..escape::COUNT).map(Escape::nth) {
        let source = escape.program();
        // A closure that captured a `gc` pointer by value can't be made yet
        // (Q60), so it is only checked. Once it can, this fails.
        let runs = escape.owner != Owner::Capture;
        match judge(&source, false) {
            Verdict::Rejected => {}
            other => wrong.push(format!("{escape:?} isn't rejected: {other:?}\n{source}")),
        }
        match judge(&source, true) {
            Verdict::Fails(why) if why.starts_with("unsound") == runs => {}
            other => wrong.push(format!(
                "{escape:?} runs past the checker: {other:?}\n{source}"
            )),
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// No reference into a `gc` or `frozen gc` object outlives the statement it
/// was made in, wherever it is kept (B5.5).
#[test]
fn no_reference_into_a_gc_object_outlives_its_statement() {
    for (name, source, unsound) in keep::kept() {
        let verdict = judge(&source, false);
        assert!(
            matches!(verdict, Verdict::Rejected),
            "{name} isn't rejected: {verdict:?}\n{source}"
        );
        let past = judge(&source, true);
        assert!(
            !unsound || matches!(&past, Verdict::Fails(why) if why.starts_with("unsound")),
            "{name} runs past the checker: {past:?}\n{source}"
        );
    }
}

/// A reference into a `gc` object holds the object until its statement ends
/// (B5.5): the program is accepted, and nothing takes the object away.
#[test]
fn a_loan_holds_its_object() {
    for (name, source) in keep::within() {
        let verdict = judge(&source, false);
        assert!(
            matches!(verdict, Verdict::Clean),
            "{name}: {verdict:?}\n{source}"
        );
    }
}

#[test]
fn the_fuzzer_finds_what_the_checker_lets_through() {
    // The same programs, past the checker's rejections: some of them are
    // unsound, and the fuzzer must say so, or it finds nothing at all.
    // It is also the practice of a failing property: what it reports is
    // what a real failure reports.
    const CASES: u32 = 256;
    let config = Config {
        cases: CASES,
        failure_persistence: None,
        // What it shrinks to is only shown, so a rough shrink will do.
        max_shrink_iters: 128,
        ..Config::default()
    };
    let seed = harness::seed_of_run();
    let Err((report, source)) = fuzz(config, seed, true, &Tally::default()) else {
        panic!("no program of {CASES} past the checker was found unsound (seed {seed})");
    };
    println!("{report}\n{source}");
    assert!(report.contains(&format!("seed: {seed}")));
    // The source it kept is the one reported, and it fails again.
    let kept = std::fs::read_to_string(harness::failure_path(seed)).expect("the source is kept");
    assert_eq!(kept, source);
    assert!(matches!(judge(&kept, true), Verdict::Fails(_)));
}
