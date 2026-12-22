//! The baseline JIT against the plain interpreter: the same results, traps,
//! trap traces and counts, with native code entered. On a machine with no
//! back end these check nothing.

use cyallo_interp::{JitStats, Trap, Vm};

use super::lowered;

/// Whether this machine has a back end.
const HAS_JIT: bool = cfg!(all(
    unix,
    any(target_arch = "x86_64", target_arch = "aarch64")
));

/// Calls `name` in `source` with `args` with and without the JIT, which
/// must agree on everything a run can show; gives what the JIT did.
fn agree(source: &str, name: &str, args: &[u64]) -> (Result<Vec<u64>, Trap>, JitStats) {
    let (_, lowered) = lowered(source);
    assert!(lowered.errors.is_empty(), "everything lowers");
    let function = lowered.module.function(name).expect("lowered");
    let mut plain = Vm::new(&lowered.module).expect("the bytecode verifies");
    let mut native = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_baseline();
    // Twice: the second run starts with what the first translated, and
    // with the budgets it left.
    let expected = plain.call(function, args);
    assert_eq!(native.call(function, args), expected, "first run");
    assert_eq!(native.trap_trace(), plain.trap_trace(), "first run");
    assert_eq!(plain.call(function, args), expected, "second run");
    assert_eq!(native.call(function, args), expected, "second run");
    assert_eq!(native.trap_trace(), plain.trap_trace(), "second run");
    assert_eq!(native.stats, plain.stats);
    let Some(stats) = native.jit_stats() else {
        if HAS_JIT {
            panic!("this machine has a back end, but the VM has no tier");
        }
        return (expected, JitStats::default());
    };
    assert_eq!(stats.failed, 0, "{stats}");
    assert!(stats.compiled > 0, "{stats}");
    assert!(stats.entries > 0, "{stats}");
    (expected, stats)
}

#[test]
fn recursion_without_a_loop_stays_interpreted() {
    let fib = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }";
    let (_, lowered) = lowered(fib);
    let function = lowered.module.function("fib").expect("lowered");
    let mut vm = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_baseline();
    assert_eq!(vm.call(function, &[18]), Ok(vec![2584]));
    if let Some(stats) = vm.jit_stats() {
        assert_eq!(stats, JitStats::default());
    }
}

#[test]
fn recursion_with_a_loop_runs_natively_up_to_each_call() {
    let fib = "
        fn fib(n: i64) -> i64 {
            let mut k: i64 = 0;
            while k < 1 { k += 1; }
            if n < 2 { n } else { fib(n - k) + fib(n - 2) }
        }";
    let (result, stats) = agree(fib, "fib", &[18]);
    assert_eq!(result, Ok(vec![2584]));
    if HAS_JIT {
        assert!(stats.unsupported > 0 && stats.returns > 0, "{stats}");
    }
}

/// A function with a loop, too recursive to be inlined into what calls it.
const SUM: &str = "
    fn sum(n: i64, deeper: i64) -> i64 {
        if deeper > 0 { return sum(n, deeper - 1); }
        let mut total: i64 = 0;
        let mut i: i64 = 0;
        while i < n { total += i; i += 1; }
        total
    }
    fn many(times: i64, n: i64) -> i64 {
        let mut total: i64 = 0;
        let mut k: i64 = 0;
        while k < times { total += sum(n, 0); k += 1; }
        total
    }";

#[test]
fn a_loop_runs_natively_filling_its_budget() {
    let (result, stats) = agree(SUM, "many", &[50, 1000]);
    assert_eq!(result, Ok(vec![50 * 499_500]));
    if HAS_JIT {
        // Only a work limit makes it leave at a back edge.
        assert_eq!(stats.budget, 0, "{stats}");
    }
}

#[test]
fn traps_are_the_interpreters_traces_included() {
    let overflow = "
        fn climb(n: i64, at: i8) -> i8 {
            let mut k: i64 = 0;
            while k < 1 { k += 1; }
            if n == 0 { at } else { climb(n - k, at + 1) }
        }";
    let (result, stats) = agree(overflow, "climb", &[200, 0]);
    assert_eq!(result, Err(Trap::Overflow));
    if HAS_JIT {
        assert!(stats.traps > 0, "{stats}");
    }
    let divide = "
        fn down(n: i64) -> i64 {
            let mut k: i64 = 0;
            while k < 1 { k += 1; }
            if n < -3 { 0 } else { 100 / n + down(n - k) }
        }";
    let (result, _) = agree(divide, "down", &[40]);
    assert_eq!(result, Err(Trap::DivideByZero));
    let index = "
        fn walk(i: usize) -> i64 {
            let xs: [16]i64 = [1; 16];
            let here = xs[i];
            let mut k: usize = 0;
            while k < 1 { k = k + 1; }
            here + walk(i + k)
        }";
    let (result, _) = agree(index, "walk", &[0]);
    assert_eq!(result, Err(Trap::OutOfBounds));
}

#[test]
fn arrays_in_the_frame_and_floats() {
    let source = "
        fn mix(n: i64) -> f64 {
            if n == 0 { return 0.0; }
            let mut xs: [8]f64 = [0.5; 8];
            let mut i: usize = 0;
            while i < 8 { xs[i] = xs[i] * 1.5 + 0.25; i = i + 1; }
            xs[3] + mix(n - 1)
        }";
    let (result, _) = agree(source, "mix", &[100]);
    assert_eq!(result, Ok(vec![100.0f64.to_bits()]));
}

#[test]
fn endless_recursion_overflows_the_stack_alike() {
    let source = "
        fn down(n: i64) -> i64 {
            let mut k: i64 = 0;
            while k < 1 { k += 1; }
            down(n + k) + 1
        }";
    let (result, _) = agree(source, "down", &[0]);
    assert_eq!(result, Err(Trap::StackOverflow));
}

#[test]
fn a_work_limit_stops_native_code_too() {
    let source = "
        fn spin(deeper: i64) -> i64 {
            if deeper > 0 { return spin(deeper - 1); }
            let mut i: i64 = 0;
            loop { i = i & 7; }
        }";
    let (_, lowered) = lowered(source);
    let spin = lowered.module.function("spin").expect("lowered");
    let limit = 1_000_000;
    let mut plain = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_work_limit(limit);
    let mut native = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_work_limit(limit)
        .with_baseline();
    // Deep enough that `spin` is translated before its loop starts.
    for vm in [&mut plain, &mut native] {
        assert_eq!(vm.call(spin, &[20]), Err(Trap::WorkLimit));
    }
    assert_eq!(native.stats, plain.stats);
    if let Some(stats) = native.jit_stats() {
        assert!(stats.entries > 0 && stats.budget > 0, "{stats}");
    }
}

#[test]
fn a_long_loop_is_entered_part_way() {
    let source = "
        fn run() -> i64 {
            let mut total: i64 = 0;
            let mut i: i64 = 0;
            while i < 100000 { total += i; i += 1; }
            total
        }";
    let (_, lowered) = lowered(source);
    let run = lowered.module.function("run").expect("lowered");
    let mut plain = Vm::new(&lowered.module).expect("the bytecode verifies");
    let mut native = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_baseline();
    // Called once: only entry at the loop's header runs it natively.
    assert_eq!(native.call(run, &[]), plain.call(run, &[]));
    assert_eq!(native.stats, plain.stats);
    if let Some(stats) = native.jit_stats() {
        assert!(stats.entries > 0 && stats.returns == 1, "{stats}");
        // Budgets are filled in native code, so it seldom comes back.
        assert!(stats.entries < 10, "{stats}");
    }
}
