//! Types.

use crate::common::{check_all, ty};

#[test]
fn paths_and_type_building_calls() {
    check_all(
        ty,
        &[
            ("i32", "i32"),
            ("std::io::File", "std::io::File"),
            ("Self", "Self"),
            ("List(i32)", "(app List i32)"),
            ("Map(string, List(i32))", "(app Map string (app List i32))"),
            ("Buf(16)", "(app Buf 16)"),
            ("Buf(-1)", "(app Buf (neg 1))"),
            ("Buf({ N + 1 })", "(app Buf (block (+ N 1)))"),
            ("Buf(N)", "(app Buf N)"),
            ("Pair(gc T, &U)", "(app Pair (gc T) (& U))"),
        ],
    );
}

#[test]
fn any_value_is_a_type_argument() {
    check_all(
        ty,
        &[
            ("Buf(N + 1)", "(app Buf (+ N 1))"),
            ("Buf(N * 2, M)", "(app Buf (* N 2) M)"),
            ("H(i32, .{ on: true })", "(app H i32 (.{} (on true)))"),
            (
                "H(i32, Opts { on: true })",
                "(app H i32 (lit Opts (on true)))",
            ),
            ("H(!on)", "(app H (! on))"),
            ("H(N.len)", "(app H (. N len))"),
            ("H(a::B)", "(app H a::B)"),
            ("H(List(i32))", "(app H (app List i32))"),
            ("H((1, true))", "(app H (tuple 1 true))"),
            ("H((i32, bool))", "(app H (tuple i32 bool))"),
            ("H([1, 2])", "(app H (array 1 2))"),
            ("H([4]u8)", "(app H (array u8 4))"),
            (
                "H(record { x: [4]u8 })",
                "(app H (record (x (array u8 4))))",
            ),
        ],
    );
}

#[test]
fn tuples_arrays_and_slices() {
    check_all(
        ty,
        &[
            ("()", "(tuple)"),
            ("(T)", "(paren T)"),
            ("(T,)", "(tuple T)"),
            ("(A, B)", "(tuple A B)"),
            ("[16]T", "(array T 16)"),
            ("[N * 2]T", "(array T (* N 2))"),
            ("[]T", "(slice T)"),
            ("&[]u8", "(& (slice u8))"),
            ("[3][4]f32", "(array (array f32 4) 3)"),
            ("[2](i32, i32)", "(array (tuple i32 i32) 2)"),
            // Rust's forms, with a fix (S37).
            (
                "[T; 16]",
                "(array T 16)
error 0..7: the length goes before the element type: write `[N]T` for an array and `[]T` for a slice
  fix 0..7: \"[16]T\"",
            ),
            (
                "&[u8]",
                "(& (slice u8))
error 1..5: the length goes before the element type: write `[N]T` for an array and `[]T` for a slice
  fix 1..5: \"[]u8\"",
            ),
        ],
    );
}

#[test]
fn qualified_paths() {
    check_all(
        ty,
        &[
            ("<T as It>::Item", "(qualified T It Item)"),
            (
                "<Vec(T) as From(i64)>::X",
                "(qualified (app Vec T) (app From i64) X)",
            ),
            // `<<` opens two.
            (
                "<<T as It>::Item as Jt>::X",
                "(qualified (qualified T It Item) Jt X)",
            ),
            ("Vec(<T as It>::Item)", "(app Vec (qualified T It Item))"),
        ],
    );
}

#[test]
fn references_and_pointers() {
    check_all(
        ty,
        &[
            ("&T", "(& T)"),
            ("&mut T", "(&mut T)"),
            ("&&T", "(& (& T))"),
            ("&&mut T", "(& (&mut T))"),
            ("gc T", "(gc T)"),
            ("rc T", "(rc T)"),
            ("weak gc T", "(weak-gc T)"),
            ("weak rc T", "(weak-rc T)"),
            ("pinned gc T", "(pinned-gc T)"),
            ("indirect gc T", "(indirect-gc T)"),
            ("&dyn Logger", "(& (dyn Logger))"),
            ("gc dyn Logger", "(gc (dyn Logger))"),
            (
                "&mut object",
                "(&mut (error))\nerror 11..11: expected `{`, found end of input",
            ),
        ],
    );
}

#[test]
fn shapes() {
    check_all(
        ty,
        &[
            ("record { x: f64, y: f64 }", "(record (x f64) (y f64))"),
            ("record {}", "(record)"),
            ("object { name: string }", "(object (name string))"),
            ("gc object {}", "(gc (object))"),
            ("dynamic { a: T, b?: U }", "(dynamic (a T) (b? U))"),
            ("dynamic { a?: T, .. }", "(dynamic (a? T) ..)"),
            ("dynamic { .. }", "(dynamic ..)"),
            // `_` marks a type that may grow (Q30.8).
            ("record { x: f64, _ }", "(record (x f64) _)"),
            ("object { _ }", "(object _)"),
            ("enum { A, B: i32, _ }", "(enum A (B i32) _)"),
            (
                "enum { A, _, B }",
                "(enum A _)\nerror 13..14: expected `}`, found identifier",
            ),
            (
                "dynamic { x: i32, _ }",
                "(dynamic (x i32) ..)\nerror 18..19: `_` marks a record or enum that may grow; a `dynamic` view that allows more fields is open with `..`\n  fix 18..19: \"..\"",
            ),
            ("dynamic { a: T, }", "(dynamic (a T))"),
            (
                "record { foo: record { bar: i32 } }",
                "(record (foo (record (bar i32))))",
            ),
        ],
    );
}

