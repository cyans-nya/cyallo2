//! What may be changed (`docs/borrow_check.md`, B2.5), by every way a
//! place is reached: a capture, a reference with no name, an index, an
//! array seen as a slice.

use crate::borrows::{accepts, rejects};

/// A record with an `Index` and an `IndexMut`, and a trait whose `&mut
/// self` method an array has as a slice.
const DECLS: &str = "use core::ops::{Index, IndexMut};
     const P = record { x: i64 };
     impl P { fn me(&self) -> &P { self } fn set(&mut self) { self.x = 7; } }
     impl Index(usize) for P { const Output = i64; fn index(&self, i: usize) -> &i64 { &self.x } }
     impl IndexMut(usize) for P { fn index_mut(&mut self, i: usize) -> &mut i64 { &mut self.x } }
     const Zero = trait { fn zero(&mut self); };
     impl Zero for []i64 { fn zero(&mut self) { self[0] = 0; } }
     fn id(x: &i64) -> &i64 { x }
     fn part(x: &[]i64) -> &[]i64 { x }\n";

/// Asserts that a `proc` whose body is `body` has the one problem
/// `expected`.
fn refuses(body: &str, expected: &str) {
    rejects(&format!("{DECLS}proc f() {{ {body} }}"), &[expected]);
}

fn allows(body: &str) {
    accepts(&format!("{DECLS}proc f() {{ {body} }}"));
}

#[test]
fn nothing_changes_through_a_shared_capture() {
    // Captured by `&`, or a `&` captured by value.
    for (body, expected) in [
        (
            "let mut n = 1i64; let k = proc [&n] || { n = 5; };",
            "`n = 5`: `n.*` can't be assigned: it is behind a `&` reference",
        ),
        (
            "let mut n = 1i64; let k = proc [&n] || { n += 5; };",
            "`n += 5`: `n.*` can't be assigned: it is behind a `&` reference",
        ),
        (
            "let mut n = 1i64; let k = proc [&n] || { let r = &mut n; };",
            "`&mut n`: `n.*` can't be borrowed as mutable: it is behind a `&` reference",
        ),
        (
            "let mut n = 1i64; let k = proc [&n] || { let j = proc [&mut n] || { }; };",
            "`proc [&mut n] || { }`: `n.*` can't be borrowed as mutable: it is behind a `&` reference",
        ),
        (
            "let mut p = P { x: 1 }; let k = proc [&p] || { p.x = 5; };",
            "`p.x = 5`: `p.x` can't be assigned: it is behind a `&` reference",
        ),
        (
            "let mut v: Vec(i64) = Vec::new(); let k = proc [&v] || { v.push(1); };",
            "`v.push(1)`: `v.*` can't be borrowed as mutable: it is behind a `&` reference",
        ),
        (
            "let mut n = 1i64; let r = &n; let k = proc [r] || { r.* = 5; };",
            "`r.* = 5`: `r.*` can't be assigned: it is behind a `&` reference",
        ),
        (
            "let mut n = 1i64; let t = (&n, 1); let k = proc [t] || { t.0.* = 5; };",
            "`t.0.* = 5`: `t.0.*` can't be assigned: it is behind a `&` reference",
        ),
        (
            "let mut n = 1i64; let m = &mut n; let k = proc [&m] || { m.* = 5; };",
            "`m.* = 5`: `m.*` can't be assigned: it is behind a `&` reference",
        ),
    ] {
        refuses(body, expected);
    }
    allows("let mut n = 1i64; let k = proc [&mut n] || { n = 5; }; k();");
    allows("let mut n = 1i64; let r = &mut n; let k = proc [r] || { r.* = 5; }; k();");
    allows("let n = 1i64; let k = proc [n] || { n = 5; }; k();");
}

#[test]
fn nothing_changes_through_a_shared_reference_with_no_name() {
    for (body, expected) in [
        (
            "let n = 1i64; (&n).* = 5;",
            "`(&n).* = 5`: a temporary value can't be assigned: it is behind a `&` reference",
        ),
        (
            "let n = 1i64; id(&n).* = 5;",
            "`id(&n).* = 5`: a temporary value can't be assigned: it is behind a `&` reference",
        ),
        (
            "let n = 1i64; let r = &mut id(&n).*;",
            "`&mut id(&n).*`: a temporary value can't be borrowed as mutable: it is behind a `&` reference",
        ),
        (
            "let p = P { x: 1 }; p.me().set();",
            "`p.me().set()`: a temporary value can't be borrowed as mutable: it is behind a `&` reference",
        ),
        (
            "let xs = [1i64, 2]; part(&xs)[0] = 9;",
            "`part(&xs)[0] = 9`: a temporary value can't be assigned: it is behind a `&` reference",
        ),
    ] {
        refuses(body, expected);
    }
}

#[test]
fn an_index_that_is_changed_borrows_its_base_as_mutable() {
    // Q35.9: through `IndexMut`, for a range of an array too.
    refuses(
        "let xs = [1i64, 2]; let r = &mut xs[..];",
        "`xs[..]`: `xs` can't be borrowed as mutable: `xs` isn't declared `mut`",
    );
    refuses(
        "let mut xs = [1i64, 2]; let a = &mut xs[..]; let b = &mut xs[..]; a[0] = 1;",
        "`xs[..]`: `xs` can't be borrowed as mutable more than once at a time",
    );
    refuses(
        "let p = P { x: 1 }; p[0] = 2;",
        "`p[0]`: `p` can't be borrowed as mutable: `p` isn't declared `mut`",
    );
    rejects(
        "proc f(r: &[]i64) { r[1..][0] = 9; }",
        &["`r[1..]`: `r.*` can't be borrowed as mutable: it is behind a `&` reference"],
    );
    allows("let mut xs = [1i64, 2]; let a = &mut xs[..]; a[0] = 1; let b = &mut xs[..]; b[0] = 1;");
    allows("let xs = [1i64, 2]; let a = &xs[..]; let b = &xs[..]; let c = a[0] + b[0];");
    allows("let mut p = P { x: 1 }; p[0] = 2; p[p[0].truncate_into()] += 1;");
}

#[test]
fn an_array_seen_as_a_slice_is_still_the_array() {
    // The slice is the array's own storage, so it lives no longer.
    refuses(
        "let mut r: Option(&i64) = None; { let xs = [1i64, 2]; r = xs.get(0); } let s = r;",
        "`xs.get(0)`: `xs` doesn't live long enough: it is still borrowed where it goes out of scope",
    );
    refuses(
        "let mut xs = [1i64, 2]; let r = xs.get(0); xs = [3, 4]; let s = r;",
        "`xs = [3, 4]`: `xs` can't be assigned while it is borrowed",
    );
    refuses(
        "let xs = [1i64, 2]; xs.zero();",
        "`xs.zero()`: `xs` can't be borrowed as mutable: `xs` isn't declared `mut`",
    );
    allows("let mut xs = [1i64, 2]; xs.zero(); let r = xs.get(0);");
}
