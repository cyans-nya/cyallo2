//! MIR: building, the text form, moves, borrows, drops and exhaustiveness.

#[path = "mir/borrows.rs"]
mod borrows;
#[path = "mir/chosen.rs"]
mod chosen;
mod common;
#[path = "mir/mutability.rs"]
mod mutability;
#[path = "mir/routines.rs"]
mod routines;
#[path = "mir/signatures.rs"]
mod signatures;
#[path = "mir/traits.rs"]
mod traits;

use common::{air_errors, errors, load, text};
use cyallo_air::DefId;
use cyallo_air::types::{ConstClass, TyId};
use cyallo_hir::hir::ItemKind;
use cyallo_mir::BodyOwner;
use cyallo_mir::mir::LocalKind;

/// MIR problems for `source`, which must have no analysis problem.
fn mir_errors(source: &str) -> Vec<String> {
    let (program, analysis, mir) = load(source);
    assert_eq!(air_errors(&program, &analysis), Vec::<String>::new());
    errors(&program, &mir)
}

/// The text of the body named `name` in `main.ya`.
fn body(source: &str, name: &str) -> String {
    let (program, analysis, mir) = load(source);
    let file = common::main_file(&program);
    let (id, _) = mir
        .bodies_in(file)
        .find(|&(id, _)| cyallo_mir::print::body_name(&program, &mir, id) == name)
        .unwrap_or_else(|| panic!("no body `{name}`"));
    cyallo_mir::print::body(&program, &analysis, &mir, id)
}

#[test]
fn every_body_of_core_lowers() {
    // MIR is built only from a checked program, and the playground's
    // examples aren't yet: they use `std` and adapters not written.
    let examples = ["const Point = record { x: f64, y: f64 };
         const ORIGIN: Point = .{ x: 0.0, y: 0.0 };
         fn norm(p: &Point) -> f64 { p.x * p.x + p.y * p.y }
         proc main() { let n = norm(&ORIGIN); }"];
    for source in examples {
        let (program, analysis, mir) = load(source);
        // Every routine with a body that runs, and every `const` value, has
        // a body, in `core` and in the program.
        for (index, file) in program.files.iter().enumerate() {
            let file_id = cyallo_air::FileId(index as u32);
            for item in file.hir.item_ids() {
                let def = DefId {
                    file: file_id,
                    item,
                };
                let wanted = match file.hir.item(item).kind {
                    ItemKind::Routine(r) => {
                        r.body.is_some()
                            && analysis
                                .types
                                .routines
                                .get(&def)
                                .is_some_and(|s| !s.builds_type)
                    }
                    ItemKind::Const { value: Some(_), .. } => {
                        analysis.types.consts.get(&def) == Some(&ConstClass::Value)
                    }
                    _ => false,
                };
                if wanted {
                    assert!(
                        mir.bodies.iter().any(|b| matches!(
                            b.owner,
                            BodyOwner::Routine(d) | BodyOwner::Const(d) if d == def
                        )),
                        "no MIR for an item of {}",
                        file.path
                    );
                }
            }
        }
        // Every block ends where it should, and `core` has no problem.
        for b in &mir.bodies {
            assert!(!b.blocks.is_empty());
        }
        let in_core: Vec<_> = mir
            .errors
            .iter()
            .filter(|e| {
                e.place()
                    .is_some_and(|(f, _)| program.file(f).path != "main.ya")
            })
            .collect();
        assert!(in_core.is_empty(), "{in_core:?}");
        // The text form covers every body.
        assert!(!text(&program, &analysis, &mir).contains("bb0: {\n    }"));
    }
}

#[test]
fn text_form_of_a_branch() {
    let text = body(
        "fn abs(x: i64) -> i64 { if x < 0 { -x } else { x } }",
        "abs",
    );
    assert_eq!(
        text,
        "fn abs(_1: i64) -> i64 {
    let _2: bool;

    bb0: {
        StorageLive(_2);
        _2 = copy _1 < 0;
        switch copy _2 [0: bb1, otherwise: bb2];
    }

    bb1: {
        StorageDead(_2);
        _0 = copy _1;
        goto -> bb3;
    }

    bb2: {
        _0 = -copy _1;
        StorageDead(_2);
        goto -> bb3;
    }

    bb3: {
        StorageDead(_1);
        return;
    }
}
"
    );
}

