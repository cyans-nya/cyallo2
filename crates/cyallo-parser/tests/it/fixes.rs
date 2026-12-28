//! Suggested fixes: each case is broken source, the source after applying
//! every fix, as an editor would, and a check that the fixed source parses
//! without a single problem.

use crate::common::{body, expr, file, fixed_expr, fixed_file, fixed_ty, ty};

/// Whether a case is a file, a block body, an expression or a type.
#[derive(Clone, Copy, Debug)]
enum As {
    File,
    Body,
    Expr,
    Type,
}

/// Checks each `(as, broken, fixed)` case.
fn check(cases: &[(As, &str, &str)]) {
    let mut failures = String::new();
    for &(kind, broken, want) in cases {
        let (got, reparsed) = match kind {
            As::File => (fixed_file(broken), file(want)),
            As::Body => (fixed_body(broken), body(want)),
            As::Expr => (fixed_expr(broken), expr(want)),
            As::Type => (fixed_ty(broken), ty(want)),
        };
        if got != want {
            failures.push_str(&format!(
                "\n{kind:?} {broken:?}\n  fixed to {got:?}\n  expected {want:?}\n"
            ));
        }
        if reparsed.contains("\nerror") {
            failures.push_str(&format!(
                "\n{kind:?} {want:?} still has problems:\n{reparsed}\n"
            ));
        }
    }
    assert!(failures.is_empty(), "{failures}");
}

/// A block body with every suggested fix applied.
fn fixed_body(text: &str) -> String {
    // A body parses like the inside of a block: wrap, fix, unwrap.
    let wrapped = format!("{{{text}}}");
    let fixed = fixed_expr(&wrapped);
    fixed[1..fixed.len() - 1].to_owned()
}

#[test]
fn missing_closers_are_inserted() {
    check(&[
        (As::File, "fn f( {}", "fn f() {}"),
        (As::File, "mod m { fn f() {}", "mod m { fn f() {}}"),
        (As::Expr, "(a, b", "(a, b)"),
        (As::Expr, "[1, 2", "[1, 2]"),
        (As::Expr, "f({ a; b )", "f({ a; b} )"),
        (As::Type, "(A, B", "(A, B)"),
    ]);
}

#[test]
fn rust_spellings_are_rewritten() {
    check(&[
        (As::Type, "Vec<i32>", "Vec(i32)"),
        (As::Type, "Map<K, Vec<V>>", "Map(K, Vec(V))"),
        (As::Type, "Vec::<i32>", "Vec(i32)"),
        (As::Type, "Vec::[i32]", "Vec(i32)"),
        (As::Expr, "parse::<u32>(s)", "parse::[u32](s)"),
        (As::Expr, "x.collect::<Vec<u8>>()", "x.collect::[Vec(u8)]()"),
        (As::Type, "Iterator(Item = i32)", "Iterator[Item = i32]"),
        (As::Type, "From(T, Item = U)", "From(T)[Item = U]"),
        (As::File, "pub(crate) fn f() {}", "pub fn f() {}"),
    ]);
}

#[test]
fn prefix_dereferences_move_after_their_operand() {
    check(&[
        (As::Expr, "*a", "a.*"),
        (As::Expr, "* a", "a.*"),
        (As::Expr, "**a", "a.*.*"),
        (As::Expr, "*a.b?", "a.b?.*"),
        (As::Expr, "*(*a).b", "(a.*).b.*"),
        (As::Expr, "*a = *b", "a.* = b.*"),
        (As::Expr, "*a*=2", "a.**=2"),
        (As::Expr, "&*a", "&a.*"),
        (As::Expr, "&mut*a", "&mut a.*"),
        (As::Expr, "*&a", "(&a).*"),
        (As::Expr, "*-*a", "(-a.*).*"),
        (As::Expr, "*gc a", "(gc a).*"),
        (As::Expr, "*1", "(1).*"),
        (As::Expr, "*f(a", "f(a).*"),
        (As::Body, "*match a {} = 1;", "match a {}.* = 1;"),
    ]);
}

#[test]
fn expressions_are_completed_or_regrouped() {
    check(&[
        (As::Expr, "a..=", "a.."),
        (As::Expr, "x as i32?", "(x as i32)?"),
        (As::Expr, "v as? T.f", "(v as? T).f"),
        (
            As::Body,
            "let x = if a { b } else { c } else { return };",
            "let x = (if a { b } else { c }) else { return };",
        ),
        (
            As::Body,
            "let true = a && b else { return };",
            "let true = (a && b) else { return };",
        ),
    ]);
}

#[test]
fn closures_get_their_kind_and_captures() {
    check(&[
        (As::Expr, "|x| x", "fn |x| x"),
        (As::Expr, "proc |x| x", "proc [] |x| x"),
        (As::Expr, "fn [a] |x| a + x", "proc [a] |x| a + x"),
        (As::Expr, "fn |x| -> i32 x + 1", "fn |x| -> i32 { x + 1 }"),
    ]);
}

#[test]
fn unsafe_goes_only_where_it_means_something() {
    check(&[
        (As::File, "unsafe fn f() {}", "unsafe proc f() {}"),
        (As::File, "unsafe impl T {}", "impl T {}"),
        (
            As::File,
            "fn f() { unsafe { g() } }",
            "proc f() { unsafe { g() } }",
        ),
        (As::Type, "unsafe fn(i32)", "unsafe proc(i32)"),
    ]);
}

#[test]
fn what_doesnt_belong_is_removed() {
    check(&[
        (
            As::File,
            "fn f(const T: type = infer) {}",
            "fn f(const T: type) {}",
        ),
        (
            As::File,
            "impl Tr for T { pub fn f() {} }",
            "impl Tr for T { fn f() {} }",
        ),
        (As::Type, "record { a?: T }", "record { a: T }"),
        (As::Type, "record { a: T, .. }", "record { a: T }"),
        (
            As::Expr,
            "match t { (.., a, ..) => a }",
            "match t { (.., a) => a }",
        ),
    ]);
}

#[test]
fn what_is_missing_is_added() {
    check(&[
        (As::File, "fn f();", "fn f() {}"),
        (As::Type, "weak T", "weak gc T"),
        (As::Type, "pinned rc T", "pinned gc T"),
        (As::Type, "indirect T", "indirect gc T"),
    ]);
}

#[test]
fn a_ranged_integer_includes_its_end() {
    check(&[
        (As::Type, "u8 in 0..10", "u8 in 0..=9"),
        (As::Type, "u8 in 0..N", "u8 in 0..=N - 1"),
        (As::Type, "u8 in 0..0x10", "u8 in 0..=0x10 - 1"),
        (As::Type, "u8 in 1..=", "u8 in 1.."),
    ]);
}
