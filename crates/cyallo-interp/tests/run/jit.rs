//! The baseline JIT against the plain interpreter: the same results, traps,
//! trap traces and counts, with native code entered. On a machine with no
//! back end these check nothing.

use cyallo_interp::{Compile, JitStats, Trap, Vm};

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
        .with_baseline(Compile::Wait);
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

const FIB: &str = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }";

#[test]
fn recursion_calls_and_returns_natively() {
    let (result, stats) = agree(FIB, "fib", &[18]);
    assert_eq!(result, Ok(vec![2584]));
    if HAS_JIT {
        // Once compiled it seldom comes back.
        assert!(stats.calls > 1000 && stats.entries < 100, "{stats}");
    }
}

/// Recursion far past the frame records made room for at first: native code
/// leaves for the interpreter to make more, and goes on.
#[test]
fn recursion_deeper_than_the_room_for_frames() {
    let source = "fn down(n: i64) -> i64 { if n == 0 { 0 } else { down(n - 1) + n } }";
    let (result, stats) = agree(source, "down", &[20_000]);
    assert_eq!(result, Ok(vec![20_000 * 20_001 / 2]));
    if HAS_JIT {
        assert!(stats.calls > 10_000, "{stats}");
    }
}

/// Two functions calling each other, each with an area of its own.
#[test]
fn calls_between_functions_with_frame_areas() {
    let source = "
        fn even(n: i64) -> i64 {
            let mut xs: [3]i64 = [n, n, n];
            if n == 0 { return 1; }
            let under = odd(n - 1);
            xs[1] = xs[0] + xs[2];
            under + xs[1] - n - n
        }
        fn odd(n: i64) -> i64 {
            let mut ys: [5]u8 = [7, 7, 7, 7, 7];
            if n == 0 { return 0; }
            let under = even(n - 1);
            ys[4] = ys[0];
            under + i64::from(ys[4]) - 7
        }";
    let (result, stats) = agree(source, "even", &[5000]);
    assert_eq!(result, Ok(vec![1]));
    if HAS_JIT {
        assert!(stats.calls > 1000, "{stats}");
    }
}

/// The stack and depth limits stop native calls where they stop the
/// interpreter's, with the same trace.
#[test]
fn the_stack_limit_stops_native_calls_alike() {
    let (_, lowered) = lowered(FIB);
    let fib = lowered.module.function("fib").expect("lowered");
    for limit in [8, 40, 100, 1000, 5000] {
        let mut plain = Vm::new(&lowered.module)
            .expect("the bytecode verifies")
            .with_stack_limit(limit);
        let mut native = Vm::new(&lowered.module)
            .expect("the bytecode verifies")
            .with_stack_limit(limit)
            .with_baseline(Compile::Wait);
        for n in [20, 20, 3] {
            assert_eq!(
                native.call(fib, &[n]),
                plain.call(fib, &[n]),
                "limit {limit}"
            );
            assert_eq!(native.trap_trace(), plain.trap_trace(), "limit {limit}");
        }
        assert_eq!(native.stats, plain.stats, "limit {limit}");
    }
}