/// A header names the markers a type gives up (Q34.4).
#[test]
fn marker_headers() {
    check_all(
        ty,
        &[
            ("record: !Plain {}", "(record (: !Plain))"),
            (
                "record: !Plain + !Send { x: f64, _ }",
                "(record (: !Plain !Send) (x f64) _)",
            ),
            (
                "object: !core::marker::Sync { a: T }",
                "(object (: !core::marker::Sync) (a T))",
            ),
            ("enum: !Send { A, B: i32 }", "(enum (: !Send) A (B i32))"),
            (
                "record: Plain {}",
                "(record (: !Plain))\nerror 8..13: a type's header lists the markers it gives up, each after `!`: `record: !Plain { .. }`\n  fix 8..8: \"!\"",
            ),
            (
                "record: ! {}",
                "(record)\nerror 10..11: expected a type, found `{`",
            ),
        ],
    );
}

#[test]
fn routine_types() {
    check_all(
        ty,
        &[
            ("fn()", "(fn (params))"),
            ("fn(i32, i32) -> i32", "(fn (params i32 i32) -> i32)"),
            ("proc(&mut Log)", "(proc (params (&mut Log)))"),
            ("fn() -> fn() -> T", "(fn (params) -> (fn (params) -> T))"),
            ("gc proc(T) -> U", "(gc (proc (params T) -> U))"),
        ],
    );
}

#[test]
fn field_visibility() {
    check_all(
        ty,
        &[
            (
                "record { priv x: f64, y: f64 }",
                "(record (priv x f64) (y f64))",
            ),
            ("object { priv name: Utf8 }", "(object (priv name Utf8))"),
            (
                "record { pub x: f64 }",
                "(record (x f64))\nerror 9..12: a field takes its record's visibility: only `priv` narrows it\n  fix 9..13: \"\"",
            ),
            (
                "dynamic { priv x: i32 }",
                "(dynamic (x i32))\nerror 10..14: a `dynamic` field takes no visibility: it is a view of what the viewed value has\n  fix 10..15: \"\"",
            ),
            // A variant takes its enum's visibility.
            (
                "enum { pub A, priv B: i32 }",
                "(enum A (B i32))\nerror 7..10: a variant takes its enum's visibility: write no `pub` or `priv` on it\n  fix 7..11: \"\"\nerror 14..18: a variant takes its enum's visibility: write no `pub` or `priv` on it\n  fix 14..19: \"\"",
            ),
        ],
    );
}

/// Lifetimes are written as in Rust (Q33); a type-building `fn` takes one
/// as a bare parameter and a use passes one positionally.
#[test]
fn lifetimes() {
    check_all(
        ty,
        &[
            ("&'a T", "(& 'a T)"),
            ("&'a mut T", "(&mut 'a T)"),
            ("&&'a T", "(& (& 'a T))"),
            ("Parser('a, i32)", "(app Parser 'a i32)"),
            ("Parser('_, i32)", "(app Parser '_ i32)"),
        ],
    );
    check_all(
        crate::common::file,
        &[
            (
                "fn Parser('a, const T: type) -> type { record { input: &'a utf8 } }",
                "(file (fn Parser (params 'a (const T type)) -> type (block (type (record (input (& 'a utf8)))))))",
            ),
            (
                // An ordinary routine declares its lifetimes in the brackets.
                "fn first['a, T](xs: &'a List(T)) -> &'a T {}",
                "(file (fn first (generics 'a T) (params (: xs (& 'a (app List T)))) -> (& 'a T) (block)))",
            ),
            (
                "fn f['a, 'b: 'a + 'c, T: Ord](x: &'b T) {}",
                "(file (fn f (generics 'a (: 'b 'a 'c) (: T Ord)) (params (: x (& 'b T))) (block)))",
            ),
            (
                "impl['a] Parser('a, i32) {}",
                "(file (impl (generics 'a) (app Parser 'a i32)))",
            ),
        ],
    );
}

/// `frozen gc T` (Q34): a `gc` object that never changes, which tasks may
/// share. `frozen` needs `gc` after it.
#[test]
fn frozen_pointers() {
    check_all(
        ty,
        &[
            ("frozen gc Config", "(frozen-gc Config)"),
            ("Vec(frozen gc Node)", "(app Vec (frozen-gc Node))"),
            (
                "frozen rc T",
                "(error)\nerror 0..11: `frozen` must be followed by `gc`\n  fix 7..9: \"gc\"",
            ),
        ],
    );
    check_all(
        crate::common::expr,
        &[
            (
                "frozen gc Config::{ a: 1 }",
                "(frozen-gc (init Config (a 1)))",
            ),
            (
                "frozen x",
                "(frozen-gc x)\nerror 0..6: `frozen` must be followed by `gc`\n  fix 6..6: \" gc\"",
            ),
        ],
    );
}

#[test]
fn ranged_integers() {
    check_all(
        ty,
        &[
            ("u8 in 0..=100", "(in u8 0 100)"),
            ("u64 in 1..", "(in u64 1 ~)"),
            ("i8 in ..=0", "(in i8 ~ 0)"),
            ("i32 in -10..=10", "(in i32 (neg 10) 10)"),
            ("u8 in 0..=N - 1", "(in u8 0 (- N 1))"),
            ("Option(u64 in 1..)", "(app Option (in u64 1 ~))"),
            ("Option(u8 in 0..=9)", "(app Option (in u8 0 9))"),
            ("(u8 in 0..=9, u8)", "(tuple (in u8 0 9) u8)"),
            ("&Digit", "(& Digit)"),
        ],
    );
}
