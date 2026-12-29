//! Types with no end: ones that hold themselves by value, associated types
//! defined by themselves, and types so deep that looking into each part of
//! each part would never finish.

use super::*;

fn reports(source: &str) -> Vec<String> {
    let (program, analysis) = check(source);
    errors(&program, &analysis)
}

#[test]
fn a_type_does_not_hold_itself() {
    let endless = |name: &str, ty: &str| {
        format!(
            "`{name}`: `{ty}` holds itself, so its size would never end: put the one inside behind a pointer, such as `Box({ty})`, `rc {ty}` or `gc {ty}`"
        )
    };
    for (decls, name, ty) in [
        ("const A = record { a: A };", "A", "A"),
        ("const A = record { a: (A, i64) };", "A", "A"),
        ("const A = record { a: [2]A };", "A", "A"),
        ("const A = enum { More: A, End };", "A", "A"),
        (
            "const A = record { b: B }; const B = record { a: A };",
            "A",
            "A",
        ),
        // Named where the program wrote it, not in `Option`.
        (
            "use core::option::Option; const A = record { a: Option(A) };",
            "A",
            "A",
        ),
        (
            "fn L(const T: type) -> type { record { v: T, next: L(T) } } fn f(x: L(i64)) {}",
            "L",
            "L(i64)",
        ),
        // Through an associated type, and through a type that code builds.
        (
            "const T = trait { const Item: type; }; const A = record { a: <i64 as T>::Item };
             impl T for i64 { const Item = A; }",
            "A",
            "A",
        ),
        (
            "fn W(const T: type, const B: bool) -> type { if B { record { v: T } } else { i64 } }
             const A = record { w: W(A, true) };",
            "A",
            "A",
        ),
    ] {
        let found = reports(&format!("{decls} proc main() {{}}"));
        assert!(found.contains(&endless(name, ty)), "{decls}: {found:?}");
    }
    let behind = "use core::boxed::Box; use core::option::Option; use core::collections::Vec;
         const A = record { b: Option(Box(A)), c: Vec(A), d: rc A, e: fn(A) -> A };
         const Node = record { next: Option(gc Node) };
         fn f(x: &A, y: gc Node) {} proc main() {}";
    assert_eq!(reports(behind), Vec::<String>::new());
}

#[test]
fn an_associated_type_is_not_defined_by_itself() {
    let endless = |at: &str| {
        format!(
            "`{at}`: this associated type is defined by itself, so it is no type: give one of the `const`s it goes through a type of its own"
        )
    };
    let decls = "const T = trait { const Item: type; }; const R = record {}; const Q = record {};";
    for (impls, at) in [
        (
            "impl T for R { const Item = <R as T>::Item; }",
            "<R as T>::Item",
        ),
        (
            "impl T for R { const Item = <Q as T>::Item; }
             impl T for Q { const Item = <R as T>::Item; }",
            "<Q as T>::Item",
        ),
        // Ever bigger, rather than the same again.
        (
            "impl[X] T for X { const Item = <(X,) as T>::Item; }
             fn f(x: <R as T>::Item) {}",
            "<(X,) as T>::Item",
        ),
        (
            "impl[X] T for X { const Item = <(X,) as T>::Item; }
             fn g[X: T](x: X) -> <X as T>::Item { loop {} }
             proc h() { let y = g(1); }",
            "<(X,) as T>::Item",
        ),
    ] {
        let found = reports(&format!("{decls} {impls} proc main() {{}}"));
        assert!(found.contains(&endless(at)), "{impls}: {found:?}");
    }
    // Another trait's of the same name is another type.
    let other = "const S = trait { const Item: type; }; const T = trait { const Item: type; };
         const R = record {}; impl S for R { const Item = i64; }
         impl T for R { const Item = <R as S>::Item; }
         fn f(x: <R as T>::Item) -> i64 { x + 1 } proc main() {}";
    assert_eq!(reports(other), Vec::<String>::new());
}

/// Each would take longer than the test may, if a part were looked into
/// once for each place it is in.
#[test]
fn a_type_deep_in_another_is_looked_into_once() {
    const DEPTH: usize = 40;
    let nest = |of: &str, leaf: &str| format!("{}{leaf}{}", of.repeat(DEPTH), ")".repeat(DEPTH));
    let twice = nest("Twice(", "i64");
    let borrowed = nest("Twice(", "&'a i64");
    let source = format!(
        "use core::option::Option; use core::collections::Vec;
         fn Twice(const T: type) -> type {{ record {{ a: (T, T), b: Option(T) }} }}
         fn f(a: {twice}, v: Vec({twice})) {{ let b = a; }}
         fn g['a](a: {borrowed}) {{ let b = a; }}
         proc main() {{}}"
    );
    assert_eq!(reports(&source), Vec::<String>::new());
    // Each `?` of what isn't an `Option` is a type of its own.
    let tries = format!(
        "fn f(a: u8) {{ a(f{}); }} proc main() {{}}",
        "?".repeat(DEPTH)
    );
    assert!(!reports(&tries).is_empty());
}
