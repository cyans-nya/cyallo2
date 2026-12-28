//! Borrow checking, step 2 (`docs/borrow_check.md`, B0, B4): signatures.
//! The known holes must be rejected, each with the rule that closes it;
//! the rest must be accepted.

use super::borrows::{accepts, rejects};
use crate::common::{errors, load};

/// cve-rs's function, after Rust's #25860: it may assume `'b: 'a`,
/// which its first parameter implies.
const EXTEND: &str = "fn extend['a, 'b, T](u: &'a &'b (), v: &'b T) -> &'a T { v }\n";

#[test]
fn a_body_is_checked_against_its_signature() {
    // B1.7: a parameter returned for a lifetime it isn't known to outlive.
    rejects(
        "fn pick['a, 'b](x: &'a i64, y: &'b i64) -> &'a i64 { y }",
        &["`y`: lifetime may not live long enough: `'b` must outlive `'a`"],
    );
    // B1.7, B1.8's gap: an elided lifetime stored where another lives.
    rejects(
        "proc f(out: &mut Vec(&i64), x: &i64) { out.push(x) }",
        &["`out.push(x)`: lifetime may not live long enough: `'3` must outlive `'2`"],
    );
    // B4.7: what is behind a `&mut` is invariant.
    rejects(
        "proc f['a](x: &mut &'a i64, y: &i64) { x.* = y; }",
        &["`x.* = y`: lifetime may not live long enough: `'2` must outlive `'a`"],
    );
    // B1.4: a text literal lives for its body.
    rejects(
        "fn f(x: &utf8) -> &utf8 { \"hi\" }",
        &["`\"hi\"`: a text literal lives only as long as this body, so it can't outlive `'1`"],
    );
}

#[test]
fn known_facts_are_assumed() {
    // B4.3: written.
    accepts("fn pick['a, 'b: 'a](x: &'a i64, y: &'b i64) -> &'a i64 { y }");
    // B4.3: implied by `&'a &'b i64`.
    accepts("fn inner['a, 'b](x: &'a &'b i64) -> &'a i64 { x.* }");
    // B4.3: implied by a built type's field.
    accepts(
        "fn Holder('a, const T: type) -> type { record { r: &'a T } }\n\
         fn get['a, 'b](h: &'a Holder('b, i64)) -> &'a i64 { h.r }",
    );
}

#[test]
fn elision_follows_rusts_rules() {
    // B4.2, rule 2: the one input lifetime.
    accepts("fn f(x: &i64) -> &i64 { x }");
    // B4.2, rule 3: `self`'s.
    accepts(
        "fn Pair() -> type { record { a: i64, b: i64 } }\n\
         impl Pair() { fn a(&self, other: &i64) -> &i64 { &self.a } }",
    );
    // B4.2: no rule gives one.
    rejects(
        "fn f(x: &i64, y: &i64) -> &i64 { x }",
        &[
            "`fn f(x: &i64, y: &i64) -> &i64 { x }`: missing lifetime: elision gives the result's reference none, so it needs a name",
        ],
    );
}

#[test]
fn every_fact_assumed_is_proven_where_used() {
    // B0, B4.4: a call proves `'b: 'a`.
    rejects(
        &format!(
            "{EXTEND}proc bad['l, 's](unit: &'l &'l (), x: &'s i64, out: &mut Vec(&'l i64)) {{ out.push(extend(unit, x)) }}"
        ),
        &["`extend(unit, x)`: lifetime may not live long enough: `'s` must outlive `'l`"],
    );
    // B0, B4.5: so does making the routine a value, which fixes the
    // lifetimes that fact names.
    rejects(
        &format!(
            "{EXTEND}proc bad['l, 's](unit: &'l &'l (), x: &'s i64, out: &mut Vec(&'l i64)) {{ let f = extend; out.push(f(unit, x)) }}"
        ),
        &["`f(unit, x)`: lifetime may not live long enough: `'s` must outlive `'l`"],
    );
    // B4.5, #25860: a routine type leaves its lifetimes free, so the fact
    // can't be lost by coercing to one.
    rejects(
        &format!(
            "{EXTEND}proc bad['l, 's](unit: &'l &'l (), x: &'s i64, out: &mut Vec(&'l i64)) {{ let f: fn(&&(), &i64) -> &i64 = extend; out.push(f(unit, x)) }}"
        ),
        &[
            "`extend`: this routine isn't general enough for its type: it needs lifetimes related that the type leaves free",
            "`f(unit, x)`: lifetime may not live long enough: `'s` must outlive `'l`",
        ],
    );
    // B4.5: a routine whose signature has no facts is general.
    accepts(
        "fn same(v: &i64) -> &i64 { v }\n\
         proc ok(x: &i64) { let f: fn(&i64) -> &i64 = same; let y = f(x); }",
    );
}

