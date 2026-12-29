//! Borrow checking, step 1 (`docs/borrow_check.md`, B1–B3): what must be
//! rejected, with the rule each case exercises, and what must be
//! accepted.

use crate::common::{air_errors, errors, load};

/// The MIR problems for `source`, which must have no analysis problem.
fn problems(source: &str) -> Vec<String> {
    let source = format!("use core::collections::Vec;\nuse core::option::Option;\n{source}");
    let (program, analysis, mir) = load(&source);
    assert_eq!(air_errors(&program, &analysis), Vec::<String>::new());
    errors(&program, &mir)
}

/// Asserts that `source` has exactly the problems `expected`.
pub(crate) fn rejects(source: &str, expected: &[&str]) {
    assert_eq!(problems(source), expected, "for:\n{source}");
}

/// Asserts that `source` has no problem.
pub(crate) fn accepts(source: &str) {
    rejects(source, &[]);
}

#[test]
fn conflicting_borrows_are_rejected() {
    // B2.3: two `&mut` at once.
    rejects(
        "proc f() { let mut x = 1i64; let a = &mut x; let b = &mut x; a.* = 2; }",
        &["`&mut x`: `x` can't be borrowed as mutable more than once at a time"],
    );
    // B2.3: `&mut` while a `&` is used later.
    rejects(
        "proc f() { let mut x = 1i64; let a = &x; let b = &mut x; let c = a.*; }",
        &["`&mut x`: `x` can't be borrowed as mutable while it is borrowed as shared"],
    );
    // B2.3: `&` while a `&mut` is used later.
    rejects(
        "proc f() { let mut x = 1i64; let a = &mut x; let b = &x; a.* = 2; }",
        &["`&x`: `x` can't be borrowed as shared while it is borrowed as mutable"],
    );
    // B2.3: a read while a `&mut` is used later.
    rejects(
        "proc f() { let mut x = 1i64; let a = &mut x; let y = x; a.* = 3; }",
        &["`x`: `x` can't be used while it is borrowed as mutable"],
    );
}

#[test]
fn changing_what_is_borrowed_is_rejected() {
    // B2.3: an assignment.
    rejects(
        "proc f() { let mut x = 1i64; let a = &x; x = 2; let c = a.*; }",
        &["`x = 2`: `x` can't be assigned while it is borrowed"],
    );
    // B2.3: a move.
    rejects(
        "proc f(v: Vec(i64)) { let r = &v; let w = v; let n = r.len(); }",
        &["`v`: `v` can't be moved while it is borrowed"],
    );
    // B2.3: a `&mut` method while a `&` is used later.
    rejects(
        "proc f(mut v: Vec(i64)) { let r = &v; v.push(1); let n = r.len(); }",
        &["`v.push(1)`: `v` can't be borrowed as mutable while it is borrowed as shared"],
    );
    // B2.3, B1.5: through a reborrow that is used later.
    rejects(
        "proc f(mut x: i64) { let a = &mut x; let b = &mut a.*; a.* = 1; b.* = 2; }",
        &["`a.* = 1`: `a.*` can't be assigned while it is borrowed"],
    );
    rejects(
        "proc f(v: &mut Vec(i64)) { let r = &mut v.*; let s = &v.*; r.push(1); }",
        &["`&v.*`: `v.*` can't be borrowed as shared while it is borrowed as mutable"],
    );
}

#[test]
fn places_overlap_unless_their_fields_differ() {
    // B2.4: the same field twice, or a field and the whole.
    rejects(
        "const Pair = record { a: i64, b: i64 };
         proc f() { let mut p = Pair { a: 1, b: 2 }; let a = &mut p.a; let b = &mut p.a; a.* = 1; }",
        &["`&mut p.a`: `p.a` can't be borrowed as mutable more than once at a time"],
    );
    rejects(
        "const Pair = record { a: i64, b: i64 };
         proc f() { let mut p = Pair { a: 1, b: 2 }; let a = &mut p.a; let b = &p; a.* = 1; }",
        &["`&p`: `p` can't be borrowed as shared while it is borrowed as mutable"],
    );
    // Two different fields don't overlap.
    accepts(
        "const Pair = record { a: i64, b: i64 };
         proc f(mut p: Pair) { let a = &mut p.a; let b = &mut p.b; a.* = b.*; }",
    );
}

