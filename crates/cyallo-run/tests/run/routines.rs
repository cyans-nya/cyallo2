//! Routine values run: closures with and without captures, routines named
//! as values, and what they own is freed once.

use super::*;

/// What `main` returns, and how many heap blocks were left: a closure's
/// block is one.
fn runs(source: &str) -> (Returned, usize) {
    let ran = run_with(source, Limits::default()).expect("it runs");
    (ran.result, ran.live_blocks)
}

#[test]
fn a_routine_named_as_a_value_is_called() {
    let (result, live) = runs(
        "fn double(x: i64) -> i64 { x * 2 }
         fn apply(f: fn(i64) -> i64, x: i64) -> i64 { f(x) }
         proc main() -> i64 { apply(double, 4) + apply(double, 1) }",
    );
    assert_eq!((result, live), (value("10"), 0));
}

#[test]
fn a_closure_keeps_what_it_captured() {
    // By copy, called more than once, and passed on.
    let (result, live) = runs(
        "fn apply(f: fn(i64) -> i64, x: i64) -> i64 { f(x) }
         proc main() -> i64 {
             let k = 10i64;
             let a = apply(fn |x| x + k, 1);
             let f = fn |x: i64| x + k;
             let b = f(1) + f(2);
             let c = apply(f, 7);
             a * 1000 + b * 100 + c
         }",
    );
    assert_eq!((result, live), (value("13317"), 0));
}

#[test]
fn a_closure_outlives_the_routine_that_made_it() {
    let (result, live) = runs(
        "fn adder(n: i64) -> fn(i64) -> i64 { fn |x| x + n }
         proc main() -> i64 { let f = adder(5); let g = adder(7); f(1) + g(1) }",
    );
    assert_eq!((result, live), (value("14"), 0));
}

#[test]
fn a_proc_closure_owns_what_it_captured_and_frees_it() {
    // Consumed by its call; dropped without one; moved out of by its body.
    for (body, want) in [
        (
            "let v: Vec(i64) = Vec::[1, 2, 3]; run(proc [v] || v.len())",
            "3",
        ),
        (
            "let v: Vec(i64) = Vec::[1, 2, 3]; let f = proc [v] || v.len(); 5",
            "5",
        ),
        (
            "let v: Vec(i64) = Vec::[1, 2]; run(proc [v] || { let w = v; w.len() + 10 })",
            "12",
        ),
    ] {
        let source = format!(
            "use core::vec::Vec;
             proc run(f: proc() -> usize) -> usize {{ f() }}
             proc main() -> usize {{ {body} }}"
        );
        let (result, live) = runs(&source);
        assert_eq!((result, live), (value(want), 0), "{body}");
    }
}

#[test]
fn a_closure_that_borrows_changes_what_it_borrowed() {
    let (result, live) = runs(
        "proc main() -> i64 {
             let mut n = 1i64;
             let f = proc [&mut n] || { n = n + 1; n };
             let a = f();
             a * 10 + n
         }",
    );
    assert_eq!((result, live), (value("22"), 0));
}