#[test]
fn variance_is_computed_from_fields() {
    // B4.7: a record is covariant in a lifetime its fields only read.
    accepts(
        "fn Wrap('a) -> type { record { r: &'a i64 } }\n\
         fn shorten['a, 'b: 'a](w: Wrap('b)) -> Wrap('a) { w }",
    );
    rejects(
        "fn Wrap('a) -> type { record { r: &'a i64 } }\n\
         fn lengthen['a, 'b: 'a](w: Wrap('a)) -> Wrap('b) { w }",
        &["`w`: lifetime may not live long enough: `'a` must outlive `'b`"],
    );
    // B4.7: an object is invariant: it can be written through.
    rejects(
        "fn Obj('a) -> type { object { r: &'a i64 } }\n\
         fn shorten['a, 'b: 'a](w: Obj('b)) -> Obj('a) { w }",
        &["`w`: lifetime may not live long enough: `'a` must outlive `'b`"],
    );
}

#[test]
fn a_closure_type_is_bounded_by_an_elided_lifetime() {
    // Q45.5: in a result, elision gives the closure the one input
    // lifetime.
    accepts("fn adder(x: &i64) -> proc(i64) -> i64 { proc [x] |y: i64| -> i64 { x.* + y } }");
    // Q45.5: where elision gives none, it may borrow nothing.
    rejects(
        "fn adder(x: &i64, z: &i64) -> proc(i64) -> i64 { proc [x] |y: i64| -> i64 { x.* + y } }",
        &[
            "`proc [x] |y: i64| -> i64 { x.* + y }`: `'1` would have to outlive every lifetime: a `fn` or `proc` value here may borrow nothing",
        ],
    );
    // Q45.5: a parameter's has a lifetime of its own.
    accepts(
        "proc run(f: proc(i64)) { f(1i64) }\n\
         proc g() { let mut t = 0i64; run(proc [&mut t] |y: i64| { t = t + y; }); }",
    );
}

#[test]
fn a_closure_keeps_its_parameters_out_of_its_captures() {
    // B4.8: a parameter's lifetime is the caller's; it can't be stored
    // in what the closure captured.
    rejects(
        "proc f(out: &mut Vec(&i64)) { let g = proc [out] |x: &i64| { out.push(x) }; }",
        &["`out.push(x)`: lifetime may not live long enough: `'1` must outlive the captured `out`"],
    );
    accepts(
        "proc f(xs: &Vec(i64)) { let mut t = 0i64; let g = proc [&mut t, xs] || { t = t + 1i64; }; g(); }",
    );
}

#[test]
fn calls_keep_what_their_signatures_say() {
    // B4.4: the result borrows from the receiver only.
    accepts("fn first(v: &Vec(i64)) -> Option(&i64) { v.get(0usize) }");
    accepts(
        "proc f() { let mut w = Vec::new(); w.push(1i64); let a = w.get(0usize); let b = w.get(1usize); }",
    );
    // B4.4: two results of `&mut self` can't be held at once.
    rejects(
        "fn Counter() -> type { record { n: i64 } }\n\
         impl Counter() { fn get(&mut self) -> &mut i64 { &mut self.n } }\n\
         proc f(c: &mut Counter()) { let a = c.get(); let b = c.get(); a.* = 1i64; }",
        &["`c.get()`: `c.*` can't be borrowed as mutable more than once at a time"],
    );
}

