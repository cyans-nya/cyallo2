//! Markers, `Copy`, trait objects and purity.

use super::*;

#[test]
fn markers_are_computed_and_copy_is_checked() {
    let (program, analysis) = check(
        "use core::collections::Vec;
         const P = record { x: i32, y: f64 };
         const G = record { p: gc P };
         pub const Promise = record: !Plain { x: i32 };
         fn Sink(const T: type) -> type { record: !Plain { x: T } }
         const Tree = record { kids: Vec(Tree) };
         const H = record { v: Vec(i32) };
         impl Copy for P {}
         impl Copy for G {}
         impl Copy for H {}
         impl Plain for G {}
         fn needs[T: Plain](x: T) {}
         fn generic[T](x: T) { needs(x); }
         fn bounded[T: Copy](x: T) { needs(x); }
         proc main() {
             needs(P{ x: 1, y: 2.0 });
             needs(G{ p: gc P{ x: 1, y: 2.0 } });
             needs(Promise{ x: 1 });
             let s: Sink(i32) = .{ x: 1 };
             needs(s);
             needs(Tree{ kids: Vec::new() });
             let v: Vec(pinned gc P) = Vec::new();
             needs(v);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`Copy`: `G` can't be `Copy`: it isn't plain data",
            "`Copy`: `H` can't be `Copy`: its field `v` is a `Vec(i32)`, which isn't `Copy`",
            "`Plain`: `Plain` is computed from a type's fields: only `core` writes an `impl` of it, and a type gives it up in its header, as `record: !Plain { .. }`",
            "`needs`: `T` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `G` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Promise` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Sink(i32)` doesn't implement `Plain`, which `T` requires here",
            "`needs`: `Vec(pinned gc P)` doesn't implement `Plain`, which `T` requires here",
        ]
    );
}

#[test]
fn copy_is_opted_into_with_no_header() {
    let (program, analysis) = check(
        "use core::collections::Vec;
         fn Pair(const T: type) -> type { record { a: T, b: T } }
         fn One(const T: type) -> type { record { a: T } }
         fn Two(const T: type) -> type { record { a: T } }
         const Show = trait { fn show(&self) -> i32; };
         impl Copy for Pair {}
         impl[T] Copy for One(T) {}
         impl Copy for Two(i32) {}
         impl Copy for (i32, i32) {}
         impl Show for Pair { fn show(&self) -> i32 { 0 } }
         fn take[T: Copy](x: T) {}
         fn bounded[T: Copy](p: Pair(T)) { take(p); }
         fn unbounded[T](p: Pair(T)) { take(p); }
         proc main() {
             let v: Vec(i32) = Vec::new();
             let q: Pair(i32) = .{ a: 1, b: 2 };
             take(q);
             take(q);
             let r: Pair(&Vec(i32)) = .{ a: &v, b: &v };
             take(r);
             let w: Pair(Vec(i32)) = .{ a: Vec::new(), b: Vec::new() };
             take(w);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`Copy`: a `Copy` impl takes no header: a type is `Copy` wherever each of its fields is, so `impl Copy for Pair {}` covers every `Pair(T)` that can be",
            "`Two(i32)`: `impl Copy` names a type's item, as `impl Copy for Point {}`, or a type-building `fn` alone, as `impl Copy for Pair {}`",
            "`(i32, i32)`: `impl Copy` names a type's item, as `impl Copy for Point {}`, or a type-building `fn` alone, as `impl Copy for Pair {}`",
            "`Pair`: this type takes 1 argument, but 0 were given",
            "`take`: `Pair(T)` doesn't implement `Copy`, which `T` requires here",
            "`take`: `Pair(Vec(i32))` doesn't implement `Copy`, which `T` requires here",
        ]
    );
}

