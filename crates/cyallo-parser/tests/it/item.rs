//! Items and whole files (step 3).

use crate::common::{check_all, expr, file};

#[test]
fn const_items_name_types_and_values() {
    check_all(
        file,
        &[
            ("", "(file)"),
            ("const N = 16;", "(file (const N 16))"),
            ("const N: usize = 16;", "(file (const N : usize 16))"),
            ("const Meters = f64;", "(file (const Meters f64))"),
            (
                "const Point = record { x: f64, y: f64 };",
                "(file (const Point (type (record (x f64) (y f64)))))",
            ),
            (
                "const IntList = List(i32);",
                "(file (const IntList (call List i32)))",
            ),
            (
                "pub const Shape = enum { Point, Circle: f64, Rect: record { w: f64, h: f64 }, };",
                "(file (pub const Shape (type (enum Point (Circle f64) (Rect (record (w f64) (h f64)))))))",
            ),
        ],
    );
}

#[test]
fn traits_hold_routine_signatures() {
    check_all(
        file,
        &[
            (
                "const Logger = trait { proc info(&mut self, message: string); };",
                "(file (const Logger (type (trait (proc info (params &mut self (: message string)))))))",
            ),
            (
                "const Shape = trait { fn area(&self) -> f64; fn twice(&self) -> f64 { self.area() * 2.0 } };",
                "(file (const Shape (type (trait (fn area (params &self) -> f64) (fn twice (params &self) -> f64 (block (* (method self area) 2.0)))))))",
            ),
            (
                "const Empty = trait {};",
                "(file (const Empty (type (trait))))",
            ),
        ],
    );
}

#[test]
fn routines() {
    check_all(
        file,
        &[
            ("proc main() {}", "(file (proc main (params) (block)))"),
            (
                "fn area(w: u32, h: u32) -> u32 { w * h }",
                "(file (fn area (params (: w u32) (: h u32)) -> u32 (block (* w h))))",
            ),
            (
                "fn List(const T: type) -> type { record { len: usize, items: [T; 16] } }",
                "(file (fn List (params (const T type)) -> type (block (type (record (len usize) (items (array T 16)))))))",
            ),
            (
                "fn Buf(const N: usize, x: T) -> T { x }",
                "(file (fn Buf (params (const N usize) (: x T)) -> T (block x)))",
            ),
            (
                "fn pair((a, b): (i32, i32), mut c: i32) {}",
                "(file (fn pair (params (: (tuple a b) (tuple i32 i32)) (: (mut c) i32)) (block)))",
            ),
            (
                "proc run(self: gc Self, _: i32) {}",
                "(file (proc run (params (self (gc Self)) (: _ i32)) (block)))",
            ),
            ("fn f(self) {}", "(file (fn f (params self) (block)))"),
            (
                "proc main() { let x = 1; std::io::print(x); }",
                "(file (proc main (params) (block (let x = 1) (; (call std::io::print x)))))",
            ),
        ],
    );
}

#[test]
fn impl_blocks() {
    check_all(
        file,
        &[
            (
                "impl Point { fn length_squared(&self) -> f64 { self.x * self.x + self.y * self.y } }",
                "(file (impl Point (fn length_squared (params &self) -> f64 (block (+ (* (. self x) (. self x)) (* (. self y) (. self y)))))))",
            ),
            (
                "impl Logger for Console { proc info(&mut self, message: string) { std::io::print(message); } }",
                "(file (impl Logger for Console (proc info (params &mut self (: message string)) (block (; (call std::io::print message))))))",
            ),
            (
                "impl List(i32) { const EMPTY = 0; pub fn len(&self) -> usize { self.len } }",
                "(file (impl (app List i32) (const EMPTY 0) (pub fn len (params &self) -> usize (block (. self len)))))",
            ),
            ("impl T {}", "(file (impl T))"),
        ],
    );
}

#[test]
fn modules_and_use() {
    check_all(
        file,
        &[
            ("mod foo;", "(file (mod foo))"),
            (
                "mod foo { fn f() {} }",
                "(file (mod foo {} (fn f (params) (block))))",
            ),
            ("use a::b;", "(file (use a::b))"),
            ("use a::{b, c};", "(file (use (a::{} b c)))"),
            ("use crate::a;", "(file (use crate::a))"),
            ("use super::super::a;", "(file (use super::super::a))"),
            ("use self::a::b;", "(file (use self::a::b))"),
            ("use a::b as c;", "(file (use (as a::b c)))"),
            ("use a::*;", "(file (use a::*))"),
            (
                "use a::{b::{c, d as e}, f::*, self};",
                "(file (use (a::{} (b::{} c (as d e)) f::* self)))",
            ),
            ("use std::gc::pin;", "(file (use std::gc::pin))"),
            ("use {a, b};", "(file (use ({} a b)))"),
        ],
    );
}