#[test]
fn what_a_closure_needs_is_proven_where_it_is_made() {
    // B4.8: storing one capture in another needs the first to outlive
    // the second, which the creator must know.
    rejects(
        "proc f(out: &mut Vec(&i64), y: &i64) { let g = proc [out, y] || { out.push(y) }; }",
        &[
            "`proc [out, y] || { out.push(y) }`: lifetime may not live long enough: `'3` must outlive `'2`",
        ],
    );
    rejects(
        "proc f(out: &mut &i64, y: &i64) { let g = proc [out, y] || { out.* = y; }; }",
        &[
            "`proc [out, y] || { out.* = y; }`: lifetime may not live long enough: `'3` must outlive `'2`",
        ],
    );
    // B4.8: each region of a capture is its own, so only the one stored
    // into is needed.
    accepts(
        "proc f['a](out: &mut Vec(&'a i64), y: &'a i64) { let g = proc [out, y] || { out.push(y) }; g(); }",
    );
    accepts(
        "proc f(y: &i64) { let mut out = Vec::new(); let g = proc [&mut out, y] || { out.push(y) }; g(); }",
    );
}

/// A trait whose method relates nothing, and a type to implement it for.
const PICK: &str = "const Pick = trait { fn pick['a, 'b](x: &'a i64, y: &'b i64) -> &'a i64; };\n\
                    fn Unit() -> type { record { n: i64 } }\n";

#[test]
fn an_impl_method_knows_only_what_its_trait_gives() {
    // B4.6, #84591: a fact the trait's method doesn't give can't be
    // assumed, or a call through the trait would never prove it.
    rejects(
        &format!(
            "{PICK}impl Pick for Unit() {{ fn pick['a, 'b: 'a](x: &'a i64, y: &'b i64) -> &'a i64 {{ y }} }}"
        ),
        &[
            "`fn pick['a, 'b: 'a](x: &'a i64, y: &'b i64) -> &'a i64 { y }`: this `impl`'s method assumes `'b` outlives `'a`, which its trait's method doesn't give",
        ],
    );
    // B4.6: what the trait's method gives, written or implied, is known.
    accepts(
        "const Pick = trait { fn pick['a, 'b: 'a](x: &'a i64, y: &'b i64) -> &'a i64; };\n\
         fn Unit() -> type { record { n: i64 } }\n\
         impl Pick for Unit() { fn pick['a, 'b: 'a](x: &'a i64, y: &'b i64) -> &'a i64 { y } }",
    );
    accepts(
        "const Inner = trait { fn inner['a, 'b](x: &'a &'b i64) -> &'a i64; };\n\
         fn Unit() -> type { record { n: i64 } }\n\
         impl Inner for Unit() { fn inner['a, 'b](x: &'a &'b i64) -> &'a i64 { x.* } }",
    );
}

/// An `impl` that applies only where `'b: 'a`, and a routine that uses it
/// through a bound.
const FLUSH: &str = "fn Pair('a, 'b) -> type { record { out: &'a mut Vec(&'a i64), val: &'b i64 } }\n\
                     const Flush = trait { fn flush(self); };\n\
                     impl['a, 'b: 'a] Flush for Pair('a, 'b) { fn flush(self) { self.out.push(self.val) } }\n\
                     proc run[T: Flush](t: T) { t.flush() }\n";

#[test]
fn an_impl_chosen_through_a_bound_proves_its_header() {
    // B4.6: `Pair('l, 's)` meets `Flush` only where `'s: 'l`.
    rejects(
        &format!(
            "{FLUSH}proc bad['l, 's](out: &'l mut Vec(&'l i64), x: &'s i64) {{ let p: Pair('l, 's) = .{{ out: out, val: x }}; run(p) }}"
        ),
        &["`run(p)`: lifetime may not live long enough: `'s` must outlive `'l`"],
    );
    accepts(&format!(
        "{FLUSH}proc good['l, 's: 'l](out: &'l mut Vec(&'l i64), x: &'s i64) {{ let p: Pair('l, 's) = .{{ out: out, val: x }}; run(p) }}"
    ));
}

