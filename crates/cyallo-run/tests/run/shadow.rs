//! Shadow mode (`docs/shadow_mode.md`): programs the borrow checker accepts
//! run without a violation, and programs it rejects, let through on
//! purpose, are stopped by the shadow interpreter for what they do.

use cyallo_air::{MemoryLoader, Options, load_with_core};
use cyallo_eval::analyze;
use cyallo_interp::{Trap, Unsound};
use cyallo_run::{Limits, Ran, Returned, RunError, run, run_rejected};

/// Loads `source` as `main.ya`, and runs it in shadow mode as `run` does,
/// or, for `rejected`, past what MIR's checks rejected.
fn shadowed(source: &str, rejected: bool) -> Result<Ran, RunError> {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let component = root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    let limits = Limits {
        shadow: true,
        ..Limits::default()
    };
    let sink = &mut std::io::sink();
    if rejected {
        run_rejected(&program, &analysis, component, limits, sink)
    } else {
        run(&program, &analysis, component, limits, sink)
    }
}

/// Runs an accepted program in shadow mode.
fn accepted(source: &str) -> Result<Ran, RunError> {
    shadowed(source, false)
}

/// Runs a rejected program in shadow mode, past MIR's checks.
fn rejected(source: &str) -> Result<Ran, RunError> {
    shadowed(source, true)
}

/// What an accepted program returns.
fn returns(source: &str) -> String {
    match accepted(source)
        .expect("an accepted program runs clean")
        .result
    {
        Returned::Value(value) => value,
        other => panic!("not a value: {other:?}"),
    }
}

/// What the shadow interpreter says of a program the checker rejects.
fn unsound(source: &str) -> Unsound {
    let checked = accepted(source);
    assert!(
        matches!(checked, Err(RunError::Mir(_))),
        "not rejected by MIR: {checked:?}"
    );
    match rejected(source) {
        Err(RunError::Trap(Trap::Unsound(why))) => why,
        other => panic!("not stopped by the shadow interpreter: {other:?}"),
    }
}

/// The first line of `Vec`'s source, for the programs that use one.
const VEC: &str = "use core::collections::Vec; use core::option::Option;";

#[test]
fn a_value_used_after_it_moved() {
    let program = |last: &str| {
        format!(
            "{VEC} proc main() -> i64 {{
                let mut v: Vec(i64) = Vec::new();
                v.push(7);
                let w = v;
                {last}
            }}"
        )
    };
    assert_eq!(
        unsound(&program("v.len().truncate_into()")),
        Unsound::UseAfterMove
    );
    assert_eq!(returns(&program("w.len().truncate_into()")), "1");
}

#[test]
fn a_value_moved_twice() {
    let program = |second: &str| {
        format!(
            "{VEC} proc main() -> i64 {{
                let v: Vec(i64) = Vec::new();
                let a = v;
                let b = {second};
                0
            }}"
        )
    };
    assert_eq!(unsound(&program("v")), Unsound::UseAfterMove);
    assert_eq!(returns(&program("a")), "0");
}

#[test]
fn a_value_moved_while_a_reference_to_it_lives() {
    let program = |move_first: bool| {
        let (before, after) = if move_first {
            ("let w = v;", "r.len()")
        } else {
            ("", "r.len()")
        };
        format!(
            "{VEC} proc main() -> i64 {{
                let v: Vec(i64) = Vec::new();
                let r = &v;
                {} {before}
                {after}.truncate_into()
            }}",
            if move_first { "" } else { "let n = r.len();" }
        )
    };
    assert_eq!(unsound(&program(true)), Unsound::UseAfterMove);
    assert_eq!(returns(&program(false)), "0");
}

#[test]
fn a_reference_that_outlives_its_local() {
    let program = |use_inside: bool| {
        let (inside, outside) = if use_inside {
            ("n = r.*;", "")
        } else {
            ("", "n = r.*;")
        };
        format!(
            "proc main() -> i64 {{
                let mut n: i64 = 0;
                let r;
                {{ let x: i64 = 5; r = &x; {inside} }}
                {outside}
                n
            }}"
        )
    };
    assert_eq!(unsound(&program(false)), Unsound::UseAfterStorageEnd);
    assert_eq!(returns(&program(true)), "5");
}

