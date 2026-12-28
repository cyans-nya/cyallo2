//! That no two `impl`s of one trait could both be for one type (Q53).

use super::*;

fn reports(source: &str) -> Vec<String> {
    let (program, analysis) = check(source);
    errors(&program, &analysis)
}

const DECLS: &str = "use core::marker::Copy; \
     const A = trait {}; const B = trait {}; const X = trait {}; \
     fn F(const P: type) -> constraint { trait { fn p(&self, x: P) {} } } \
     fn U(const P: type) -> constraint { trait {} } \
     fn W(const N: usize) -> type { record { a: [N]u8 } } \
     fn G(const T: type, const N: usize) -> type { record { a: [N]T } } \
     const R = record {}; const S = record {}; ";

#[test]
fn two_impls_that_could_be_for_one_type_are_rejected() {
    for (first, second, at, trait_ty) in [
        ("impl X for R {}", "impl X for R {}", "R", "X"),
        (
            "impl A for R {} impl[T: A] X for T {}",
            "impl X for R {}",
            "R",
            "X",
        ),
        (
            "impl X for R {} impl A for R {}",
            "impl[T: A] X for T {}",
            "T",
            "X",
        ),
        ("impl[T: A] X for T {}", "impl[T: B] X for T {}", "T", "X"),
        ("impl[T] X for T {}", "impl X for &R {}", "&R", "X"),
        (
            "impl[N: usize] X for G(u8, N) {}",
            "impl X for G(u8, 2) {}",
            "G(u8, 2)",
            "X",
        ),
        (
            "impl X for W(2) {}",
            "impl X for W(1 + 1) {}",
            "W(1 + 1)",
            "X",
        ),
        (
            "impl[T] F(T) for R {}",
            "impl F(i64) for R {}",
            "R",
            "F(i64)",
        ),
        // An argument the trait never uses is no part of it (Q46.1).
        ("impl U(i64) for R {}", "impl U(u8) for R {}", "R", "U(u8)"),
        ("impl[T: Copy] X for T {}", "impl X for i64 {}", "i64", "X"),
        (
            "impl A for R {} impl[T: A] B for T {} impl[T: B] X for T {}",
            "impl X for R {}",
            "R",
            "X",
        ),
    ] {
        let found = reports(&format!("{DECLS}{first} {second}"));
        let want = format!("`{at}`: another `impl` of `{trait_ty}` could also be for `{at}`");
        assert_eq!(found, [want], "{first} {second}");
    }
}

#[test]
fn impls_that_no_type_could_take_both_of_are_accepted() {
    for impls in [
        "impl X for R {} impl X for S {}",
        "impl F(i64) for R {} impl F(u8) for R {}",
        "impl X for W(2) {} impl X for W(3) {}",
        "impl X for G(u8, 2) {} impl[N: usize] X for G(i64, N) {}",
        "impl X for &R {} impl X for &mut R {}",
        // A bound certainly false for the one type both are for.
        "impl A for S {} impl[T: A] X for T {} impl X for R {}",
        "impl[T: Copy] X for T {} impl X for &mut R {}",
        // Met only through another blanket `impl`, whose own bound is false.
        "impl[T: A] B for T {} impl[T: B] X for T {} impl X for R {}",
        // The bound asks for other arguments than the type's `impl` has.
        "impl F(bool) for R {} impl[T: F(i64)] X for T {} impl X for R {}",
        // What `core` itself does: no slice is an iterator.
        "impl[T: A] X for T {} impl[T] X for &[]T {}",
    ] {
        assert_eq!(
            reports(&format!("{DECLS}{impls}")),
            Vec::<String>::new(),
            "{impls}"
        );
    }
}
