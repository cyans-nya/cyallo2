//! Programs run from `main`.

use cyallo_air::{MemoryLoader, Options, load_with_core};
use cyallo_bytecode::lower::Unlowered;
use cyallo_eval::analyze;
use cyallo_interp::Trap;
use cyallo_run::{GcEvent, Limits, Ran, Returned, RunError, run, run_watched};

#[path = "run/aliases.rs"]
mod aliases;
#[path = "run/gc.rs"]
mod gc;
#[path = "run/gc_ref.rs"]
mod gc_ref;
#[path = "run/gc_values.rs"]
mod gc_values;
#[path = "run/overload.rs"]
mod overload;
#[path = "run/projections.rs"]
mod projections;
#[path = "run/ranged.rs"]
mod ranged;
#[path = "run/routines.rs"]
mod routines;
#[path = "run/shadow.rs"]
mod shadow;
#[path = "run/tagless.rs"]
mod tagless;
#[path = "run/trait_paths.rs"]
mod trait_paths;

/// Loads `source` as `main.ya` and runs it within `limits`.
fn run_with(source: &str, limits: Limits) -> Result<Ran, RunError> {
    run_watching(source, limits, &mut |_| {})
}

/// As [`run_with`], telling `collector` what the collector does.
fn run_watching(
    source: &str,
    limits: Limits,
    collector: &mut dyn FnMut(GcEvent),
) -> Result<Ran, RunError> {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let component = root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    run_watched(
        &program,
        &analysis,
        component,
        limits,
        &mut std::io::sink(),
        collector,
    )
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
    // A closure capturing a `gc` pointer isn't lowered (Q60.8).
    let source = "proc first(n: i64) -> i64 { let p = gc n; let f = proc [p] || p.*; f() }
                  proc second() -> i64 { first(5) }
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
                      for x in xs.iter() { sum = sum + x.*; }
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

#[test]
fn for_over_an_inclusive_range_gives_its_last() {
    assert_eq!(
        printed(
            r#"proc main() {
                for i in 1..=4i64 { debug::print(&i); }
                debug::print("|");
                // Ends at the type's largest value without stepping past it.
                for b in 253..=255u8 { debug::print(&b); debug::print(" "); }
                debug::print("|");
                for e in 3..=1i64 { debug::print(&e); }
                debug::print("|");
                for one in 7..=7i64 { debug::print(&one); }
            }"#
        ),
        "1234|253 254 255 ||7"
    );
}

#[test]
fn an_array_length_may_be_a_const() {
    assert_eq!(
        printed(
            r#"const N: usize = 3;
            const M = N * 2;
            const Row = record { cells: [M]u8 };
            fn first(xs: [N]i64) -> i64 { xs[0] }
            proc main() {
                let xs: [N]i64 = [-4, 16, 7];
                debug::print(&first(xs));
                let zeros: [N * 2]u8 = [0; M];
                debug::print(&zeros[5]);
                let ys = [1u8; N];
                debug::print(&ys[2]);
                let r = Row { cells: [9; M] };
                debug::print(&r.cells[5]);
            }"#
        ),
        "-4019"
    );
}

#[test]
fn a_const_is_read_as_the_value_checking_found() {
    assert_eq!(
        printed(
            r#"const N = 3;
            const M = N * 2;
            const PAIR: (u8, i64) = (7, -8);
            const ARR: [N]i32 = [10, 20, 30];
            const NEST: [2](u8, [2]u8) = [(1, [2, 3]), (4, [5, 6])];
            fn second(xs: &[]i32) -> i32 { xs[1] }
            fn last(xs: [N]i32) -> i32 { xs[2] }
            proc main() {
                for i in 0..N { debug::print(&i); }
                debug::print("|");
                debug::print(&PAIR.1);
                debug::print(&second(&ARR));
                debug::print(&last(ARR));
                let nest = NEST;
                debug::print(&nest[1].1[1]);
                debug::print("|");
                for k in 2..8u8 {
                    match k {
                        N => debug::print("n"),
                        4..=M => debug::print("m"),
                        _ => debug::print("_"),
                    }
                }
            }"#
        ),
        "012|-820306|_nmmm_"
    );
}

#[test]
fn a_const_that_does_not_fit_its_use_is_reported() {
    let source = "const BIG = 300; proc main() -> u8 { BIG }";
    assert_eq!(
        run_with(source, Limits::default()),
        Err(RunError::Unchecked { errors: 1 })
    );
    let fits = "const A = 255; const M = -128;
                proc main() -> i64 { let a: u8 = A; let m: i8 = M; a as i64 + m as i64 }";
    assert_eq!(returned(fits), value("127"));
}

#[test]
fn a_pattern_out_of_its_type_s_range_is_reported() {
    let check = |pattern: &str| {
        let source = format!(
            "const BIG = 300; mod limits {{ pub const LOW = -1; }}
             proc main() {{ let b: u8 = 1; match b {{ {pattern} => {{}} _ => {{}} }} }}"
        );
        run_with(&source, Limits::default())
    };
    for bad in ["300", "-1", "0..=300", "BIG", "0..=BIG", "limits::LOW"] {
        assert!(
            matches!(check(bad), Err(RunError::Unchecked { errors: 1 })),
            "{bad}: {:?}",
            check(bad)
        );
    }
    for good in ["0", "255", "0..=255"] {
        assert!(check(good).is_ok(), "{good}: {:?}", check(good));
    }
    let signed = "proc main() { let m: i8 = 0; match m { -128 => {} 127 => {} _ => {} } }";
    assert!(run_with(signed, Limits::default()).is_ok());
}