#[test]
fn a_dynamic_property_is_an_operation_and_a_declared_field_a_place() {
    let text = body(
        "proc props(o: gc object { name: i32, .. }) -> i32 {
             o.score = 1;
             o.name
         }",
        "props",
    );
    assert!(
        text.contains("set_prop(copy _1, \"score\", 1, feedback: #0);"),
        "{text}"
    );
    assert!(text.contains("_0 = copy _1.*.name;"), "{text}");
    let text = body(
        "proc read(v: gc dynamic { name?: i32 }) -> Option(i32) { v.name }",
        "read",
    );
    assert!(
        text.contains("_2 = copy _1;")
            && text.contains("_0 = get_prop(copy _2, \"name\", feedback: #0);"),
        "{text}"
    );
}

#[test]
fn desugared_loops_and_question_marks_call_trait_members() {
    let text = body(
        "proc sum(n: i32) -> i32 {
             let mut total = 0;
             for i in 0..n { total += i; }
             total
         }",
        "sum",
    );
    assert!(
        text.contains("= core::range::Range(i32){ start: 0, end: copy _1 };"),
        "{text}"
    );
    assert!(
        text.contains("= core::iter::IntoIterator::into_iter(move "),
        "{text}"
    );
    assert!(
        text.contains("= core::iter::Iterator::next(move "),
        "{text}"
    );
    // The item goes straight from `next`'s `Some` into `i`.
    assert!(text.contains("_2 = copy _2 + copy _7;"), "{text}");
    let text = body(
        "fn first(o: Option(i32)) -> Option(i32) { let n = o?; Some(n + 1) }",
        "first",
    );
    assert!(
        text.contains("= core::ops::Try::branch(move _1) -> bb1;"),
        "{text}"
    );
    assert!(
        text.contains("_0 = core::ops::FromResidual::from_residual(move "),
        "{text}"
    );
}

#[test]
fn closures_are_bodies_of_their_own() {
    let source = "proc clos(k: i32) -> i32 {
                      let f = fn |a: i32| a + k;
                      f(1)
                  }";
    let outer = body(source, "clos");
    assert!(
        outer.contains("_3 = clos::{closure#0} [k: copy _1];") && outer.contains("_2 = move _3;"),
        "{outer}"
    );
    let inner = body(source, "clos::{closure#0}");
    assert!(inner.contains("_0 = copy _2 + copy _1.k;"), "{inner}");
}

#[test]
fn an_instance_is_copy_where_its_fields_are() {
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             fn Pair(const T: type) -> type { record { a: T, b: T } }
             impl Copy for Pair {}
             proc copies(p: Pair(i32)) { let a = p; let b = p; }
             proc generic[T: Copy](p: Pair(T)) { let a = p; let b = p; }
             proc moves(p: Pair(Vec(i32))) { let a = p; let b = p; }"
        ),
        ["`p`: `p` is used after it was moved"]
    );
}

#[test]
fn a_use_after_a_move_is_reported() {
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             proc f(v: Vec(i32)) { let a = v; let b = v; }"
        ),
        ["`v`: `v` is used after it was moved"]
    );
    // On one path only.
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             proc f(v: Vec(i32), c: bool) { if c { let a = v; } let b = v; }"
        ),
        ["`v`: `v` is used after it was moved"]
    );
    // In the next turn of a loop.
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             proc f(v: Vec(i32)) { loop { let a = v; } }"
        ),
        ["`v`: `v` is used after it was moved"]
    );
    // Into a closure that captures it by value.
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             proc f(v: Vec(i32)) { let g = proc [v] || {}; let b = v; }"
        ),
        ["`v`: `v` is used after it was moved"]
    );
}

#[test]
fn copies_reassignment_and_other_fields_are_fine() {
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             const Pair = record { a: Vec(i32), b: Vec(i32) };
             proc copies(n: i32) { let a = n; let b = n; }
             proc again(v: Vec(i32)) {
                 let mut w: Vec(i32) = v;
                 let a = w;
                 w = Vec::[1];
                 let b = w;
             }
             proc fields(p: Pair) { let x = p.a; let y = p.b; }
             proc pointers(g: gc Pair) { let a = g; let b = g; }"
        ),
        Vec::<String>::new()
    );
}

