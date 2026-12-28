//! Enums that keep their variant in a value their payload can't be
//! (Q61.7), and so have no tag.

use cyallo_run::Limits;

use super::{printed, run_with, value};

const DECLS: &str = "const Digit = u8 in 0..=9; \
     const Small = i8 in -3..=127; \
     const Id = u64 in 1..; \
     const State = enum { Off, On: Digit, Broken, Lost }; ";

/// What `source`'s `main` gives: interpreted, with the baseline JIT, with
/// the shadow checks, and collecting at every `gc` allocation.
fn every_way(source: &str, expected: &str) {
    for (jit, shadow, gc_stress) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (true, false, true),
        (false, true, true),
    ] {
        let limits = Limits {
            jit,
            shadow,
            gc_stress,
            ..Limits::default()
        };
        let source = format!("{DECLS}{source}");
        let ran = run_with(&source, limits).unwrap_or_else(|e| panic!("{e:?}: {source}"));
        assert_eq!(
            ran.result,
            value(expected),
            "jit: {jit}, shadow: {shadow}, gc_stress: {gc_stress}: {source}"
        );
    }
}

#[test]
fn an_option_says_which_it_is() {
    every_way(
        "fn or[T: Copy](x: Option(T), other: T) -> T { match x { Some(v) => v, None => other } } \
         proc main() -> bool { \
             let a: Option(Id) = Some(7); let b: Option(Id) = None; \
             let c: Option(Digit) = Some(9); let d: Option(Digit) = None; \
             let e: Option(Small) = Some(-3); let f: Option(Small) = None; \
             or(a, 1) == 7 && or(b, 1) == 1 && or(c, 0) == 9 && or(d, 0) == 0 \
                 && or(e, 5) == -3 && or(f, 5) == 5 }",
        "true",
    );
}

#[test]
fn bool_and_char_have_unused_values_too() {
    every_way(
        "fn code(x: Option(bool)) -> u32 { match x { Some(true) => 1, Some(false) => 2, None => 3 } } \
         fn letter(x: Option(char)) -> char { match x { Some(c) => c, None => '-' } } \
         proc main() -> bool { \
             code(Some(true)) == 1 && code(Some(false)) == 2 && code(None) == 3 \
                 && letter(Some('\\u{10FFFF}')) == '\\u{10FFFF}' && letter(None) == '-' }",
        "true",
    );
}

#[test]
fn a_nested_option_uses_what_the_inner_one_left() {
    every_way(
        "fn code(x: Option(Option(Option(Digit)))) -> u32 { match x { \
             None => 100, Some(None) => 200, Some(Some(None)) => 300, Some(Some(Some(d))) => d as u32 } } \
         proc main() -> bool { \
             code(None) == 100 && code(Some(None)) == 200 && code(Some(Some(None))) == 300 \
                 && code(Some(Some(Some(9)))) == 9 }",
        "true",
    );
}

#[test]
fn an_option_with_no_value_left_keeps_a_tag() {
    // 0 is `None` in the inner one, and nothing is left for the outer.
    every_way(
        "fn code(x: Option(Option(Id))) -> u64 { match x { None => 100, Some(None) => 200, Some(Some(n)) => n as u64 } } \
         proc main() -> bool { code(None) == 100 && code(Some(None)) == 200 && code(Some(Some(3))) == 3 }",
        "true",
    );
}

#[test]
fn each_of_several_empty_variants_is_told_apart() {
    every_way(
        "fn code(s: State) -> u32 { match s { \
             State::Off => 10, State::On(d) => d as u32, State::Broken => 20, State::Lost => 30 } } \
         fn behind(s: &State) -> u32 { match s { \
             State::Off => 10, State::On(d) => d as u32, State::Broken => 20, State::Lost => 30 } } \
         proc main() -> u32 { \
             let all: [4]State = [State::Off, State::On(4), State::Broken, State::Lost]; \
             let mut sum = 0; \
             for i in 0..4usize { sum += behind(&all[i]); } \
             sum * 1000 + code(State::Off) + code(State::On(4)) + code(State::Broken) + code(State::Lost) }",
        "64064",
    );
}

