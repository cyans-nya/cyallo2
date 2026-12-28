//! What a trait `impl` owes its trait.

use super::*;

fn reports(source: &str) -> Vec<String> {
    let (program, analysis) = check(source);
    errors(&program, &analysis)
}

fn accepts(source: &str) {
    assert_eq!(reports(source), Vec::<String>::new(), "{source}");
}

/// The messages alone, without what each is reported at.
fn messages(source: &str) -> Vec<String> {
    reports(source)
        .iter()
        .map(|r| {
            r.rsplit_once("`: ")
                .map_or(r.as_str(), |(_, m)| m)
                .to_owned()
        })
        .collect()
}

const TRAIT: &str = "const A = trait { const I: type; \
     fn a(&self, x: i64) -> i64; \
     fn b[U](self, u: U) -> (Self::I, U); \
     fn d(&self) {} }; \
     const R = record {};";

fn implementing(members: &str) -> String {
    format!("{TRAIT} impl A for R {{ {members} }} proc main() {{}}")
}

const I: &str = "const I = i64;";
const A: &str = "fn a(&self, x: i64) -> i64 { x }";
const B: &str = "fn b[V](self, v: V) -> (i64, V) { (0, v) }";

#[test]
fn an_impl_has_each_member_with_no_default_and_no_other() {
    accepts(&implementing(&format!("{I} {A} {B}")));
    accepts(&implementing(&format!("{I} {A} {B} fn d(&self) {{}}")));
    for (members, lacking) in [(&[A, B], "I"), (&[I, B], "a"), (&[I, A], "b")] {
        assert_eq!(
            messages(&implementing(&members.join(" "))),
            [format!(
                "this `impl` lacks `{lacking}`, which its trait has no default for"
            )]
        );
    }
    for extra in ["fn e(&self) {}", "const J = i64;"] {
        let name = if extra.starts_with("fn") { "e" } else { "J" };
        assert_eq!(
            messages(&implementing(&format!("{I} {A} {B} {extra}"))),
            [format!("`A` has no member `{name}`")]
        );
    }
}

#[test]
fn a_member_takes_and_gives_what_the_trait_declares() {
    for wrong in [
        "fn a(&self, x: i64) -> bool { true }",
        "fn a(&self, x: u8) -> i64 { 0 }",
        "fn a(&self) -> i64 { 0 }",
        "fn a(&self, x: i64, y: i64) -> i64 { 0 }",
        "fn a(self, x: i64) -> i64 { x }",
        "fn a(&mut self, x: i64) -> i64 { x }",
        "fn a[U](&self, x: i64) -> i64 { x }",
    ] {
        assert_eq!(
            messages(&implementing(&format!("{I} {wrong} {B}"))),
            ["`a` doesn't have the signature `A` declares"],
            "{wrong}"
        );
    }
    // The same written another way.
    for same in [
        "fn a(self: &Self, y: i64) -> i64 { y }",
        "fn a(self: &R, y: i64) -> i64 { y }",
    ] {
        accepts(&implementing(&format!("{I} {same} {B}")));
    }
}

#[test]
fn a_members_own_parameters_are_matched_by_position() {
    let taking = |member: &str| {
        format!(
            "const A = trait {{ fn a[N: usize, K: usize](&self, x: [N]u8, y: [K]u8); }}; \
             const R = record {{}}; impl A for R {{ {member} }} proc main() {{}}"
        )
    };
    accepts(&taking(
        "fn a[M: usize, L: usize](&self, x: [M]u8, y: [L]u8) {}",
    ));
    for wrong in [
        "fn a[N: usize, K: usize](&self, x: [K]u8, y: [N]u8) {}",
        "fn a[N: usize, K: usize](&self, x: [3]u8, y: [K]u8) {}",
        "fn a[N: usize, K: usize](&self, x: [N]u8, y: [N]u8) {}",
    ] {
        assert_eq!(reports(&taking(wrong)).len(), 1, "{wrong}");
    }
}

