//! Assignment targets, variant and record literals, and patterns.

use super::*;

#[test]
fn only_a_place_is_assigned_to() {
    let (program, analysis) = check(
        "const R = record { x: i64 };
         const LIMIT: i64 = 1;
         fn make() -> R { R { x: 1 } }
         fn f(r: &mut R) -> &mut R { r }
         proc kept(mut r: R, p: &mut i64, g: gc R) {
             let mut a: i64 = 0;
             let mut b: [2]i64 = [0, 1];
             (a) = 1;
             r.x = 2;
             b[0] = 3;
             p.* = 4;
             g.x = 5;
             f(&mut r).x = 6;
             (a, (b[1], _)) = (7, (8, 9));
             _ = make();
         }
         proc lost() {
             let mut a: i64 = 0;
             make() = make();
             LIMIT += 1;
             (a, a + 1) = (1, 2);
             make().x = 3;
             R { x: 1 }.x = 4;
         }",
    );
    let not_a_place = "this can't be assigned to: only a variable, a field, an element or \
                       `pointer.*` can";
    let temporary = "this writes into a temporary value, which is then dropped: bind it with \
                     `let mut` first";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`make()`: {not_a_place}"),
            format!("`LIMIT`: {not_a_place}"),
            format!("`a + 1`: {not_a_place}"),
            format!("`make().x`: {temporary}"),
            format!("`R {{ x: 1 }}.x`: {temporary}"),
        ]
    );
}

#[test]
fn a_destructuring_target_is_a_record_of_places() {
    let (program, analysis) = check(
        "const R = record { x: i64 };
         const E = enum { V: record { x: i64 }, W };
         proc lost(r: R) {
             let mut x: i64 = 0;
             R { x: x + 1 } = r;
             R { x, ..r } = r;
             E::V { x } = E::V { x: 1 };
         }",
    );
    let not_a_place = "this can't be assigned to: only a variable, a field, an element or \
                       `pointer.*` can";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`x + 1`: {not_a_place}"),
            format!("`R {{ x, ..r }}`: {not_a_place}"),
            format!("`E::V {{ x }}`: {not_a_place}"),
        ]
    );
}

#[test]
fn a_variant_literal_has_the_enum_type() {
    let (program, analysis) = check(
        "const Shape = enum { Rect: record { w: i64 }, Dot };
         const Size = record { w: i64 };
         const Sized = enum { Of: Size };
         fn Maybe(const T: type) -> type { enum { Just: record { v: T }, Nope } }
         impl Shape { fn unit() -> Self { Self::Rect{ w: 1 } } }
         proc main() {
             let s = Shape::Rect{ w: 1 };
             let named = Sized::Of{ w: 2 };
             let built = Maybe::Just{ v: 3u8 };
             let around = Some{ x: 4u8 };
             let base = .{ w: 5 };
             let from = Shape::Rect{ ..base };
             let u = Shape::unit();
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("s"), "Shape");
    assert_eq!(ty("named"), "Sized");
    assert_eq!(ty("built"), "Maybe(u8)");
    assert_eq!(ty("around"), "Option(.{ x: u8 })");
    assert_eq!(ty("from"), "Shape");
}

#[test]
fn a_variant_literal_checks_its_payload_fields() {
    let (program, analysis) = check(
        "const Shape = enum { Rect: record { w: i64 }, Dot, Round: i64 };
         impl Shape { fn bad() -> Self { Self::Rect{ w: false } } }
         proc main() {
             let s: Shape = Shape::Rect{ w: true, zz: 1 };
             let empty = Shape::Rect{};
             let dot = Shape::Dot{};
             let round = Shape::Round{ r: 1 };
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`false`: expected `i64`, found `bool`",
            "`true`: expected `i64`, found `bool`",
            "`zz: 1`: `record { w: i64 }` has no field `zz`",
            "`Shape::Rect{}`: missing fields: `w`",
            "`Shape::Dot{}`: a literal can't build `Shape` here: its variant `Dot` doesn't hold a record",
            "`Shape::Round{ r: 1 }`: a literal can't build `Shape` here: its variant `Round` doesn't hold a record",
        ]
    );
}

#[test]
fn an_anonymous_literal_only_builds_a_record() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         fn make[T]() -> T { .{ g: true } }
         proc main() {
             let n: i64 = .{ a: true };
             let r: &Point = .{ x: 1.0 };
             let p: gc Point = .{ x: 2.0 };
             let q: gc i64 = gc .{ b: true };
             let o: Option(i64) = .{ c: true };
             let t: (i64, i64) = .{};
             let a = [1, .{ d: true }];
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`.{ g: true }`: expected `T`, found `.{ g: bool }`",
            "`.{ a: true }`: expected `i64`, found `.{ a: bool }`",
            "`.{ x: 1.0 }`: expected `&Point`, found `.{ x: {float} }`",
            "`.{ x: 2.0 }`: expected `gc Point`, found `.{ x: {float} }`",
            "`gc .{ b: true }`: expected `gc i64`, found `gc .{ b: bool }`",
            "`.{ c: true }`: expected `Option(i64)`, found `.{ c: bool }`",
            "`.{}`: expected `(i64, i64)`, found `.{}`",
            "`.{ d: true }`: expected `{integer}`, found `.{ d: bool }`",
        ]
    );
}

