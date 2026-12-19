//! `gc` values and the collector (Q60).

use cyallo_bytecode::lower::Unlowered;
use cyallo_run::{Limits, RunError};

use super::{run_with, value};

/// Runs `source` normally, then collecting at every `gc` allocation, and
/// checks that both give `expected`.
fn both_ways(source: &str, expected: &str) {
    for gc_stress in [false, true] {
        let limits = Limits {
            gc_stress,
            ..Limits::default()
        };
        let ran = run_with(source, limits).expect("it runs");
        assert_eq!(ran.result, value(expected), "gc_stress: {gc_stress}");
        assert!(!gc_stress || ran.gc_cycles > 0, "{ran:?}");
    }
}

#[test]
fn a_gc_value_is_read_and_written() {
    both_ways(
        "
        const Point = record { x: i64, y: i64 };
        proc main() -> i64 {
            let p = gc Point { x: 3, y: 4 };
            p.x = p.x + 10;
            let n = gc 5i64;
            p.x + p.y + n.*
        }",
        "22",
    );
}

/// A list of `gc` nodes. A link holds a `gc` pointer, so it isn't plain
/// data and can't be `Copy`: the pointer is copied out of it by a match.
const LIST: &str = "
    const Link = enum { End, To: gc Node };
    const Node = record { val: i64, next: Link };";

#[test]
fn a_list_survives_collections() {
    let source = format!(
        "{LIST}
        proc main() -> i64 {{
            let mut head = Link::End;
            let mut i: i64 = 0;
            while i < 100 {{
                head = Link::To(gc Node {{ val: i, next: head }});
                i = i + 1;
            }}
            let mut sum: i64 = 0;
            loop {{
                let n = match &head {{ Link::To(n) => n, Link::End => break }};
                sum = sum + n.val;
                head = match &n.next {{ Link::To(m) => Link::To(m), Link::End => Link::End }};
            }}
            sum
        }}"
    );
    both_ways(&source, "4950");
}

/// Far more is allocated than the heap holds, so it runs only if what
/// nothing reaches is freed: a cycle, too.
#[test]
fn garbage_is_collected() {
    let source = format!(
        "{LIST}
        proc main() -> i64 {{
            let keep = gc Node {{ val: 7, next: Link::End }};
            let mut i: i64 = 0;
            while i < 200000 {{
                let a = gc Node {{ val: i, next: Link::End }};
                let b = gc Node {{ val: i, next: Link::To(a) }};
                a.next = Link::To(b);
                i = i + 1;
            }}
            keep.val
        }}"
    );
    let limits = Limits {
        heap: Some(1 << 20),
        ..Limits::default()
    };
    let ran = run_with(&source, limits).expect("it runs");
    assert_eq!(ran.result, value("7"));
    assert!(ran.gc_cycles > 0, "{ran:?}");
}

/// What a closure captured is in a heap block the collector doesn't
/// trace, so capturing a `gc` pointer isn't lowered yet: it would need the
/// block to be a `gc` object.
#[test]
fn a_closure_capturing_a_gc_pointer_is_stopped() {
    let source = "
        proc main() -> i64 {
            let p = gc 1i64;
            let f = proc [p] || p.*;
            f()
        }";
    let ran = run_with(source, Limits::default());
    assert!(
        matches!(&ran, Err(RunError::NotLowered(why))
            if why.iter().any(|e| matches!(e.what, Unlowered::GcOutsideGc(_)))),
        "{ran:?}"
    );
}

/// Allocates until the collector has run, whatever the limits.
const CHURN: &str = "
    proc churn() {
        let mut i: i64 = 0;
        while i < 100000 {
            let g = gc Node { val: i };
            i = i + 1;
        }
    }";

#[test]
fn a_weak_pointer_is_cleared_once_its_target_is_gone() {
    let source = format!(
        "const Node = record {{ val: i64 }};
        {CHURN}
        proc make() -> weak gc Node {{
            let a = gc Node {{ val: 5 }};
            a
        }}
        proc main() -> i64 {{
            let w = make();
            churn();
            match w.upgrade() {{ Some(n) => n.val, None => 100 }}
        }}"
    );
    both_ways(&source, "100");
}

#[test]
fn a_weak_pointer_upgrades_while_its_target_lives() {
    let source = format!(
        "const Node = record {{ val: i64 }};
        const Pair = record {{ strong: gc Node, weak: weak gc Node }};
        {CHURN}
        proc main() -> i64 {{
            let a = gc Node {{ val: 5 }};
            let w: weak gc Node = a;
            let held = gc Pair {{ strong: gc Node {{ val: 7 }}, weak: a }};
            churn();
            let x = match w.upgrade() {{ Some(n) => n.val, None => 100 }};
            // A reference into a `gc` object can't go to a `proc` (B5), so
            // the weak pointer is copied out first.
            let hw = held.weak;
            let y = match hw.upgrade() {{ Some(n) => n.val, None => 100 }};
            x + y + held.strong.val + a.val
        }}"
    );
    both_ways(&source, "22");
}
