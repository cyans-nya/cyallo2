//! `gc ref` and `frozen gc ref` (Q34.5): what makes one, and what may be
//! done with it.

use super::*;

const TYPES: &str = "use core::collections::Vec;
const P = record { x: i64, items: [3]i64, pair: (i64, i64) };
impl P {
    proc bump(self: gc ref Self) { self.x += 1; }
    fn read(self: frozen gc ref Self) -> i64 { self.x }
}
";

fn problems(source: &str) -> Vec<String> {
    let (program, analysis) = check(&format!("{TYPES}{source}\nproc main() {{}}"));
    errors(&program, &analysis)
}

fn accepts(source: &str) {
    assert_eq!(problems(source), Vec::<String>::new(), "for:\n{source}");
}

fn rejects(source: &str, at: &str, message: &str) {
    assert_eq!(
        problems(source),
        [format!("`{at}`: {message}")],
        "for:\n{source}"
    );
}

const NOT_IN_GC: &str =
    "a `gc ref` points into a `gc` object: this is no field, tuple item or array item of one";

#[test]
fn a_gc_ref_is_made_of_a_field_an_item_or_a_whole_object() {
    accepts("proc f(p: gc P) { let r: gc ref i64 = gc ref p.x; r.* = 1; }");
    accepts("proc f(p: gc P) { let r = gc ref p.items[2]; r.* = 1; }");
    accepts("proc f(p: gc P) { let r = gc ref p.pair.1; r.* = 1; }");
    accepts("proc f(p: gc P) { let r = gc ref p.*; r.x = 1; let s = gc ref r.pair; }");
    accepts("proc f(p: frozen gc P) { let r: frozen gc ref i64 = frozen gc ref p.x; }");
    // `frozen gc ref` is made and read in a `fn`, and called on.
    accepts("fn f(p: frozen gc P) -> i64 { let r = frozen gc ref p.*; r.read() + r.x }");
    accepts("proc f(p: gc P) { let r = gc ref p.*; r.bump(); }");
}

#[test]
fn only_a_place_in_a_gc_object_is_referred_to() {
    rejects(
        "proc f() { let mut p = 1i64; let r = gc ref p; }",
        "gc ref p",
        NOT_IN_GC,
    );
    rejects(
        "proc f(p: &mut P) { let r = gc ref p.x; }",
        "gc ref p.x",
        NOT_IN_GC,
    );
    // A slice's items are reached through a reference, not the object: a
    // buffer's move as it grows.
    rejects(
        "proc f(s: &[]P) { let r = gc ref s[0].x; }",
        "gc ref s[0].x",
        NOT_IN_GC,
    );
    // A payload is there only while its variant is.
    rejects(
        "proc f(o: gc Option(i64)) { match o.* { Some(n) => { let r = gc ref n; } None => {} } }",
        "gc ref n",
        NOT_IN_GC,
    );
}

#[test]
fn a_frozen_object_has_only_frozen_refs() {
    rejects(
        "proc f(p: gc P) { let r = frozen gc ref p.x; }",
        "frozen gc ref p.x",
        "the object may change, so a reference into it is a `gc ref`, not a `frozen gc ref`",
    );
    rejects(
        "proc f(p: frozen gc P) { let r = gc ref p.x; }",
        "gc ref p.x",
        "the object is frozen, so a reference into it is a `frozen gc ref`",
    );
    rejects(
        "proc f(r: frozen gc ref P) { r.x = 2; }",
        "r.x",
        "this writes into a `frozen gc ref P` object, whose fields never change once it is made",
    );
}

#[test]
fn a_gc_ref_is_of_a_fixed_size_and_kept_where_the_collector_looks() {
    rejects(
        "proc f(a: gc ref []u8) {}",
        "gc ref []u8",
        "a `gc ref` points to a value of a fixed size",
    );
    let kept = problems("proc f() { let v: Vec(gc ref P) = Vec::new(); }");
    assert!(
        kept.len() == 1 && kept[0].contains("in memory the collector doesn't scan"),
        "{kept:?}"
    );
}

#[test]
fn an_object_is_not_taken_for_a_ref() {
    // A method that takes a reference is called on one already made.
    rejects(
        "proc f(p: gc P) { p.bump(); }",
        "p",
        "expected `gc ref P`, found `gc P`",
    );
    rejects(
        "proc f(p: gc P) { let r: gc i64 = gc ref p.x; }",
        "gc ref p.x",
        "expected `gc i64`, found `gc ref i64`",
    );
}

#[test]
fn a_frozen_gc_ref_is_shared_between_tasks_and_a_gc_ref_is_not() {
    accepts(
        "fn shared[T: core::marker::Send + core::marker::Sync]() {}
         proc f() { shared::[frozen gc ref i64](); }",
    );
    let refused = problems(
        "fn shared[T: core::marker::Sync]() {}
         proc f() { shared::[gc ref i64](); }",
    );
    assert!(
        refused.len() == 1 && refused[0].contains("Sync"),
        "{refused:?}"
    );
}