#[test]
fn each_value_of_a_const_parameter_runs_its_own_instance() {
    assert_eq!(
        printed(
            "const K = 5;
             fn make(const N: usize) -> [N]u8 { [7u8; N] }
             fn double(const N: usize) -> usize { N * 2 }
             fn both(const N: usize) -> usize { double(N) + double(K + 1) }
             fn signed(const N: i8) -> i8 { N }
             proc main() {
                 let a = make(K);
                 debug::print(&a[4]);
                 debug::print(\" \");
                 debug::print(&both(10));
                 debug::print(\" \");
                 debug::print(&both(1));
                 debug::print(\" \");
                 debug::print(&signed(-3));
             }"
        ),
        "7 32 14 -3"
    );
}

#[test]
fn a_const_parameter_takes_only_what_checking_knows() {
    for source in [
        "fn f(const N: usize) {} proc main() { let n: usize = 3; f(n); }",
        "fn f(const N: usize) {} fn g(const N: usize) { f(N + 1) } proc main() { g(1); }",
        "fn f(const N: u8) {} proc main() { f(200 + 100); }",
    ] {
        let ran = run_with(source, Limits::default());
        assert!(ran.is_err(), "{source}: {ran:?}");
    }
}

#[test]
fn a_program_mir_rejects_is_not_run() {
    let source = "const E = enum { A: i64 };
                  fn take(e: E) {}
                  proc main() { let all: [1]E = [E::A(1)]; take(all[0]); }";
    let ran = run_with(source, Limits::default());
    assert!(
        matches!(&ran, Err(RunError::Mir(errors)) if errors.len() == 1),
        "{ran:?}"
    );
}

#[test]
fn the_playground_s_runnable_examples_run() {
    for source in [
        include_str!("../../../playground/web/src/lib/examples/primes.ya"),
        include_str!("../../../playground/web/src/lib/examples/fizzbuzz.ya"),
        include_str!("../../../playground/web/src/lib/examples/fibonacci.ya"),
        include_str!("../../../playground/web/src/lib/examples/sorting.ya"),
        include_str!("../../../playground/web/src/lib/examples/shapes.ya"),
    ] {
        printed(source);
    }
}

#[test]
fn the_primes_example_has_both_methods_agree() {
    let out = printed(include_str!(
        "../../../playground/web/src/lib/examples/primes.ya"
    ));
    assert!(
        out.contains("2 3 5 7 11 13 17 19 23 29 31 37 41 43 47 53 59 "),
        "{out}"
    );
    assert!(out.contains("By trial division: 303\n"), "{out}");
    assert!(out.contains("By sieve:          303\n"), "{out}");
    assert!(out.contains("The two agree."), "{out}");
}

/// One program for each stage that keeps problems of its own. Each has a
/// `main` that would run if its stage's list were not read.
#[test]
fn a_problem_from_any_stage_stops_a_run() {
    for (stage, source) in [
        ("lexer", r#"proc main() {} const S: &utf8 = "\q";"#),
        ("parser", "proc main() {} fn broken( {}"),
        (
            "HIR",
            "proc main() {} fn f() { for i in 0..3 { break 1; } }",
        ),
        ("loading", "proc main() {} mod gone;"),
        ("analysis", "proc main() {} fn f() { nope; }"),
    ] {
        let ran = run_with(source, Limits::default());
        assert!(
            matches!(ran, Err(RunError::Unchecked { .. })),
            "{stage}: {ran:?}"
        );
    }
    let ran = run_with(
        "proc main() {} fn f() { let x: i64; let y = x; }",
        Limits::default(),
    );
    assert!(matches!(ran, Err(RunError::Mir(_))), "MIR: {ran:?}");
}

/// `rc` values and destructors (Q44.7).
#[test]
fn an_rc_value_is_freed_when_its_owner_goes() {
    let source = "
        const Point = record { x: i64, y: i64 };
        proc sum(p: rc Point) -> i64 { p.x + p.y }
        proc main() -> i64 {
            let a = rc Point { x: 3, y: 4 };
            let b = rc 10i64;
            sum(a) + b.*
        }";
    let ran = run_with(source, Limits::default()).expect("it runs");
    assert_eq!(ran.result, value("17"));
    assert_eq!(ran.live_blocks, 0);
}

#[test]
fn a_destructor_runs_once_for_each_value() {
    let source = r#"
        const Noisy = record { id: i64 };
        impl core::ops::Drop for Noisy {
            proc drop(&mut self) { debug::print(&self.id); }
        }
        const Pair = record { a: Noisy, b: rc Noisy };
        proc main() {
            let p = Pair { a: Noisy { id: 1 }, b: rc Noisy { id: 2 } };
            let q = Noisy { id: 3 };
            debug::print("-");
        }"#;
    let out = printed(source);
    assert!(out.starts_with('-'), "{out}");
    let mut ids: Vec<char> = out[1..].chars().collect();
    ids.sort_unstable();
    assert_eq!(ids, ['1', '2', '3'], "{out}");
}

#[test]
fn a_list_through_rc_drops_every_node() {
    let source = r#"
        const Noisy = record { id: i64 };
        impl core::ops::Drop for Noisy {
            proc drop(&mut self) { debug::print(&self.id); }
        }
        const List = enum { Nil, Cons: (Noisy, rc List) };
        proc main() {
            let list = List::Cons((Noisy { id: 1 }, rc List::Cons((Noisy { id: 2 }, rc List::Nil))));
            debug::print("-");
        }"#;
    let out = printed(source);
    assert_eq!(out, "-12");
    let ran = run_with(source, Limits::default()).expect("it runs");
    assert_eq!(ran.live_blocks, 0);
}

#[test]
fn what_a_partial_move_leaves_in_a_generic_value_is_dropped() {
    // Each leftover's type, as `Wrap(T)`, is written only in a declaration:
    // no expression in `take` has it.
    let prelude = r#"
        const Noisy = record { id: i64 };
        impl core::ops::Drop for Noisy {
            proc drop(&mut self) { debug::print(&self.id); }
        }
        fn Wrap(const T: type) -> type { record { g: T } }
        fn Choice(const T: type) -> type { enum { Held: (Noisy, Wrap(T)), None } }"#;
    for (ty, value) in [
        ("Wrap(T)", "Wrap { g: Noisy { id: 2 } }"),
        ("Wrap(Wrap(T))", "Wrap { g: Wrap { g: Noisy { id: 2 } } }"),
        ("(Wrap(T), i64)", "(Wrap { g: Noisy { id: 2 } }, 0)"),
        ("[1]Wrap(T)", "[Wrap { g: Noisy { id: 2 } }]"),
        ("Option(Wrap(T))", "Some(Wrap { g: Noisy { id: 2 } })"),
    ] {
        let field = format!(
            r#"{prelude}
            fn Pair(const T: type) -> type {{ record {{ a: Noisy, b: {ty} }} }}
            proc take[T](p: Pair(T)) {{ let a = p.a; debug::print("-"); }}
            proc main() {{ take(Pair {{ a: Noisy {{ id: 1 }}, b: {value} }}); }}"#
        );
        let mut ids: Vec<char> = printed(&field).chars().collect();
        ids.sort_unstable();
        assert_eq!(ids, ['-', '1', '2'], "{ty}");
    }
    let payload = format!(
        r#"{prelude}
        proc take[T](c: Choice(T)) {{ match c {{ Choice::Held((a, _)) => {{ debug::print("-"); }} _ => {{}} }} }}
        proc main() {{ take(Choice::Held((Noisy {{ id: 1 }}, Wrap {{ g: Noisy {{ id: 2 }} }}))); }}"#
    );
    let mut ids: Vec<char> = printed(&payload).chars().collect();
    ids.sort_unstable();
    assert_eq!(ids, ['-', '1', '2'], "{payload}");
}

#[test]
fn each_element_of_an_array_is_dropped() {
    let source = r#"
        const Noisy = record { id: i64 };
        impl core::ops::Drop for Noisy {
            proc drop(&mut self) { debug::print(&self.id); }
        }
        proc main() {
            let a = [rc Noisy { id: 1 }, rc Noisy { id: 2 }, rc Noisy { id: 3 }];
            debug::print("-");
        }"#;
    assert_eq!(printed(source), "-123");
    let ran = run_with(source, Limits::default()).expect("it runs");
    assert_eq!(ran.live_blocks, 0);
}

#[test]
fn what_a_pattern_leaves_in_a_variant_is_dropped() {
    let source = r#"
        const Noisy = record { id: i64 };
        impl core::ops::Drop for Noisy {
            proc drop(&mut self) { debug::print(&self.id); }
        }
        const E = enum { A: Noisy, B: (Noisy, Noisy), C };
        proc go(n: i64) {
            let e = if n == 0 { E::B((Noisy { id: 1 }, Noisy { id: 2 })) }
                    else if n == 1 { E::A(Noisy { id: 3 }) } else { E::C };
            match e { E::B((a, _)) => { debug::print("m"); } _ => {} }
            debug::print("-");
        }
        proc main() { go(0); go(1); go(2); }"#;
    assert_eq!(printed(source), "m1-2-3-");
}

#[test]
fn the_smallest_signed_literal_is_a_value() {
    let source = "const C: i32 = -2147483648;
                  proc main() -> i64 {
                      let a: i8 = -128;
                      let b: i64 = -9223372036854775808;
                      let m = match a { -128 => 1i64, _ => 0 };
                      m + b / 1000000000000 + C as i64 / 1000000000
                  }";
    assert_eq!(returned(source), value("-9223373"));
}

#[test]
fn char_and_byte_literals_run_with_every_escape() {
    // Each literal is matched against its own value, so a wrong decode
    // takes the `_` arm and the sum falls short.
    let source = r"
        proc code(c: char) -> i64 {
            match c {
                '\0' => 0,
                '\n' => 1,
                '\x41' => 2,
                '\u{41}' => 3,
                '\u{e9}' => 4,
                '\u{D7FF}' => 5,
                '\u{E000}'..='\u{10FFFF}' => 6,
                _ => 7,
            }
        }
        proc byte(b: u8) -> i64 {
            match b { b'\n' => 1, b'\x41' => 2, b'\xFF' => 3, b'a'..=b'z' => 4, _ => 5 }
        }
        proc main() -> i64 {
            let same = if '\u{41}' == 'A' && b'\x41' == b'A' { 100 } else { 0 };
            same + code('\u{10FFFF}') * 10 + code('\u{e9}') + byte(b'\xFF') * 1000
        }";
    assert_eq!(returned(source), value("3164"));
}

#[test]
fn an_associated_type_forwarded_through_any_number_of_impls_resolves() {
    for links in [1, 3, 8, 20] {
        let mut source = String::from(
            "const P0 = trait { const Out: type; fn g0(&self) -> Self::Out; };
             impl P0 for i64 { const Out = u8; fn g0(&self) -> u8 { 7 } }\n",
        );
        for n in 1..=links {
            let before = n - 1;
            source.push_str(&format!(
                "const P{n} = trait {{ const Out: type; fn g{n}(&self) -> Self::Out; }};
                 impl[T: P{before}] P{n} for T {{
                     const Out = T::Out;
                     fn g{n}(&self) -> T::Out {{ self.g{before}() }}
                 }}\n"
            ));
        }
        source.push_str(&format!(
            "proc main() -> u8 {{ let v: i64 = 3; v.g{links}() }}"
        ));
        assert_eq!(returned(&source), value("7"), "{links} links");
    }
}

#[test]
fn a_negative_literal_pattern_is_the_same_however_it_is_spaced() {
    // The `-` may be followed by blanks or a comment, and the literal may
    // be written in any base, with `_`s or a suffix, as a lone pattern or
    // as either end of a range.
    let source = "
        proc f(n: i8) -> i64 {
            match n {
                - 1 => 1,
                -/* c */128..=- 2 => 2,
                -0x7F ..= -0b11 => 3,
                0 => 4,
                1..=127 => 5,
            }
        }
        proc g(n: i16) -> i64 {
            match n { -1_0i16 => 1, - 32768i16..=-11 => 2, -9..=32767 => 3 }
        }
        proc main() -> i64 {
            f(-1) * 10000 + f(-5) * 1000 + f(0) * 100 + f(7) * 10 + g(-10) + g(-20) * 100000
        }";
    assert_eq!(returned(source), value("212451"));
}

#[test]
fn pipes_pass_a_value_along() {
    assert_eq!(
        returned("proc main() -> i64 { 3 |> $ * 2 |> $ + 1 }"),
        value("7")
    );
    let bare = "fn double(n: i64) -> i64 { n * 2 }
                proc main() -> i64 { 5 |> double |> ($ |> $ + 1) * $ }";
    assert_eq!(returned(bare), value("110"));
}

#[test]
fn a_piped_value_known_while_checking_is_a_const_argument() {
    let sieve = "fn sieve(const N: usize) -> usize {
                     let mut composite: [N]bool = [false; N];
                     let mut count: usize = 0;
                     for n in 2..N {
                         if !composite[n] {
                             count += 1;
                             let mut m = n * n;
                             while m < N { composite[m] = true; m += n; }
                         }
                     }
                     count
                 }";
    let main =
        |body: &str| format!("{sieve}\nproc main() -> usize {{ const N: usize = 2000; {body} }}");
    assert_eq!(returned(&main("N |> sieve($)")), value("303"));
    assert_eq!(returned(&main("N |> $ / 2 |> sieve($)")), value("168"));
    assert_eq!(returned(&main("N |> sieve")), value("303"));
}

#[test]
fn a_record_is_a_const_argument() {
    let source = "use core::marker::{without, Plain};
                  const Opts = record { on: bool, n: i64 };
                  fn pick(const o: Opts) -> i64 { if o.on { o.n } else { 0 } }
                  fn Handle(const T: type, const o: Opts) -> type {
                      record { value: T, id: i64 } |> if o.on { without($, Plain) } else { $ }
                  }
                  proc main() -> i64 {
                      let h: Handle(i64, .{ on: true, n: 3 }) = .{ value: 10, id: 2 };
                      pick(.{ on: true, n: 7 }) + pick(Opts { on: false, n: 9 }) + h.value * h.id
                  }";
    assert_eq!(returned(source), value("27"));
}

#[test]
fn assignment_destructures_nested_tuples() {
    let source = "proc main() -> i64 {
                      let mut a = 1;
                      let mut b = 2;
                      let mut c = 3;
                      ((a, b), c) = ((c, a), b);
                      (_, c) = (0, c * 4);
                      a * 100 + b * 10 + c
                  }";
    assert_eq!(returned(source), value("318"));
}

#[test]
fn assignment_destructures_arrays_and_records() {
    let source = "const P = record { x: i64, y: i64, z: i64 };
                  proc main() -> i64 {
                      let mut a = 1;
                      let mut b = 2;
                      [a, b] = [b, a];
                      let mut v = [0, 0];
                      let mut y = 0;
                      P { x: v[1], y, .. } = P { x: 3, y: 4, z: 5 };
                      let mut z = 0;
                      .{ x: _, y: _, z } = P { x: 0, y: 0, z: 6 };
                      a * 10000 + b * 1000 + v[1] * 100 + y * 10 + z
                  }";
    assert_eq!(returned(source), value("21346"));
}

#[test]
fn a_specialized_generic_routine_runs_as_its_instance() {
    assert_eq!(
        printed(
            r#"fn id[T](x: T) -> T { x }
            const P = record { x: i32 };
            impl P { fn new[T](v: T) -> T { v } }
            proc main() {
                let b: i64 = id.[i64](40);
                let c: i64 = P::new.[i64](2);
                debug::print(&(b + c));
            }"#
        ),
        "42"
    );
}

#[test]
fn a_returned_reference_is_read_through() {
    let source = "const P = record { x: i64, y: i64 };
                  fn id(r: &i64) -> &i64 { r }
                  fn twice(r: &i64) -> &i64 { id(r) }
                  fn second(p: &P) -> &i64 { &p.y }
                  proc main() -> i64 {
                      let a = 7;
                      let b = 8;
                      let p = P { x: 1, y: 9 };
                      id(&a).* * 100 + twice(&b).* * 10 + second(&p).*
                  }";
    assert_eq!(returned(source), value("789"));
}

#[test]
fn a_returned_reference_is_written_through() {
    let source = "const P = record { x: i64, y: i64 };
                  fn id[T](r: &mut T) -> &mut T { r }
                  fn second(p: &mut P) -> &mut i64 { &mut p.y }
                  proc main() -> i64 {
                      let mut a = 1;
                      id(&mut a).* = 4;
                      let mut r = P { x: 1, y: 2 };
                      id(&mut r).x = 5;
                      second(&mut r).* += 4;
                      a * 100 + r.x * 10 + r.y
                  }";
    assert_eq!(returned(source), value("456"));
}

#[test]
fn a_call_that_gives_an_existing_type_is_that_type() {
    assert_eq!(
        printed(
            "fn MyVec(const N: usize) -> type { [N]u8 }
            fn Pair() -> type { (u8, u8) }
            fn Byte() -> type { u8 }
            proc main() {
                let a: MyVec(10) = [0; 10];
                debug::print(&a[0]);
                let p: Pair() = (1, 2);
                debug::print(&p.1);
                let b: Byte() = 3;
                debug::print(&b);
            }"
        ),
        "023"
    );
}

/// A `const` written as a type's argument, and the piped value it gives
/// an array's length, are checked as `usize`s and evaluated, so the
/// record's array has the length the run fills.
#[test]
fn a_const_argument_gives_a_record_its_array_length() {
    assert_eq!(
        printed(
            "fn MyVec(const N: usize) -> type { record { arr: [N]u8 } }
            proc main() {
                const N = 2000;
                let a: MyVec(N) = N |> .{ arr: [42; $] };
                debug::print(&a.arr[1999]);
            }"
        ),
        "42"
    );
}

/// A value a type-building `fn` computes from its parameters in a type is
/// evaluated for each call (Q44.10): written out, through another call,
/// and in a body that runs.
#[test]
fn a_value_a_type_computes_from_parameters_is_evaluated_for_each_call() {
    assert_eq!(
        printed(
            "fn Wide(const N: u8) -> type { record { arr: [N as usize]u8 } }
            fn Twice(const N: usize) -> type { [N * 2]u8 }
            fn Inner(const M: usize) -> type { record { cells: [M + 1]u8 } }
            fn Outer(const N: u8) -> type { Inner(N as usize) }
            fn Run(const N: usize) -> type {
                let unused = 1;
                record { cells: [N + 3]u8 }
            }
            proc main() {
                let b: Wide(2) = .{ arr: [7; 2] };
                debug::print(&b.arr[1]);
                let t: Twice(3) = [5; 6];
                debug::print(&t[5]);
                let o: Outer(2) = .{ cells: [8; 3] };
                debug::print(&o.cells[2]);
                let r: Run(1) = .{ cells: [9; 4] };
                debug::print(&r.cells[3]);
            }"
        ),
        "7589"
    );
}

/// `truncate_into` keeps the low bits and `try_from` checks, of a `const`
/// as of a variable, when the program runs and while checking: each reads
/// the `const` as its own type, not the result's (Q47).
#[test]
fn conversions_of_a_const_read_it_as_its_own_type() {
    assert_eq!(
        printed(
            "const N: usize = 1270;
            const M: u8 = N.truncate_into();
            fn Low(const N: usize) -> type {
                record { arr: [u8::truncate_from(N) as usize]u8 }
            }
            fn Fits(const N: usize) -> type {
                record { arr: [match u8::try_from(N) { Ok(b) => b as usize, Err(_) => 0 }]u8 }
            }
            proc main() {
                let y: u8 = N.truncate_into();
                debug::print(&y);
                debug::print(&M);
                let a: Low(1270) = .{ arr: [42; 246] };
                debug::print(&a.arr[245]);
                let none: Fits(1270) = .{ arr: [] };
                let seven: Fits(7) = .{ arr: [1; 7] };
                debug::print(&seven.arr[6]);
                let id = 5u8;
                debug::print(&(id as i16));
            }"
        ),
        "2462464215"
    );
}

/// A literal keeps the type checking gave it, so a generic parameter only
/// an argument names is filled from a literal argument too.
#[test]
fn a_literal_argument_fills_a_generic_parameter() {
    assert_eq!(
        printed(
            "fn size[T](x: T) -> usize { 1 }
            proc main() {
                debug::print(&size(2.5));
                debug::print(&size(7u8));
            }"
        ),
        "11"
    );
}

#[test]
fn a_generic_routine_sees_through_a_call_that_names_a_type() {
    let source = "fn Id(const T: type) -> type { T }
                  fn Bytes(const N: usize) -> type { [N]u8 }
                  fn first[T](xs: &Bytes(4), x: Id(T)) -> Id(T) { x }
                  proc main() -> i64 {
                      let xs: Bytes(4) = [1, 2, 3, 4];
                      let n: Id(i64) = 40;
                      first(&xs, n) + xs[3] as i64 - 2
                  }";
    assert_eq!(returned(source), value("42"));
}

#[test]
fn an_anonymous_record_becomes_a_record_type_by_field_name() {
    let source = "const P = record { x: i32, y: i64 };
                  fn sum(p: record { x: i32, y: i64 }) -> i64 { p.x as i64 * 10 + p.y }
                  proc main() -> i64 {
                      let a = .{ y: 2, x: 1 };
                      let p: P = a;
                      let b = .{ y: 4, x: 3 };
                      (p.x as i64) * 1000 + p.y * 100 + sum(b) + sum(.{ x: 0, y: 5 }) * 10000
                  }";
    assert_eq!(returned(source), value("51234"));
}

#[test]
fn an_argument_the_body_doesnt_use_is_no_part_of_the_type() {
    let source = "fn Pair(const T: type, const U: type) -> type { record { a: T } }
                  fn take(p: Pair(i64, bool)) -> i64 { p.a }
                  proc main() -> i64 {
                      let p: Pair(i64, u8) = .{ a: 40 };
                      let q: Pair(i64, ()) = p;
                      take(q) + 2
                  }";
    assert_eq!(returned(source), value("42"));
}

#[test]
fn parentheses_around_a_pattern_change_nothing() {
    // Every place that takes a pattern: a `let` (plain, mutable, typed,
    // nested, with `@`), a tuple element, a `match` arm, around a range.
    let source = "
        proc main() -> i64 {
            let (a) = 1i64;
            let ((mut b)) = 2i64;
            b = b + 1;
            let ((c)): i64 = 4;
            let ((d), (mut e)) = (5i64, 6i64);
            e = e + 1;
            let (f @ (_)) = 8i64;
            let g = match 9i64 { ((h)) => h };
            let i = match 3i64 { (1..=5) => 100, (_) => 200 };
            let (_) = 0i64;
            let (..) = (0i64, 1i64);
            let h = match (10i64, 20i64, 30i64) { (x, .., y) => x + y };
            a + b + c + d + e + f + g + i + h
        }";
    assert_eq!(returned(source), value("177"));
}

#[test]
fn parentheses_around_a_negated_literal_change_nothing() {
    // The most negative value of each width is one literal, however the
    // `-`, the number and the parentheses are grouped.
    let source = "
        proc main() -> i64 {
            let a: i8 = -(128);
            let b: i8 = (-(128));
            let c: i16 = -((32768));
            let d = -((9223372036854775808));
            a as i64 + b as i64 + c as i64 + d / d
        }";
    assert_eq!(returned(source), value("-33023"));
}

#[test]
fn a_reference_receiver_takes_the_referents_method_first() {
    // Q35.6, Rust's order: for `r: &T` a method of `T` taking `&self` (or
    // `&mut self` through `&mut`) comes before one of an `impl` for `&T`,
    // which is still found when `T` has none of that name.
    let source = "
        const A = trait { fn m(&self) -> i64; };
        const B = trait { fn only_ref(&self) -> i64; };
        impl A for i64 { fn m(&self) -> i64 { 1 } }
        impl[T: A] A for &T { fn m(&self) -> i64 { 2 } }
        impl[T: A] B for &T { fn only_ref(&self) -> i64 { 3 } }
        const C = trait {
            fn get(&self) -> i64;
            fn twice(&self) -> i64 { self.get() * 2 }
        };
        impl C for i64 { fn get(&self) -> i64 { 4 } }
        impl[T: C] C for &T { fn get(&self) -> i64 { 0 } }
        fn generic[T: PartialEq](a: &T, b: &T) -> bool { a.eq(b) }
        proc main() -> i64 {
            let x = 5i64;
            let r = &x;
            let rr = &r;
            let same = if generic(r, r) { 1 } else { 0 };
            x.m() + r.m() * 10 + rr.m() * 100 + r.only_ref() * 1000 + r.twice() * 10000
                + same * 100000
        }";
    assert_eq!(returned(source), value("183211"));
}

#[test]
fn an_impl_for_one_array_length_is_not_taken_for_another() {
    // However the lengths are written, a generic call runs the `impl` for
    // the value's own.
    for (two, three) in [
        ("2", "3"),
        ("2", "THREE"),
        ("TWO", "3"),
        ("TWO", "THREE"),
        ("1 + 1", "1 + 2"),
    ] {
        let source = format!(
            "const TWO = 2usize;
             const THREE = 3usize;
             const T = trait {{ fn n(&self) -> i64; }};
             impl T for [{two}]u8 {{ fn n(&self) -> i64 {{ 20 }} }}
             impl T for [{three}]u8 {{ fn n(&self) -> i64 {{ 30 }} }}
             fn ask[X: T](x: &X) -> i64 {{ x.n() }}
             proc main() {{
                 let b: [2]u8 = [0, 0];
                 let c: [3]u8 = [0, 0, 0];
                 debug::println(&(ask(&c) * 100 + ask(&b)));
             }}"
        );
        assert_eq!(printed(&source), "3020\n", "{two}, {three}");
    }
}

#[test]
fn an_impl_for_one_value_argument_is_not_taken_for_another() {
    // The value given to a type-building `fn` picks the `impl`, whatever
    // kind of value it is, in a generic call and through `dyn` alike.
    for (param, len, first, second, items) in [
        ("usize", "N", "2", "3", (2, 3)),
        ("usize", "N", "TWO", "1 + 2", (2, 3)),
        ("bool", "if N { 2 } else { 1 }", "true", "false", (2, 1)),
        ("char", "N as usize", "'a'", "'b'", (97, 98)),
        ("u8", "N as usize", "4", "5", (4, 5)),
    ] {
        let source = format!(
            "const TWO = 2usize;
             fn W(const N: {param}) -> type {{ record {{ a: [{len}]u8 }} }}
             fn G(const T: type, const N: usize) -> type {{ record {{ a: [N]T }} }}
             const T = trait {{ fn n(&self) -> i64; }};
             impl T for W({first}) {{ fn n(&self) -> i64 {{ 1 }} }}
             impl T for W({second}) {{ fn n(&self) -> i64 {{ 2 }} }}
             impl T for G(u8, 2) {{ fn n(&self) -> i64 {{ 3 }} }}
             impl[N: usize] T for G(i64, N) {{ fn n(&self) -> i64 {{ 4 }} }}
             fn ask[X: T](x: &X) -> i64 {{ x.n() }}
             proc main() {{
                 let a: W({first}) = .{{ a: [0; {}] }};
                 let b: W({second}) = .{{ a: [0; {}] }};
                 let g: G(u8, 2) = .{{ a: [0, 0] }};
                 let h: G(i64, 7) = .{{ a: [0; 7] }};
                 debug::println(&(ask(&b) * 1000 + ask(&a) * 100 + ask(&g) * 10 + ask(&h)));
                 let d: &dyn T = &b;
                 debug::println(&d.n());
             }}",
            items.0, items.1
        );
        assert_eq!(printed(&source), "2134\n2\n", "{param} {first}, {second}");
    }
}

#[test]
fn a_blanket_impl_applies_only_where_its_bounds_hold() {
    // Beside an `impl` for a type its bound leaves out, whichever is
    // written first, and through a bound that is itself met by a blanket
    // `impl`.
    let blanket = "impl[T: A] X for T { const Out = i64; fn x(&self) -> i64 { self.a() } }";
    let single = "impl X for S { const Out = i64; fn x(&self) -> i64 { 2 } }";
    for (first, second) in [(blanket, single), (single, blanket)] {
        let source = format!(
            "const A = trait {{ fn a(&self) -> i64; }};
             const X = trait {{ const Out: type; fn x(&self) -> i64; }};
             const Y = trait {{ fn y(&self) -> i64; }};
             const R = record {{}};
             const S = record {{}};
             impl A for R {{ fn a(&self) -> i64 {{ 1 }} }}
             {first}
             {second}
             impl[T: X] Y for T {{ fn y(&self) -> i64 {{ self.x() * 10 }} }}
             proc main() -> i64 {{ let r = R{{}}; let s = S{{}}; r.y() * 10 + s.y() }}",
        );
        assert_eq!(returned(&source), value("120"), "{first}");
    }
}

#[test]
fn an_associated_type_of_a_generic_parameter_is_the_impl_s_own() {
    const DECLS: &str = "const It = trait { const Item: type; fn item(&self) -> Self::Item;
             fn two(&self) -> (Self::Item, Self::Item) { (self.item(), self.item()) } };
         const R = record { n: i64 };
         impl It for R { const Item = i64; fn item(&self) -> i64 { self.n } }";
    for routines in [
        // As a result, an argument, a local and another type's argument.
        "fn f[I: It](i: &I) -> I::Item { i.item() }",
        "fn f[I: It](i: &I) -> I::Item { let x: I::Item = i.item(); x }",
        "fn f[I: It](i: &I) -> I::Item { let v: Option(I::Item) = Option::None; i.item() }",
        "fn f[I: It](i: &I) -> I::Item { let (x, y) = i.two(); y }",
    ] {
        let source =
            format!("{DECLS} {routines} proc main() -> i64 {{ let r = R{{ n: 41 }}; f(&r) + 1 }}");
        assert_eq!(returned(&source), value("42"), "{routines}");
    }
}

#[test]
fn a_blanket_impl_applies_only_where_its_bounds_arguments_hold() {
    for (bound, held, other) in [("i64", "R", "S"), ("bool", "S", "R")] {
        let source = format!(
            "fn Base(const X: type) -> constraint {{ trait {{ fn b(&self) -> X; }} }}
             const Y = trait {{ fn y(&self) -> i64; }};
             const R = record {{}};
             const S = record {{}};
             impl Base(i64) for R {{ fn b(&self) -> i64 {{ 1 }} }}
             impl Base(bool) for S {{ fn b(&self) -> bool {{ true }} }}
             impl[T: Base({bound})] Y for T {{ fn y(&self) -> i64 {{ 1 }} }}
             impl Y for {other} {{ fn y(&self) -> i64 {{ 2 }} }}
             proc main() -> i64 {{
                 let r = {held}{{}};
                 let s = {other}{{}};
                 r.y() * 10 + s.y()
             }}",
        );
        assert_eq!(returned(&source), value("12"), "{bound}");
    }
}

#[test]
fn integers_nothing_types_are_compared_whole_while_checking() {
    // Both sides untyped, within a word, past one and past two.
    for big in [
        "7",
        "9223372036854775808",
        "18446744073709551616",
        "340282366920938463463374607431768211456",
    ] {
        for (test, holds) in [
            ("A > 6", true),
            ("A < 6", false),
            ("A == A", true),
            ("A != A", false),
            ("6 >= A", false),
        ] {
            let source = format!(
                "const A = {big};
                 fn T() -> type {{ if {test} {{ i64 }} else {{ bool }} }}
                 const C: T() = {};
                 proc main() -> i64 {{ let c = C; {} }}",
                if holds { "1" } else { "true" },
                if holds { "c" } else { "if c { 1 } else { 0 }" },
            );
            assert_eq!(returned(&source), value("1"), "{big}: {test}");
        }
    }
}

#[test]
fn a_type_s_own_shift_operators_are_called() {
    for (op, name, method, expected) in [("<<", "Shl", "shl", "402"), (">>", "Shr", "shr", "402")] {
        let source = format!(
            "use core::ops::{name};
             const R = record {{ n: i64 }};
             impl {name}(i64) for R {{
                 const Output = i64;
                 fn {method}(self, rhs: i64) -> i64 {{ self.n * 100 + rhs }}
             }}
             proc main() -> i64 {{ let r: R = .{{ n: 4 }}; r {op} 2 }}"
        );
        assert_eq!(returned(&source), value(expected), "{op}");
    }
}

#[test]
fn a_generic_call_runs_with_the_arguments_checking_found() {
    // None of the operands says what `T` is: an unused literal has no type
    // of its own.
    const DECLS: &str = "fn id[T](x: T) -> i64 { 1 }
         fn outer[U](u: U) -> i64 { id(u) + id(2) }
         const P = record {};
         impl P { fn m[T](&self, x: T) -> i64 { 10 } fn new[T](x: T) -> i64 { 100 } }
         const M = trait { fn gen[T](&self, x: T) -> i64; };
         impl M for P { fn gen[T](&self, x: T) -> i64 { 1000 } }
         fn via[V: M](v: &V) -> i64 { v.gen(5) }";
    for (call, expected) in [
        ("id(4)", "1"),
        ("id::[i64](1)", "1"),
        ("outer(3)", "2"),
        ("p.m(7)", "10"),
        ("P::m(&p, 6)", "10"),
        ("P::new(8)", "100"),
        ("p.gen(9)", "1000"),
        ("via(&p)", "1000"),
    ] {
        let source = format!("{DECLS} proc main() -> i64 {{ let p = P {{}}; {call} }}");
        assert_eq!(returned(&source), value(expected), "{call}");
    }
}

#[test]
fn an_impl_written_as_an_associated_path_is_for_that_type_alone() {
    let source = "const It = trait { const Item: type; };
         const A = record {};
         const B = record {};
         impl It for A { const Item = i64; }
         impl It for B { const Item = bool; }
         const Tr = trait { fn n(&self) -> i64; };
         impl Tr for <A as It>::Item { fn n(&self) -> i64 { 1 } }
         impl Tr for B::Item { fn n(&self) -> i64 { 2 } }
         fn g[T: Tr](x: T) -> i64 { x.n() }
         proc main() -> i64 { g(true) * 10 + g(5i64) }";
    assert_eq!(returned(source), value("21"));
}

#[test]
fn the_jit_changes_nothing_a_program_shows() {
    let source = "proc main() -> i64 {
                      let mut total: i64 = 0;
                      let mut i: i64 = 0;
                      while i < 10000 { total += i; i += 1; }
                      total
                  }";
    let plain = run_with(source, Limits::default()).expect("it runs");
    let limits = Limits {
        jit: true,
        ..Limits::default()
    };
    let native = run_with(source, limits).expect("it runs");
    assert_eq!(native.result, plain.result);
    assert_eq!(native.interrupts, plain.interrupts);
    if cfg!(all(
        unix,
        any(target_arch = "x86_64", target_arch = "aarch64")
    )) {
        let stats = native.jit.expect("this machine has a back end");
        assert!(stats.entries > 0 && stats.failed == 0, "{stats}");
    }
}
