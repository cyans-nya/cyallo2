//! Which of several `impl`s of one trait a use takes (Q51).

use super::*;

fn reports(source: &str) -> Vec<String> {
    let (program, analysis) = check(source);
    errors(&program, &analysis)
}

const DECLS: &str = "use core::ops::Add; \
     fn G(const P: type) -> constraint { trait { fn take(&self, x: P) -> i64; } } \
     const R = record {}; \
     impl G(u8) for R { fn take(&self, x: u8) -> i64 { 1 } } \
     impl G(u16) for R { fn take(&self, x: u16) -> i64 { 2 } } \
     impl Add(u8) for R { const Output = i64; fn add(self, rhs: u8) -> i64 { 1 } } \
     impl Add(u16) for R { const Output = i64; fn add(self, rhs: u16) -> i64 { 2 } } \
     impl Into(u8) for R { fn into(self) -> u8 { 1 } } \
     impl Into(u16) for R { fn into(self) -> u16 { 2 } } \
     const Two = trait { fn two(x: Self) -> i64; }; \
     impl Two for i32 { fn two(x: i32) -> i64 { 1 } } \
     impl Two for u8 { fn two(x: u8) -> i64 { 2 } } \
     const One = trait { fn one(x: Self) -> i64; }; \
     impl One for i32 { fn one(x: i32) -> i64 { 1 } } \
     const Both = trait { fn both(x: Self) -> i64; }; \
     impl Both for i32 { fn both(x: i32) -> i64 { 1 } } \
     impl Both for i64 { fn both(x: i64) -> i64 { 2 } } ";

#[test]
fn what_nothing_decides_is_ambiguous() {
    for (body, at, fit) in [
        (
            "R {}.take(5);",
            "R {}.take(5)",
            "`G(u8)` for `R` and `G(u16)` for `R`",
        ),
        (
            "R {} + 1;",
            "R {} + 1",
            "`Add(u8)` for `R` and `Add(u16)` for `R`",
        ),
        (
            "Two::two(1);",
            "Two::two(1)",
            "`Two` for `i32` and `Two` for `u8`",
        ),
        (
            "let x = R {}.into();",
            "R {}.into()",
            "`Into(u8)` for `R` and `Into(u16)` for `R` and `Into(U)` for `T`",
        ),
    ] {
        let found = reports(&format!("{DECLS} proc main() {{ {body} }}"));
        let want =
            format!("`{at}`: several `impl`s fit here: {fit}; write the types, so that one does");
        assert_eq!(found.first(), Some(&want), "{body}: {found:#?}");
    }
}

#[test]
fn types_written_expected_or_the_only_fit_decide() {
    for body in [
        "let x = R {}.take(5u16);",
        "let x = R {} + 5u8;",
        "let x: u16 = R {}.into();",
        // A trait path's literal receiver: the one type that has it, or
        // its default type where one of them does.
        "let n = 1; let x = One::one(n); let y: i32 = n;",
        "let n = 1; let x = Both::both(n); let y: i64 = n;",
        "let x = Two::two(1u8);",
        // A routine named as a value: the type expected of it.
        "let f: fn(u8) -> R = R::from;",
        // An operand's type not yet known when the operator is met.
        "let f = fn |x| R {} + x; let y = f(1u16);",
    ] {
        let found = reports(&format!(
            "{DECLS} impl From(u8) for R {{ fn from(x: u8) -> R {{ R {{}} }} }} \
             impl From(u16) for R {{ fn from(x: u16) -> R {{ R {{}} }} }} \
             proc main() {{ {body} }}"
        ));
        assert_eq!(found, Vec::<String>::new(), "{body}");
    }
}
