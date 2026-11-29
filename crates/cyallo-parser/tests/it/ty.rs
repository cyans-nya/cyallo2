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
fn tuples_arrays_and_slices() {
    check_all(
        ty,
        &[
            ("()", "(tuple)"),
            ("(T)", "(paren T)"),
            ("(T,)", "(tuple T)"),
            ("(A, B)", "(tuple A B)"),
            ("[T; 16]", "(array T 16)"),
            ("[T; N * 2]", "(array T (* N 2))"),
            ("[T]", "(slice T)"),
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
            ("dynamic { a: T, }", "(dynamic (a T))"),
            (
                "record { foo: record { bar: i32 } }",
                "(record (foo (record (bar i32))))",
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