#[test]
fn a_pattern_must_fit_a_known_type() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         const E = enum { A, B: (i32, i32) };
         proc main() {
             let (a, b) = 1u8;
             let .{ c } = 1u8;
             let Point { x } = 1u8;
             let p = Point { x: 1.0 };
             let (d, e) = p;
             let Point { zz } = p;
             match E::A { E::Nope => {}, _ => {} }
             match E::A { E::B(f, g, h) => {}, _ => {} }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`(a, b)`: expected `u8`, found `a tuple of 2`",
            "`.{ c }`: expected `u8`, found `a record`",
            "`Point { x }`: expected `u8`, found `Point`",
            "`(d, e)`: expected `Point`, found `a tuple of 2`",
            "`Point { zz }`: this pattern leaves out `x`; list every field, or end it with `..`",
            "`zz`: `Point` has no field `zz`",
            "`E::Nope`: `E` has no variant `Nope`",
            "`E::B(f, g, h)`: expected `(i32, i32)`, found `a tuple of 3`",
        ]
    );
}

#[test]
fn braces_only_build_what_has_fields() {
    let (program, analysis) = check(
        "const E = enum { A, B: record { a: i32 } };
         const N = i64;
         const V = 3;
         proc main() {
             let e = E { a: 1 };
             let n = N { a: 1 };
             let v = V { a: 1 };
             let w = E::Nope { a: 1 };
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`E { a: 1 }`: a literal can't build `E` here: it isn't a record, object or view",
            "`N { a: 1 }`: a literal can't build `i64` here: it isn't a record, object or view",
            "`V`: this names no type",
            "`E::Nope { a: 1 }`: `E` has no variant `Nope`",
        ]
    );
}

#[test]
fn a_path_through_a_type_in_a_pattern_is_looked_up() {
    let (program, analysis) = check(
        "mod m { pub const E = enum { A, B }; }
         const P = record { x: i32 };
         impl P { const ZERO: i32 = 0; }
         const V = enum { A: i32, B };
         proc main() {
             let b = true;
             match b { i64::MAX => {}, _ => {} }
             let n: i32 = 1;
             match n { P::ZERO => {}, _ => {} }
             let z = P::ZERO;
             match m::E::A { m::E::Nope => {}, _ => {} }
             match V::B { V::A => {}, V::B => {} }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`i64::MAX`: `i64` has no variant, routine or `const` named `MAX`",
            "`P::ZERO`: a `const` reached through its type can't be used as a value or a pattern yet",
            "`P::ZERO`: a `const` reached through its type can't be used as a value or a pattern yet",
            "`m::E::Nope`: `E` has no variant `Nope`",
            "`V::A`: this variant holds a value, which the pattern must match: add `(..)` after its name",
        ]
    );
}

#[test]
fn a_struct_pattern_without_rest_names_every_field() {
    let (program, analysis) = check(
        "const P = record { x: i32, y: i32 };
         const E = enum { V: record { a: i32, b: i32 }, W };
         proc main() {
             let p = P{ x: 1, y: 2 };
             let P { x } = p;
             let .{ y } = p;
             let P { x: q, .. } = p;
             let P { x: r, y: s } = p;
             match E::W { E::V { a } => {}, _ => {} }
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`P { x }`: this pattern leaves out `y`; list every field, or end it with `..`",
            "`.{ y }`: this pattern leaves out `x`; list every field, or end it with `..`",
            "`E::V { a }`: this pattern leaves out `b`; list every field, or end it with `..`",
        ]
    );
}

#[test]
fn a_frozen_object_is_changed_by_no_route() {
    let (program, analysis) = check(
        "const P = record { x: i64 };
         const Q = record { p: P };
         impl P { fn set(&mut self) { self.x = 9; } fn get(&self) -> i64 { self.x } }
         proc f(p: frozen gc P, q: frozen gc Q, mut own: frozen gc P, g: gc P) {
             p.set();
             q.p.set();
             match p.x { ref mut y => { y.* = 7; } }
             let P { x: ref mut z } = p.*;
             // Read, or another pointer put in its place.
             let n = p.get();
             match p.x { ref y => {} }
             own = p;
             g.set();
         }",
    );
    let frozen = |ty: &str| {
        format!(
            "this writes into a `frozen gc {ty}` object, whose fields never change once it is made"
        )
    };
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`p`: {}", frozen("P")),
            format!("`q.p`: {}", frozen("Q")),
            format!("`p.x`: {}", frozen("P")),
            format!("`p.*`: {}", frozen("P")),
        ]
    );
}

#[test]
fn changing_an_element_needs_index_mut() {
    let decls = "use core::ops::{Index, IndexMut};
         const R = record { x: i64 };
         impl Index(usize) for R { const Output = i64; fn index(&self, i: usize) -> &i64 { &self.x } }
         const W = record { x: i64 };
         impl Index(usize) for W { const Output = i64; fn index(&self, i: usize) -> &i64 { &self.x } }
         impl IndexMut(usize) for W { fn index_mut(&mut self, i: usize) -> &mut i64 { &mut self.x } }";
    let (program, analysis) = check(&format!(
        "{decls}
         fn read[T: Index(usize)](t: &mut T, x: T::Output) {{ t[0] = x; }}
         fn write[T: IndexMut(usize)](t: &mut T, x: T::Output) {{ t[0] = x; }}
         proc f(mut r: R, mut w: W, t: (&R, i64)) {{
             w[0] = 1;
             w[0] += 1;
             let a = &mut w[0];
             let b = r[0] + t.0[0];
             r[0] = 1;
             r[0] += 1;
             let c = &mut r[0];
             match r[0] {{ ref mut y => {{}} }}
         }}"
    ));
    let missing = |ty: &str| {
        format!("what `[]` gives of `{ty}` can't be changed: it has `Index`, but not `IndexMut`")
    };
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`t[0]`: {}", missing("T")),
            format!("`r[0]`: {}", missing("R")),
            format!("`r[0]`: {}", missing("R")),
            format!("`r[0]`: {}", missing("R")),
            format!("`r[0]`: {}", missing("R")),
        ]
    );
}