#[test]
fn a_partly_moved_value_is_not_used_whole() {
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             const Pair = record { a: Vec(i32), b: Vec(i32) };
             proc f(p: Pair) { let x = p.a; let y = p; }"
        ),
        ["`p`: `p` is used after it was moved"]
    );
}

#[test]
fn a_read_before_a_set_is_reported() {
    assert_eq!(
        mir_errors("proc f(c: bool) -> i32 { let x: i32; if c { x = 1; } x }"),
        ["`x`: `x` is read where it may not be set yet"]
    );
    assert_eq!(
        mir_errors("proc f(c: bool) -> i32 { let x: i32; if c { x = 1; } else { x = 2; } x }"),
        Vec::<String>::new()
    );
}

#[test]
fn moving_out_from_behind_a_reference_pointer_or_index_is_reported() {
    assert_eq!(
        mir_errors(
            "use core::collections::Vec;
             const Pair = record { a: Vec(i32), b: Vec(i32) };
             fn by_ref(r: &Pair) -> Vec(i32) { r.a }
             proc by_gc(p: gc Pair) -> Vec(i32) { p.a }
             proc by_index(xs: [2]Vec(i32)) -> Vec(i32) { xs[0] }
             fn copy_is_fine(r: &(i32, bool)) -> i32 { r.0 }"
        ),
        [
            "`r.a`: a `Vec(i32)` can't be moved out from behind a reference: it isn't `Copy`",
            "`p.a`: a `Vec(i32)` can't be moved out from behind a pointer: it isn't `Copy`",
            "`xs[0]`: a `Vec(i32)` can't be moved out from behind an array or slice: it isn't `Copy`",
        ]
    );
}

#[test]
fn drops_are_elaborated_with_flags() {
    let source = "use core::collections::Vec;
                  const Pair = record { a: Vec(i32), b: Vec(i32) };
                  proc maybe(v: Vec(i32), c: bool) { if c { let w = v; } }
                  proc always(v: Vec(i32)) { let w = v; }
                  proc partial(p: Pair) { let x = p.a; }";
    // Moved on one path: a flag decides.
    let maybe = body(source, "maybe");
    assert!(maybe.contains("let mut _4: bool; // drop flag"), "{maybe}");
    assert!(maybe.contains("_4 = true;"), "{maybe}");
    assert!(
        maybe.contains("_3 = move _1;\n        _4 = false;"),
        "{maybe}"
    );
    assert!(maybe.contains("switch copy _4 [0: "), "{maybe}");
    // Moved on every path: only what it moved to is dropped.
    let always = body(source, "always");
    assert!(always.contains("drop(_2)"), "{always}");
    assert!(!always.contains("drop(_1)"), "{always}");
    assert!(!always.contains("drop flag"), "{always}");
    // A field moved out: the other one is dropped alone.
    let partial = body(source, "partial");
    assert!(partial.contains("drop(_1.b)"), "{partial}");
    assert!(!partial.contains("drop(_1)"), "{partial}");
}

#[test]
fn a_match_must_cover_every_value() {
    assert_eq!(
        mir_errors(
            "fn option(o: Option(i32)) -> i32 { match o { Some(n) => n } }
             fn boolean(b: bool) -> i32 { match b { true => 1 } }
             fn byte(b: u8) -> i32 { match b { 0..=127 => 0 } }
             fn pair(p: (bool, bool)) -> i32 { match p { (true, _) => 0, (_, true) => 1 } }
             fn nested(o: Option(Option(bool))) -> i32 {
                 match o { Some(Some(true)) => 0, None => 1 }
             }
             fn guarded(o: Option(i32)) -> i32 { match o { Some(n) if n > 0 => n, None => 0 } }
             fn wide(x: u128) -> i32 { match x { 0..=170141183460469231731687303715884105727 => 1 } }"
        ),
        [
            "`o`: this `match` doesn't cover pattern `None`",
            "`b`: this `match` doesn't cover pattern `false`",
            "`b`: this `match` doesn't cover pattern `128..`",
            "`p`: this `match` doesn't cover pattern `(false, false)`",
            "`o`: this `match` doesn't cover patterns `Some(Some(false))` and `Some(None)`",
            "`o`: this `match` doesn't cover pattern `Some(_)`",
            "`x`: this `match` doesn't cover pattern `_`",
        ]
    );
}

