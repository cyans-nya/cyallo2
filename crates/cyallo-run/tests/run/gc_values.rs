//! `gc Vec`, weak pointers in memory outside the `gc` heap, `gc string`
//! (Q60, items 9 to 11), and which references may be in use around them.
//! The gc model fuzzer tests how they all go together.

use cyallo_run::{Limits, RunError};

use super::gc::both_ways;
use super::{run_with, value};

/// `churn` allocates enough that the collector runs whatever the limits:
/// texts of up to 4 KiB, over 1 MiB in all.
const NODE: &str = "const Node = record { val: i64 };
    proc churn() {
        let mut i: i64 = 0;
        while i < 160 {
            let mut s = string::from_utf8(\"0123456789abcdef\");
            let mut j: i64 = 0;
            while j < 8 { s = s + s; j += 1; }
            i += 1;
        }
    }";

const USES: &str = "use core::collections::Vec; use core::boxed::Box;";

fn both(source: &str, expected: &str) {
    both_ways(&format!("{USES} {NODE} {source}"), expected);
}

#[test]
fn a_gc_vec_keeps_its_items() {
    both(
        "proc main() -> i64 {
            let v: gc Vec(gc Node) = gc Vec::new();
            let mut i: i64 = 0;
            while i < 100 { v.push(gc Node { val: i }); i += 1; }
            churn();
            let mut sum: i64 = 0;
            let mut j: usize = 0;
            while j < v.len() {
                sum += match v.get(j) { Some(n) => n.val, None => 0 };
                j += 1;
            }
            match v.pop() { Some(n) => { churn(); sum + n.val }, None => 0 }
        }",
        "5049",
    );
}

#[test]
fn an_object_may_be_in_a_list_it_holds() {
    both(
        "const Tree = record { val: i64, kids: gc Vec(gc Tree) };
        proc main() -> i64 {
            let t = gc Tree { val: 7, kids: gc Vec::new() };
            t.kids.push(t);
            t.kids.push(gc Tree { val: 1, kids: t.kids });
            churn();
            match t.kids.get(1) {
                Some(k) => match k.kids.get(0) { Some(t) => t.val, None => 0 },
                None => 0,
            }
        }",
        "7",
    );
}

/// An argument may change the object the method is called on, which is
/// borrowed only once the arguments are evaluated (B5.6), and the variable
/// it was called on.
#[test]
fn an_argument_may_change_the_receiver() {
    both(
        "const Tree = record { val: i64, kids: gc Vec(gc Tree) };
        proc add(v: gc Vec(gc Node), k: i64) -> gc Node {
            let mut i: i64 = 0;
            while i < 9 { v.push(gc Node { val: k }); i += 1; }
            gc Node { val: 5 }
        }
        proc main() -> i64 {
            let mut v: gc Vec(gc Node) = gc Vec::new();
            v.push(add(v, 1));
            let w = v;
            v.push({ v = gc Vec::new(); add(w, 2) });
            let mut sum: i64 = 0;
            let mut j: usize = 0;
            while j < w.len() {
                sum += match w.get(j) { Some(n) => n.val, None => 0 };
                j += 1;
            }
            sum * 10 + { let n: i64 = v.len().truncate_into(); n }
        }",
        "370",
    );
}

/// What a dead object owns is freed with it: under a small heap the
/// program would run out otherwise.
#[test]
fn what_dead_objects_own_is_freed() {
    for item in [
        "let v: gc Vec(i64) = gc Vec::new(); v.push(i);",
        "let v: gc Vec(Vec(i64)) = gc Vec::new(); let mut w: Vec(i64) = Vec::new(); w.push(i); v.push(w);",
        "let v: gc Vec(Box(i64)) = gc Vec::new(); v.push(Box::new(i));",
        "let v: gc Vec(rc Node) = gc Vec::new(); v.push(rc Node { val: i });",
        "let v: gc Vec(pinned gc Node) = gc Vec::new(); let n = gc Node { val: i }; v.push(n.pin());",
        "let v: gc Vec(indirect gc Node) = gc Vec::new(); let n = gc Node { val: i }; v.push(n.indirect());",
        "let v: gc Vec(gc Vec(weak gc Node)) = gc Vec::new(); v.push(gc Vec::new());",
        "let v = gc Held { f: proc [i] || i }; let w: weak gc Held = v;",
    ] {
        let source = format!(
            "{USES} {NODE} const Held = record {{ f: proc() -> i64 }};
            proc main() -> i64 {{
                let mut i: i64 = 0;
                while i < 20000 {{ {item} i += 1; }}
                i
            }}"
        );
        for jit in [false, true] {
            let limits = Limits {
                heap: Some(1 << 18),
                jit,
                ..Limits::default()
            };
            let ran = run_with(&source, limits);
            assert!(
                ran.as_ref().is_ok_and(|r| r.result == value("20000")),
                "{item}: {ran:?}"
            );
        }
        both_ways(&source.replace("20000", "50"), "50");
    }
}

