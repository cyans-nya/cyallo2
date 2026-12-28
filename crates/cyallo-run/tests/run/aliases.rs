//! A `const` whose value is a type names that type, wherever it is written:
//! another name for a record, enum or trait, or a type that is computed.

use super::{returned, value};

const DECLS: &str = "const S = record { x: i64 };
     const R = S;
     const E = enum { A, B: i64 };
     const P = u8;
     const T = trait { const Item: type; fn go(&self) -> i64; };
     const U = T;
     const YES = true;
     const C: type = if YES { u8 } else { u16 };
     const CS: type = if YES { S } else { u16 };
     const CE: type = if YES { E } else { u16 };
     impl T for S { const Item = u8; fn go(&self) -> i64 { self.x } }
     fn second[X: T](a: X, b: X::Item) -> X::Item { b }
     fn go[Y: T](y: Y) -> i64 { y.go() } ";

/// Each program, after `DECLS`, returns the number beside it.
fn gives(cases: &[(&str, &str)]) {
    for &(source, want) in cases {
        let source = format!("{DECLS} {source}");
        assert_eq!(returned(&source), value(want), "{source}");
    }
}

#[test]
fn an_associated_type_is_found_through_any_name() {
    gives(&[
        (
            "proc main() -> i64 { let a: R::Item = 3; i64::from(a) }",
            "3",
        ),
        (
            "proc main() -> i64 { let a: CS::Item = 3; i64::from(a) }",
            "3",
        ),
        (
            "proc main() -> i64 { let a: <CS as U>::Item = 3; i64::from(a) }",
            "3",
        ),
        (
            "proc main() -> i64 { let a: C::Output = 3; i64::from(a) }",
            "3",
        ),
        (
            "const H = record { a: CS::Item };
             proc main() -> i64 { let h = H { a: 3 }; i64::from(h.a) }",
            "3",
        ),
    ]);
}

#[test]
fn an_associated_type_may_be_written_by_any_name() {
    for (item, given, read, want) in [
        ("P", "200", "i64::from(r)", "200"),
        ("C", "200", "i64::from(r)", "200"),
        ("R", "S { x: 5 }", "r.x", "5"),
        (
            "(P, R)",
            "(200, S { x: 5 })",
            "i64::from(r.0) + r.1.x",
            "205",
        ),
    ] {
        let source = format!(
            "const W = record {{}};
             impl T for W {{ const Item = {item}; fn go(&self) -> i64 {{ 1 }} }}
             proc main() -> i64 {{ let r = second::[W](W {{}}, {given}); {read} }}"
        );
        gives(&[(&source, want)]);
    }
}

#[test]
fn another_name_for_a_trait_is_the_trait() {
    gives(&[
        ("proc main() -> i64 { U::go(&S { x: 4 }) }", "4"),
        (
            "fn h[Y: T](y: Y) -> i64 { U::go(&y) } proc main() -> i64 { h(S { x: 4 }) }",
            "4",
        ),
        (
            "fn h[Y: U](y: Y) -> i64 { y.go() } proc main() -> i64 { h(S { x: 4 }) }",
            "4",
        ),
        (
            "const K: constraint = T; const KK = K;
             fn h[Y: KK](y: Y) -> i64 { y.go() } proc main() -> i64 { h(S { x: 4 }) }",
            "4",
        ),
        (
            "fn B(const X: U) -> type { record { v: X } } const BS = B(S);
             proc main() -> i64 { let b = BS { v: S { x: 4 } }; b.v.x }",
            "4",
        ),
        // The `impl` is of the trait, for a generic call and an object.
        (
            "const W = record {}; const V = W;
             impl U for V { const Item = u8; fn go(&self) -> i64 { 11 } }
             proc main() -> i64 { go(W {}) }",
            "11",
        ),
        (
            "const O = trait { fn o(&self) -> i64; }; const OO = O;
             impl OO for S { fn o(&self) -> i64 { 6 } }
             proc main() -> i64 { let s = S { x: 4 }; let d: &dyn O = &s; d.o() * 10 + OO::o(d) }",
            "66",
        ),
    ]);
}

#[test]
fn another_name_brings_a_trait_into_scope() {
    let hidden = "mod m {
             pub const G = trait { fn g(&self) -> i64; };
             impl G for i64 { fn g(&self) -> i64 { 5 } }
         }";
    for source in [
        format!("{hidden} const H = m::G; proc main() -> i64 {{ let a: i64 = 1; a.g() }}"),
        format!("{hidden} proc main() -> i64 {{ const H = m::G; let a: i64 = 1; a.g() }}"),
    ] {
        assert_eq!(returned(&source), value("5"), "{source}");
    }
}

#[test]
fn another_name_for_type_is_type() {
    gives(&[
        (
            "const Ty = type; fn Z(const X: Ty) -> Ty { record { v: X } } const ZI = Z(i64);
             proc main() -> i64 { let z = ZI { v: 3 }; z.v }",
            "3",
        ),
        (
            "const Ty = type; fn z[X: Ty](x: X) -> X { x } proc main() -> i64 { z(3i64) }",
            "3",
        ),
        (
            "const Ty = type; const D: Ty = if YES { S } else { u16 };
             proc main() -> i64 { let z = D { x: 3 }; z.x }",
            "3",
        ),
        (
            "const Con = constraint; const K: Con = T;
             fn h[Y: K](y: Y) -> i64 { y.go() } proc main() -> i64 { h(S { x: 4 }) }",
            "4",
        ),
    ]);
}

#[test]
fn a_computed_type_is_what_it_computes_after_checking_too() {
    gives(&[
        // Exhaustiveness sees the enum and the integer.
        (
            "fn g(z: CE) -> i64 { match z { E::A => 0, E::B(n) => n } }
             proc main() -> i64 { g(E::B(5)) }",
            "5",
        ),
        (
            "fn g(z: C) -> i64 { match z { 0..=9 => 1, 10..=255 => 2 } }
             proc main() -> i64 { g(20) }",
            "2",
        ),
        // The borrow checker sees that nothing is borrowed, or what is.
        (
            "fn g(z: C) -> C { z } proc main() -> i64 { i64::from(g(200)) }",
            "200",
        ),
        (
            "fn g(z: &CS) -> &CS { z } proc main() -> i64 { let s = S { x: 4 }; g(&s).x }",
            "4",
        ),
        (
            "fn Z(const X: type) -> type { C } fn g[X](x: X, z: Z(X)) -> Z(X) { z }
             proc main() -> i64 { i64::from(g(1i64, 200)) }",
            "200",
        ),
    ]);
}

#[test]
fn an_impl_for_a_computed_type_is_for_that_type_only() {
    gives(&[(
        "const W = record {}; const V: type = if YES { W } else { u8 };
         const N = trait { fn n(&self) -> i64; };
         impl N for V { fn n(&self) -> i64 { 1 } }
         impl N for S { fn n(&self) -> i64 { 2 } }
         fn n[Y: N](y: Y) -> i64 { y.n() }
         proc main() -> i64 { n(W {}) * 10 + n(S { x: 0 }) }",
        "12",
    )]);
}
