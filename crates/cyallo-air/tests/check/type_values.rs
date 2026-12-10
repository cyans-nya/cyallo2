//! Types built by calls: arguments, pipes, and values written in a type.

use super::*;

#[test]
fn pipes_build_types() {
    let (program, analysis) = check(
        "use core::marker::{without, Plain};
         fn Build(const not_plain: bool) -> type {
             record { foo: bool } |> if not_plain { without($, Plain) } else { $ }
         }
         fn Opaque(const T: type) -> type { record { x: T } |> without($, Plain) }
         fn needs[T: Plain](x: T) {}
         proc main() {
             let a: Build(true) = .{ foo: true };
             let b: Build(false) = .{ foo: true };
             let c: Opaque(i32) = .{ x: 1 };
             needs(a);
             needs(b);
             needs(c);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`needs`: `Build(true)` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Opaque(i32)` doesn't implement `Plain`, which `T` requires here",
        ]
    );
}

#[test]
fn a_piped_value_unknown_while_checking_is_no_const_argument() {
    let (program, analysis) = check(
        "fn take(const N: usize) -> usize { N }
         proc main(n: usize) -> usize { n |> take($) }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`$`: this argument must be known while checking: it can use literals, `const`s, \
             `const` parameters and what `fn`s compute from them, but no value only a run has"
        ]
    );
}

/// Each kind of value a type's argument can be, as (name, the parameter's
/// type, declarations it needs, a value, the same value written another
/// way, and a different value).
const ARGUMENT_KINDS: [(&str, &str, &str, &str, &str, &str); 13] = [
    ("bool", "bool", "", "true", "!false", "false"),
    ("char", "char", "", "'x'", "'x'", "'y'"),
    ("u8", "u8", "", "7", "3 + 4", "8"),
    ("i64", "i64", "", "-5", "0 - 5", "5"),
    ("f64", "f64", "", "1.5", "3.0 / 2.0", "2.5"),
    // Floats compare by their bits.
    ("signed zero", "f64", "", "0.0", "0.0 * 1.0", "-0.0"),
    (
        "tuple",
        "(i32, bool)",
        "",
        "(1, true)",
        "(0 + 1, !false)",
        "(1, false)",
    ),
    ("array", "[2]i32", "", "[1, 2]", "[1, 1 + 1]", "[2, 1]"),
    (
        "record",
        "Opts",
        "const Opts = record { a: bool, n: i32 };",
        ".{ a: true, n: 1 }",
        "Opts { a: true, n: 0 + 1 }",
        ".{ a: true, n: 2 }",
    ),
    (
        "nested record",
        "Outer",
        "const Inner = record { n: i32 }; const Outer = record { i: Inner, b: bool };",
        ".{ i: .{ n: 1 }, b: true }",
        ".{ i: Inner { n: 1 }, b: true }",
        ".{ i: .{ n: 2 }, b: true }",
    ),
    (
        "enum",
        "Mode",
        "const Mode = enum { Fast, Slow };",
        "Mode::Fast",
        "{ Mode::Fast }",
        "Mode::Slow",
    ),
    ("type", "type", "", "i32", "i32", "bool"),
    // A body that runs builds the type: the same rule.
    (
        "computed",
        "Opts",
        "const Opts = record { a: bool, n: i32 };",
        ".{ a: true, n: 1 }",
        ".{ a: !false, n: 1 }",
        ".{ a: false, n: 1 }",
    ),
];

#[test]
fn type_arguments_are_the_same_exactly_when_their_values_are() {
    for (name, ty, decls, value, same, other) in ARGUMENT_KINDS {
        // A body that runs can't read an array argument yet: it isn't run
        // for one. `const_values_compare_and_hash_by_representation` still
        // compares array values.
        if name == "array" {
            continue;
        }
        // The body reads `v`, so the argument is part of the type (Q46.1):
        // a body that runs counts every value it reads.
        let body = if name == "computed" {
            "let kept = v; record { x: i32 } |> $"
        } else {
            "let kept = v; record { x: i32 }"
        };
        let (program, analysis) = check(&format!(
            "{decls}
             fn T(const v: {ty}) -> type {{ {body} }}
             const A: {ty} = {value};
             fn take(t: T({value})) {{}}
             proc main() {{
                 let same: T({same}) = .{{ x: 1 }};
                 take(same);
                 let named: T(A) = .{{ x: 1 }};
                 take(named);
                 let other: T({other}) = .{{ x: 1 }};
                 take(other);
             }}"
        ));
        assert_eq!(
            errors(&program, &analysis),
            [format!(
                "`other`: expected `T({value})`, found `T({other})`"
            )],
            "{name}"
        );
    }
}

#[test]
fn a_type_argument_not_known_while_checking_is_reported() {
    let (program, analysis) = check(
        "fn T(const v: u8) -> type { record { x: i32 } }
         fn R(const v: &[]i32) -> type { record { x: i32 } }
         fn U(const v: f64) -> type { record { x: i32 } }
         fn take(t: U(0.0 / 0.0)) {}
         proc main(n: u8) {
             let a: T(n) = .{ x: 1 };
             let b: R(&[1, 2]) = .{ x: 1 };
             // A NaN made the same way is the same type.
             let c: U(0.0 / 0.0) = .{ x: 1 };
             take(c);
         }",
    );
    let unknown = "this argument must be known while checking: it can use literals, `const`s, \
                   `const` parameters and what `fn`s compute from them, but no value only a run has";
    assert_eq!(
        errors(&program, &analysis),
        [format!("`n`: {unknown}"), format!("`&[1, 2]`: {unknown}")]
    );
}

#[test]
fn a_record_argument_builds_a_type() {
    let (program, analysis) = check(
        "use core::marker::{without, Plain, Send, Sync};
         const Options = record { shared: bool, local: bool };
         fn Handle(const T: type, const options: Options) -> type {
             record { value: T, id: u64 }
                 |> if options.shared { without($, Plain) } else { $ }
                 |> if options.local { without($, Send) |> without($, Sync) } else { $ }
         }
         fn needs_plain[T: Plain](x: &T) {}
         fn needs_send[T: Send](x: &T) {}
         proc main() {
             let a: Handle(i32, .{ shared: false, local: false }) = .{ value: 1, id: 1 };
             let b: Handle(i32, .{ shared: true, local: false }) = .{ value: 2, id: 2 };
             let c: Handle(i32, Options { shared: false, local: true }) = .{ value: 3, id: 3 };
             needs_plain(&a);
             needs_send(&a);
             needs_send(&b);
             needs_plain(&c);
             needs_plain(&b);
             needs_send(&c);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`needs_plain`: `Handle(i32, .{ shared: true, local: false })` doesn't implement \
             `Plain`, which `T` requires here",
            "`needs_send`: `Handle(i32, Options { shared: false, local: true })` doesn't \
             implement `Send`, which `T` requires here",
        ]
    );
}

/// Each `record { .. }` and `enum { .. }` expression is a type of its own,
/// inline ones too, so two with the same fields or variants never convert
/// ("Type identity" in the design note). A `.{ .. }` nothing gave a type is
/// anonymous, and becomes whichever record type with the same fields it is
/// used as.
#[test]
fn each_record_or_enum_expression_is_its_own_type() {
    let (program, analysis) = check(
        "const Point = record { x: f64 };
         const Dir = enum { Up, Down };
         fn sum(p: record { x: f64 }) -> f64 { p.x }
         fn same(p: record { x: f64 }) -> record { x: f64 } { p }
         fn dir(d: enum { Up, Down }) -> Dir { d }
         proc main() {
             let a = .{ x: 1.0 };
             let p: Point = a;
             let s = sum(a);
             let t = sum(.{ x: 2.0 });
             let u = sum(p);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`p`: expected `record { x: f64 }`, found `record { x: f64 }`",
            "`d`: expected `Dir`, found `enum { Up, Down }`",
            "`p`: expected `record { x: f64 }`, found `Point`",
        ]
    );
    let ty = |name| local(&program, &analysis, name);
    assert_eq!(ty("a"), ".{ x: f64 }");
    assert_eq!(ty("s"), "f64");
}

/// A type-building call that gives an existing type is that type: only a
/// record or enum it writes is a type of its own.
#[test]
fn a_call_that_gives_an_existing_type_is_that_type() {
    let (program, analysis) = check(
        "fn MyVec(const N: usize) -> type { [N]u8 }
         fn Pair(const T: type) -> type { (T, T) }
         proc main() {
             let a: MyVec(10) = [0; 10];
             let b: [10]u8 = a;
             let c: MyVec(10) = b;
             let p: Pair(u8) = (1, 2);
             let q: (u8, u8) = p;
             let wrong: MyVec(11) = a;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        ["`a`: expected `MyVec(11)`, found `MyVec(10)`"]
    );
}

/// A value written in a type is checked as an expression of the type its
/// place gives, before anything reads it (Q44.8): an array's length is a
/// `usize`, and a value argument has its parameter's type. A literal, a
/// `const` and a parameter are checked as any other expression, and so is
/// a type nothing builds.
#[test]
fn a_value_written_in_a_type_is_checked_as_its_place_says() {
    let (program, analysis) = check(
        "fn MyVec(const N: i8) -> type { record { arr: [N]u8 } }
         fn Unused(const N: u32) -> type { [N]u8 }
         fn Buf(const N: usize) -> type { record { arr: [N]u8 } }
         const W: i16 = 2;
         proc main() {
             const N = 20000;
             let a: MyVec(N) = N |> .{ arr: [42; $] };
             let b: MyVec(300) = .{ arr: [1; 300] };
             let c: MyVec(W) = .{ arr: [1; 2] };
             let d: [-1]u8 = [];
             let e: Buf(N) = N |> .{ arr: [42; $] };
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`N`: expected `usize`, found `i8`",
            "`N`: expected `usize`, found `u32`",
            "`N`: this constant's value, 20000, doesn't fit in `i8`",
            "`300`: this literal doesn't fit in `i8`",
            "`W`: expected `i8`, found `i16`",
            "`1`: this literal doesn't fit in `usize`",
        ]
    );
}

/// A value a type-building `fn` computes from its parameters in a type,
/// as `N as usize`, is evaluated for each call's arguments (Q44.10), so
/// `Wide(2)` holds a `[2]u8`, and its body expanded with the parameters as
/// they are reports nothing. A value that depends on a parameter of any
/// other routine is known only for each call, so a type can't need it.
#[test]
fn a_value_a_type_computes_from_parameters_is_evaluated_for_each_call() {
    let (program, analysis) = check(
        "fn Wide(const N: u8) -> type { record { arr: [N as usize]u8 } }
         fn Inner(const M: usize) -> type { record { a: [M + 1]u8 } }
         fn Middle(const N: usize) -> type { Inner(N * 2) }
         fn Twice(const N: usize) -> type { [N * 2]u8 }
         fn h(const N: usize) -> Twice(N) { [1; 4] }
         fn g(const N: usize) -> [N + 1]u8 { [7; 4] }
         fn f[N: usize](a: [N + 1]u8) {}
         proc main() {
             let w: Wide(2) = .{ arr: [7; 2] };
             let m: Middle(2) = .{ a: [3; 5] };
             let t: Twice(3) = [5; 6];
             let wrong: Wide(2) = .{ arr: [7; 3] };
         }",
    );
    let needs = |routine| {
        format!(
            "a type needs this value while checking, but it depends on a parameter of \
             `{routine}`, which is known only for each call"
        )
    };
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`N`: {}", needs("h")),
            format!("`N + 1`: {}", needs("g")),
            format!("`N + 1`: {}", needs("f")),
            "`[7; 3]`: expected `[2]u8`, found `[3]u8`".to_owned(),
        ]
    );
}

/// A call of a type-building `fn` is the type its body makes from the
/// arguments it uses, as in Zig: one the body never uses isn't part of the
/// type (Q46.1).
#[test]
fn a_type_is_its_expression_and_the_arguments_its_body_uses() {
    let (program, analysis) = check(
        "fn Pair(const T: type, const U: type) -> type { record { a: T } }
         fn Both(const T: type, const U: type) -> type { record { a: T, b: U } }
         fn take(p: Pair(i32, bool)) -> i32 { p.a }
         proc main() {
             let p: Pair(i32, u8) = .{ a: 1 };
             let n = take(p);
             let q: Pair(i64, u8) = p;
             let b: Both(i32, u8) = .{ a: 1, b: 2 };
             let c: Both(i32, bool) = b;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`p`: expected `Pair(i64, u8)`, found `Pair(i32, u8)`",
            "`b`: expected `Both(i32, bool)`, found `Both(i32, u8)`",
        ]
    );
}

/// `as` only widens (Q47): `N as u8` is reported, with what to write
/// instead. A length `truncate_from` computes is its value, and a `$`
/// shows the value it stands for: 1270 cut to a `u8` is 246, so 1270
/// elements don't fit.
#[test]
fn a_length_is_the_value_its_conversion_gives() {
    let (program, analysis) = check(
        "fn MyVec(const N: usize) -> type { record { arr: [N as u8 as usize]u8 } }
         fn Low(const N: usize) -> type { record { arr: [u8::truncate_from(N) as usize]u8 } }
         proc main() {
             const N = 1270;
             let a: Low(N) = N |> .{ arr: [42; $] };
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`N as u8`: `as` only widens, and not every `usize` fits in `u8`: `u8::try_from(v)` \
             gives a `Result`, and `u8::truncate_from(v)` keeps the low bits",
            "`[42; $]`: expected `[246]u8`, found `[1270]u8`",
        ]
    );
}

/// `as` converts only to a type that holds every value of the source, on
/// every target, `usize` as 32 or 64 bits (Q47); a narrowing is reported
/// with what to write instead, and so is `as?` between numbers. `From`
/// and `Into` widen, `TryFrom` and `TryInto` convert between numbers, and
/// `TruncateFrom` and `TruncateInto` between integers only.
#[test]
fn conversions_widen_or_say_how() {
    let (program, analysis) = check(
        "proc main() {
             let a: usize = 3;
             let ok1 = a as u64;
             let ok2 = 3u8 as i16;
             let ok3 = 3i32 as f64;
             let ok4 = 'a' as u32;
             let ok5 = true as i8;
             let ok6: u64 = a.into();
             let ok7 = u8::try_from(a);
             let ok8: Result(i32, core::convert::TryFromNumberError) = 2.5f64.try_into();
             let ok9: u8 = a.truncate_into();
             let b = a as u8;
             let c = -1i8 as u16;
             let d = 3u64 as usize;
             let e = 3i64 as f64;
             let f = 1.5 as i32;
             let g = a as? u8;
             let h = 2.0f64 as? char;
             let i: u8 = 2.0f64.truncate_into();
             let j: bool = 5u8.into();
             let k: u8 = a.into();
         }",
    );
    let narrowing = |from: &str, to: &str, integers: bool| {
        let truncate = if integers {
            format!(", and `{to}::truncate_from(v)` keeps the low bits")
        } else {
            String::new()
        };
        format!(
            "`as` only widens, and not every `{from}` fits in `{to}`: `{to}::try_from(v)` gives a \
             `Result`{truncate}"
        )
    };
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("`a as u8`: {}", narrowing("usize", "u8", true)),
            format!("`-1i8 as u16`: {}", narrowing("i8", "u16", true)),
            format!("`3u64 as usize`: {}", narrowing("u64", "usize", true)),
            format!("`3i64 as f64`: {}", narrowing("i64", "f64", false)),
            "`1.5 as i32`: `{float}` can't be cast to `i32` with `as`".to_owned(),
            "`a as? u8`: `as?` doesn't convert numbers: `u8::try_from(v)` or `v.try_into()` \
             gives a `Result`"
                .to_owned(),
            "`2.0f64 as? char`: `f64` can't be cast to `char` with `as?`".to_owned(),
            "`2.0f64.truncate_into()`: `u8` doesn't implement `TruncateFrom(f64)`, which `U` requires here"
                .to_owned(),
            "`5u8.into()`: `bool` doesn't implement `From(u8)`, which `U` requires here".to_owned(),
            "`a.into()`: `u8` doesn't implement `From(usize)`, which `U` requires here".to_owned(),
        ]
    );
}
