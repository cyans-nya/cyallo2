//! The gc model fuzzer: programs that build and change graphs of `gc`
//! objects at random, whose every line of output is worked out beforehand
//! on a model of the heap (`docs/shadow_mode.md`, "The gc model fuzzer").
//!
//! The soundness fuzzer asks whether what the borrow checker accepts is
//! sound. This one takes programs that are, and asks whether the collector
//! and what lowering tells it are right: that nothing alive is freed, that
//! a weak pointer gives its target or nothing, that a buffer that grows or
//! an item that is popped keeps what it holds, and that nothing is left
//! once the program is done. `gc Vec` of each kind of item, `gc string`,
//! and weak pointers in a `Vec`, a `Box`, an `rc` object and a `gc` one are
//! all in it.
//!
//! A small number of programs runs with `just test`; set `PROPTEST_CASES`
//! for a long run, and `PROPTEST_RNG_SEED` to make one again.

use cyallo_air::{MemoryLoader, Options, load_with_core};
use cyallo_eval::analyze;
use cyallo_run::{GcStress, Limits, run};
use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, TestError, TestRunner};

use model::Line;

#[path = "gc_model/model.rs"]
mod model;
#[path = "gc_model/program.rs"]
mod program;
#[path = "gc_model/render.rs"]
mod render;

/// How many programs a run makes unless `PROPTEST_CASES` says.
const DEFAULT_CASES: u32 = 16;

/// How many times over the baseline JIT runs a program, so that what it
/// does often is translated.
const HOT: u32 = 24;

/// A way to run a program.
struct Mode {
    name: &'static str,
    limits: Limits,
    rounds: u32,
}

/// Plainly; collecting at every allocation, so that a pointer the stack
/// maps miss dangles at once; in shadow mode, where using what was freed
/// stops the run; with the JIT, whose code allocates by itself; and marking
/// a slice at a time, where a write with no barrier fails.
fn modes() -> [Mode; 7] {
    use GcStress::{Full, Incremental, Off};
    let mode = |name, gc_stress, shadow, jit, rounds| Mode {
        name,
        limits: Limits {
            gc_stress,
            shadow,
            jit,
            ..Limits::default()
        },
        rounds,
    };
    [
        mode("plain", Off, false, false, 1),
        mode("stress", Full, false, false, 1),
        mode("shadow", Full, true, false, 1),
        mode("jit", Off, false, true, HOT),
        mode("jit stress", Full, false, true, HOT / 4),
        mode("incremental", Incremental, false, false, 1),
        mode("jit incremental", Incremental, false, true, HOT / 4),
    ]
}

/// Runs `source` as `mode` says; what it printed, or why it fails.
fn printed(source: &str, mode: &Mode) -> Result<String, String> {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let component = root.ok_or("the entry file doesn't load")?;
    let analysis = analyze(&program).map_err(|_| "no thread to analyse on")?;
    let mut out = Vec::new();
    let ran = run(&program, &analysis, component, mode.limits, &mut out)
        .map_err(|why| format!("{why}\nerrors: {:?}", analysis.errors))?;
    if mode.limits.gc_stress != GcStress::Off && ran.live_blocks != 0 {
        return Err(format!("{} blocks leaked", ran.live_blocks));
    }
    String::from_utf8(out).map_err(|_| "it printed what isn't UTF-8".to_owned())
}

/// Checks what `source` prints against `lines`, `rounds` times over.
fn compare(printed: &str, lines: &[Line], rounds: u32) -> Result<(), String> {
    let mut found = printed.lines();
    for round in 0..rounds {
        for (at, want) in lines.iter().enumerate() {
            match found.next() {
                Some(line) if want.allows(line) => {}
                other => {
                    return Err(format!(
                        "round {round}, line {at}: {other:?}, and the model says {want:?}"
                    ));
                }
            }
        }
    }
    found
        .next()
        .map_or(Ok(()), |line| Err(format!("it goes on to print {line:?}")))
}

/// Runs the program `ops` make in every mode.
fn check(ops: &[program::Op]) -> Result<(), String> {
    let steps = program::resolve(ops);
    let lines = model::lines(&steps);
    for mode in modes() {
        let source = render::render(&steps, mode.rounds);
        printed(&source, &mode)
            .and_then(|out| compare(&out, &lines, mode.rounds))
            .map_err(|why| format!("{}: {why}", mode.name))?;
    }
    Ok(())
}

#[test]
fn gc_programs_print_what_the_model_says() {
    let mut config = Config {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../proptest-regressions/gc_model.txt"
        )))),
        ..Config::default()
    };
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = DEFAULT_CASES;
    }
    let result = TestRunner::new(config).run(&program::program(), |ops| {
        check(&ops).map_err(TestCaseError::fail)
    });
    match result {
        Ok(()) => {}
        Err(TestError::Fail(why, ops)) => {
            let source = render::render(&program::resolve(&ops), 1);
            panic!("{why}\n{source}");
        }
        Err(TestError::Abort(why)) => panic!("the run was aborted: {why}"),
    }
}