/// `Wrap(T)` implements `Flush` where `T` does.
const WRAP: &str = "fn Wrap(const T: type) -> type { record { inner: T } }\n\
                    impl[T: Flush] Flush for Wrap(T) { fn flush(self) { self.inner.flush() } }\n";

#[test]
fn an_impl_inside_an_impl_proves_its_header_too() {
    // B4.6: `Wrap(Pair('l, 's))` meets `Flush` through `Pair('l, 's)`'s
    // `impl`, which needs `'s: 'l`.
    rejects(
        &format!(
            "{FLUSH}{WRAP}proc bad['l, 's](out: &'l mut Vec(&'l i64), x: &'s i64) {{ let p: Pair('l, 's) = .{{ out: out, val: x }}; let w: Wrap(Pair('l, 's)) = .{{ inner: p }}; run(w) }}"
        ),
        &["`run(w)`: lifetime may not live long enough: `'s` must outlive `'l`"],
    );
    accepts(&format!(
        "{FLUSH}{WRAP}proc good['l, 's: 'l](out: &'l mut Vec(&'l i64), x: &'s i64) {{ let p: Pair('l, 's) = .{{ out: out, val: x }}; let w: Wrap(Pair('l, 's)) = .{{ inner: p }}; run(w) }}"
    ));
}

#[test]
fn a_generic_routine_made_a_value_proves_the_impls_it_was_given() {
    // B4.5, B4.6: `run` made a value fixes `T` to `Pair('l, 's)`, whose
    // `impl` needs `'s: 'l`.
    rejects(
        &format!(
            "{FLUSH}proc bad['l, 's](out: &'l mut Vec(&'l i64), x: &'s i64) {{ let p: Pair('l, 's) = .{{ out: out, val: x }}; let f = run; f(p) }}"
        ),
        &["`run`: lifetime may not live long enough: `'s` must outlive `'l`"],
    );
    // B4.6: and only that: `T`'s two lifetimes stay two.
    accepts(&format!(
        "{FLUSH}proc good['l, 's: 'l](out: &'l mut Vec(&'l i64), x: &'s i64) {{ let p: Pair('l, 's) = .{{ out: out, val: x }}; let f = run; f(p) }}"
    ));
}

#[test]
fn a_recursive_types_variance_counts_its_own_uses() {
    // B4.7: `'a` reaches itself under `&mut`, so it is invariant however
    // the recursion goes: directly, through another type, or through two.
    let direct =
        "fn N('a, 'b) -> type { record { val: &'a i64, kid: Option(&'b mut N('a, 'b)) } }\n";
    let mutual = "fn N('a, 'b) -> type { record { val: &'a i64, kid: Option(M('a, 'b)) } }\n\
                  fn M('a, 'b) -> type { record { back: Option(&'b mut N('a, 'b)) } }\n";
    let three = "fn N('a, 'b) -> type { record { val: &'a i64, kid: Option(M('a, 'b)) } }\n\
                 fn M('a, 'b) -> type { record { next: Option(L('a, 'b)) } }\n\
                 fn L('a, 'b) -> type { record { back: Option(&'b mut N('a, 'b)) } }\n";
    for types in [direct, mutual, three] {
        rejects(
            &format!("{types}fn f['x, 'y: 'x, 'b](n: N('y, 'b)) -> N('x, 'b) {{ n }}"),
            &["`n`: lifetime may not live long enough: `'x` must outlive `'y`"],
        );
    }
    // Through `&`, or by value, it stays covariant.
    let shared = "fn N('a, 'b) -> type { record { val: &'a i64, kid: Option(&'b N('a, 'b)) } }\n";
    let held = "fn N('a, 'b) -> type { record { val: &'a i64, kid: Option(M('a, 'b)) } }\n\
                fn M('a, 'b) -> type { record { back: Option(&'b N('a, 'b)) } }\n";
    for types in [shared, held] {
        accepts(&format!(
            "{types}fn f['x, 'y: 'x, 'b](n: N('y, 'b)) -> N('x, 'b) {{ n }}"
        ));
    }
}