#[test]
fn an_impl_meets_its_traits_supertraits_and_item_bounds() {
    const BASE: &str = "const A = trait {}; const R = record {}; const S = record {};";
    for (traits, unmet) in [
        ("const B = trait: A {}; impl B for R {}", "A"),
        ("const B = trait: Copy {}; impl B for R {}", "Copy"),
        (
            "const B = trait: A {}; const C = trait: B {}; impl B for R {} impl C for R {}",
            "A",
        ),
        (
            "const It = trait { const Item: A; }; impl It for S { const Item = R; }",
            "A",
        ),
        (
            "const It = trait { const Item: Copy; }; impl It for S { const Item = R; }",
            "Copy",
        ),
        (
            "fn G(const T: type) -> constraint { trait { fn g(x: T); } } \
             fn H(const T: type) -> constraint { trait: G(T) {} } \
             impl G(u8) for R { fn g(x: u8) {} } impl H(i64) for R {}",
            "G(i64)",
        ),
    ] {
        let source = format!("{BASE} {traits} proc main() {{}}");
        let found = messages(&source);
        let wanted = format!("`R` doesn't implement `{unmet}`");
        assert!(!found.is_empty(), "{source}");
        assert!(found.iter().all(|m| *m == wanted), "{source}: {found:?}");
    }
    for met in [
        "const B = trait: A {}; impl A for R {} impl B for R {}",
        "const It = trait { const Item: A; }; impl A for R {} impl It for S { const Item = R; }",
        "const It = trait { const Item: Copy; }; impl It for S { const Item = i64; }",
        "fn G(const T: type) -> constraint { trait { fn g(x: T); } } \
         fn H(const T: type) -> constraint { trait: G(T) {} } \
         impl G(i64) for R { fn g(x: i64) {} } impl H(i64) for R {}",
    ] {
        accepts(&format!("{BASE} {met} proc main() {{}}"));
    }
}

#[test]
fn an_associated_type_built_with_a_lifetime_is_that_type() {
    // A value can't write `'a`; it is elided, and the type still meets the
    // trait's bound through the `impl` for it.
    let source = |args: &str| {
        format!(
            "fn W('a, const T: type) -> type {{ record {{ r: &'a T }} }} \
             const A = trait {{}}; impl['a, T] A for W('a, T) {{}} \
             const It = trait {{ const Item: A; }}; \
             impl['a, T] It for &'a T {{ const Item = W({args}); }} proc main() {{}}"
        )
    };
    accepts(&source("T"));
    for wrong in ["", "T, T"] {
        assert!(!reports(&source(wrong)).is_empty(), "{wrong:?}");
    }
}

#[test]
fn an_associated_type_a_body_cant_see_into_is_only_itself() {
    const IT: &str = "const It = trait { const Item: type; fn item(&self) -> Self::Item; };";
    for same in [
        "fn f[I: It](i: &I) -> I::Item { i.item() }",
        "fn f[I: It](i: &I, x: I::Item) -> I::Item { let y: I::Item = x; y }",
        "fn f[I: It](i: &I) -> I::Item { i.item() } \
         fn g[J: It](j: &J) -> J::Item { f(j) }",
    ] {
        accepts(&format!("{IT} {same} proc main() {{}}"));
    }
    for other in [
        "fn f[I: It](i: &I) -> i64 { i.item() }",
        "fn f[I: It](i: &I) -> I::Item { 5 }",
        "fn f[I: It](i: &I) -> (I::Item, bool) { (i.item(), i.item()) }",
        "fn f[I: It, J: It](i: &I, j: &J) -> I::Item { j.item() }",
        "fn g(x: i64) {} fn f[I: It](i: &I) { g(i.item()) }",
    ] {
        let source = format!("{IT} {other} proc main() {{}}");
        assert_eq!(reports(&source).len(), 1, "{source}");
    }
}