#[test]
fn a_reference_returned_from_a_callee_that_owned_what_it_points_to() {
    let program = |local: bool| {
        let (body, arg) = if local {
            ("let x: i64 = 5; &x", "")
        } else {
            ("a", "&n")
        };
        let param = if local { "" } else { "a: &'a i64" };
        format!(
            "fn make['a]({param}) -> &'a i64 {{ {body} }}
             proc main() -> i64 {{ let n: i64 = 5; make({arg}).* }}"
        )
    };
    assert_eq!(unsound(&program(true)), Unsound::UseAfterStorageEnd);
    assert_eq!(returns(&program(false)), "5");
}

#[test]
fn a_reference_the_wrong_signature_lets_out_of_a_scope() {
    // `pick` says it gives what `a` is, and gives `b`.
    let program = |right: bool| {
        let pick = if right { "a" } else { "b" };
        format!(
            "fn pick['a, 'b](a: &'a i64, b: &'b i64) -> &'a i64 {{ {pick} }}
             proc main() -> i64 {{
                 let x: i64 = 1;
                 let r;
                 {{ let y: i64 = 2; r = pick(&x, &y); }}
                 r.*
             }}"
        )
    };
    assert_eq!(unsound(&program(false)), Unsound::UseAfterStorageEnd);
    assert_eq!(returns(&program(true)), "1");
}

#[test]
fn an_item_read_after_the_list_grew_and_moved() {
    let program = |read_before_growing: bool| {
        let (early, late) = if read_before_growing {
            ("let n = x.*;", "")
        } else {
            ("", "let n = x.*;")
        };
        format!(
            "{VEC} proc main() -> i64 {{
                let mut v: Vec(i64) = Vec::new();
                v.push(1);
                match v.get(0usize) {{
                    Option::Some(x) => {{
                        {early}
                        v.push(2); v.push(3); v.push(4); v.push(5);
                        {late}
                        n
                    }}
                    Option::None => 0,
                }}
            }}"
        )
    };
    assert_eq!(unsound(&program(false)), Unsound::UseAfterFree);
    assert_eq!(returns(&program(true)), "1");
}

#[test]
fn a_write_by_the_owner_invalidates_a_shared_reference() {
    let program = |write_first: bool| {
        let (a, b) = if write_first {
            ("x = 2;", "r.*")
        } else {
            ("let n = r.*;", "x = 2; n")
        };
        format!("proc main() -> i64 {{ let mut x: i64 = 1; let r = &x; {a} {b} }}")
    };
    assert_eq!(unsound(&program(true)), Unsound::InvalidatedBorrow);
    assert_eq!(returns(&program(false)), "1");
}

#[test]
fn two_mutable_references_to_one_place() {
    let program = |same: bool| {
        let second = if same { "&mut x" } else { "&mut y" };
        format!(
            "proc main() -> i64 {{
                let mut x: i64 = 1; let mut y: i64 = 1;
                let a = &mut x; let b = {second};
                a.* = 2; b.* = 3;
                a.* + b.*
            }}"
        )
    };
    assert_eq!(unsound(&program(true)), Unsound::InvalidatedBorrow);
    assert_eq!(returns(&program(false)), "5");
}

#[test]
fn a_reborrow_used_after_its_parent_was() {
    let program = |parent_first: bool| {
        let (a, b) = if parent_first {
            ("r.* = 2;", "s.* = 3;")
        } else {
            ("s.* = 3;", "r.* = 2;")
        };
        format!(
            "proc main() -> i64 {{
                let mut x: i64 = 1;
                let r = &mut x;
                let s = &mut r.*;
                {a} {b}
                x
            }}"
        )
    };
    assert_eq!(unsound(&program(true)), Unsound::InvalidatedBorrow);
    assert_eq!(returns(&program(false)), "2");
}

