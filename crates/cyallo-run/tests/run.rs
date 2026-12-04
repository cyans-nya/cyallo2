//! Programs run from `main`.

use cyallo_air::{MemoryLoader, Options, analyze, load_with_core};
use cyallo_bytecode::lower::Unlowered;
use cyallo_interp::Trap;
use cyallo_run::{Limits, Ran, Returned, RunError, run};

/// Loads `source` as `main.ya` and runs it within `limits`.
fn run_with(source: &str, limits: Limits) -> Result<Ran, RunError> {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let component = root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    run(&program, &analysis, component, limits, &mut std::io::sink())
}

/// What `main` in `source` prints through `debug`.
fn printed(source: &str) -> String {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let component = root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    let mut out = Vec::new();
    let ran = run(&program, &analysis, component, Limits::default(), &mut out);
    assert!(ran.is_ok(), "{ran:?}");
    String::from_utf8(out).expect("`debug` writes UTF-8")
}

#[test]
fn debug_prints_what_display_writes() {
    assert_eq!(
        printed(
            r#"use core::fmt::Display;
            const Point = record { x: i64, y: i64 };
            impl Display for Point {
                fn fmt[W: core::fmt::Write + ?Plain](&self, out: &mut W) -> core::fmt::Result {
                    match out.write_str("(") { Ok(_) => {}, Err(e) => return Err(e) };
                    match self.x.fmt(out) { Ok(_) => {}, Err(e) => return Err(e) };
                    match out.write_str(", ") { Ok(_) => {}, Err(e) => return Err(e) };
                    match self.y.fmt(out) { Ok(_) => {}, Err(e) => return Err(e) };
                    out.write_str(")")
                }
            }
            proc main() {
                debug::print("héllo ");
                debug::println(&42);
                debug::println(&-1.5f64);
                debug::println(&Point{ x: 3, y: -4 });
                for i in 0..3i64 { debug::print(&i); }
            }"#
        ),
        "héllo 42
-1.5
(3, -4)
012"
    );
}

/// What `main` in `source` returns.
fn returned(source: &str) -> Returned {
    run_with(source, Limits::default()).expect("it runs").result
}

fn value(text: &str) -> Returned {
    Returned::Value(text.to_owned())
}

#[test]
fn main_returns_a_primitive() {
    let fib = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
               proc main() -> i64 { fib(20) }";
    assert_eq!(returned(fib), value("6765"));
    assert_eq!(returned("proc main() -> i8 { -3 }"), value("-3"));
    assert_eq!(returned("proc main() -> u8 { 250 }"), value("250"));
    assert_eq!(returned("proc main() -> bool { 1 < 2 }"), value("true"));
    assert_eq!(returned("proc main() -> char { 'z' }"), value("'z'"));
    assert_eq!(returned("proc main() -> f64 { 1.0 / 4.0 }"), value("0.25"));
    assert_eq!(returned("proc main() -> f32 { 2.0 }"), value("2.0"));
}

#[test]
fn a_unit_or_compound_result() {
    assert_eq!(returned("proc main() { let x = 1; }"), Returned::Unit);
    assert_eq!(
        returned("proc main() -> (i64, bool) { (1, true) }"),
        Returned::Unshown {
            ty: "(i64, bool)".to_owned()
        }
    );
}

#[test]
fn what_keeps_a_program_from_running() {
    let run = |source| run_with(source, Limits::default());
    assert_eq!(run("fn other() {}"), Err(RunError::NoMain));
    for bad in [
        "proc main(x: i64) -> i64 { x }",
        "fn main() -> i64 { 1 }",
        "unsafe proc main() -> i64 { 1 }",
        "const main: i64 = 1;",
    ] {
        assert_eq!(run(bad), Err(RunError::BadMain), "{bad}");
    }
    assert_eq!(
        run("proc main() -> i64 { true }"),
        Err(RunError::Unchecked { errors: 1 })
    );
    assert_eq!(
        run("proc main() -> i64 { 1 / 0 }"),
        Err(RunError::Trap(Trap::DivideByZero))
    );
}

#[test]
fn main_may_be_imported_into_the_root_module() {
    let source = "mod app { pub proc main() -> i64 { 7 } }
                  use app::main;";
    assert_eq!(returned(source), value("7"));
}

#[test]
fn what_main_calls_that_isnt_lowered_is_followed() {
    let source = "fn first(n: gc i64) -> i64 { 1 }
                  proc second() -> i64 { first(gc 5) }
                  proc main() -> i64 { second() }";
    let Err(RunError::NotLowered(chain)) = run_with(source, Limits::default()) else {
        panic!("main isn't lowered");
    };
    let routines: Vec<&str> = chain.iter().map(|e| e.routine.as_str()).collect();
    assert_eq!(routines.first(), Some(&"main"), "{chain:?}");
    assert!(
        !matches!(chain.last().map(|e| &e.what), Some(Unlowered::Call(_))),
        "the chain ends at what stopped it: {chain:?}"
    );
}

#[test]
fn main_may_use_arrays_and_slices() {
    let source = "fn total(xs: &[]i64) -> i64 {
                      let mut sum: i64 = 0;
                      for x in xs.iter() { sum = sum + *x; }
                      sum
                  }
                  proc main() -> i64 { let xs: [4]i64 = [1, 2, 3, 4]; total(&xs) }";
    assert_eq!(returned(source), value("10"));
    assert_eq!(
        returned("proc main() -> [2]i64 { [1, 2] }"),
        Returned::Unshown {
            ty: "[2]i64".to_owned()
        }
    );
    assert_eq!(
        run_with(
            "proc main() -> i64 { let xs: [2]i64 = [1, 2]; let i: usize = 2; xs[i] }",
            Limits::default()
        ),
        Err(RunError::Trap(Trap::OutOfBounds))
    );
}

#[test]
fn a_work_limit_stops_a_run_that_goes_on() {
    let limits = Limits {
        work: 100,
        ..Limits::default()
    };
    let spin = "proc main() -> i64 { let mut i: i64 = 0; loop { i = i & 7; } }";
    assert_eq!(run_with(spin, limits), Err(RunError::Trap(Trap::WorkLimit)));
    // A loop with nothing in it is a jump to itself, and stops all the same.
    for empty in [
        "proc main() { loop {} }",
        "proc main() -> i64 { let total: i64 = 0; loop {} total }",
    ] {
        assert_eq!(
            run_with(empty, limits),
            Err(RunError::Trap(Trap::WorkLimit)),
            "{empty}"
        );
    }
}