#[test]
fn a_reference_is_seen_as_a_trait_object() {
    let (program, analysis) = check(
        "fn Hold('a) -> type { record { r: &'a i32 } }
         const P = record { x: i32 };
         const Q = record { x: i32 };
         const Show = trait { fn show(&self) -> i32; };
         const Eat = trait { fn eat(self); };
         const Make = trait { fn make(&self) -> Self; fn n(&self) -> i32; };
         const Sized2 = trait { const N: i32; };
         impl Show for P { fn show(&self) -> i32 { self.x } }
         impl Eat for P { fn eat(self) {} }
         impl Make for P { fn make(&self) -> P { P { x: 1 } } fn n(&self) -> i32 { 1 } }
         impl Sized2 for P { const N: i32 = 1; }
         impl['a] Show for Hold('a) { fn show(&self) -> i32 { 1 } }
         fn call(d: &dyn Show) -> i32 { d.show() }
         proc main() {
             let p = P { x: 1 };
             let q = Q { x: 1 };
             let s: [2]i32 = [1, 2];
             let ok: &dyn Show = &p;
             let n = call(&p) + ok.show();
             let a: &dyn Show = &q;
             let b: &dyn Eat = &p;
             b.eat();
             let c: &dyn Make = &p;
             let m = c.make();
             let k = c.n();
             let z: &dyn Sized2 = &p;
             let d: &dyn Show = &s[..];
             let back = ok as? &P;
             let e = ok as? &mut P;
             let f = ok as? P;
             let g = ok as? &Q;
             let h = ok as? &Hold('_);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`&q`: `Q` doesn't implement `Show`, so it can't be seen as `dyn Show`",
            "`b.eat()`: `eat` can't be called through `dyn Eat`: only a method taking `&self` or `&mut self`, with no parameters in brackets and no other `Self`, is in its vtable",
            "`c.make()`: `make` can't be called through `dyn Make`: only a method taking `&self` or `&mut self`, with no parameters in brackets and no other `Self`, is in its vtable",
            "`&p`: `Sized2` can't be used as `dyn Sized2`: its member `N` is a `const`, which a trait object has no value for",
            "`&s[..]`: `[]i32` has no size known while checking, so it can't be seen as a trait object",
            "`ok as? &mut P`: a `dyn Show` is found again as a reference to a sized type, as `as? &T`, and as `&mut` only through `&mut dyn Show`, not as `&mut P`",
            "`ok as? P`: a `dyn Show` is found again as a reference to a sized type, as `as? &T`, and as `&mut` only through `&mut dyn Show`, not as `P`",
            "`ok as? &Q`: `Q` doesn't implement every trait of `dyn Show`, so a `dyn Show` is never one",
            "`ok as? &Hold('_)`: `Hold('_)` holds a reference, so it can't be found again behind a `dyn Show`, which keeps none of its lifetimes",
        ]
    );
}

#[test]
fn a_fn_stays_pure() {
    let (program, analysis) = check(
        "use core::collections::Vec;
         const P = record { x: i32 };
         const Handler = record { run: proc(i32) };
         fn read(g: gc P) -> i32 { g.x }
         fn frozen(g: frozen gc P) -> i32 { g.x }
         fn alloc() -> gc P { gc P{ x: 1 } }
         proc log(x: i32) {}
         fn calls_proc() { log(1); }
         fn apply(f: proc(i32), x: i32) { f(x); }
         fn via(h: &Handler) { (h.run)(1); }
         fn pass(f: proc(i32)) { apply(f, 2); }
         fn ignore(f: proc(i32)) {}
         fn uses_apply() { apply(proc [] |x| {}, 1); }
         fn uses_pass() { pass(proc [] |x| {}); }
         fn uses_ignore() { ignore(proc [] |x| {}); }
         fn uses_fn() { apply(fn |x| {}, 1); }
         fn fill[T](v: &mut Vec(T), x: T) { v.push(x); }
         fn fill_plain[T: Plain](v: &mut Vec(T), x: T) { v.push(x); }
         fn local_mut() { let mut v: Vec(pinned gc P) = Vec::new(); let r = &mut v; }
         fn plain_mut() { let mut v: Vec(i32) = Vec::new(); v.push(1); }
         unsafe proc raw() {}
         proc safe() { unsafe { raw(); } }
         proc unsafe_outside() { raw(); }
         proc main() { apply(proc [] |x| {}, 1); log(2); }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`g.x`: a `fn` can't read or write through `gc P`: another pointer may change it",
            "`gc P{ x: 1 }`: a `fn` can't allocate on the collected heap: a new object's identity can be observed",
            "`log(1)`: a `fn` can't call the `proc` `log`",
            "`apply(proc [] |x| {}, 1)`: a `fn` can't make this call, which runs the `proc` given as its argument 1",
            "`pass(proc [] |x| {})`: a `fn` can't make this call, which runs the `proc` given as its argument 1",
            "`v`: a `fn` can't take `&mut` to `Vec(T)`, which isn't plain data",
            "`&mut v`: a `fn` can't take `&mut` to `Vec(pinned gc P)`, which isn't plain data",
            "`raw()`: this calls an `unsafe proc`, so it goes in an `unsafe { .. }` block, where its caller answers for what the compiler can't check",
        ]
    );
}

#[test]
fn a_maybe_plain_parameter_keeps_a_fn_pure_for_plain_data() {
    // Q36.8: a `fn` may take `&mut W` for `W: ?Plain`; a call that gives it
    // data that isn't plain is impure (Q29). Q35.4: a `&mut self` member
    // may be a `proc` on data that isn't plain.
    let (program, analysis) = check(
        "const P = record { x: i32 };
         const Host = record { g: gc P };
         const Buf = record { n: i32 };
         const Sink = trait { fn put(&mut self, x: i32); };
         impl Sink for Buf { fn put(&mut self, x: i32) { self.n = x; } }
         impl Sink for Host { proc put(&mut self, x: i32) { self.g.x = x; } }
         impl Sink for P { proc put(&mut self, x: i32) { self.x = x; } }
         fn passes_on[W: Sink + ?Plain](out: &mut W) { out.put(1); }
         fn unbounded[W: Sink](out: &mut W) { out.put(1); }
         fn pure_use(b: &mut Buf) { passes_on(b); }
         fn impure_use(h: &mut Host) { passes_on(h); }
         proc host_use(h: &mut Host) { passes_on(h); }
         proc main() {}",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`put`: `P` is plain data, so this member stays a `fn`; a `proc` one is for data that isn't plain, such as a sink that writes to the host",
            "`out`: a `fn` can't take `&mut` to `W`, which isn't plain data",
            "`h`: a `fn` can't take `&mut` to `Host`, which isn't plain data",
        ]
    );
}