#[test]
fn a_value_must_outlive_its_borrows() {
    // B2.2, storage end: a borrow kept past the end of its value's block.
    rejects(
        "proc f() -> i64 { let mut r: &i64 = &0; { let x = 5i64; r = &x; } r.* }",
        &["`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    // B1.7 in step 1: what is returned holds every point, and after.
    rejects(
        "fn f(y: &i64) -> &i64 { let x = 1i64; &x }",
        &["`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    // A call may store an argument's reference in a `&mut` argument.
    rejects(
        "proc f(out: &mut Vec(&i64)) { let x = 1i64; out.push(&x); }",
        &["`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    rejects(
        "proc f() { let mut v: Vec(&i64) = Vec::new(); { let x = 1i64; v.push(&x); } let n = v.len(); }",
        &["`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    accepts(
        "proc f() { let x = 1i64; let mut v: Vec(&i64) = Vec::new(); v.push(&x); let n = v.len(); }",
    );
}

#[test]
fn a_closure_holds_what_it_borrows() {
    // B4.8 in a body: a `&x` capture is a loan while the closure lives.
    rejects(
        "proc f() { let mut x = 1i64; let g = proc [&x] || { let y = x; }; x = 2; g(); }",
        &["`x = 2`: `x` can't be assigned while it is borrowed"],
    );
    accepts("proc f() { let mut x = 1i64; { let g = proc [&x] || { let y = x; }; g(); } x = 2; }");
    accepts("proc f() { let mut x = 1i64; let g = proc [&mut x] || { x = x + 1; }; g(); x = 0; }");
}

#[test]
fn a_destructor_uses_what_it_holds() {
    // B3.2: a type with `Drop` keeps its references in use where it is
    // dropped, after `x`, which was declared later, is gone.
    rejects(
        "fn Guard('a) -> type { record { r: &'a i64 } }
         impl['a] core::ops::Drop for Guard('a) { proc drop(&mut self) {} }
         proc f() { let g; let x = 1i64; g = Guard { r: &x }; }",
        &["`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    // B3.3: one without a destructor doesn't.
    accepts(
        "fn Holder('a) -> type { record { r: &'a i64 } }
         proc f() { let g; let x = 1i64; g = Holder { r: &x }; }",
    );
}

#[test]
fn an_inferred_types_parts_are_known_however_deep() {
    // B3.2: nothing writes `B(&i64)` or the `A(&i64)` inside it, and the
    // destructor is two types down.
    let types = "use core::boxed::Box;
         fn Guard(const T: type) -> type { record { r: T } }
         impl[T] core::ops::Drop for Guard(T) { proc drop(&mut self) {} }
         fn A(const T: type) -> type { record { g: Option(Guard(T)) } }
         fn M(const T: type) -> type { record { a: Option(Box(A(T))) } }
         fn B(const T: type) -> type { record { m: Option(Box(M(T))), r: T } }";
    rejects(
        &format!("{types}\n proc f() {{ let b; let x = 1i64; b = B {{ m: None, r: &x }}; }}"),
        &["`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
}

#[test]
fn a_destructor_is_found_through_a_recursive_type() {
    // B3.2: `B` holds a `Guard` only through `A`, which holds `B`. Which
    // of the two is asked about first must not change the answer.
    let types = "use core::boxed::Box;
         fn Guard(const T: type) -> type { record { r: T } }
         impl[T] core::ops::Drop for Guard(T) { proc drop(&mut self) {} }
         fn A(const T: type) -> type { record { b: Option(Box(B(T))), g: Option(Guard(T)) } }
         fn B(const T: type) -> type { record { a: Option(Box(A(T))), r: T } }";
    let dangles =
        "`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope";
    // Each value alone, then with one of the other type, which borrows
    // nothing, declared on either side of it.
    let a = "a = A { b: None, g: Some(Guard { r: &x }) };";
    let b = "b = B { a: None, r: &x };";
    let other_a = "other = A { b: None, g: None };";
    let other_b = "other = B { a: None, r: &y };";
    for body in [
        format!("let a; let x = 1i64; {a}"),
        format!("let b; let x = 1i64; {b}"),
        format!("let other; let b; let x = 1i64; {other_a} {b}"),
        format!("let b; let other; let x = 1i64; {b} {other_a}"),
        format!("let other; let a; let x = 1i64; {other_b} {a}"),
        format!("let a; let other; let x = 1i64; {a} {other_b}"),
        // `A` asked about first, and its `false` for `B` on the way.
        format!(
            "let b; let x = 1i64; {b} let other = A {{ b: None, g: Some(Guard {{ r: &y }}) }};"
        ),
    ] {
        rejects(
            &format!("{types}\n proc f() {{ let y = 0i64; {body} }}"),
            &[dangles],
        );
    }
}

#[test]
fn two_phase_borrows() {
    // B2.6: an automatic `&mut self` is only reserved while the arguments
    // are read.
    accepts("proc f(mut v: Vec(i64)) { v.push(v.len().truncate_into()); }");
    accepts("proc f(v: &mut Vec(i64)) { v.push(v.len().truncate_into()); }");
    // But a second `&mut` in the arguments still conflicts.
    rejects(
        "proc f(mut v: Vec(i64)) { v.push(v.pop().unwrap_or(0)); }",
        &["`v.pop()`: `v` can't be borrowed as mutable while it is borrowed as shared"],
    );
}

#[test]
fn mut_is_needed_to_change_a_variable() {
    // B2.5.
    rejects(
        "proc f() { let x = 1i64; x = 2; }",
        &["`x = 2`: `x` is assigned twice, but isn't declared `mut`"],
    );
    rejects(
        "proc f() { let x = 1i64; let r = &mut x; }",
        &["`&mut x`: `x` can't be borrowed as mutable: `x` isn't declared `mut`"],
    );
    rejects(
        "const Pair = record { a: i64, b: i64 };
         proc f() { let p = Pair { a: 1, b: 2 }; p.a = 3; }",
        &["`p.a = 3`: `p.a` can't be assigned: `p` isn't declared `mut`"],
    );
    rejects(
        "proc f(r: &i64) { r.* = 3; }",
        &["`r.* = 3`: `r.*` can't be assigned: it is behind a `&` reference"],
    );
    rejects(
        "proc f(x: i64) { x = 3; }",
        &["`x = 3`: `x` is assigned twice, but isn't declared `mut`"],
    );
    // A first assignment needs no `mut`, on every path.
    accepts("proc f(c: bool) -> i64 { let x; if c { x = 1; } else { x = 2; } x }");
    accepts("proc f(mut x: i64) { x = 3; }");
    accepts("proc f() { for i in 0..3 { let y = i; } }");
}

#[test]
fn borrows_end_at_their_last_use() {
    // NLL problem case #1.
    accepts("proc f(mut v: Vec(i64)) { let r = &v; let n = r.len(); v.push(1); }");
    // NLL problem case #2: a borrow returned on one branch only.
    accepts(
        "proc f(mut v: Vec(i64), c: bool) -> usize {
             let r = &v;
             if c { return r.len(); }
             v.push(1);
             0
         }",
    );
    accepts("proc f(v: &mut Vec(i64)) { v.push(1); v.push(2); let n = v.len(); v.push(3); }");
    accepts("proc f(mut x: i64) { let r = &mut x; r.* = 1; x = 2; let s = &x; let y = s.*; }");
    accepts(
        "proc f(mut v: Vec(i64)) { for i in 0..3 { v.push(i); } let mut n = 0i64; while n < 3 { n += 1; } }",
    );
    accepts("fn f(xs: &Vec(i64)) -> Option(&i64) { xs.get(0) }");
    accepts(
        "proc f(o: &Option(i64)) -> i64 { match o { Option::Some(n) => n, Option::None => 0 } }",
    );
    accepts(
        "proc f(mut o: Option(i64)) { match &mut o { Option::Some(ref mut n) => { n.* = 1; } Option::None => {} } }",
    );
}

#[test]
fn a_type_a_body_cant_see_into_is_copy_only_by_a_bound() {
    const R: &str = "const R = record { n: i64 };\n\
         impl core::ops::Drop for R { fn drop(&mut self) {} }\n";
    for moved in [
        // `Self` in a default method.
        "const T = trait { fn dup(self) -> (Self, Self) { (self, self) } };",
        "const T = trait { fn dup(&self) -> (Self, Self) { (self.*, self.*) } };",
        // An associated type, of a parameter and of `Self`.
        "const It = trait { const Item: type; fn item(&self) -> Self::Item; };\n\
         fn twice[I: It](i: &I) -> (I::Item, I::Item) { let x = i.item(); (x, x) }",
        "const It = trait { const Item: type; fn item(&self) -> Self::Item;\n\
         fn twice(&self) -> (Self::Item, Self::Item) { let x = self.item(); (x, x) } };",
    ] {
        let source = format!("{R}{moved}");
        assert!(!problems(&source).is_empty(), "{source}");
    }
    for copied in [
        "const T = trait: Copy { fn dup(self) -> (Self, Self) { (self, self) } };",
        "const T = trait: Copy {};\n\
         const U = trait: T { fn dup(self) -> (Self, Self) { (self, self) } };",
        "const It = trait { const Item: Copy; fn item(&self) -> Self::Item; };\n\
         fn twice[I: It](i: &I) -> (I::Item, I::Item) { let x = i.item(); (x, x) }",
        "const It = trait { const Item: Copy; fn item(&self) -> Self::Item;\n\
         fn twice(&self) -> (Self::Item, Self::Item) { let x = self.item(); (x, x) } };",
    ] {
        accepts(copied);
    }
}

/// A record behind `gc` pointers, a `proc` and a `fn`, for B5's tests.
const GC: &str = "const P = record { x: i64, y: i64 };\n\
     proc touch() {}\n\
     fn pure() -> i64 { 1 }\n";

#[test]
fn a_gc_effect_ends_references_into_gc_objects() {
    // B5.2: a `proc` call.
    rejects(
        &format!("{GC}proc f(g: gc P) {{ match &g.x {{ r => {{ touch(); let v = r.*; }} }} }}"),
        &["`touch()`: reference into a `gc` object used after a `proc` call"],
    );
    // B5.2: a call through a `proc` value.
    rejects(
        &format!(
            "{GC}proc f(g: gc P, k: proc()) {{ match &g.x {{ r => {{ k(); let v = r.*; }} }} }}"
        ),
        &["`k()`: reference into a `gc` object used after a `proc` call"],
    );
    // B5.1, Q36.4: a `fn` given a `proc` it may call.
    rejects(
        &format!(
            "{GC}fn apply(k: proc()) {{ k(); }}\n\
             proc f(g: gc P) {{ match &g.x {{ r => {{ apply(touch); let v = r.*; }} }} }}"
        ),
        &[
            "`apply(touch)`: reference into a `gc` object used after a `fn` call that acts as a `proc`",
        ],
    );
    // B5.1, Q29: a `fn` given `&mut` to data that isn't plain.
    rejects(
        &format!(
            "{GC}const H = record {{ p: gc P }};\nfn poke(h: &mut H) {{}}\n\
             proc f(g: gc P) {{ let mut h = H {{ p: g }}; match &g.x {{ r => {{ poke(&mut h); let v = r.*; }} }} }}"
        ),
        &[
            "`poke(&mut h)`: reference into a `gc` object used after a `fn` call that acts as a `proc`",
        ],
    );
    // B5.2: a write through another `gc` pointer, which may name the same
    // object.
    rejects(
        &format!(
            "{GC}proc f(g: gc P, h: gc P) {{ match &g.x {{ r => {{ h.y = 2; let v = r.*; }} }} }}"
        ),
        &[
            "`h.y = 2`: reference into a `gc` object used after a write through a `gc` or `rc` pointer",
        ],
    );
    // B5.2: a `&mut` through another `gc` pointer, which writes through
    // no `gc` pointer later.
    rejects(
        &format!(
            "{GC}proc f(g: gc P, h: gc P) {{ match &g.x {{ r => match &mut h.x {{ m => {{ m.* = 2; let v = r.*; }} }} }} }}"
        ),
        &[
            "`&mut h.x`: reference into a `gc` object used after a `&mut` borrow through a `gc` or `rc` pointer",
        ],
    );
    // B5.2: a `&mut` into one object is no less live because another
    // pointer reaches it.
    rejects(
        &format!(
            "{GC}proc f(g: gc P, h: gc P) {{ match &mut g.x {{ m => match &h.x {{ r => {{ m.* = 2; let v = r.*; }} }} }} }}"
        ),
        &["`&h.x`: `h.x` can't be borrowed as shared while it is borrowed as mutable"],
    );
    // B2.1: writing the pointer again doesn't end a loan into its object,
    // which it may still reach. Found by the soundness fuzzer.
    rejects(
        &format!(
            "{GC}proc f(g: gc P) {{ let mut g = g; match &g.y {{ r => {{ g = g; let m = &mut g.*; let v = r.*; }} }} }}"
        ),
        &["`&mut g.*`: `g.*` can't be borrowed as mutable while it is borrowed as shared"],
    );
    // B5.2: passing a reference into a `gc` object to a `proc`.
    rejects(
        &format!("{GC}proc take(r: &i64) {{}}\nproc f(g: gc P) {{ take(&g.x); }}"),
        &["`take(&g.x)`: reference into a `gc` object used after a `proc` call"],
    );
    // B5.2: a method given the object as `&mut`: the borrow comes first.
    rejects(
        &format!(
            "{GC}impl P {{ proc bump(&mut self) {{ self.y += 1; }} }}\n\
             proc f(g: gc P) {{ match &g.x {{ r => {{ g.bump(); let v = r.*; }} }} }}"
        ),
        &[
            "`g.bump()`: reference into a `gc` object used after a `&mut` borrow through a `gc` or `rc` pointer",
        ],
    );
    // B5.2: a `proc` method given the object as `&`.
    rejects(
        &format!(
            "{GC}impl P {{ proc show(&self) {{}} }}\n\
             proc f(g: gc P) {{ match &g.x {{ r => {{ g.show(); let v = r.*; }} }} }}"
        ),
        &["`g.show()`: reference into a `gc` object used after a `proc` call"],
    );
    // B5.1: setting an object's property.
    rejects(
        &format!(
            "{GC}proc f(g: gc P, o: gc object {{ n: i64, .. }}) {{ match &g.x {{ r => {{ o.m = 1; let v = r.*; }} }} }}"
        ),
        &["`o.m = 1`: reference into a `gc` object used after a change to an object's properties"],
    );
    // B5.1: a drop of data that isn't plain.
    rejects(
        &format!(
            "{GC}proc f(g: gc P, v: rc P) {{ match &g.x {{ r => {{ {{ let w = v; }} let n = r.*; }} }} }}"
        ),
        &[
            "`{ let w = v; }`: reference into a `gc` object used after a drop of a value that isn't plain",
        ],
    );
}

#[test]
fn what_isnt_a_gc_effect_keeps_references_into_gc_objects() {
    // B5.1: a call to a `fn`, which can't read `gc` (Q17).
    accepts(&format!(
        "{GC}proc f(g: gc P) {{ match &g.x {{ r => {{ let n = pure(); let v = r.*; }} }} }}"
    ));
    accepts(&format!(
        "{GC}proc f(g: gc P, k: fn() -> i64) {{ match &g.x {{ r => {{ let n = k(); let v = r.*; }} }} }}"
    ));
    // B5.1, Q29: `&mut` to plain data leaves a `fn` a `fn`.
    accepts(&format!(
        "{GC}fn bump(n: &mut i64) {{ n.* += 1; }}\n\
         proc f(g: gc P) {{ let mut n = 0i64; match &g.x {{ r => {{ bump(&mut n); let v = r.*; }} }} }}"
    ));
    // B5.2: a `fn` method on the object, given it by `&`.
    accepts(&format!(
        "{GC}impl P {{ fn get(&self) -> i64 {{ self.y }} }}\n\
         proc f(g: gc P) {{ match &g.x {{ r => {{ let n = g.get(); let v = r.*; }} }} }}"
    ));
    // B5.2: passing one to a `fn`.
    accepts(&format!(
        "{GC}fn read(r: &i64) -> i64 {{ r.* }}\nproc f(g: gc P) {{ let n = read(&g.x); }}"
    ));
    // B5.2: a reference not used after the effect.
    accepts(&format!(
        "{GC}proc f(g: gc P) {{ match &g.x {{ r => {{ let v = r.*; touch(); }} }} }}"
    ));
    // B5.1: a drop of plain data.
    accepts(&format!(
        "{GC}proc f(g: gc P, v: Vec(i64)) {{ match &g.x {{ r => {{ {{ let w = v; }} let n = r.*; }} }} }}"
    ));
    // B5.1: a write through a reference, not through a `gc` pointer.
    accepts(&format!(
        "{GC}proc f(g: gc P, mut q: P) {{ match &g.x {{ r => {{ q.y = 2; let v = r.*; }} }} }}"
    ));
    // B5.3: references into a `frozen gc` object.
    accepts(&format!(
        "{GC}proc f(g: frozen gc P) {{ match &g.x {{ r => {{ touch(); let v = r.*; }} }} }}"
    ));
}

/// What a reference that leaves its routine is reported as (B5.4).
const LEAVES: &str = "reference into a `gc` or `rc` object can't leave the routine that made it: return a copy, or the pointer";

/// What one that outlives its statement is reported as (B5.5).
const OUTLIVES: &str = "reference into a `gc` object lasts only until the end of its statement: copy the value out, or keep the pointer to the object";

/// Every other way out is tried by `cyallo-run`'s soundness tests.
#[test]
fn a_reference_into_a_gc_object_stays_in_its_routine() {
    // A `gc` object's loan ends with its statement first (B5.5).
    let leaves = |source: &str, at: &str| {
        rejects(&format!("{GC}{source}"), &[&format!("`{at}`: {OUTLIVES}")]);
    };
    leaves("proc f(p: &gc P) -> &i64 { &p.x }", "&p.x");
    // B5.1: `rc` as `gc`.
    rejects(
        &format!("{GC}proc f(p: &rc P) -> &i64 {{ &p.x }}"),
        &[&format!("`&p.x`: {LEAVES}")],
    );
    // B5.5: a `frozen gc` object never changes, but may be freed.
    leaves("proc f(p: &frozen gc P) -> &i64 { &p.x }", "&p.x");
    leaves(
        "proc f['a](p: gc P) -> &'a mut i64 { &mut p.x }",
        "&mut p.x",
    );
    // An `impl`'s method, through a field.
    leaves(
        "const H = record { p: gc P };\nimpl H { proc x(&self) -> &i64 { &self.p.x } }",
        "&self.p.x",
    );
    // On one path only.
    leaves(
        "proc f['a](p: gc P, q: &'a i64, c: bool) -> &'a i64 { if c { q } else { &p.x } }",
        "&p.x",
    );
    // B5.1: an undeclared property's value is in the object.
    leaves(
        "proc f(o: &gc object { n: i64, .. }) -> Option(&dynamic { .. }) { o.foo }",
        "o.foo",
    );
}

#[test]
fn what_isnt_in_a_gc_object_may_leave() {
    // The pointer itself, and a copy.
    accepts(&format!("{GC}proc f(p: &gc P) -> &gc P {{ &p.* }}"));
    accepts(&format!(
        "{GC}proc f(p: &gc P) -> i64 {{ match &p.x {{ r => r.* }} }}"
    ));
    // A reference the object holds, copied out.
    accepts(
        "fn R('a) -> type { record { r: &'a i64 } }\n\
         proc f['a](p: gc R('a)) -> &'a i64 { p.r }",
    );
}

#[test]
fn an_undeclared_property_is_borrowed_from_its_object() {
    let read = "proc f(o: gc object { n: i64, .. }) { match o.foo { p => { ";
    rejects(
        &format!("{read}o.foo = 1i64; let q = p; }} }} }}"),
        &[
            "`o.foo = 1i64`: reference into a `gc` object used after a change to an object's properties",
        ],
    );
    // B3.1: dropping an enum of references does nothing.
    accepts(&format!("{read}let q = p; o.foo = 1i64; }} }} }}"));
}

#[test]
fn a_loan_into_a_gc_object_ends_with_its_statement() {
    let outlives = |body: &str, at: &str| {
        rejects(&format!("{GC}{body}"), &[&format!("`{at}`: {OUTLIVES}")]);
    };
    // B5.5: in a variable, and in heap memory.
    outlives("proc f(g: gc P) { let r = &g.x; let v = r.*; }", "&g.x");
    outlives("proc f(g: gc P) { let r = &mut g.x; r.* = 2; }", "&mut g.x");
    outlives(
        "proc f(g: gc P) { let mut s: Vec(&i64) = Vec::new(); s.push(&g.x); let n = s.pop(); }",
        "&g.x",
    );
    outlives(
        "proc f(g: frozen gc P) { let mut s: Vec(&i64) = Vec::new(); s.push(&g.x); let n = s.pop(); }",
        "&g.x",
    );
    // An `rc` object is freed by a drop, a gc effect, so B5.2 is enough.
    accepts(&format!(
        "{GC}proc f(g: rc P) {{ let r = &g.x; let v = r.*; }}"
    ));
    // Never used again, so nothing outlives the statement.
    accepts(&format!("{GC}proc f(g: gc P) {{ let r = &g.x; }}"));
    // Two fields at once, one of them changed.
    accepts(&format!(
        "{GC}fn put(to: &mut i64, from: &i64) {{ to.* = from.*; }}\n\
         proc f(g: gc P) {{ let y = g.y; put(&mut g.x, &y); }}"
    ));
    // A desugared loop is one statement: its iterator may borrow.
    accepts(&format!(
        "{GC}const B = record {{ xs: [3]i64 }};\n\
         proc f(g: gc B) {{ let mut t = 0i64; for x in &g.xs[..] {{ t += x.*; }} }}"
    ));
}

#[test]
fn a_closure_doesnt_lend_what_it_holds() {
    // B4.8: a capture by value, and a local.
    rejects(
        "proc f() { let n = 1i64; let k = proc [n] || { &n }; let r = k(); let v = r.*; }",
        &["`&n`: `n` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    rejects(
        "proc f() { let k = proc [] || { let x = 1i64; &x }; let r = k(); let v = r.*; }",
        &["`&x`: `x` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    // What it captured by reference is outside it.
    accepts("proc f() { let n = 1i64; let k = proc [&n] || { &n }; let r = k(); let v = r.*; }");
}

#[test]
fn a_field_of_a_captured_gc_pointer_is_typed() {
    // Used to index the type table by no type.
    accepts(&format!(
        "{GC}proc f(g: gc P) {{ let k = proc [&g] || {{ match &g.x {{ r => r.* }} }}; let v = k(); }}"
    ));
}

/// A guard's shape, and a routine that makes its `frozen gc ref`, for
/// B5.7's tests.
const REF: &str = "const Pos = record { x: i64 };
const Guard = record { data: frozen gc ref Pos };
proc pos(v: i64) -> frozen gc ref Pos { frozen gc ref (frozen gc Pos { x: v }).* }
proc touch() {}
";

#[test]
fn a_borrow_through_a_frozen_gc_ref_lasts_while_the_ref_stays() {
    // B5.7: across statements, `proc` calls, a `Vec` and a method's result.
    accepts(&format!(
        "{REF}proc f() {{ let r = pos(1); let a = &r.x; touch(); let v = a.*; }}"
    ));
    accepts(&format!(
        "{REF}proc f(r: frozen gc ref Pos) {{ let mut s: Vec(&i64) = Vec::new(); s.push(&r.x); touch(); let n = s.pop(); }}"
    ));
    accepts(&format!(
        "{REF}impl Guard {{ fn get(&self) -> &i64 {{ &self.data.x }} }}\n\
         proc f() {{ let g = Guard {{ data: pos(1) }}; let a = g.get(); touch(); let v = a.*; }}"
    ));
    accepts(&format!(
        "{REF}fn out['a](r: &'a frozen gc ref Pos) -> &'a i64 {{ &r.x }}"
    ));
    // The ref may be replaced once nothing borrows through it.
    accepts(&format!(
        "{REF}proc f() {{ let mut r = pos(1); let a = &r.x; let v = a.*; r = pos(2); }}"
    ));
}

#[test]
fn a_borrowed_frozen_gc_ref_is_neither_replaced_nor_outlived() {
    // B5.7: what keeps the object is the ref itself.
    rejects(
        &format!("{REF}proc f() {{ let mut r = pos(1); let a = &r.x; r = pos(2); let v = a.*; }}"),
        &["`r = pos(2)`: `r` can't be assigned while it is borrowed"],
    );
    rejects(
        &format!(
            "{REF}proc f(g: &mut Guard) {{ let a = &g.data.x; g.data = pos(2); let v = a.*; }}"
        ),
        &["`g.data = pos(2)`: `g.data` can't be assigned while it is borrowed"],
    );
    rejects(
        &format!("{REF}proc f() {{ let a; {{ let r = pos(1); a = &r.x; }} let v = a.*; }}"),
        &["`&r.x`: `r` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
    rejects(
        &format!("{REF}fn f['a](r: frozen gc ref Pos) -> &'a i64 {{ &r.x }}"),
        &["`&r.x`: `r` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
}

#[test]
fn a_frozen_gc_ref_behind_a_gc_pointer_is_borrowed_for_a_statement() {
    // B5.7: another pointer may replace the ref, so B5.5 applies.
    rejects(
        &format!("{REF}proc f(g: gc Guard) {{ let a = &g.data.x; let v = a.*; }}"),
        &[&format!("`&g.data.x`: {OUTLIVES}")],
    );
    // B5.5: a `gc ref` is borrowed through as a `gc` pointer is.
    rejects(
        &format!("{REF}proc f(p: gc Pos) {{ let r = gc ref p.*; let a = &r.x; let v = a.*; }}"),
        &[&format!("`&r.x`: {OUTLIVES}")],
    );
    rejects(
        &format!(
            "{REF}proc f(p: gc Pos) {{ let r = gc ref p.*; match &r.x {{ a => {{ touch(); let v = a.*; }} }} }}"
        ),
        &["`touch()`: reference into a `gc` object used after a `proc` call"],
    );
    // Once the ref is copied out, the copy is borrowed through for as long
    // as it stays.
    accepts(&format!(
        "{REF}proc f(g: gc Guard) {{ let r = g.data; let a = &r.x; g.data = pos(2); let v = a.*; }}"
    ));
}
