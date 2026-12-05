//! Borrow checking, B4.6: wherever an `impl` is chosen, what its header
//! writes and its self type implies is proven, with the lifetimes of the
//! type it is chosen for. Each case is rejected where `'s: 'l` isn't
//! known and accepted where it is.

use cyallo_air::{MemoryLoader, Options, analyze, load_with_core};
use cyallo_mir::build;

use super::borrows::{accepts, rejects};
use crate::common::{air_errors, errors};

/// A type with two lifetimes and an `impl` that applies only where the
/// second outlives the first.
const PAIR: &str = "fn Pair('a, 'b) -> type { record { out: &'a mut Vec(&'a i64), val: &'b i64 } }\n\
                    const Flush = trait { fn flush(self); };\n\
                    impl['a, 'b: 'a] Flush for Pair('a, 'b) { fn flush(self) { self.out.push(self.val) } }\n\
                    fn Unit() -> type { record { n: i64 } }\n";

/// Asserts that `body`, after `items`, is rejected with `'s` outliving
/// `'l` needed at `at`, and accepted where that is known.
fn needs_fact(items: &str, body: &str, at: &str) {
    let make = "let p: Pair('l, 's) = .{ out: out, val: x };";
    rejects(
        &format!(
            "{PAIR}{items}proc bad['l, 's](out: &'l mut Vec(&'l i64), x: &'s i64) {{ {make} {body} }}"
        ),
        &[&format!(
            "`{at}`: lifetime may not live long enough: `'s` must outlive `'l`"
        )],
    );
    accepts(&format!(
        "{PAIR}{items}proc good['l, 's: 'l](out: &'l mut Vec(&'l i64), x: &'s i64) {{ {make} {body} }}"
    ));
}

#[test]
fn a_generic_methods_bounds_are_met_and_proven() {
    // B4.6: a method's own type parameter, through its bound.
    let go = "impl Unit() { proc go[T: Flush](&self, t: T) { t.flush() } }\n";
    needs_fact(go, "let u: Unit() = .{ n: 0i64 }; u.go(p)", "u.go(p)");
    // And as an associated path.
    needs_fact(
        go,
        "let u: Unit() = .{ n: 0i64 }; Unit::go(&u, p)",
        "Unit::go(&u, p)",
    );
}

#[test]
fn a_trait_member_called_by_path_proves_its_impl() {
    // B4.6: `Self` comes from the argument.
    needs_fact("", "Flush::flush(p)", "Flush::flush(p)");
}

#[test]
fn a_method_proves_the_impls_its_impl_needs() {
    // B4.6: `Wrap(T)`'s method is there only where `T: Flush`.
    needs_fact(
        "fn Wrap(const T: type) -> type { record { inner: T } }\n\
         impl[T: Flush] Wrap(T) { fn go(self) { self.inner.flush() } }\n",
        "let w: Wrap(Pair('l, 's)) = .{ inner: p }; w.go()",
        "w.go()",
    );
}

#[test]
fn an_operator_proves_its_impl() {
    // B4.6: `-p` chooses `Neg`'s `impl` for `p`'s type.
    needs_fact(
        "use core::ops::Neg;\n\
         impl['a, 'b: 'a] Neg for Pair('a, 'b) { const Output = i64; fn neg(self) -> i64 { 0i64 } }\n",
        "let n = -p;",
        "-p",
    );
    // B4.6: `p[i]` chooses `Index(i64)`'s.
    needs_fact(
        "use core::ops::Index;\n\
         impl['a, 'b: 'a] Index(i64) for Pair('a, 'b) { const Output = i64; fn index(&self, i: i64) -> &i64 { self.val } }\n",
        "let v = p[0i64];",
        "p[0i64]",
    );
}

#[test]
fn a_for_loop_proves_its_iterators_impl() {
    // B4.6: `for` chooses `IntoIterator`'s blanket `impl`, which needs
    // `Iterator`'s for `Pair('l, 's)`, then calls its `next`.
    // Each of them is the `impl`'s member, not the trait's (B4.6).
    needs_fact(
        "impl['a, 'b: 'a] Iterator for Pair('a, 'b) { const Item = i64; fn next(&mut self) -> Option(i64) { None } }\n",
        "for i in p { }",
        // The generated `into_iter` call has the span of what is iterated.
        "p",
    );
}

#[test]
fn a_bound_proves_its_supertraits_impls() {
    // B4.6: code generic over `Sub` may call `Base`'s members.
    needs_fact(
        "const Base = trait { fn base(&self) -> i64; };\n\
         const Sub = trait: Base { fn sub(&self) -> i64; };\n\
         impl['a, 'b: 'a] Base for Pair('a, 'b) { fn base(&self) -> i64 { 0i64 } }\n\
         impl['a, 'b] Sub for Pair('a, 'b) { fn sub(&self) -> i64 { 1i64 } }\n\
         fn use_sub[T: Sub](t: &T) -> i64 { t.base() }\n",
        "let n = use_sub(&p);",
        "use_sub(&p)",
    );
}