#[test]
fn matches_that_cover_everything_pass() {
    assert_eq!(
        mir_errors(
            "const Shape = enum { Dot, Line: (i32, i32), Box: record { w: i32, h: i32 } };
             fn shape(s: Shape) -> i32 {
                 match s { Shape::Dot => 0, Shape::Line(a, _) => a, Shape::Box{ w, .. } => w }
             }
             fn byte(b: u8) -> i32 { match b { 0..=127 => 0, 128.. => 1 } }
             fn wild(n: i32) -> i32 { match n { 0 => 1, _ => 2 } }
             fn alts(o: Option(bool)) -> i32 { match o { Some(true | false) | None => 0 } }
             fn by_ref(o: &Option(i32)) -> i32 { match o { Some(n) => n, None => 0 } }
             const Void = enum {};
             fn empty(r: Result(i32, Void)) -> i32 { match r { Ok(n) => n } }"
        ),
        Vec::<String>::new()
    );
}

#[test]
fn a_match_on_a_ranged_integer_covers_its_range() {
    assert_eq!(
        mir_errors(
            "fn all(n: u8 in 1..=3) -> i32 { match n { 1 => 10, 2 => 20, 3 => 30 } }
             fn up(n: u64 in 1..) -> i32 { match n { 1 => 0, 2.. => 1 } }
             fn signed(n: i8 in ..=0) -> i32 { match n { -128..=-1 => 0, 0 => 1 } }
             fn wide(n: u128 in 0..=3) -> i32 { match n { 0..=3 => 0 } }
             fn low(n: u8 in 1..=3) -> i32 { match n { 2 | 3 => 0 } }
             fn high(n: u8 in 1..=3) -> i32 { match n { 1 | 2 => 0 } }
             fn huge(n: u128 in 1..) -> i32 { match n { 1.. => 0 } }"
        ),
        [
            "`n`: this `match` doesn't cover pattern `1`",
            "`n`: this `match` doesn't cover pattern `3`",
            "`n`: this `match` doesn't cover pattern `_`",
        ]
    );
}

#[test]
fn negative_literals_in_patterns_count_toward_coverage() {
    assert_eq!(
        mir_errors(
            "fn signed(n: i8) -> i32 { match n { -128..=-1 => 0, 0 => 1, 1..=127 => 2 } }
             fn lone(n: i8) -> i32 { match n { -128 => 0, -127..=127 => 1 } }
             fn wide(n: i128) -> i32 {
                 match n { -170141183460469231731687303715884105728..=-1 => 0, 0.. => 1 }
             }
             fn gap(n: i8) -> i32 { match n { -128..=-2 => 0, 0..=127 => 1 } }"
        ),
        ["`n`: this `match` doesn't cover pattern `-1`"]
    );
}

#[test]
fn a_variant_payload_partly_moved_out_drops_the_rest() {
    let source = "const Noisy = record { id: i64 };
                  impl core::ops::Drop for Noisy { proc drop(&mut self) {} }
                  const E = enum { A: Noisy, B: (Noisy, Noisy) };
                  proc f(e: E) { match e { E::B((a, _)) => {}, _ => {} } }";
    let text = body(source, "f");
    assert!(text.contains("drop((_1 as #1).1)"), "{text}");
}

#[test]
fn a_let_pattern_must_match_every_value() {
    assert_eq!(
        mir_errors(
            "fn f(o: Option(i32)) -> i32 { let Some(n) = o; n }
             fn g(o: Option(i32)) -> i32 { let Some(n) = o else { return 0; }; n }
             fn h(p: (i32, bool)) -> i32 { let (n, _) = p; n }"
        ),
        ["`Some(n)`: this pattern must match every value, and doesn't match pattern `None`"]
    );
}

/// How many times `text` reads a tag.
fn tag_reads(text: &str) -> usize {
    text.matches("discriminant(").count()
}

