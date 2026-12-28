//! Ranged integers, `u8 in 0..=100` (Q61).

use super::*;

fn reports(source: &str) -> Vec<String> {
    let (program, analysis) = check(source);
    errors(&program, &analysis)
}

const DECLS: &str = "const Digit = u8 in 0..=9; \
     const Percent = u8 in 0..=100; \
     const TOP = 9; \
     fn NonZero(const T: type) -> type { T in 1.. } \
     fn UpTo(const N: u8) -> type { u8 in 0..=N } ";

/// `body` in a `proc` after `DECLS`: what is reported.
fn body(body: &str) -> Vec<String> {
    reports(&format!("{DECLS} proc main() {{ {body} }}"))
}

#[test]
fn one_set_of_values_is_one_type() {
    for ok in [
        "let a: Digit = 4; let b: u8 in 0..=9 = a;",
        "let a: Digit = 4; let b: u8 in ..=9 = a;",
        "let a: Digit = 4; let b: u8 in 0..=TOP = a;",
        "let a: Digit = 4; let b: UpTo(9) = a;",
        "let a: NonZero(u64) = 4; let b: u64 in 1.. = a;",
        "let a: u8 in 0..=255 = 4; let b: u8 = a;",
        "let a: Digit = 4; let b: &Digit = &a; let c: [1]Digit = [a];",
    ] {
        assert_eq!(body(ok), Vec::<String>::new(), "{ok}");
    }
    assert_eq!(
        body("let a: Digit = 4; let b: Percent = a;"),
        ["`a`: expected `u8 in 0..=100`, found `u8 in 0..=9`"]
    );
    assert_eq!(
        body("let a: Digit = 4; let b: u8 = a;"),
        ["`a`: expected `u8`, found `u8 in 0..=9`"]
    );
}

#[test]
fn a_literal_is_one_of_the_values() {
    for ok in [
        "let a: Digit = 0; let b: Digit = 9;",
        "let a: i8 in -3..=3 = -3;",
        "let a: NonZero(u8) = 255;",
    ] {
        assert_eq!(body(ok), Vec::<String>::new(), "{ok}");
    }
    for (bad, text, ty) in [
        ("let a: Digit = 10;", "10", "u8 in 0..=9"),
        ("let a: NonZero(u8) = 0;", "0", "u8 in 1.."),
        ("let a: i8 in -3..=3 = -4;", "4", "i8 in -3..=3"),
        ("let a: Digit = 1; let b = a + 10;", "10", "u8 in 0..=9"),
    ] {
        let want = format!("`{text}`: this literal isn't in `{ty}`");
        assert_eq!(body(bad), [want], "{bad}");
    }
}

#[test]
fn a_range_that_makes_no_type_is_reported() {
    for (ty, want) in [
        (
            "f32 in 0..=1",
            "only an integer type takes a range, and `f32` isn't one",
        ),
        ("u8 in 0..=256", "this literal doesn't fit in `u8`"),
        (
            "usize in 0..=4294967296",
            "a range of `usize` can't end at 4294967296: `usize` is only 32 bits wide on some \
             targets",
        ),
        (
            "u8 in 5..=4",
            "this range holds nothing: its start is past its end",
        ),
    ] {
        let found = reports(&format!("fn f(x: {ty}) {{}}"));
        assert!(
            found.len() == 1 && found[0].contains(want),
            "{ty}: {found:?}"
        );
    }
    let found = reports(&format!("{DECLS} fn f(x: NonZero(f64)) {{}}"));
    assert!(found.len() == 1, "{found:?}");
}

#[test]
fn operators_keep_the_type() {
    for ok in [
        "let a: Percent = 4; let b: Percent = a + a; let c: Percent = 2 * a - 1;",
        "let a: Percent = 4; let b: bool = a < 5 && a == a;",
        "let mut a: Percent = 4; a += 1; a -= a; a *= 2; a /= 2; a %= 2;",
        "let a: i8 in -3..=3 = 2; let b: i8 in -3..=3 = -a;",
    ] {
        assert_eq!(body(ok), Vec::<String>::new(), "{ok}");
    }
    for bad in [
        "let a: Percent = 4; let b = a & a;",
        "let a: Percent = 4; let b = a << 1;",
        "let a: Percent = 4; let b: Digit = 3; let c = a + b;",
        "let a: Percent = 4; let b: u8 = 3; let c = a + b;",
        "let a: Percent = 4; let b = !a;",
    ] {
        assert_eq!(body(bad).len(), 1, "{bad}: {:?}", body(bad));
    }
    assert_eq!(
        reports(&format!(
            "{DECLS} use core::ops::Add; fn twice[T: Add(T) + Copy](x: T) -> T::Output {{ x + x }} \
             proc main() {{ let a: Digit = 4; let b: Digit = twice(a); }}"
        )),
        Vec::<String>::new()
    );
}

#[test]
fn as_and_from_convert_where_every_value_fits() {
    for ok in [
        "let a: Digit = 4; let b = a as u8; let c = a as Percent; let d = a as i8; let e = a as f32;",
        "let a: u32 in 0..=100 = 4; let b: u8 = a as u8; let c: Percent = a as Percent;",
        "let a: Digit = 4; let b: u8 = a.into(); let c: Percent = a.into(); let d = u64::from(a);",
        "let a: Digit = 4; let b = Percent::from(a); let c = Percent::from(4); let d = u8::from(a);",
        "let a = 300u16; let b = Digit::try_from(a);",
        "let a = 300u16; let b: Result(Digit, core::convert::TryFromNumberError) = a.try_into();",
    ] {
        assert_eq!(body(ok), Vec::<String>::new(), "{ok}");
    }
    assert_eq!(
        body("let a = 4u8; let b = a as Digit;"),
        [
            "`a as Digit`: `as` only widens, and not every `u8` fits in `u8 in 0..=9`: \
          `v.try_into()` gives a `Result`"
        ]
    );
    for bad in [
        "let a = 4u8; let b: Digit = a.into();",
        "let a: Percent = 4; let b = Digit::from(a);",
        "let a = 4u8; let b: Digit = a.truncate_into();",
    ] {
        assert_ne!(body(bad), Vec::<String>::new(), "{bad}");
    }
}

#[test]
fn nothing_writes_past_the_range() {
    for (bad, want) in [
        (
            "let mut a: Digit = 9; let p: &mut u8 = &mut a;",
            "`&mut a`: expected `&mut u8`, found `&mut u8 in 0..=9`",
        ),
        (
            "let a: Digit = 9; let b = match a { 12 => 1, _ => 2 };",
            "`12`: this literal isn't in `u8 in 0..=9`",
        ),
    ] {
        assert_eq!(body(bad), [want], "{bad}");
    }
    // A constant is worked out by the same code a run uses.
    let overflowed = "evaluating this while checking panicked: integer arithmetic overflowed";
    for source in [
        "const X: u8 in 0..=9 = 9 + 1;",
        "const A: u8 in 0..=9 = 9; const B = A + 1;",
        "const A: i8 in -4..=3 = -4; const B = -A;",
    ] {
        let found = reports(source);
        assert!(
            found.len() == 1 && found[0].contains(overflowed),
            "{source}: {found:?}"
        );
    }
}

#[test]
fn a_path_on_an_alias_asks_the_type_it_names() {
    assert_eq!(
        reports("const E = u8; fn f(a: bool) -> u8 { E::from(a) }"),
        Vec::<String>::new()
    );
}