#[test]
fn a_reference_receiver_is_a_reference_to_self() {
    // `&self` is `&Self`, `Self` being the `impl`'s self type; it once
    // read as `&&Self`, and `Pair('l, 's)` then needed `'l: 's`.
    for receiver in ["&self", "&mut self"] {
        accepts(&format!(
            "{PAIR}impl['a, 'b] Pair('a, 'b) {{ fn m({receiver}) {{ }} }}\n\
             proc f['l, 's](out: &'l mut Vec(&'l i64), x: &'s i64) {{ let mut p: Pair('l, 's) = .{{ out: out, val: x }}; p.m(); }}"
        ));
    }
}

#[test]
fn a_drop_impls_header_must_follow_from_its_type() {
    // B4.6: a value is dropped wherever it ends, even in code generic
    // over it, where nothing proves the header; so the type must imply it.
    rejects(
        "use core::ops::Drop;\n\
         fn Two('a, 'b) -> type { record { x: &'a i64, y: &'b i64 } }\n\
         impl['a, 'b: 'a] Drop for Two('a, 'b) { proc drop(&mut self) { } }\n",
        &[
            "`proc drop(&mut self) { }`: this `Drop` impl assumes `'b` outlives `'a`, which its type doesn't imply",
        ],
    );
    // `&'a &'b i64` implies `'b: 'a`, and the body may use it.
    accepts(
        "use core::ops::Drop;\n\
         fn Nest('a, 'b) -> type { record { r: &'a &'b i64, out: &'a mut Vec(&'a i64) } }\n\
         impl['a, 'b: 'a] Drop for Nest('a, 'b) { proc drop(&mut self) { self.out.push(*self.r) } }\n\
         proc f['l, 's: 'l](out: &'l mut Vec(&'l i64), x: &'l &'s i64) { let n: Nest('l, 's) = .{ r: x, out: out }; }",
    );
}

#[test]
fn a_drop_impls_body_knows_its_header() {
    // Its body once read `&mut self` as `&mut &mut Self`, and `'a` then
    // had to outlive every lifetime. Rejected for the header alone.
    rejects(
        "use core::ops::Drop;\n\
         fn Pair('a, 'b) -> type { record { out: &'a mut Vec(&'a i64), val: &'b i64 } }\n\
         impl['a, 'b: 'a] Drop for Pair('a, 'b) { proc drop(&mut self) { self.out.push(self.val) } }\n",
        &[
            "`proc drop(&mut self) { self.out.push(self.val) }`: this `Drop` impl assumes `'b` outlives `'a`, which its type doesn't imply",
        ],
    );
}

#[test]
fn every_operator_proves_its_impl() {
    // B4.6: a binary operator, a comparison and a compound assignment,
    // each through its own trait.
    needs_fact(
        "use core::ops::Add;\n\
         impl['a, 'b: 'a] Add(i64) for Pair('a, 'b) { const Output = i64; fn add(self, r: i64) -> i64 { r } }\n",
        "let n = p + 1i64;",
        "+ 1i64",
    );
    needs_fact(
        "use core::cmp::PartialEq;\n\
         impl['a, 'b: 'a] PartialEq for Pair('a, 'b) { fn eq(&self, o: &Self) -> bool { true } }\n",
        "let b = p == p;",
        "== p",
    );
    needs_fact(
        "use core::ops::AddAssign;\n\
         impl['a, 'b: 'a] AddAssign(i64) for Pair('a, 'b) { fn add_assign(&mut self, r: i64) { } }\n",
        "let mut q = p; q += 1i64;",
        "q += 1i64",
    );
}

#[test]
fn a_question_mark_proves_its_impl() {
    // B4.6: `p?` chooses `Try`'s `impl` for `p`'s type.
    needs_fact(
        "use core::ops::{Try, ControlFlow};\n\
         impl['a, 'b: 'a] Try for Pair('a, 'b) { const Output = i64; const Residual = i64; fn branch(self) -> ControlFlow(i64, i64) { ControlFlow::Continue(0i64) } }\n",
        "let n = p?;",
        "p?",
    );
}

#[test]
fn a_coercion_to_dyn_needs_its_impls_header() {
    // B4.6: `&p` as `&dyn Flush` chooses `Flush`'s `impl` for
    // `Pair('l, 's)`, which holds only where `'s: 'l`; once the type is
    // erased nothing is left to prove it, so the coercion is rejected.
    // Today AIR has no coercion to `dyn`, and rejects it as a mismatch:
    // when that coercion is built, it must record the `impl` it chooses
    // and the borrow checker prove its header there, or this fails.
    let source = format!(
        "use core::vec::Vec;\n{PAIR}\
         const Flushes = trait {{ fn flushes(&self); }};\n\
         impl['a, 'b: 'a] Flushes for Pair('a, 'b) {{ fn flushes(&self) {{ }} }}\n\
         proc bad['l, 's](out: &'l mut Vec(&'l i64), x: &'s i64) {{\n\
             let p: Pair('l, 's) = .{{ out: out, val: x }};\n\
             let d: &dyn Flushes = &p;\n\
             d.flushes();\n\
         }}\n"
    );
    let loader = MemoryLoader::new().file("main.ya", source.as_str());
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    let rejected = if air_errors(&program, &analysis).is_empty() {
        let mir = build(&program, &analysis).expect("MIR builds");
        !errors(&program, &mir).is_empty()
    } else {
        true
    };
    assert!(rejected, "`bad`'s coercion to `dyn` was accepted");
}