#[test]
fn a_closures_body_knows_the_lifetimes_around_it() {
    // B4.8: `'a` in a closure is the routine's, however it is mentioned
    // and however deep the closure.
    let short = |body: &str| format!("fn f['a](r: &'a i64) -> &'a i64 {{ {body} }}");
    // The closure's own parameter isn't known to live that long.
    for body in [
        "let g = fn |v: &i64| { let y: &'a i64 = v; y }; let x = 1i64; g(&x)",
        "let g = fn |v: &i64| -> &'a i64 { v }; let x = 1i64; g(&x)",
        "let h = fn |u: &i64| { let g = fn |v: &i64| -> &'a i64 { v }; g(u) }; let x = 1i64; h(&x)",
    ] {
        let (program, _, mir) = load(&short(body));
        assert!(
            !errors(&program, &mir).is_empty(),
            "a reference to `x` escapes: {body}"
        );
    }
    // What it captures, or takes as `&'a`, does.
    for body in [
        "let g = fn || { let y: &'a i64 = r; y }; g()",
        "let g = fn |v: &'a i64| -> &'a i64 { v }; g(r)",
        "let h = fn || { let g = fn || -> &'a i64 { r }; g() }; h()",
    ] {
        accepts(&short(body));
    }
}

#[test]
fn a_declarations_lifetime_names_mean_nothing_where_it_is_used() {
    // B4.2: a caller's `'a` is not the `'a` of what it uses, so a borrow of
    // a local taken through any declaration may end with the local.
    let items = "fn pick['a](x: &'a i64) -> &'a i64 { x }\n\
                 fn W('a) -> type { record { r: &'a i64 } }\n\
                 fn E('a) -> type { enum { Some: &'a i64, None } }\n\
                 fn wrap['a](x: &'a i64) -> W('a) { W { r: x } }\n\
                 fn some['a](x: &'a i64) -> E('a) { E::Some(x) }\n\
                 const P = record { n: i64 };\n\
                 impl['a] P { fn give(&self, x: &'a i64) -> &'a i64 { x } fn new(x: &'a i64) -> &'a i64 { x } }\n";
    for body in [
        "let s = pick(&local);",
        "let g = pick; let s = g(&local);",
        "let p = P { n: 1 }; let s = p.give(&local);",
        "let s = P::new(&local);",
        "let g = P::new; let s = g(&local);",
        "let w = wrap(&local); let s = w.r;",
        "let w = W { r: &local }; let s = w.r;",
        "match some(&local) { E::Some(r) => { let s = r; }, E::None => {} }",
        "match E::Some(&local) { E::Some(r) => { let s = r; }, E::None => {} }",
    ] {
        accepts(&format!(
            "{items}proc f['a](keep: &'a i64) -> &'a i64 {{ let local = 3i64; {body} keep }}"
        ));
    }
    // What the value borrows is still followed.
    rejects(
        &format!(
            "{items}proc f() {{ let g = pick; let r; {{ let n = 3i64; r = g(&n); }} let _x = r.*; }}"
        ),
        &["`&n`: `n` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
}

/// A trait with an associated type, and its `impl` for `P('a)`, whose
/// `Item` is what `P` borrows.
const ITEMS: &str = "const It = trait { const Item: type; fn get(&self) -> Self::Item; };\n\
     fn P('a) -> type { record { r: &'a i64 } }\n\
     impl['a] It for P('a) { const Item = &'a i64; fn get(&self) -> Self::Item { self.r } }\n";

#[test]
fn an_associated_type_is_one_type_wherever_it_is_written() {
    // B4.10: the same base and name, by value and by reference, with a
    // lifetime parameter before the base's.
    accepts(&format!(
        "{ITEMS}fn keep[I: It](x: I::Item) -> I::Item {{ x }}\n\
         fn keepr[I: It](x: &I::Item) -> &I::Item {{ x }}\n\
         fn late['a, I: It](x: I::Item) -> I::Item {{ x }}\n\
         fn first[I: It](i: &I) -> I::Item {{ i.get() }}\n\
         proc f() {{ let n = 3i64; let p = P {{ r: &n }}; let r = first(&p); let _x = r.*; \
         let s = keep::[P('_)](&n); let _y = s.*; }}"
    ));
    // B4.10: what a call gives back is still followed.
    for call in [
        "r = keep::[P('_)](&n);",
        "let p = P { r: &n }; r = first(&p);",
        "let p = P { r: &n }; r = p.get();",
    ] {
        rejects(
            &format!(
                "{ITEMS}fn keep[I: It](x: I::Item) -> I::Item {{ x }}\n\
                 fn first[I: It](i: &I) -> I::Item {{ i.get() }}\n\
                 proc f() {{ let r; {{ let n = 3i64; {call} }} let _x = r.*; }}"
            ),
            &[
                "`&n`: `n` doesn't live long enough: it is still borrowed where it goes out of scope",
            ],
        );
    }
}

#[test]
fn an_associated_type_that_is_known_keeps_its_lifetimes() {
    // B4.10: from the `impl` being written, or from a bound.
    rejects(
        "const It = trait { const Item: type; fn get(&self, x: &i64) -> Self::Item; };\n\
         fn P('a) -> type { record { r: &'a i64 } }\n\
         impl['a] It for P('a) { const Item = &'a i64; fn get(&self, x: &i64) -> Self::Item { x } }",
        &["`x`: lifetime may not live long enough: `'2` must outlive `'a`"],
    );
    rejects(
        &format!("{ITEMS}fn f['a, I: It[Item = &'a i64]](x: I::Item, y: &i64) -> I::Item {{ y }}"),
        &["`y`: lifetime may not live long enough: `'1` must outlive `'a`"],
    );
    accepts(&format!(
        "{ITEMS}fn f['a, I: It[Item = &'a i64]](x: I::Item) -> &'a i64 {{ x }}"
    ));
}

#[test]
fn a_body_knows_nothing_of_what_a_type_parameter_borrows() {
    const OUTLIVES: &str = "would have to outlive every lifetime: a `fn` or `proc` value here may \
                            borrow nothing";
    // B4.3: a closure handed out would carry what `T` borrows with it.
    rejects(
        "proc hide[T](x: T) -> proc() { proc [x] || { let y = x; } }",
        &[&format!("`proc [x] || {{ let y = x; }}`: `T` {OUTLIVES}")],
    );
    // B4.10: nor of an associated type, through a local either.
    let item = "const It = trait { const Item: type; };\n";
    rejects(
        &format!("{item}fn f[I: It](x: I::Item) -> proc() {{ let y = x; proc [y] || {{ y; }} }}"),
        &[&format!(
            "`proc [y] || {{ y; }}`: an associated type {OUTLIVES}"
        )],
    );
    // A trait object's bound asks the same of the value it erases.
    rejects(
        "const Tr = trait { fn get(&self) -> i64; };\n\
         fn f['a, T: Tr](x: T, w: &'a i64) { let d: &dyn Tr + 'a = &x; }",
        &["`&x`: lifetime may not live long enough: `T` must outlive `'a`"],
    );
    // Q33.4: `T: Owned` borrows nothing.
    accepts(
        "use core::marker::Owned;\n\
         proc hide[T: Owned](x: T) -> proc() { proc [x] || { let y = x; } }",
    );
    // What only moves a `T` about, or reaches it through a reference that
    // implies `T: 'a`, asks nothing of it.
    accepts("fn keep['a, T](x: &'a T) -> &'a T { let y = x; y }");
    accepts("fn pass[T](x: T) -> T { let y = x; let z = (y, 1); z.0 }");
}

/// Traits with an associated `const`, and a type that gives one borrowing.
const CONSTRAINED: &str = "const It = trait { const Item: type; fn item(&self) -> Self::Item;\n\
         fn put(&self, x: Self::Item); };\n\
     const Sub = trait: It {};\n\
     fn H('a) -> type { record { r: &'a i64 } }\n\
     impl['b] It for H('b) {\n\
         const Item = &'b i64;\n\
         fn item(&self) -> &'b i64 { self.r }\n\
         fn put(&self, x: &'b i64) {}\n\
     }\n\
     fn need['a, S: It[Item = &'a i64]](s: &S) -> &'a i64 { s.item() }\n";

#[test]
fn a_bound_s_constraint_gives_a_call_its_lifetimes() {
    for body in [
        "fn g['a, I: It[Item = &'a i64]](i: &I) -> &'a i64 { i.item() }",
        "fn g['a, I: It[Item = &'a i64]](i: &I) -> &'a i64 { let y: I::Item = i.item(); y }",
        "fn g['a, I: It[Item = &'a i64]](i: &I) -> I::Item { It::item(i) }",
        "fn g['a, I: It[Item = &'a i64]](i: &I) -> &'a i64 { I::item(i) }",
        "fn g['a, I: It[Item = &'a i64]](i: &I) -> &'a i64 { need(i) }",
        "fn t[J: It](j: &J) -> J::Item { j.item() }\n\
         fn g['a, I: It[Item = &'a i64]](i: &I) -> &'a i64 { t(i) }",
        "fn g['a, S: Sub + It[Item = &'a i64]](s: &S) -> &'a i64 { s.item() }",
        "fn g['a, I: It[Item = &'a i64]](i: I, x: &'a i64) { i.put(x); It::put(&i, x) }",
        "fn g['s](h: &H('s)) -> &'s i64 { need(h) }",
    ] {
        accepts(&format!("{CONSTRAINED}{body}"));
    }
}

#[test]
fn a_bound_s_constraint_is_no_other_lifetime() {
    const SHORT: &str = "lifetime may not live long enough:";
    for (body, problem) in [
        (
            "fn g['a, 'b, I: It[Item = &'a i64]](i: &I) -> &'b i64 { i.item() }",
            format!("`i.item()`: {SHORT} `'a` must outlive `'b`"),
        ),
        (
            "fn g['a, I: It[Item = &'a i64]](i: I, x: &i64) { i.put(x) }",
            format!("`i.put(x)`: {SHORT} `'1` must outlive `'a`"),
        ),
        (
            "fn g['a, I: It[Item = &'a i64]](i: I, x: &i64) { It::put(&i, x) }",
            format!("`It::put(&i, x)`: {SHORT} `'1` must outlive `'a`"),
        ),
        (
            "fn g['s, 't](h: &H('s), w: &'t i64) -> &'t i64 { need(h) }",
            format!("`need(h)`: {SHORT} `'s` must outlive `'t`"),
        ),
        (
            "fn g['b, 'c, I: It[Item = &'b i64]](i: &I) -> &'c i64 { need(i) }",
            format!("`need(i)`: {SHORT} `'b` must outlive `'c`"),
        ),
        // Nothing shows what `S` gives, so it may borrow nothing.
        (
            "fn make['a, S: It[Item = &'a i64]](x: &'a i64) -> &'a i64 { x }\n\
             fn g['s, 't](w: &'t i64) -> &'t i64 { make::['_, H('s)](w) }",
            "`make::['_, H('s)](w)`: `'t` would have to outlive every lifetime: a `fn` or `proc` \
             value here may borrow nothing"
                .to_owned(),
        ),
    ] {
        rejects(&format!("{CONSTRAINED}{body}"), &[&problem]);
    }
}
