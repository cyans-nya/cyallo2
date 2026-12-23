//! `gc` values and the collector (Q60).

use cyallo_bytecode::lower::Unlowered;
use cyallo_run::{Limits, RunError};

use super::{run_with, value};

/// Runs `source` normally, collecting at every `gc` allocation, and so in
/// shadow mode too, where using an object the collector freed traps, and
/// with the baseline JIT, plainly and collecting at every allocation; and
/// checks that each gives `expected`.
fn both_ways(source: &str, expected: &str) {
    let modes = [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (true, false, true),
    ];
    for (gc_stress, shadow, jit) in modes {
        let limits = Limits {
            gc_stress,
            shadow,
            jit,
            ..Limits::default()
        };
        let ran = run_with(source, limits).expect("it runs");
        assert_eq!(
            ran.result,
            value(expected),
            "gc_stress: {gc_stress}, shadow: {shadow}, jit: {jit}"
        );
        assert!(!gc_stress || ran.gc_cycles > 0, "{ran:?}");
    }
}

/// Native code allocates, and leaves before a `gc.alloc` only where the
/// interpreter must collect or make a page: a list built in a hot loop
/// survives those collections.
#[test]
fn translated_code_allocates_natively() {
    let source = format!(
        "{LIST}
        proc main() -> i64 {{
            let mut head = Link::End;
            let mut i: i64 = 0;
            while i < 20000 {{
                head = Link::To(gc Node {{ val: i % 10, next: head }});
                let garbage = Link::To(gc Node {{ val: i, next: Link::End }});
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
    let limits = Limits {
        jit: true,
        heap: Some(4 << 20),
        ..Limits::default()
    };
    let ran = run_with(&source, limits).expect("it runs");
    assert_eq!(ran.result, value("90000"));
    assert!(ran.gc_cycles > 0, "{ran:?}");
    if cfg!(all(
        unix,
        any(target_arch = "x86_64", target_arch = "aarch64")
    )) {
        let stats = ran.jit.expect("this machine has a back end");
        assert!(stats.entries > 0 && stats.failed == 0, "{stats}");
        // Of 40,000 allocations. A debug build leaves at each write to the
        // heap too, which counts apart.
        assert!(stats.unsupported < 400, "{stats}");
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

/// A `pinned gc` or `indirect gc` is a registered root, so it may be kept
/// where the collector doesn't look, and what it holds stays alive.
#[test]
fn registered_roots_keep_objects_alive() {
    let source = format!(
        "use core::vec::Vec;
        const Node = record {{ val: i64 }};
        const Holder = record {{ node: indirect gc Node }};
        {CHURN}
        proc main() -> i64 {{
            let mut pins: Vec(pinned gc Node) = Vec::new();
            let mut i: i64 = 0;
            while i < 10 {{
                pins.push((gc Node {{ val: i }}).pin());
                i = i + 1;
            }}
            let held = rc Holder {{ node: (gc Node {{ val: 100 }}).indirect() }};
            churn();
            let mut sum: i64 = 0;
            while let Some(p) = pins.pop() {{
                sum = sum + p.get().val;
            }}
            sum + held.node.get().val
        }}"
    );
    both_ways(&source, "145");
}

/// Dropping a `pinned gc` takes its registration back, so the object goes
/// once nothing else holds it.
#[test]
fn dropping_a_pin_lets_its_object_go() {
    let source = format!(
        "const Node = record {{ val: i64 }};
        {CHURN}
        proc make() -> (weak gc Node, pinned gc Node) {{
            let a = gc Node {{ val: 5 }};
            let w: weak gc Node = a;
            (w, a.pin())
        }}
        // The loop keeps it from being inlined into `main`, where its dead
        // locals would hold the object for as long as `main` runs: a
        // frame's stack maps trace every local at every call, live or not.
        proc pinned_while() -> (i64, weak gc Node) {{
            let mut once: i64 = 0;
            while once < 1 {{ once = once + 1; }}
            let pair = make();
            churn();
            let w = pair.0;
            let alive = match w.upgrade() {{ Some(n) => n.val, None => 100 }};
            (alive, w)
        }}
        proc main() -> i64 {{
            let (alive, w) = pinned_while();
            churn();
            let gone = match w.upgrade() {{ Some(n) => n.val, None => 100 }};
            alive * 1000 + gone
        }}"
    );
    both_ways(&source, "5100");
}