#[test]
fn a_match_reads_each_tag_once_and_tests_nothing_last() {
    let source = "const Dir = enum { North, East, South, West };
        fn turn(d: Dir) -> i64 {
            match d {
                Dir::North => 0,
                Dir::East => 1,
                Dir::South => 2,
                Dir::West => 3,
            }
        }
        fn is_some(o: &Option(i64)) -> bool {
            match o {
                Some(_) => true,
                None => false,
            }
        }
        fn both(a: Option(i64), b: Option(i64)) -> i64 {
            match (a, b) {
                (Some(x), Some(y)) => x + y,
                (Some(x), None) => x,
                (None, Some(y)) => y,
                (None, None) => 0,
            }
        }
        fn guarded(d: Dir) -> i64 {
            match d {
                Dir::North if true => 0,
                Dir::North => 1,
                _ => 2,
            }
        }";
    // Four arms, one read, and three tests: the last arm needs none.
    let text = body(source, "turn");
    assert_eq!(tag_reads(&text), 1, "{text}");
    assert_eq!(text.matches("switch copy").count(), 3, "{text}");
    // One test, so nothing to share, and no `unreachable` past it.
    let text = body(source, "is_some");
    assert_eq!(tag_reads(&text), 1, "{text}");
    // Each element's tag once.
    let text = body(source, "both");
    assert_eq!(tag_reads(&text), 2, "{text}");
    // A guard could change what was read, so each test reads again.
    let text = body(source, "guarded");
    assert_eq!(tag_reads(&text), 2, "{text}");
}

/// The live sets of the body named `name`, point by point, as indices.
fn live_sets(source: &str, name: &str) -> Vec<Vec<u32>> {
    let (program, _, mir) = load(source);
    let file = common::main_file(&program);
    let (_, found) = mir
        .bodies_in(file)
        .find(|&(id, _)| cyallo_mir::print::body_name(&program, &mir, id) == name)
        .unwrap_or_else(|| panic!("no body `{name}`"));
    found
        .live_in
        .iter()
        .flatten()
        .map(|set| set.iter().map(|l| l.0).collect())
        .collect()
}

#[test]
fn a_local_is_live_until_its_last_read() {
    let sets = live_sets(
        "fn f(a: i64, b: i64) -> i64 { let x = a + 1; let y = x + b; y }",
        "f",
    );
    let (first, last) = (&sets[0], sets.last().expect("a point"));
    assert!(first.contains(&1) && first.contains(&2), "{sets:?}");
    // At the return only the result is left.
    assert_eq!(last, &[0], "{sets:?}");
}

#[test]
fn a_point_keeps_the_local_it_sets_when_read_after() {
    // `_2` is `x`, set at the first point that has it and read later.
    let sets = live_sets("fn f(a: i64) -> i64 { let x = a; x + 1 }", "f");
    let first = sets.iter().position(|s| s.contains(&2)).expect("`x`");
    assert!(sets[first].contains(&1), "{sets:?}");
}

#[test]
fn a_local_whose_address_is_taken_is_always_live() {
    let sets = live_sets("fn f(a: i64) -> i64 { let x = a; let r = &x; r.* }", "f");
    assert!(sets.iter().all(|s| s.contains(&2)), "{sets:?}");
}

#[test]
fn a_negated_condition_swaps_its_branches() {
    let text = body("fn f(b: bool) -> i32 { if !b { 1 } else { 2 } }", "f");
    assert!(!text.contains("= !"), "{text}");
    assert!(text.contains("switch copy _1"), "{text}");
}

#[test]
fn an_index_is_copied_only_when_it_could_change() {
    let text = body("fn f(a: [4]i32, i: usize) -> i32 { a[i] }", "f");
    assert!(text.contains("_1[_2]"), "{text}");
    // A `mut` one could change before the element is read..
    let text = body("fn g(a: [4]i32, mut i: usize) -> i32 { a[i] }", "g");
    assert!(!text.contains("_1[_2]"), "{text}");
    // ..but not before an element is written at once.
    let text = body(
        "proc h(mut i: usize) { let mut a: [4]i32 = [0; 4]; a[i] = 1; }",
        "h",
    );
    assert!(text.contains("[_1] = 1;"), "{text}");
}

#[test]
fn an_arm_that_gives_back_its_binding_writes_the_result() {
    let text = body(
        "fn f(o: Option(i32)) -> i32 { match o { Some(x) => x, None => 0 } }",
        "f",
    );
    assert!(text.contains("_0 = copy (_1 as Some);"), "{text}");
}

