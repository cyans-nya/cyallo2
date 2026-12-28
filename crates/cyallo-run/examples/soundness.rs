//! Command line for the soundness fuzzer (`docs/shadow_mode.md`): make a
//! program again from a seed, run it, or run a source file.
//!
//! ```text
//! soundness source <seed> <case>   print program number <case> (from 0) of the run <seed> makes
//! soundness run <cases> [seed]     make and run that many programs (a new seed, printed, if none
//!                                  is given), and say which fails first; its source is kept
//! soundness check <file> [--through]
//!                                  run a source in shadow mode; --through runs it past the
//!                                  borrow checker's rejections
//! soundness check --seed <seed>    the same for the source a run of that seed kept
//! soundness escape <n>             print the program of escape number <n>
//! ```
//!
//! A failing test prints the seed and the program's number, and keeps the
//! shrunk source in `target/soundness/failure-<seed>.ya`.

use std::process::ExitCode;

use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::Config;

#[path = "../tests/soundness/escape.rs"]
mod escape;
#[path = "../tests/soundness/harness.rs"]
mod harness;
#[path = "../tests/soundness/prelude.rs"]
mod prelude;
#[path = "../tests/soundness/program.rs"]
mod program;
#[path = "../tests/soundness/render.rs"]
mod render;

use harness::{Verdict, judge};

/// The settings every command makes programs with: those of the test,
/// so a seed means the same programs here.
fn config(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    }
}

/// The source of program number `case` of the run `seed` makes.
fn nth(seed: u64, case: usize) -> Option<String> {
    let mut runner = harness::runner(config(u32::MAX), seed);
    let strategy = program::program();
    let mut source = None;
    for _ in 0..=case {
        let tree = strategy.new_tree(&mut runner).ok()?;
        source = Some(render::render(&tree.current()));
    }
    source
}

fn number(arg: Option<&String>, what: &str) -> Result<u64, String> {
    arg.ok_or_else(|| format!("missing {what}"))?
        .parse()
        .map_err(|_| format!("{what} is not a number"))
}

fn command(args: &[String]) -> Result<ExitCode, String> {
    match args.first().map(String::as_str) {
        Some("source") => {
            let (seed, case) = (number(args.get(1), "seed")?, number(args.get(2), "case")?);
            let source = nth(seed, case as usize).ok_or("the strategy gave no program")?;
            println!("{source}");
            Ok(ExitCode::SUCCESS)
        }
        Some("run") => {
            let cases = number(args.get(1), "cases")?;
            let seed = match args.get(2) {
                Some(_) => number(args.get(2), "seed")?,
                None => harness::seed_of_run(),
            };
            let mut runner = harness::runner(config(u32::MAX), seed);
            let strategy = program::program();
            let (mut clean, mut rejected, mut ill_typed) = (0, 0, 0);
            for case in 0..cases {
                let tree = strategy.new_tree(&mut runner).map_err(|e| e.to_string())?;
                let source = render::render(&tree.current());
                match judge(&source, false) {
                    Verdict::Clean => clean += 1,
                    Verdict::Rejected => rejected += 1,
                    Verdict::IllTyped => ill_typed += 1,
                    Verdict::Fails(why) => {
                        println!("program {case} of seed {seed} fails: {why}\n{source}");
                        harness::keep_failure(seed, &source);
                        println!("{}", harness::replay_hint(seed, case as usize));
                        return Ok(ExitCode::FAILURE);
                    }
                }
            }
            println!(
                "seed {seed}: {cases} programs: {clean} accepted and clean, {rejected} rejected, {ill_typed} that don't type"
            );
            Ok(ExitCode::SUCCESS)
        }
        Some("check") => {
            let path = if args.get(1).map(String::as_str) == Some("--seed") {
                harness::failure_path(number(args.get(2), "seed")?)
            } else {
                args.get(1).ok_or("missing file")?.into()
            };
            let source = std::fs::read_to_string(&path)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let through = args.iter().any(|a| a == "--through");
            let verdict = judge(&source, through);
            println!("{verdict:?}");
            Ok(match verdict {
                Verdict::Fails(_) => ExitCode::FAILURE,
                _ => ExitCode::SUCCESS,
            })
        }
        Some("escape") => {
            let index = number(args.get(1), "escape")?;
            println!("{}", escape::Escape::nth(index as usize).program());
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(
            "usage: soundness source <seed> <case> | run <cases> [seed] | check <file> [--through] | check --seed <seed> | escape <n>"
                .to_owned(),
        ),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    command(&args).unwrap_or_else(|why| {
        println!("{why}");
        ExitCode::from(2)
    })
}