#[test]
fn a_payload_with_more_than_the_value_that_says_so() {
    every_way(
        "const Row = record { at: u64, id: Id, name: u32 }; \
         fn sum(x: &Option(Row)) -> u64 { match x { \
             Some(ref r) => r.at + r.id as u64 + r.name as u64, None => 1000 } } \
         proc main() -> u64 { \
             let mut row: Option(Row) = None; \
             let before = sum(&row); \
             row = Some(Row { at: 5, id: 6, name: 7 }); \
             let after = sum(&row); \
             let rows: [2]Option(Row) = [row, None]; \
             before + after + sum(&rows[0]) + sum(&rows[1]) }",
        "2036",
    );
}

#[test]
fn a_write_through_the_payload_keeps_the_variant() {
    every_way(
        "proc main() -> u32 { \
             let mut x: Option(Digit) = Some(1); \
             match x { Some(ref mut d) => { d.* += 8; }, None => {} } \
             match x { Some(d) => d as u32, None => 100 } }",
        "9",
    );
}

#[test]
fn conversions_and_vectors_give_options_without_a_tag() {
    every_way(
        "use core::vec::Vec; fn digit(n: i32) -> u32 { match Digit::try_from(n) { Ok(d) => d as u32, Err(_) => 100 } } \
         proc main() -> u32 { \
             let mut v = Vec::[3 as Digit, 9 as Digit]; \
             let mut sum = 0; \
             while let Some(d) = v.pop() { sum += d as u32; } \
             sum + digit(5) + digit(10) + digit(-1) }",
        "217",
    );
}

#[test]
fn a_constant_is_the_same_read_while_checking_and_running() {
    every_way(
        "const ON: State = State::On(7); const LOST: State = State::Lost; \
         const SOME: Option(Digit) = Some(3); const NONE: Option(Digit) = None; \
         fn code(s: State) -> usize { match s { \
             State::Off => 10, State::On(d) => d as usize, State::Broken => 20, State::Lost => 30 } } \
         fn or(x: Option(Digit)) -> usize { match x { Some(d) => d as usize, None => 1 } } \
         const LEN: usize = code(ON) + code(LOST) + or(SOME) + or(NONE); \
         proc main() -> bool { \
             let xs = [0u8; LEN]; \
             xs.len() == 41 && code(ON) + code(LOST) + or(SOME) + or(NONE) == 41 }",
        "true",
    );
}

#[test]
fn only_a_full_variant_is_dropped() {
    let source = r#"
        const Noisy = record { id: u8 in 0..=9 };
        impl core::ops::Drop for Noisy {
            proc drop(&mut self) { let id = self.id as u32; debug::print(&id); }
        }
        const Slot = enum { Empty, Full: Noisy, Gone };
        proc main() {
            let mut a = Slot::Full(Noisy { id: 1 });
            let b = Slot::Empty;
            let c = Slot::Gone;
            let d: Option(Noisy) = None;
            let boxed = rc Some(Noisy { id: 2 });
            let none: rc Option(Noisy) = rc None;
            a = Slot::Gone;
            debug::print("-");
        }"#;
    assert_eq!(printed(source), "1-2");
}

#[test]
fn the_collector_follows_only_a_full_variant() {
    // In `gc` objects and in the frame's memory; `gc_stress` collects at
    // each allocation in between.
    every_way(
        "const Node = record { value: u64 }; \
         const Held = record { kind: Digit, node: gc Node, level: Small }; \
         proc read(x: &Option(Held)) -> u64 { match x { \
             Some(ref h) => h.node.value + h.kind as u64, None => 1000 } } \
         proc main() -> u64 { \
             let mut held: Option(Held) = Some(Held { kind: 2, node: gc Node { value: 40 }, level: -3 }); \
             let first: Option(Held) = Some(Held { kind: 1, node: gc Node { value: 7 }, level: 0 }); \
             let boxed = gc first; \
             let none: Option(Held) = None; \
             let empty = gc none; \
             let pair: [2]Option(Held) = [Some(Held { kind: 3, node: gc Node { value: 5 }, level: 127 }), None]; \
             let other = gc Node { value: 1 }; \
             let full = match boxed.* { Some(ref h) => h.node.value + h.kind as u64, None => 1000 }; \
             let missing = match empty.* { Some(ref h) => h.node.value, None => 1000 }; \
             let sum = read(&held) + full + missing + read(&pair[0]) + read(&pair[1]) + other.value; \
             held = None; \
             let more = gc Node { value: 1 }; \
             sum + read(&held) + more.value }",
        "3060",
    );
}