#[test]
fn a_generic_call_gives_an_associated_type_its_argument_s() {
    const DECLS: &str = "const It = trait { const Item: type; fn item(&self) -> Self::Item; };
         const S = record {};
         impl It for S { const Item = bool; fn item(&self) -> bool { true } }
         fn first[I: It](i: &I) -> I::Item { i.item() }
         fn give[I: It](x: I::Item, i: &I) {}";
    // The argument may come before the one that says what `I` is.
    for right in ["let b: bool = first(&S{});", "give(true, &S{});"] {
        accepts(&format!("{DECLS} proc main() {{ {right} }}"));
    }
    for wrong in ["let n: i64 = first(&S{});", "give(5, &S{});"] {
        let source = format!("{DECLS} proc main() {{ {wrong} }}");
        assert_eq!(reports(&source).len(), 1, "{source}");
    }
}

#[test]
fn a_literal_nothing_fixes_is_held_to_bounds_as_its_default() {
    // By a routine's bound and an `impl`'s own, at any depth.
    const DECLS: &str = "const Show = trait { fn show(&self) -> i64; };
         fn Wrap(const T: type) -> type { record { v: T } }
         const Foo = trait { fn foo(&self) -> i64; };
         impl[T: Show] Foo for Wrap(T) { fn foo(&self) -> i64 { self.v.show() } }
         fn need[U: Foo](u: &U) {}
         fn show[U: Show](u: U) {}
         fn wrap[T](x: T) -> Wrap(T) { .{ v: x } }";
    let uses = [
        "show(5);",
        "let n = 5; need(&wrap(n));",
        "need(&wrap(wrap(5)));",
        "let w = wrap(5); w.foo();",
        "Wrap{ v: 5 }.foo();",
    ];
    for (literal, shown) in [("5", "i64"), ("1.5", "f64")] {
        for used in uses {
            let used = used.replace('5', literal);
            let good = format!(
                "{DECLS} impl Show for {shown} {{ fn show(&self) -> i64 {{ 1 }} }} \
                 impl[T: Show] Show for Wrap(T) {{ fn show(&self) -> i64 {{ 2 }} }} \
                 proc main() {{ {used} }}"
            );
            accepts(&good);
            let bad = format!(
                "{DECLS} impl Show for bool {{ fn show(&self) -> i64 {{ 1 }} }} proc main() {{ {used} }}"
            );
            assert!(!reports(&bad).is_empty(), "{bad}");
        }
    }
}

#[test]
fn a_copy_type_s_every_part_is_copy() {
    // A record's fields and an enum's payloads, named or built by a call.
    const DECLS: &str = "const Own = record { n: i64 };
         const Ok = record { n: i64 };
         impl Copy for Ok {}";
    for shape in [
        "record { a: X }",
        "enum { A: X, B }",
        "enum { A, B: (bool, X) }",
    ] {
        for part in ["X", "(i64, X)", "[2]X", "(bool, [1](X, i8))"] {
            for (held, copy) in [("Own", false), ("Ok", true)] {
                let shape = shape.replace('X', &part.replace('X', held));
                let source =
                    format!("{DECLS} const E = {shape}; impl Copy for E {{}} proc main() {{}}");
                if copy {
                    accepts(&source);
                } else {
                    assert_eq!(reports(&source).len(), 1, "{source}");
                }
            }
        }
    }
}

#[test]
fn a_bound_gives_its_trait_for_its_own_arguments_only() {
    const DECLS: &str = "fn Base(const X: type) -> constraint { trait { fn b(&self) -> X; } }
         fn Sub(const X: type) -> constraint { trait: Base(X) { const Item: type; } }
         fn need[U: Base(i64)](u: &U) {}";
    // By the bound itself, through a supertrait, and under a constraint.
    for (bound, right) in [("Base", "i64"), ("Sub", "i64")] {
        for constraint in ["", "[Item = bool]"] {
            if bound == "Base" && !constraint.is_empty() {
                continue;
            }
            for held in [right, "bool", "i32", "(i64,)"] {
                let source = format!(
                    "{DECLS} fn f[T: {bound}({held}){constraint}](t: &T) {{ need(t) }} proc main() {{}}"
                );
                if held == right {
                    accepts(&source);
                } else {
                    assert_eq!(reports(&source).len(), 1, "{source}");
                }
            }
        }
    }
}

