//! Items and whole files (step 3).

use crate::common::{body, check_all, expr, file};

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
                "fn List(const T: type) -> type { record { len: usize, items: [16]T } }",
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
                "#[cyallo::runtime(blocking)] pub proc read();",
                "(file (#[cyallo::runtime(blocking)] pub proc read (params)))",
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
fn struct_is_answered_with_record() {
    const MESSAGE: &str = "there is no `struct`: write `const S = record { .. };`";
    check_all(
        file,
        &[
            (
                "struct S { a: i32 } fn f() {}",
                &format!("(file (fn f (params) (block)))\nerror 0..6: {MESSAGE}"),
            ),
            (
                "struct S(i32); const N = 1;",
                &format!("(file (const N 1))\nerror 0..6: {MESSAGE}"),
            ),
            (
                "struct S fn f() {}",
                &format!("(file (fn f (params) (block)))\nerror 0..6: {MESSAGE}"),
            ),
            (
                "pub struct S {} fn f() {}",
                &format!("(file (pub error) (fn f (params) (block)))\nerror 4..10: {MESSAGE}"),
            ),
        ],
    );
    // In a block, where the closing brace stays the block's own.
    let inside = file("fn f() { struct S { a: i32 } g(); struct S }");
    assert_eq!(inside.matches(MESSAGE).count(), 2, "{inside}");
    assert_eq!(inside.matches("\nerror").count(), 2, "{inside}");
    // `struct` is still a name.
    let name = body("let struct = 1; struct");
    assert!(!name.contains("error"), "{name}");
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
                "(file (fn f (params) (block)) (fn g (params) (block)))\nerror 6..7: `(` is not closed: expected `)`\n  fix 5..5: \")\"",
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
                "(file (mod m {} (fn f (params) (block))))\nerror 17..17: `{` is not closed: expected `}`\n  fix 17..17: \"}\"",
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
                "(file (pub fn f (params) (block)))\nerror 3..10: `pub` takes no restriction: an item is `pub`, `priv`, or visible in its component\n  fix 3..10: \"\"",
            ),
            (
                "fn f();",
                "(file (fn f (params)))\nerror 6..7: a `fn` or `proc` needs a body here, unless it is `#[cyallo::runtime]`\n  fix 6..7: \" {}\"",
            ),
            (
                "fn f(x: i32, &self) {}",
                "(file (fn f (params (: x i32) &self) (block)))\nerror 13..18: `self` must be the first parameter",
            ),
            (
                "fn max(const T: type = infer, a: T) -> T { a }",
                "(file (fn max (params (const T type) (: a T)) -> T (block a)))\nerror 21..28: a `const` parameter takes no default; inferred parameters go in brackets, `[T: Ord]`\n  fix 20..28: \"\"",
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
                "#[cyallo::runtime] fn f() -> i32;",
                "(file (#[cyallo::runtime] fn f (params) -> i32))",
            ),
            (
                "#[cyallo::runtime(blocking)] pub proc read();",
                "(file (#[cyallo::runtime(blocking)] pub proc read (params)))",
            ),
            (
                "#[cyallo::runtime] fn f() {}",
                "(file (#[cyallo::runtime] fn f (params) (block)))\nerror 26..28: a `#[cyallo::runtime]` routine has no body: the runtime implements it\n  fix 26..28: \";\"",
            ),
            (
                "#[cyallo::runtime] const C: i32;",
                "(file (#[cyallo::runtime] const C : i32))\nerror 31..32: a `const` needs a value, except in a trait or a world\nerror 0..18: only a `fn` or `proc` can be `#[cyallo::runtime]`",
            ),
            (
                "impl T { use a::b; }",
                "(file (impl T (use a::b)))\nerror 9..18: only `fn`, `proc` and `const` items are allowed in an `impl`",
            ),
            (
                "const T = trait { const N = 1; pub fn f(&self); };",
                "(file (const T (type (trait (const N 1) (pub fn f (params &self))))))\nerror 31..34: `pub` and `priv` are not allowed on trait members, trait implementations or world entries\n  fix 31..35: \"\"",
            ),
            (
                "impl Tr for T { pub fn f() {} }",
                "(file (impl Tr for T (pub fn f (params) (block))))\nerror 16..19: `pub` and `priv` are not allowed on trait members, trait implementations or world entries\n  fix 16..20: \"\"",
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
                "(file (#[a] error))\nerror 3..3: `[` is not closed: expected `]`\n  fix 3..3: \"]\"",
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

#[test]
fn priv_items() {
    check_all(
        file,
        &[
            ("priv fn f() {}", "(file (priv fn f (params) (block)))"),
            ("priv use a::b;", "(file (priv use a::b))"),
            (
                "mod m { priv const C = 1; }",
                "(file (mod m {} (priv const C 1)))",
            ),
        ],
    );
}

/// A keyword is a name where only a name can stand (Q25.1): after `.`, as
/// a field, and after `fn` or `proc`. Shorthand would make it a variable,
/// and the path roots are never names.
#[test]
fn keywords_as_names() {
    check_all(
        file,
        &[
            (
                "const R = record { weak: bool, delete: i32 };",
                "(file (const R (type (record (weak bool) (delete i32)))))",
            ),
            (
                "impl R { fn delete(&mut self) {} }",
                "(file (impl R (fn delete (params &mut self) (block))))",
            ),
            (
                "fn f() { r.delete(); r.weak = true; }",
                "(file (fn f (params) (block (; (method r delete)) (; (= (. r weak) true)))))",
            ),
            (
                "fn f() { let x = R::{ weak: true }; }",
                "(file (fn f (params) (block (let x = (init R (weak true))))))",
            ),
            (
                "fn f() { let R { weak: w, .. } = r; }",
                "(file (fn f (params) (block (let (struct R (weak w) ..) = r))))",
            ),
            (
                "fn f() { fn match() {} }",
                "(file (fn f (params) (block (fn match (params) (block)))))",
            ),
            (
                "fn f() { let x = .{ weak }; }",
                "(file (fn f (params) (block (let x = (.{})))))\nerror 20..24: expected an identifier, found `weak`",
            ),
            (
                "fn self() {}",
                "(file (error))\nerror 3..7: expected an identifier, found `self`",
            ),
        ],
    );
}
