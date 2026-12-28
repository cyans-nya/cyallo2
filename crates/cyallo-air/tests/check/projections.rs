//! Associated types of types that aren't parameters, and `<T as Tr>::X`
//! (Q54, S42).

use super::*;

fn reports(source: &str) -> Vec<String> {
    let (program, analysis) = check(source);
    errors(&program, &analysis)
}

const DECLS: &str = "use core::ops::Add; \
     const It = trait { const Item: type; }; \
     const Jt = trait { const Item: type; }; \
     const R = record {}; \
     const Q = record {}; \
     const A = R; \
     impl It for R { const Item = i64; } \
     const P = record {}; \
     impl Add(u8) for P { const Output = u8; fn add(self, x: u8) -> u8 { x } } ";

#[test]
fn a_path_on_a_named_type_is_what_its_impl_says() {
    for body in [
        "let x: R::Item = 4; let y: i64 = x;",
        "let x: A::Item = 4; let y: i64 = x;",
        "let x: <R as It>::Item = 4; let y: i64 = x;",
        "let x: <A as It>::Item = 4; let y: i64 = x;",
        "let x: P::Output = 4; let y: u8 = x;",
        "let x: <P as Add(u8)>::Output = 4; let y: u8 = x;",
        "let x: i64::Output = 4; let y: i64 = x;",
        "let x: <i64 as Add(i64)>::Output = 4; let y: i64 = x;",
    ] {
        let found = reports(&format!("{DECLS} proc main() {{ {body} }}"));
        assert_eq!(found, Vec::<String>::new(), "{body}");
    }
    // Where no body is, and nothing calls, it is checked all the same.
    let signature = "const H = record { a: <<R as It>::Item as Add(i64)>::Output }; \
         impl It for Q { const Item = <R as It>::Item; } \
         fn f(x: R::Item, y: Q::Item) -> i64 { x + y }";
    assert_eq!(
        reports(&format!("{DECLS}{signature}")),
        Vec::<String>::new()
    );
}

#[test]
fn a_path_that_names_nothing_or_two_things_is_reported() {
    let several = "name the trait, as in `<T as Trait>::Item`";
    for (item, want) in [
        (
            "fn f(x: R::Nope) {}",
            "`R::Nope`: `R` has no associated type `Nope`".to_owned(),
        ),
        (
            "fn f(x: Q::Item) {}",
            "`Q::Item`: `Q` has no associated type `Item`".to_owned(),
        ),
        (
            "const H = record { a: i64::Nope };",
            "`i64::Nope`: `i64` has no associated type `Nope`".to_owned(),
        ),
        (
            "fn f(x: <Q as It>::Item) {}",
            "`<Q as It>::Item`: `Q` doesn't implement `It`".to_owned(),
        ),
        (
            "fn f(x: <R as It>::Nope) {}",
            "`<R as It>::Nope`: `R` has no associated type `Nope`".to_owned(),
        ),
        (
            "impl Jt for R { const Item = u8; } fn f(x: R::Item) {}",
            format!(
                "`R::Item`: several traits give `Item`: `It` for `R` and `Jt` for `R`; {several}"
            ),
        ),
        (
            "fn f[T: It](x: T::Nope) {}",
            "`T::Nope`: `T` has no associated type `Nope`".to_owned(),
        ),
        (
            "fn f[T: It + Jt](x: T::Item) {}",
            format!(
                "`T::Item`: several traits give `Item`: `It` for `T` and `Jt` for `T`; {several}"
            ),
        ),
    ] {
        let found = reports(&format!("{DECLS}{item}"));
        assert_eq!(found, [want], "{item}");
    }
}

#[test]
fn a_path_through_a_const_type_parameter_is_checked_against_its_bound() {
    for (item, want) in [
        (
            "fn f(const T: type, x: T::Item) {}",
            vec!["`T::Item`: `T` has no associated type `Item`"],
        ),
        (
            "fn f(const T: It) { let x: T::Nope; }",
            vec!["`T::Nope`: `T` has no associated type `Nope`"],
        ),
        (
            "fn f[T: It](x: T) { let y: Option(T::Nope) = Option::None; }",
            vec!["`T::Nope`: `T` has no associated type `Nope`"],
        ),
        (
            "fn f(const T: It, x: T::Item) -> bool { x }",
            vec!["`x`: expected `bool`, found `T::Item`"],
        ),
        // A call doesn't put its type in the signature yet, so the path
        // stays the callee's own, which nothing shows to be `bool`.
        (
            "fn g(const T: It) -> T::Item { loop {} } proc h() -> bool { g(R) }",
            vec!["`g(R)`: expected `bool`, found `T::Item`"],
        ),
        (
            "fn g(const T: It) -> T::Item { loop {} } proc h() { g(R).zzz(); }",
            vec!["`g(R).zzz()`: `T::Item` has no method `zzz`"],
        ),
    ] {
        assert_eq!(reports(&format!("{DECLS}{item}")), want, "{item}");
    }
}

#[test]
fn a_type_a_fn_builds_cant_name_an_associated_type_of_its_parameter_yet() {
    for path in ["T::Item", "<T as It>::Item"] {
        let source = format!(
            "{DECLS} fn W(const T: It) -> type {{ record {{ x: {path} }} }} \
             fn g(w: W(R)) -> bool {{ w.x }}"
        );
        let want = format!(
            "`{path}`: an associated type of a parameter isn't supported yet in a type a `fn` builds"
        );
        assert_eq!(reports(&source), vec![want], "{path}");
    }
}

#[test]
fn a_caller_meets_what_a_bound_fixes() {
    const ITEMS: &str = "const It = trait { const Item: type; fn item(&self) -> Self::Item; }; \
         const Sub = trait: It[Item = i64] {}; \
         const R = record {}; \
         impl It for R { const Item = bool; fn item(&self) -> bool { true } } \
         impl Sub for R {} ";
    let want = "`need`: `R` doesn't implement `It[Item = i64]`, which `S` requires here";
    for bound in ["It[Item = i64]", "Sub", "It[Item = i64] + It"] {
        let source = format!(
            "{ITEMS}fn need[S: {bound}](s: S) {{}} proc main() {{ let r = R{{}}; need(r) }}"
        );
        assert_eq!(reports(&source), vec![want], "{bound}");
    }
}

#[test]
fn a_constraint_is_read_through_a_sum_and_a_supertrait() {
    const ITEMS: &str = "const It = trait { const Item: type; fn item(&self) -> Self::Item; }; \
         const Sub = trait: It {}; \
         const Fixed = trait: It[Item = i64] {}; ";
    for routine in [
        "fn g[S: Sub + It[Item = i64]](s: &S) -> i64 { s.item() }",
        "fn g[S: Fixed](s: &S) -> i64 { s.item() }",
    ] {
        assert_eq!(
            reports(&format!("{ITEMS}{routine}")),
            Vec::<String>::new(),
            "{routine}"
        );
    }
}
