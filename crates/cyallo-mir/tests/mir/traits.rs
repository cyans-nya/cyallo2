//! Borrow checking of trait arguments (`docs/borrow_check.md`, B4.9): a
//! call through a trait object or a bound takes the trait's arguments from
//! that object or bound, so no lifetime in them is lost.

use super::borrows::{accepts, rejects};

/// `Get(T)`, its `impl` for `P('a)`, which gives back what `P` borrows,
/// and `Sub(T)`, whose supertrait `Get(T)` is.
const GET: &str = "fn Get(const T: type) -> constraint { trait { fn get(&self) -> T; } }\n\
     fn Sub(const T: type) -> constraint { trait: Get(T) {} }\n\
     fn P('a) -> type { record { r: &'a i64 } }\n\
     impl['a] Get(&'a i64) for P('a) { fn get(&self) -> &'a i64 { self.r } }\n\
     impl['a, 'b] Sub(&'b i64) for P('a) {}\n";

/// A `main` that keeps what `call` gives after what `p` borrows changes.
fn escaping(call: &str) -> String {
    format!(
        "{GET}proc main() {{ let mut n = 5i64; let m = 1i64; let r; \
         {{ let p = P {{ r: &n }}; r = {call}; }} n = 9; let _x = r.*; }}"
    )
}

const ASSIGNED: &[&str] = &["`n = 9`: `n` can't be assigned while it is borrowed"];

#[test]
fn a_trait_objects_arguments_are_kept() {
    // B4.9: by a coercion, then a call through the object.
    rejects(
        &escaping("{ let g: &dyn Get(&i64) = &p; g.get() }"),
        ASSIGNED,
    );
    // B4.9: a supertrait's arguments too.
    rejects(
        &escaping("{ let g: &dyn Sub(&i64) = &p; g.get() }"),
        ASSIGNED,
    );
    // B4.9: and passed on to a signature that names them.
    rejects(
        &format!(
            "fn read['x](g: &dyn Get(&'x i64)) -> &'x i64 {{ g.get() }}\n{}",
            escaping("read(&p)")
        ),
        ASSIGNED,
    );
    accepts(&format!(
        "{GET}fn read['x](g: &dyn Get(&'x i64)) -> &'x i64 {{ g.get() }}\n\
         proc main() {{ let n = 5i64; let p = P {{ r: &n }}; let _ = read(&p).*; }}"
    ));
}

#[test]
fn a_bounds_arguments_are_kept() {
    // B4.9: a member called on a parameter takes its bound's arguments.
    rejects(
        &format!(
            "{GET}fn read['x, 'y, T: Get(&'x i64)](t: &T, like: &'y i64) -> &'y i64 {{ t.get() }}"
        ),
        &["`t.get()`: lifetime may not live long enough: `'x` must outlive `'y`"],
    );
    accepts(&format!(
        "{GET}fn read['x, T: Get(&'x i64)](t: &T) -> &'x i64 {{ t.get() }}"
    ));
    // B4.9: a supertrait's, from the bound that names the subtrait.
    rejects(
        &format!(
            "{GET}fn read['x, 'y, T: Sub(&'x i64)](t: &T, like: &'y i64) -> &'y i64 {{ t.get() }}"
        ),
        &["`t.get()`: lifetime may not live long enough: `'x` must outlive `'y`"],
    );
    // B4.6, B4.9: the supertrait's `impl` is proven against them.
    rejects(
        &format!(
            "fn take['x, T: Sub(&'x i64)](t: &T, like: &'x i64) -> &'x i64 {{ t.get() }}\n{}",
            escaping("take(&p, &m)")
        ),
        ASSIGNED,
    );
    // B4.9: an `impl`'s bound, in its member.
    rejects(
        &format!(
            "{GET}fn W(const T: type) -> type {{ record {{ inner: T }} }}\n\
             impl['x, T: Get(&'x i64)] W(T) {{ fn read['y](&self, like: &'y i64) -> &'y i64 {{ self.inner.get() }} }}"
        ),
        &["`self.inner.get()`: lifetime may not live long enough: `'x` must outlive `'y`"],
    );
    // B4.9: and in a closure in a body that has the bound.
    rejects(
        &format!(
            "{GET}proc f['x, 'y, T: Get(&'x i64)](t: &T, out: &mut Vec(&'y i64)) {{ \
             let g = proc [t, out] || {{ out.push(t.get()) }}; g(); }}"
        ),
        &[
            "`proc [t, out] || { out.push(t.get()) }`: lifetime may not live long enough: `'x` must outlive `'y`",
        ],
    );
}

#[test]
fn a_trait_objects_bound_is_the_references_unless_written() {
    // S41: the value outlives the written bound.
    rejects(
        &format!(
            "{GET}fn keep['a, 'b](p: &'a P('b)) -> &'a (dyn Get(&'b i64) + 'b) {{ p }}\n\
             fn lose['a, 'b, 'c](p: &'a P('b)) -> &'a (dyn Get(&'b i64) + 'c) {{ p }}"
        ),
        &["`{ p }`: lifetime may not live long enough: `'b` must outlive `'c`"],
    );
    // B4.9: with no `+ 'a`, a longer reference's object goes where a
    // shorter one's does.
    accepts(&format!(
        "{GET}fn shorten['a, 'b: 'a, 'c](g: &'b dyn Get(&'c i64)) -> &'a dyn Get(&'c i64) {{ g }}"
    ));
}

#[test]
fn a_mutable_trait_object_keeps_the_values_lifetimes() {
    // B4.9: writing through it writes into the value, so nothing of the
    // value is seen at a shorter lifetime.
    rejects(
        "fn Set(const T: type) -> constraint { trait { fn set(&mut self, v: T); } }\n\
         fn P('a) -> type { record { r: &'a i64 } }\n\
         impl['a] Set(&'a i64) for P('a) { fn set(&mut self, v: &'a i64) { self.r = v; } }\n\
         proc main() { let a = 1i64; let mut p = P { r: &a }; \
         { let b = 2i64; let g: &mut dyn Set(&i64) = &mut p; g.set(&b); } let _x = p.r.*; }",
        &["`&b`: `b` doesn't live long enough: it is still borrowed where it goes out of scope"],
    );
}
