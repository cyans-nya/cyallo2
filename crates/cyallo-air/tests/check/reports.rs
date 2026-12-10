//! Problems that checking reports, and what waits for inference.

use super::*;

#[test]
fn an_operation_a_known_type_lacks_is_reported() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         fn field[T](t: T) -> i32 { t.foo }
         proc main() {
             let x = 1u8;
             let y = x.*;
             let p = Point { x: 1.0 };
             let q = p.*;
             let c = true as (u8, u8);
             let d = p as u8;
             let o: Option(i32) = Option::None;
             let f = o.foo;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`t.foo`: `T` has no field `foo`",
            "`x.*`: `.*` doesn't apply to `u8`",
            "`p.*`: `.*` doesn't apply to `Point`",
            "`true as (u8, u8)`: `bool` can't be cast to `(u8, u8)` with `as`",
            "`p as u8`: `Point` can't be cast to `u8` with `as`",
            "`o.foo`: `Option(i32)` has no field `foo`",
        ]
    );
}

#[test]
fn a_question_about_an_unbound_type_waits_for_it() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         fn pick[T](a: T, b: T) -> T { a }
         fn make[T]() -> T { make() }
         proc main() {
             let p: Point = .{ x: 1.0 };
             let a = pick(.{ zz: true }, p);
             let b = pick(.{ x: 2.0 }, p);
             let c = pick(.{ y: 1 }, .{ y: 2 });
             let d = make();
             let e = d.foo;
             let f = make();
             let g: Point = f;
             let h = f.x;
             let i = f.zz;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`.{ zz: true }`: missing fields: `x`",
            "`zz: true`: `Point` has no field `zz`",
            "`d.foo`: the type of this must be known here; write it, as in `let x: T = ..`",
            "`f.zz`: `Point` has no field `zz`",
        ]
    );
}

#[test]
fn what_names_no_value_or_no_type_is_reported() {
    let (program, analysis) = check(
        "mod m { pub fn f() {} }
         fn id[T](x: T) -> T { x }
         proc main() {
             let a: bool = N;
             let b = m;
             let c: bool = id::[i32](1);
             let d = id::[i32, u8](1);
             let e: i32 = id::[i32](1);
             let f = 1;
             delete f.g;
         }
         const N = 1;",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`N`: expected `bool`, found `{integer}`",
            "`m`: this names a module, not a value",
            "`id::[i32](1)`: expected `bool`, found `i32`",
            "`id::[i32, u8]`: this routine's brackets take 1 argument, but 2 were given",
            "`delete f.g`: `{integer}` has no field `g`",
        ]
    );
}

#[test]
fn only_what_is_open_has_properties_it_doesnt_list() {
    // `..` decides: an object or view without it has only what it lists.
    let (program, analysis) = check(
        "const Closed = object { name: i32 };
         const Open = object { name: i32, .. };
         proc main() {
             let c: gc Closed = gc .{ name: 1 };
             c.score = 10;
             let a = c.score;
             let o: gc Open = gc .{ name: 1 };
             o.score = 10;
             let read = o.score;
             let n: i32 = o.score;
             let gone = delete o.score;
             let v: gc dynamic { name: i32 } = c;
             let w = v.zz;
             let x: gc dynamic { name: i32, .. } = o;
             let y = x.zz;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`c.score`: `Closed` has no field `score`",
            "`c.score`: `Closed` has no field `score`",
            "`o.score`: expected `i32`, found `Option(&dynamic { .. })`",
            "`v.zz`: `dynamic { name: i32 }` has no field `zz`",
        ]
    );
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("read"), "Option(&dynamic { .. })");
    assert_eq!(ty("y"), "Option(&dynamic { .. })");
    assert_eq!(ty("gone"), "Result(Option(_), Fixed)");
}

#[test]
fn a_type_nothing_infers_is_reported_and_text_fixes_one() {
    let (program, analysis) = check(
        "use core::ops::Add;
         fn make[T: Add(T)]() -> T { make() }
         fn show[T: ?Sized](v: &T) {}
         fn take[T](v: &T) {}
         proc main() {
             let x = make();
             let y = x.foo;
             let z: i32 = make();
             show(\"text\");
             take(1);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`x.foo`: the type of this must be known here; write it, as in `let x: T = ..`",
            "`1`: expected `&_`, found `{integer}`",
        ]
    );
}

#[test]
fn brackets_after_a_method_or_a_path_through_a_type_are_checked() {
    let (program, analysis) = check(
        "const P = record { x: i32 };
         impl P { fn new[T](v: T) -> T { v } fn get[T](&self, v: T) -> T { v } }
         proc main() {
             let a: bool = P::new::[i32](1);
             let b = P::new::[i32, u8](1);
             let p = P{ x: 1 };
             let c: bool = p.get::[i32](1);
             let d = p.get::[i32, u8](1);
             let e: i32 = P::new::[i32](1);
             let f: i32 = p.get::[i32](1);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`P::new::[i32](1)`: expected `bool`, found `i32`",
            "`P::new`: this routine's brackets take 1 argument, but 2 were given",
            "`p.get::[i32](1)`: expected `bool`, found `i32`",
            "`p.get::[i32, u8](1)`: this routine's brackets take 1 argument, but 2 were given",
        ]
    );
}

#[test]
fn specializing_checks_a_generic_routine_and_reports_the_rest() {
    // `id.[i32]` is `id::[i32]`, checked here (Q21.2); with no
    // `Specialize` trait yet, nothing else can be specialized.
    let (program, analysis) = check(
        "fn id[T](x: T) -> T { x }
         fn plain(x: i32) -> i32 { x }
         const P = record { x: i32 };
         impl P { fn new[T](v: T) -> T { v } }
         proc main() {
             let n: u8 = 1;
             let a = n.[i32];
             let b: bool = id.[i32](1);
             let c = id.[i32, u8];
             let d = id.[1];
             let e = plain.[i32];
             let f: fn(i32) -> i32 = id;
             let g = f.[i32];
             let h: i64 = id.[i64](2);
             let i: bool = P::new.[i64](2);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`n.[i32]`: `u8` can't be specialized with `.[..]`: only a generic routine, named by its path, can",
            "`id.[i32](1)`: expected `bool`, found `i32`",
            "`id.[i32, u8]`: this routine's brackets take 1 argument, but 2 were given",
            "`1`: expected a type here",
            "`plain.[i32]`: this routine's brackets take 0 arguments, but 1 was given",
            "`f.[i32]`: `fn(i32) -> i32` can't be specialized with `.[..]`: only a generic routine, named by its path, can",
            "`P::new.[i64](2)`: expected `bool`, found `i64`",
        ]
    );
}
