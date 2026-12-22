//! A plain `gc` pointer kept in memory the collector doesn't scan (Q60.8).

use super::*;

/// The message for `ty` keeping `inner`.
fn kept(ty: &str, inner: &str) -> String {
    format!(
        "`{ty}` keeps `{inner}`, which holds a `gc` pointer, in memory the collector doesn't scan: make the pointer a registered root, `pinned gc T` with `x.pin()` or `indirect gc T` with `x.indirect()`, or put the container itself on the gc heap, as `gc Vec(gc Node)`"
    )
}

#[test]
fn rc_box_and_vec_reject_a_plain_gc_pointer_at_any_depth() {
    let (program, analysis) = check(
        "use core::vec::Vec;
         use core::boxed::Box;
         const Node = record { x: i32 };
         const Holder = record { id: i32, node: gc Node };
         const Outer = record { inner: Holder };
         const Frozen = record { node: frozen gc Node };
         const Weak = record { node: weak gc Node, n: Vec(i32) };
         const Maybe = enum { Empty, Full: Outer };
         fn Pair(const T: type) -> type { record { a: T, node: gc Node } }
         fn vec(v: Vec(gc Node)) {}
         fn boxed(b: Box(Outer)) {}
         fn shared(r: rc Holder) {}
         fn weak_shared(r: weak rc Frozen) {}
         fn variants(v: Vec(Maybe)) {}
         fn items(v: Vec((i32, [2]gc Node))) {}
         fn nested(v: Vec(Vec(gc Node))) {}
         fn built[T](v: Vec(Pair(T))) {}
         fn weak(v: Vec(weak gc Node), r: rc Weak) {}
         proc main() {}",
    );
    let expected = [
        ("Vec(gc Node)", "gc Node"),
        ("Box(Outer)", "Outer"),
        ("rc Holder", "Holder"),
        ("weak rc Frozen", "Frozen"),
        ("Vec(Maybe)", "Maybe"),
        ("Vec((i32, [2]gc Node))", "(i32, [2]gc Node)"),
        // The inner `Vec`; the outer one keeps a `Vec`, which is no
        // `gc` pointer.
        ("Vec(gc Node)", "gc Node"),
        ("Vec(Pair(T))", "Pair(T)"),
        // No weak root is built yet.
        ("Vec(weak gc Node)", "weak gc Node"),
        ("rc Weak", "Weak"),
    ]
    .map(|(ty, inner)| format!("`{ty}`: {}", kept(ty, inner)));
    assert_eq!(errors(&program, &analysis), expected);
}

#[test]
fn registered_roots_and_the_gc_heap_are_accepted() {
    let (program, analysis) = check(
        "use core::vec::Vec;
         use core::boxed::Box;
         const Node = record { x: i32 };
         const Pinned = record { node: pinned gc Node };
         const Indirect = record { node: indirect gc Node };
         const Shared = record { node: rc Node, n: Vec(i32) };
         const Kinds = enum { A: Pinned, B: Indirect, C: Shared };
         fn roots(a: Vec(pinned gc Node), b: Vec(indirect gc Node)) {}
         fn records(a: rc Pinned, b: Box(Indirect), c: Vec(Shared), d: Vec(Kinds)) {}
         fn others(a: Vec(rc Node), b: Box(Shared), c: rc Vec(i32), d: Box(Box(i32))) {}
         fn on_gc_heap(a: gc Vec(gc Node), b: frozen gc Box(gc Node)) {}
         fn generic[T](v: Vec(T), r: rc T, b: Box(T)) {}
         proc main() {
             let v: gc Vec(gc Node) = gc Vec::new();
             v.push(gc Node{ x: 1 });
         }",
    );
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
}

#[test]
fn an_inferred_container_is_reported_where_it_is_made() {
    let (program, analysis) = check(
        "use core::vec::Vec;
         const Node = record { x: i32 };
         const Holder = record { node: gc Node };
         proc main() {
             let r = rc Holder{ node: gc Node{ x: 1 } };
             let v = Vec::new();
             v.push(gc Node{ x: 2 });
             let w = Vec::new();
             w.push(gc Node{ x: 3 });
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            format!(
                "`rc Holder{{ node: gc Node{{ x: 1 }} }}`: {}",
                kept("rc Holder", "Holder")
            ),
            // Once per file for each type: the second `Vec::new()` makes
            // the same one.
            format!("`Vec::new()`: {}", kept("Vec(gc Node)", "gc Node")),
        ]
    );
}

#[test]
fn a_written_type_takes_the_place_of_the_expression_that_has_it() {
    let (program, analysis) = check(
        "use core::vec::Vec;
         const Node = record { x: i32 };
         proc main() {
             let v: Vec(gc Node) = Vec::new();
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [format!(
            "`Vec(gc Node)`: {}",
            kept("Vec(gc Node)", "gc Node")
        )]
    );
}