#[test]
fn an_option_of_a_pointer_says_which_it_is() {
    every_way(
        "use core::boxed::Box; \
         fn at(x: Option(&u64)) -> u64 { match x { Some(v) => v.*, None => 100 } } \
         fn boxed(x: Option(Box(u64))) -> u64 { match x { Some(b) => b.get().*, None => 200 } } \
         proc shared(x: Option(rc u64)) -> u64 { match x { Some(r) => r.*, None => 300 } } \
         fn text(x: Option(&utf8)) -> usize { match x { Some(t) => t.len(), None => 400 } } \
         proc main() -> bool { \
             let n = 5u64; \
             at(Some(&n)) == 5 && at(None) == 100 \
                 && boxed(Some(Box::new(6))) == 6 && boxed(None) == 200 \
                 && shared(Some(rc 7u64)) == 7 && shared(None) == 300 \
                 && text(Some(\"\")) == 0 && text(Some(\"four\")) == 4 && text(None) == 400 }",
        "true",
    );
}

#[test]
fn a_reference_to_an_item_of_no_size_is_not_none() {
    // An empty `Vec`, or one whose items take no bytes, has no block for
    // an address to be in.
    every_way(
        "use core::vec::Vec; \
         fn there[T](v: &Vec(T), at: usize) -> bool { match v.get(at) { Some(_) => true, None => false } } \
         proc main() -> bool { \
             let mut pushed: Vec(()) = Vec::new(); \
             let before = there(&pushed, 0); \
             pushed.push(()); \
             let listed = Vec::[(), ()]; \
             let empty: Option(Vec(u64)) = Some(Vec::new()); \
             let held = match empty { Some(v) => v.len() == 0, None => false }; \
             !before && there(&pushed, 0) && !there(&pushed, 1) && there(&listed, 1) && held }",
        "true",
    );
}

#[test]
fn a_vec_grows_from_empty_and_from_full() {
    every_way(
        "use core::vec::Vec; \
         proc main() -> u64 { \
             let mut v: Vec(u64) = Vec::new(); \
             for i in 0..100u64 { v.push(i); } \
             let mut w = Vec::[1u64]; \
             w.push(2); \
             let mut sum = 0; \
             while let Some(n) = v.pop() { sum += n; } \
             while let Some(n) = w.pop() { sum += n; } \
             sum }",
        "4953",
    );
}

#[test]
fn an_option_of_a_reference_moves_with_the_frame_block() {
    // The recursion outgrows the frame block, which is copied elsewhere.
    every_way(
        "fn down(x: Option(&u64), n: u64) -> u64 { \
             let pad = [n; 64]; \
             let here = pad[3]; \
             if n == 0 { match x { Some(v) => v.*, None => 100 } } \
             else { down(match x { Some(_) => Some(&here), None => None }, n - 1) + pad[7] - here } } \
         proc main() -> bool { \
             let first = 9u64; \
             down(Some(&first), 0) == 9 && down(Some(&first), 300) == 1 && down(None, 300) == 100 }",
        "true",
    );
}

#[test]
fn an_owned_pointer_is_dropped_once_or_not_at_all() {
    let source = r#"
        use core::boxed::Box;
        const Noisy = record { id: u32 };
        impl core::ops::Drop for Noisy {
            proc drop(&mut self) { debug::print(&self.id); }
        }
        proc main() {
            let mut a = Some(Box::new(Noisy { id: 1 }));
            let none: Option(Box(Noisy)) = None;
            let b = Some(rc Noisy { id: 2 });
            let nothing: Option(rc Noisy) = None;
            a = None;
            debug::print("-");
        }"#;
    assert_eq!(printed(source), "1-2");
}

#[test]
fn a_gc_list_ends_where_its_next_is_none() {
    every_way(
        "const Node = record { value: u64, next: Option(gc Node) }; \
         proc main() -> u64 { \
             let mut head: Option(gc Node) = None; \
             for i in 0..20u64 { head = Some(gc Node { value: i, next: head }); } \
             let mut sum = 0; \
             while let Some(node) = head { sum += node.value; head = match node.next { Some(n) => Some(n), None => None }; } \
             sum }",
        "190",
    );
}