/// A weak pointer in memory of its own is cleared as one in a frame is,
/// and upgrades while its target lives.
#[test]
fn a_weak_pointer_in_other_memory() {
    for (make, read) in [
        (
            "let mut m: Vec(weak gc Node) = Vec::new(); m.push(n);",
            "match m.get(0) { Some(w) => w.*, None => n }",
        ),
        (
            "let m: gc Vec(weak gc Node) = gc Vec::new(); m.push(n);",
            "match m.get(0) { Some(w) => w.*, None => n }",
        ),
        ("let m: Box(weak gc Node) = Box::new(n);", "m.get().*"),
        ("let m = rc Weak { w: n };", "m.w"),
        ("let m = gc Weak { w: n };", "m.w"),
        ("let m: Box(Weak) = Box::new(Weak { w: n });", "m.get().w"),
    ] {
        let read = read.replace("None => n", "None => other");
        both(
            &format!(
                "const Weak = record {{ w: weak gc Node }};
                proc lone() -> weak gc Node {{ gc Node {{ val: 3 }} }}
                proc gone() -> i64 {{
                    {}
                    let other = lone();
                    churn();
                    let w: weak gc Node = {read};
                    match w.upgrade() {{ Some(n) => n.val, None => 100 }}
                }}
                proc kept() -> i64 {{
                    let n = gc Node {{ val: 5 }};
                    let other = lone();
                    {make}
                    churn();
                    let w: weak gc Node = {read};
                    let got = match w.upgrade() {{ Some(n) => n.val, None => 0 }};
                    got + n.val
                }}
                proc main() -> i64 {{ gone() + kept() }}",
                make.replace("(n)", "(lone())").replace("w: n", "w: lone()")
            ),
            "110",
        );
    }
}