/// A work limit counts what native calls charge as the interpreter does.
#[test]
fn a_work_limit_stops_native_calls_at_the_same_call() {
    let (_, lowered) = lowered(FIB);
    let fib = lowered.module.function("fib").expect("lowered");
    for limit in [1_000, 100_000, 1_234_567] {
        let mut plain = Vm::new(&lowered.module)
            .expect("the bytecode verifies")
            .with_work_limit(limit);
        let mut native = Vm::new(&lowered.module)
            .expect("the bytecode verifies")
            .with_work_limit(limit)
            .with_baseline(Compile::Wait);
        assert_eq!(native.call(fib, &[30]), Err(Trap::WorkLimit));
        assert_eq!(plain.call(fib, &[30]), Err(Trap::WorkLimit));
        assert_eq!(native.trap_trace(), plain.trap_trace(), "limit {limit}");
        assert_eq!(native.stats, plain.stats, "limit {limit}");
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
        fn climb(n: i64, at: i8) -> i8 { if n == 0 { at } else { climb(n - 1, at + 1) } }";
    let (result, stats) = agree(overflow, "climb", &[200, 0]);
    assert_eq!(result, Err(Trap::Overflow));
    if HAS_JIT {
        assert!(stats.traps > 0, "{stats}");
    }
    let divide = "
        fn down(n: i64) -> i64 { if n < -3 { 0 } else { 100 / n + down(n - 1) } }";
    let (result, _) = agree(divide, "down", &[40]);
    assert_eq!(result, Err(Trap::DivideByZero));
    let index = "
        fn walk(i: usize) -> i64 {
            let xs: [16]i64 = [1; 16];
            let here = xs[i];
            here + walk(i + 1)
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
    let source = "fn down(n: i64) -> i64 { down(n + 1) + 1 }";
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
        .with_baseline(Compile::Wait);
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
        .with_baseline(Compile::Wait);
    // Called once: only entry at the loop's header runs it natively.
    assert_eq!(native.call(run, &[]), plain.call(run, &[]));
    assert_eq!(native.stats, plain.stats);
    if let Some(stats) = native.jit_stats() {
        assert!(stats.entries > 0 && stats.returns == 1, "{stats}");
        // Budgets are filled in native code, so it seldom comes back.
        assert!(stats.entries < 10, "{stats}");
    }
}

/// A small function a translated loop calls is translated with it, before
/// its own budget runs out, so the first call of it from there is native.
#[test]
fn small_callees_are_translated_ahead() {
    let source = "
        fn double(x: i64, deeper: i64) -> i64 {
            if deeper > 0 { double(x, deeper - 1) } else { x + x }
        }
        fn run() -> i64 {
            let mut total: i64 = 0;
            let mut i: i64 = 0;
            while i < 10000 { total += double(i, 0); i += 1; }
            total
        }";
    let (result, stats) = agree(source, "run", &[]);
    assert_eq!(result, Ok(vec![99_990_000]));
    if HAS_JIT {
        assert!(stats.calls >= 19_000, "{stats}");
        assert!(stats.entries < 100, "{stats}");
    }
}

/// An instruction that isn't translated, a float remainder here, costs that
/// instruction alone: native code goes on after it, and the calls around it
/// stay native.
#[test]
fn native_code_goes_on_after_an_instruction_it_leaves_to_the_interpreter() {
    let source = "
        fn wrap(x: f64, deeper: i64) -> f64 {
            if deeper > 0 { wrap(x, deeper - 1) } else { x % 7.0 + 1.0 }
        }
        fn run() -> f64 {
            let mut total: f64 = 0.0;
            let mut x: f64 = 0.0;
            let mut i: i64 = 0;
            while i < 5000 { total += wrap(x, 1); x += 1.0; i += 1; }
            total
        }";
    let (_, stats) = agree(source, "run", &[]);
    if HAS_JIT {
        assert!(stats.unsupported > 9000, "{stats}");
        assert!(stats.calls > 9000, "{stats}");
    }
}

/// Where native code would be left again after a few instructions each time,
/// it stops being entered; the results stay the interpreter's.
#[test]
fn an_entry_that_keeps_leaving_at_once_is_given_up() {
    let source = "
        fn run() -> f64 {
            let mut total: f64 = 0.0;
            let mut x: f64 = 0.0;
            let mut i: i64 = 0;
            while i < 100000 { total += x % 7.0; x += 1.0; i += 1; }
            total
        }";
    let (_, stats) = agree(source, "run", &[]);
    if HAS_JIT {
        assert!(stats.unsupported < 200, "{stats}");
    }
}

/// Translating behind the run changes when native code starts, never what a
/// run does: the same results, traps and counts, however the two threads
/// are timed, and a VM dropped with work still asked for.
#[test]
fn translating_in_the_background_runs_the_same() {
    let source = "
        fn add(a: i64, b: i64) -> i64 { a + b }
        fn twice(x: i64) -> i64 { add(x, x) }
        fn run(n: i64) -> i64 {
            let mut total: i64 = 0;
            let mut i: i64 = 0;
            while i < n { total = add(total, twice(i)); i += 1; }
            total
        }";
    let (_, lowered) = lowered(source);
    let run = lowered.module.function("run").expect("lowered");
    let mut plain = Vm::new(&lowered.module).expect("the bytecode verifies");
    let expected = plain.call(run, &[20000]);
    for round in 0..20 {
        let mut native = Vm::new(&lowered.module)
            .expect("the bytecode verifies")
            .with_baseline(Compile::Background);
        assert_eq!(native.call(run, &[20000]), expected, "round {round}");
        assert_eq!(native.stats, plain.stats, "round {round}");
    }
    let mut native = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_baseline(Compile::Background);
    // Long enough for the thread to be done while the loop still runs.
    let long = 2_000_000;
    assert_eq!(native.call(run, &[long]), plain.call(run, &[long]));
    if HAS_JIT {
        let stats = native.jit_stats().expect("this machine has a back end");
        assert!(stats.compiled > 0 && stats.entries > 0, "{stats}");
    }
}