#[test]
fn an_operator_takes_only_the_types_it_is_built_for() {
    // A type named before and after the operator sees it, over every
    // built-in operator, unary, binary, shift and compound.
    const DECLS: &str = "const R = record { n: i64 };";
    let binary = ["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>"];
    for op in binary {
        let bits = matches!(op, "&" | "|" | "^" | "<<" | ">>");
        for (value, takes) in [
            ("1", true),
            ("1u8", true),
            ("-2i64", true),
            ("1.5", !bits),
            ("1.5f32", !bits),
            ("\"x\"", false),
            ("R { n: 1 }", false),
        ] {
            for source in [
                format!("{DECLS} proc main() {{ let a = {value}; let b = a {op} a; }}"),
                format!("{DECLS} proc main() {{ let mut a = {value}; a {op}= {value}; }}"),
            ] {
                let found = reports(&source);
                // An untyped `let mut` has a report of its own.
                let refused = found.iter().any(|r| !r.contains("nothing fixes"));
                assert_eq!(!refused, takes, "{source}: {found:?}");
            }
        }
    }
    for (source, takes) in [
        ("let a = 1u64; let b = a << 3u8;", true),
        ("let a = 1; let b = a << 1.5;", false),
        ("let a = 1; let b = 1 >> R { n: 1 };", false),
        ("let a = 1; let b = -a; let c: i8 = a;", true),
        ("let a = 1; let b = -a; let c: u32 = a;", false),
        ("let a = 1; let b = -(a + a); let c: usize = b;", false),
        ("let a = 1.5; let b = -a; let c: f32 = a;", true),
        ("let a = !1.5;", false),
        // A literal's variable is judged on the type it ends as.
        ("let a = 1; let b = a << 2; let c: f64 = a;", false),
        ("let a = 1; let b = 1 << a; let c: f64 = a;", false),
        ("let a = 1; let b = a & a; let c: f32 = a;", false),
        ("let a = 1; let b = !a; let c: f64 = a;", false),
        ("let mut a = 1; a |= 2; let c: f64 = a;", false),
        ("let a = 1; let b = a + a; let c: f64 = a;", true),
        ("let a = 1; let b = a << 2; let c: u8 = a;", true),
    ] {
        let source = format!("{DECLS} proc main() {{ {source} }}");
        assert_eq!(
            reports(&source).is_empty(),
            takes,
            "{source}: {:?}",
            reports(&source)
        );
    }
    // A closure's parameter is fixed only by the call, after the operator.
    for op in binary {
        let source = format!(
            "{DECLS} proc main() {{ let f = fn |a| {{ let x = a {op} a; }}; f(R {{ n: 1 }}); }}"
        );
        assert!(!reports(&source).is_empty(), "{source}");
    }
}

#[test]
fn a_bound_is_checked_for_a_string_literal_nothing_else_types() {
    const DECLS: &str = "const Tr = trait { fn n(&self) -> i64; }; \
         impl Tr for bool { fn n(&self) -> i64 { 1 } } \
         fn g[T: Tr](x: T) -> i64 { x.n() } ";
    for body in ["g(\"s\")", "let s = \"s\"; g(s)"] {
        let (program, analysis) = check(&format!("{DECLS} fn h() -> i64 {{ {body} }}"));
        let found = errors(&program, &analysis);
        let problem = "`&utf8` doesn't implement `Tr`, which `T` requires here";
        assert!(
            found.len() == 1 && found[0].ends_with(problem),
            "{body}: {found:?}"
        );
    }
}

/// A type written in a body means what the same one in the signature does.
#[test]
fn self_in_a_body_is_the_type_of_the_impl() {
    let (program, analysis) = check(
        "fn Box1(const T: type) -> type { record { a: T } }
         fn id[T](x: T) -> T { x }
         const Copied = trait { fn copied(self) -> Self { let x: Self = self; x } };
         impl[T] Box1(T) {
             fn get(self) -> T {
                 let held: Self = self;
                 let same = fn |b: Self| -> Self { b };
                 id::[Self](same(held)).a
             }
             fn wrap(self) -> Option(Self) { id::[Option(Self)](Option::Some(self)) }
         }",
    );
    assert_eq!(errors(&program, &analysis), [""; 0]);
}