#[test]
fn strings_are_joined_compared_and_converted() {
    for (expr, expected) in [
        (r#"s("a") + s("bc") == s("abc")"#, "true"),
        (r#"s("a") + s("") != s("a")"#, "false"),
        (r#"s("ab") == s("abc")"#, "false"),
        (r#"s("ab") == s("ac")"#, "false"),
        (r#"s("") == s("")"#, "true"),
        (r#"s("").is_empty()"#, "true"),
        (r#"(s("") + s("x")).is_empty()"#, "false"),
        (r#"(s("hé") + s("😀")).to_utf8().len() == 7"#, "true"),
        (r#"(s("hé") + s("😀")).to_utf16().len() == 4"#, "true"),
        (r#"s("").to_utf16().len() == 0"#, "true"),
        (
            r#"string::from_utf16(s("h日😀").to_utf16().as_utf16()) == s("h日😀")"#,
            "true",
        ),
        (r#"s("abc").to_utf8().as_utf8() == "abc""#, "true"),
    ] {
        both(
            &format!(
                "proc s(text: &utf8) -> gc string {{ string::from_utf8(text) }}
                proc main() -> bool {{ {expr} }}"
            ),
            expected,
        );
    }
}

/// Texts that are only empty don't share an object with the block after
/// them.
#[test]
fn an_empty_string_is_an_object() {
    both(
        r#"proc main() -> bool {
            let a = string::from_utf8("");
            let b = string::from_utf8("b");
            let w: weak gc string = a;
            churn();
            match w.upgrade() { Some(s) => s.is_empty() && a.is_empty() && !b.is_empty(), None => false }
        }"#,
        "true",
    );
}

#[test]
fn owned_text_is_checked() {
    both(
        "use core::text::Utf8; use core::result::Result;
        proc text(last: u8) -> usize {
            let mut b: Vec(u8) = Vec::new();
            b.push(104); b.push(last);
            match Utf8::from_bytes(b) { Result::Ok(t) => t.len(), Result::Err(e) => 90 + e.valid_up_to }
        }
        proc main() -> usize { churn(); text(105) * 100 + text(255) }",
        "291",
    );
}

/// `gc T` is a type where a type is a value, as `&T` is.
#[test]
fn a_pointer_type_can_be_named() {
    both(
        "const Ref = gc Node;
        impl core::ops::Add(Ref) for Ref {
            const Output = gc Node;
            proc add(self, rhs: Ref) -> gc Node { gc Node { val: self.val + rhs.val } }
        }
        proc main() -> i64 { let n: Ref = gc Node { val: 2 } + gc Node { val: 3 }; n.val }",
        "5",
    );
}

/// A reference into what a call may change is rejected (B5), though a
/// native routine of `core` that runs nothing it is given changes only
/// what its arguments refer to.
#[test]
fn a_reference_does_not_outlive_a_change() {
    for (name, body) in [
        (
            "a push may free the buffer",
            "let v: gc Vec(i64) = gc Vec::new(); v.push(1);
             let w = v;
             match v.get(0) { Some(r) => { w.push(2); w.push(3); w.push(4); w.push(5); r.* }, None => 0 }",
        ),
        (
            "a pop takes the item",
            "let v: gc Vec(gc Node) = gc Vec::new(); v.push(gc Node { val: 1 });
             let w = v;
             match v.get(0) { Some(r) => { w.pop(); r.val }, None => 0 }",
        ),
        (
            "`catch` runs what it is given",
            "let a = gc Node { val: 1 }; let b = a;
             let f = proc [k] || { k };
             match &a.val { r => { core::panicking::catch(f); r.* } }",
        ),
    ] {
        let source = format!("{USES} {NODE} proc main() -> i64 {{ let k: i64 = 1; {body} }}");
        let ran = run_with(&source, Limits::default());
        assert!(matches!(ran, Err(RunError::Mir(_))), "{name}: {ran:?}");
    }
}

/// A field after an array has its type, though the record can't be in
/// registers: it is matched, given to an operator and dropped by itself.
#[test]
fn a_field_after_an_array_has_its_type() {
    both(
        "const Held = record { xs: [2]i64, o: Option(gc Node), s: gc string, v: Vec(i64), w: Vec(i64) };
        proc list() -> Vec(i64) { let mut v: Vec(i64) = Vec::new(); v.push(4); v }
        proc taken(h: Held) -> i64 {
            let v = h.v;
            let s = h.s + h.s;
            churn();
            let kept: i64 = match h.o { Some(n) => n.val, None => 0 };
            let tuple = (h.xs, list(), list());
            let moved = tuple.1;
            if s.is_empty() { 0 } else { kept }
        }
        proc main() -> i64 {
            let o: Option(gc Node) = Some(gc Node { val: 8 });
            taken(Held { xs: [1, 2], o: o, s: string::from_utf8(\"a\"), v: list(), w: list() })
        }",
        "8",
    );
}

/// What a popped item owns is no longer the list's: the list dies, and the
/// item is still whole.
#[test]
fn a_popped_item_outlives_its_list() {
    both(
        "const Item = record { node: gc Node, ints: Vec(i64) };
        proc item(k: i64) -> Item {
            let mut ints: Vec(i64) = Vec::new();
            ints.push(k);
            Item { node: gc Node { val: k }, ints: ints }
        }
        proc popped() -> Option(Item) {
            let v: gc Vec(Item) = gc Vec::new();
            v.push(item(3));
            v.push(item(4));
            v.pop()
        }
        proc main() -> i64 {
            let last = popped();
            churn();
            let other = item(9);
            match last {
                Some(mut it) => {
                    let n: i64 = match it.ints.pop() { Some(n) => n, None => 0 };
                    it.node.val * 10 + n
                },
                None => 0,
            }
        }",
        "44",
    );
}

/// An argument passed by address is a copy in its caller's frame, which
/// may hold the only pointer to what the callee put there.
#[test]
fn what_a_callee_puts_in_its_argument_is_kept() {
    both(
        "const Pair = record { nodes: [2]gc Node };
        proc set(mut p: Pair) -> i64 {
            let mut i: usize = 0;
            let mut k: i64 = 5;
            while i < 2 { p.nodes[i] = gc Node { val: k }; i += 1; k += 1; }
            churn();
            p.nodes[0].val * 10 + p.nodes[1].val
        }
        proc main() -> i64 {
            let n = gc Node { val: 1 };
            set(Pair { nodes: [n, n] })
        }",
        "56",
    );
}

/// An object only read could stay in its frame, but for the buffer it
/// owns, which only the sweep frees.
#[test]
fn an_object_that_owns_a_buffer_is_swept() {
    both(
        "const Bag = record { id: i64, ints: Vec(i64) };
        proc main() -> i64 {
            let mut ints: Vec(i64) = Vec::new();
            ints.push(1);
            let b = gc Bag { id: 6, ints: ints };
            b.id
        }",
        "6",
    );
}