#[test]
fn a_loop_writes_no_unit_and_moves_its_iterator_once() {
    let text = body(
        "proc f(n: i32) { let mut i = 0i32; for _ in 0..n { if i < 3 { i += 1; } } }",
        "f",
    );
    // Only the result is a `()` written.
    assert_eq!(text.matches("= ();").count(), 1, "{text}");
    assert!(text.contains("_0 = ();"), "{text}");
    // `_3` is the iterator, which `into_iter` writes itself.
    assert!(
        text.contains("_3 = core::iter::IntoIterator::into_iter("),
        "{text}"
    );
}

#[test]
fn a_drop_stays_only_where_there_is_something_to_destroy() {
    let source = "const Noisy = record { id: i64 };
                  impl core::ops::Drop for Noisy { proc drop(&mut self) {} }
                  const Plain = record { id: i64 };
                  proc noisy() { let x = Noisy { id: 1 }; }
                  proc counted() { let x = rc 1i64; }
                  proc generic[T](x: T) {}
                  proc vector(x: core::collections::Vec(i64)) {}
                  proc boxed(x: core::boxed::Box(i64)) {}
                  proc option(x: Option(Noisy)) {}
                  proc plain() { let x = Plain { id: 1 }; let y = Some(2i64); }";
    for name in ["noisy", "counted", "generic", "vector", "boxed", "option"] {
        let text = body(source, name);
        assert!(text.contains("drop("), "{name}: {text}");
    }
    let text = body(source, "plain");
    assert!(!text.contains("drop("), "{text}");
}

#[test]
fn a_piped_value_moves_as_a_local_does() {
    let errors = mir_errors(
        "use core::collections::Vec;
         fn pair(a: Vec(i32), b: Vec(i32)) {}
         proc f(v: Vec(i32)) { v |> pair($, $) }",
    );
    assert_eq!(errors, ["`pair($, $)`: `$` is used after it was moved"]);
    // A closure in the stage captures it.
    assert_eq!(
        body(
            "proc f() -> i64 { let g = 3 |> fn |v: i64| v + $; g(1) }",
            "f"
        )
        .lines()
        .find(|l| l.contains("closure#0"))
        .map(str::trim),
        Some("_3 = f::{closure#0} [<_1>: copy _2];")
    );
}

#[test]
fn a_piped_value_is_not_mutable() {
    assert_eq!(
        mir_errors("proc f(v: i64) -> i64 { v |> { $ = 4; $ } }"),
        ["`$ = 4`: `$` can't be assigned: the value `|>` pipes is never `mut`"]
    );
    assert_eq!(
        mir_errors("proc f(v: i64) -> i64 { v |> { let r = &mut $; r.* = 9; $ } }"),
        ["`&mut $`: `$` can't be borrowed as mutable: the value `|>` pipes is never `mut`"]
    );
    // Through a `&mut` that was piped in, the write is to what it points at.
    assert_eq!(
        mir_errors("proc f(v: &mut i64) { v |> { $.* = 4; } }"),
        [] as [&str; 0]
    );
}

#[test]
fn every_local_is_typed() {
    // Each temporary MIR makes on its own: a capture's borrow, a `&mut`
    // for a compound assignment and its unit result, a comparison's
    // borrows, a receiver's, an array's as a slice, an index's, a match
    // binding's and an initializer's argument.
    let (_, _, mir) = load(
        "use core::ops::AddAssign;
         use core::ops::Index;
         const P = record { n: i64 };
         impl AddAssign(i64) for P { fn add_assign(&mut self, rhs: i64) { self.n = self.n + rhs; } }
         impl Index(i64) for P { const Output = i64; fn index(&self, i: i64) -> &i64 { &self.n } }
         impl P { fn get(&self) -> i64 { self.n } }
         proc main() -> i64 {
             let mut p = P { n: 1 };
             p += 2;
             let xs: [4]i64 = [1, 2, 3, 4];
             let tail = &xs[1..];
             let same = p.n == 3;
             let at = p[0];
             let c = proc [p] || p.get();
             let o: Option(P) = Option::Some(P { n: 2 });
             let n = match o { Option::Some(w) if w.n > 0 => w.get(), _ => 0 };
             xs.len().truncate_into() + tail[0] + c()
         }",
    );
    for body in &mir.bodies {
        for (i, local) in body.locals.iter().enumerate() {
            assert!(
                local.ty != TyId::NONE
                    || matches!(local.kind, LocalKind::DropFlag | LocalKind::Tag),
                "_{i} of {:?} has no type",
                body.owner
            );
        }
    }
}