#[test]
fn a_record_s_fields_are_borrowed_one_by_one() {
    let program = |whole: bool| {
        let second = if whole { "&mut p" } else { "&mut p.b" };
        let write = if whole { "s.b = 6;" } else { "s.* = 6;" };
        format!(
            "const P = record {{ a: i64, b: i64 }};
             proc main() -> i64 {{
                 let mut p = P {{ a: 1, b: 2 }};
                 let r = &mut p.a;
                 let s = {second};
                 r.* = 5; {write}
                 p.a + p.b
             }}"
        )
    };
    assert_eq!(unsound(&program(true)), Unsound::InvalidatedBorrow);
    assert_eq!(returns(&program(false)), "11");
}

#[test]
fn a_write_through_a_shared_reference() {
    let program = |unique: bool| {
        let (make, ty) = if unique {
            ("&mut x", "&mut i64")
        } else {
            ("&x", "&i64")
        };
        format!(
            "fn set(r: {ty}) {{ r.* = 9; }}
             proc main() -> i64 {{ let mut x: i64 = 1; set({make}); x }}"
        )
    };
    assert_eq!(unsound(&program(false)), Unsound::WriteThroughShared);
    assert_eq!(returns(&program(true)), "9");
}

#[test]
fn a_call_given_two_mutable_references_to_one_place() {
    let program = |other: &str| {
        format!(
            "fn set(p: &mut i64, q: &mut i64) {{ p.* = 1; q.* = 2; }}
             proc main() -> i64 {{ let mut a: i64 = 0; let mut b: i64 = 0; set(&mut a, &mut {other}); a + b }}"
        )
    };
    assert_eq!(unsound(&program("a")), Unsound::InvalidatedBorrow);
    assert_eq!(returns(&program("b")), "3");
}

#[test]
fn a_two_phase_borrow_lets_its_arguments_read() {
    let source = format!(
        "{VEC} proc main() -> i64 {{
            let mut v: Vec(i64) = Vec::new();
            v.push(1);
            v.push(v.len().truncate_into());
            v.len().truncate_into()
        }}"
    );
    assert_eq!(returns(&source), "2");
}

#[test]
fn an_accepted_program_is_not_run_by_a_checker_that_stops_it() {
    // In shadow mode, as in any, what MIR rejects doesn't run, unless the
    // test asks for it by name.
    let source = "proc main() -> i64 { let mut x: i64 = 1; let r = &x; x = 2; r.* }";
    assert!(matches!(accepted(source), Err(RunError::Mir(_))));
    assert_eq!(unsound(source), Unsound::InvalidatedBorrow);
}

#[test]
fn what_an_earlier_stage_rejects_is_not_run_either() {
    let rejected = rejected("proc main() -> i64 { true }");
    assert_eq!(rejected, Err(RunError::Unchecked { errors: 1 }));
}

#[test]
fn routine_values_run_clean() {
    // Closures, routines named as values, and what they own, in each of
    // the ways they are called, passed on and dropped.
    for (source, want) in [
        (
            "fn double(x: i64) -> i64 { x * 2 }
             fn apply(f: fn(i64) -> i64, x: i64) -> i64 { f(x) }
             proc main() -> i64 {
                 let k = 10i64;
                 let f = fn |x: i64| x + k;
                 apply(double, 4) + apply(fn |x| x + k, 1) + f(1) + apply(f, 7)
             }",
            "47",
        ),
        (
            "fn adder(n: i64) -> fn(i64) -> i64 { fn |x| x + n }
             proc main() -> i64 { let f = adder(5); f(1) + f(2) }",
            "13",
        ),
        (
            "use core::collections::Vec;
             proc run(f: proc() -> usize) -> usize { f() }
             proc main() -> usize {
                 let v: Vec(i64) = Vec::[1, 2];
                 let w: Vec(i64) = Vec::[1];
                 let unused = proc [w] || w.len();
                 run(proc [v] || { let u = v; u.len() + 10 })
             }",
            "12",
        ),
        (
            "proc main() -> i64 {
                 let mut n = 1i64;
                 let f = proc [&mut n] || { n = n + 1; n };
                 let a = f();
                 a * 10 + n
             }",
            "22",
        ),
    ] {
        assert_eq!(returns(source), want, "{source}");
    }
}