#[test]
fn attributes_and_visibility() {
    check_all(
        file,
        &[
            (
                "#[test] proc t() {}",
                "(file (#[test] proc t (params) (block)))",
            ),
            (
                "#[native(blocking)] pub proc read() {}",
                "(file (#[native(blocking)] pub proc read (params) (block)))",
            ),
            (
                "#[a] #[b::c(x, (y))] const N = 1;",
                "(file (#[a] #[b::c(x, (y))] const N 1))",
            ),
            ("pub mod m;", "(file (pub mod m))"),
            ("pub use a::b;", "(file (pub use a::b))"),
        ],
    );
}

#[test]
fn file_level_recovery() {
    check_all(
        file,
        &[
            (
                "let x = 1; fn f() {}",
                "(file (fn f (params) (block)))\nerror 0..10: only declarations are allowed here, not statements",
            ),
            (
                "f(); g(); const N = 1;",
                "(file (const N 1))\nerror 0..9: only declarations are allowed here, not statements",
            ),
            (
                "} fn f() {}",
                "(file (fn f (params) (block)))\nerror 0..1: expected an item, found `}`",
            ),
            (
                "const N = 1 const M = 2;",
                "(file (const N 1) (const M 2))\nerror 12..17: expected `;`, found `const`",
            ),
            (
                "fn f( { } fn g() {}",
                "(file (fn f (params) (block)) (fn g (params) (block)))\nerror 6..7: `(` is not closed: expected `)`",
            ),
            (
                "const = 1; fn g() {}",
                "(file (error) (fn g (params) (block)))\nerror 6..7: expected an identifier, found `=`",
            ),
            (
                "impl T { let x = 1; fn f() {} }",
                "(file (impl T (fn f (params) (block))))\nerror 9..19: only declarations are allowed here, not statements",
            ),
            (
                "mod m { fn f() {}",
                "(file (mod m {} (fn f (params) (block))))\nerror 17..17: `{` is not closed: expected `}`",
            ),
        ],
    );
}

#[test]
fn item_diagnostics() {
    check_all(
        file,
        &[
            (
                "pub(crate) fn f() {}",
                "(file (pub fn f (params) (block)))\nerror 3..10: `pub` takes no restriction: `pub` is the only visibility",
            ),
            (
                "fn f();",
                "(file (fn f (params)))\nerror 6..7: a `fn` or `proc` needs a body here",
            ),
            (
                "fn f(x: i32, &self) {}",
                "(file (fn f (params (: x i32) &self) (block)))\nerror 13..18: `self` must be the first parameter",
            ),
            (
                "fn max(const T: type = infer, a: T) -> T { a }",
                "(file (fn max (params (const T type) (: a T)) -> T (block a)))\nerror 21..28: a `const` parameter takes no default; inferred parameters go in brackets, `[T: Ord]`",
            ),
            (
                // `where` is not a keyword: bounds go on the parameter (S4).
                "fn f(x: T) where T: Ord {}",
                "(file (fn f (params (: x T))))\nerror 11..16: expected a block, found identifier",
            ),
            (
                "const N: i32;",
                "(file (const N : i32))\nerror 12..13: a `const` needs a value, except in a trait or a world",
            ),
            (
                "fn f() {} #![world(w)]",
                "(file (fn f (params) (block)) (error))\nerror 10..22: `#![..]` is only allowed at the start of a file\nerror 22..22: expected an item, found end of input",
            ),
            (
                "extern fn f(); fn g() {}",
                "(file (error) (fn g (params) (block)))\nerror 0..14: `extern` declarations are not designed yet",
            ),
            (
                "impl T { use a::b; }",
                "(file (impl T (use a::b)))\nerror 9..18: only `fn`, `proc` and `const` items are allowed in an `impl`",
            ),
            (
                "const T = trait { const N = 1; pub fn f(&self); };",
                "(file (const T (type (trait (const N 1) (pub fn f (params &self))))))\nerror 31..34: `pub` is not allowed on trait members, trait implementations or world entries",
            ),
            (
                "impl Tr for T { pub fn f() {} }",
                "(file (impl Tr for T (pub fn f (params) (block))))\nerror 16..19: `pub` is not allowed on trait members, trait implementations or world entries",
            ),
            (
                "fn f(x) {}",
                "(file (fn f (params (: x (error))) (block)))\nerror 6..7: expected `:`, found `)`",
            ),
            (
                "use a::;",
                "(file (use a))\nerror 7..8: expected an identifier, found `;`",
            ),
            (
                "#[a",
                "(file (#[a] error))\nerror 3..3: `[` is not closed: expected `]`",
            ),
        ],
    );
}

#[test]
fn enum_and_trait_in_expression_position() {
    check_all(
        expr,
        &[
            ("enum { A, B: i32 }", "(type (enum A (B i32)))"),
            ("enum {}", "(type (enum))"),
            ("trait {}", "(type (trait))"),
        ],
    );
}
