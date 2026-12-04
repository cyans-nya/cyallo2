//! Times the interpreter on a few small programs, to compare its dispatch
//! backends (Q39.6). Run it once per backend, in release:
//!
//! ```text
//! cargo run --release -p cyallo-interp --example dispatch --features dispatch-match
//! cargo run --release -p cyallo-interp --example dispatch --features dispatch-tail
//! cargo run --release -p cyallo-interp --example dispatch  # dispatch-become, the default
//! ```

use std::time::{Duration, Instant};

use cyallo_air::{MemoryLoader, Options, analyze, load_with_core};
use cyallo_bytecode::Module;
use cyallo_bytecode::lower::lower;
use cyallo_interp::Vm;

/// The programs: each a name, a source, the function to call, its
/// argument, and what it must return.
const PROGRAMS: [(&str, &str, &str, u64, u64); 3] = [
    (
        "calls",
        "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }",
        "fib",
        30,
        832_040,
    ),
    (
        "loop",
        "fn sum(n: i64) -> i64 {
             let mut total = 0;
             let mut i = 0;
             while i < n { total += i & 7; i += 1; }
             total
         }",
        "sum",
        30_000_000,
        105_000_000,
    ),
    (
        "branches",
        "fn steps(n: i64) -> i64 {
             let mut count = 0;
             let mut k = 1;
             while k < n {
                 let mut x = k;
                 while x != 1 {
                     if x % 2 == 0 { x = x / 2; } else { x = 3 * x + 1; }
                     count += 1;
                 }
                 k += 1;
             }
             count
         }",
        "steps",
        300_000,
        35_669_673,
    ),
];

/// How many times each program runs; the fastest run counts.
const RUNS: u32 = 5;

fn main() {
    for (label, source, name, arg, expected) in PROGRAMS {
        let module = compile(source);
        let function = module.function(name).expect("the function is lowered");
        let mut best = Duration::MAX;
        let mut result = 0;
        for _ in 0..RUNS {
            let mut vm = Vm::new(&module).expect("the bytecode verifies");
            let start = Instant::now();
            result = vm.call(function, &[arg]).expect("it runs")[0];
            best = best.min(start.elapsed());
        }
        assert_eq!(result, expected, "{label}");
        println!(
            "{label:<10} {:>8.1} ms  ({result})",
            best.as_secs_f64() * 1e3
        );
    }
}

/// Checks and lowers `source`.
fn compile(source: &str) -> Module {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, _) = load_with_core(&loader, "main.ya", Options::default());
    let analysis = analyze(&program).expect("a thread starts");
    let mir = cyallo_mir::build(&program, &analysis).expect("the program checks");
    let main = program
        .files
        .iter()
        .position(|f| f.path == "main.ya")
        .map(|i| cyallo_air::FileId(u32::try_from(i).expect("few files")))
        .expect("main.ya is loaded");
    let lowered = lower(&program, &analysis, &mir, Some(&[main])).expect("it has no errors");
    assert!(lowered.errors.is_empty(), "{:?}", lowered.errors);
    lowered.module
}