#[test]
fn a_closure_that_keeps_a_borrow_past_its_owner_is_stopped() {
    // The checker rejects these; run anyway, the shadow interpreter finds
    // the reference to what no longer exists, or to what changed.
    let found = unsound(
        "proc main() -> i64 {
             let f;
             {
                 let n = 5i64;
                 f = proc [&n] || n;
             }
             f()
         }",
    );
    assert!(
        matches!(
            found,
            Unsound::UseAfterStorageEnd | Unsound::InvalidatedBorrow
        ),
        "{found:?}"
    );
}

#[test]
fn an_element_is_changed_in_place() {
    // Ranges of an array or slice, and a type's own `IndexMut`, called
    // for a type parameter too.
    let decls = "use core::ops::{Index, IndexMut};
        const G = record { a: i64, b: i64 };
        impl Index(usize) for G {
            const Output = i64;
            fn index(&self, i: usize) -> &i64 { if i == 0 { &self.a } else { &self.b } }
        }
        impl IndexMut(usize) for G {
            fn index_mut(&mut self, i: usize) -> &mut i64 {
                if i == 0 { &mut self.a } else { &mut self.b }
            }
        }
        fn put[T: IndexMut(usize)](t: &mut T, x: T::Output) { t[1] = x; }
        proc zero(xs: &mut []i64) { xs[0] = 0; }";
    for (body, expected) in [
        (
            "let mut xs = [5i64, 6, 7]; zero(&mut xs[1..]); xs[..2][0] = 8; xs[0] * 10 + xs[1]",
            "80",
        ),
        (
            "let mut xs = [5i64, 6, 7]; zero(&mut xs[1..][1..]); xs[1] * 10 + xs[2]",
            "60",
        ),
        (
            "let mut g = G { a: 1, b: 2 }; g[0] = 7; g[1] += 3; g[0] * 10 + g[1]",
            "75",
        ),
        (
            "let mut g = G { a: 1, b: 2 }; put(&mut g, 6); g[0] * 10 + g[1]",
            "16",
        ),
        (
            "let g = gc G { a: 1, b: 2 }; g[0] = 3; g[0] * 10 + g[1]",
            "32",
        ),
        (
            "let mut xs = [5i64, 6]; match xs[1..][0] { ref mut y => { y.* = 4; } } xs[1]",
            "4",
        ),
    ] {
        assert_eq!(
            returns(&format!("{decls} proc main() -> i64 {{ {body} }}")),
            expected,
            "{body}"
        );
    }
}

#[test]
fn a_call_that_passes_nothing_from_a_body_that_holds_nothing() {
    // The callee's frame starts where the caller's ends.
    for source in [
        "fn f() {} proc main() { f(); }",
        "fn f(const N: u8) {} proc main() { f(100 + 100); }",
        "fn f() {} proc idle() { let x = 1; f(); x; } proc main() { idle(); }",
        "fn f() -> f64 { g() } fn g() -> f64 { 1.0 } fn idle() { h() } fn h() {} proc main() {}",
    ] {
        let ran = accepted(source);
        assert!(ran.is_ok(), "{source}: {ran:?}");
    }
}

#[test]
fn a_type_far_too_big_is_refused_at_once() {
    let nest =
        |depth: usize, leaf: &str| format!("{}{leaf}{}", "Twice(".repeat(depth), ")".repeat(depth));
    // The deepest is past any machine's memory, and what looks into each
    // part of each part never ends.
    for (depth, leaf, runs) in [(3, "i64", true), (3, "gc i64", true), (40, "i64", false)] {
        let ty = nest(depth, leaf);
        let ran = accepted(&format!(
            "use core::option::Option;
             fn Twice(const T: type) -> type {{ record {{ a: (T, T), b: Option(T) }} }}
             proc f(v: &Option({ty})) {{}}
             proc main() {{ let n: Option({ty}) = Option::None; f(&n); }}"
        ));
        assert_eq!(ran.is_ok(), runs, "{depth} {leaf}: {ran:?}");
    }
}
