//! `gc` values and the collector (Q60).

use cyallo_bytecode::lower::Unlowered;
use cyallo_interp::Trap;
use cyallo_run::{GcEvent, GcStress, Limits, RunError};

use super::{run_watching, run_with, value};

/// Runs `source` normally, collecting at every `gc` allocation, and so in
/// shadow mode too, where using an object the collector freed traps, and
/// with the baseline JIT, plainly and collecting at every allocation; and
/// marking a slice at a time, plainly and with the JIT, which fails at a
/// write with no barrier; and checks that each gives `expected`.
pub(super) fn both_ways(source: &str, expected: &str) {
    use GcStress::{Full, Incremental, Off};
    let modes = [
        (Off, false, false),
        (Full, false, false),
        (Full, true, false),
        (Off, false, true),
        (Full, false, true),
        (Incremental, false, false),
        (Incremental, true, false),
        (Incremental, false, true),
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
            "gc_stress: {gc_stress:?}, shadow: {shadow}, jit: {jit}"
        );
        assert!(gc_stress == Off || ran.live_blocks == 0, "a leak: {ran:?}");
        // Only in shadow mode is every object allocated: elsewhere one that
        // stays in its frame isn't. A cycle marked in slices may not end
        // before `main` does.
        assert!(!shadow || gc_stress != Full || ran.gc_cycles > 0, "{ran:?}");
    }
}

/// How many cycles `source` runs when it collects at every allocation:
/// one for each object allocated.
fn allocations(source: &str) -> u64 {
    let limits = Limits {
        gc_stress: GcStress::Full,
        ..Limits::default()
    };
    run_with(source, limits).expect("it runs").gc_cycles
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
            while i < 40000 {{
                head = Link::To(gc Node {{ val: i, next: head }});
                let garbage = Link::To(gc Node {{ val: i, next: Link::End }});
                i = i + 1;
            }}
            let mut sum: i64 = 0;
            // Counted, so a list whose nodes were freed and used again,
            // which may go round, ends.
            let mut left: i64 = 40000;
            while left > 0 {{
                let n = match &head {{ Link::To(n) => n, Link::End => break }};
                sum = sum + n.val;
                head = match &n.next {{ Link::To(m) => Link::To(m), Link::End => Link::End }};
                left = left - 1;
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
    assert_eq!(ran.result, value("799980000"));
    assert!(ran.gc_cycles > 0, "{ran:?}");
    if cfg!(all(
        unix,
        any(target_arch = "x86_64", target_arch = "aarch64")
    )) {
        let stats = ran.jit.expect("this machine has a back end");
        assert!(stats.entries > 0 && stats.failed == 0, "{stats}");
        // Of 80,000 allocations. A debug build leaves at each write to the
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

/// Allocates until the collector has run, whatever the limits. The weak
/// pointer keeps each object from staying in the frame.
const CHURN: &str = "
    proc churn() {
        let mut i: i64 = 0;
        while i < 100000 {
            let g = gc Node { val: i };
            let w: weak gc Node = g;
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
        "use core::collections::Vec;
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
        proc pinned_while() -> (i64, weak gc Node) {{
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

/// An object that never leaves its body isn't allocated, in a loop, in an
/// inlined callee or copied between locals.
#[test]
fn an_object_that_stays_is_not_allocated() {
    let source = "
        const P = record { x: i64, y: i64 };
        proc add(a: i64, b: i64) -> i64 { let p = gc P { x: a, y: b }; p.x + p.y }
        proc main() -> i64 {
            let mut sum: i64 = 0;
            let mut i: i64 = 0;
            while i < 1000 {
                let p = gc P { x: i, y: 1 };
                let q = p;
                q.x = q.x + 1;
                sum = sum + p.x + add(p.y, 2);
                i = i + 1;
            }
            sum
        }";
    both_ways(source, "503500");
    assert_eq!(allocations(source), 0);
}

/// Each way out of its body has an object allocated.
#[test]
fn an_object_that_leaves_is_allocated() {
    let ways = [
        ("proc f() -> gc P { let p = gc P { x: 7 }; p }", "f().x"),
        (
            "proc g(p: gc P) -> i64 { p.x }
             proc f() -> i64 { let p = gc P { x: 7 }; g(p) }",
            "f()",
        ),
        (
            "proc f(h: gc Holder) { let p = gc P { x: 7 }; h.p = p; }",
            "{ let h = gc Holder { p: gc P { x: 1 } }; f(h); h.p.x }",
        ),
        (
            "proc f() -> (gc P, i64) { let p = gc P { x: 7 }; let q = p; (q, 1) }",
            "f().0.x",
        ),
    ];
    for (f, call) in ways {
        let source = format!(
            "const P = record {{ x: i64 }};
            const Holder = record {{ p: gc P }};
            {f}
            proc main() -> i64 {{ {call} }}"
        );
        both_ways(&source, "7");
        assert!(allocations(&source) > 0, "{source}");
    }
}

/// A slot isn't used again while an older object of it may still be read.
#[test]
fn objects_of_one_loop_are_kept_apart() {
    let source = "
        const P = record { x: i64 };
        proc main() -> i64 {
            let mut last = gc P { x: 100 };
            let mut sum: i64 = 0;
            let mut i: i64 = 0;
            while i < 50 {
                let next = gc P { x: i };
                next.x = next.x + 1;
                sum = sum * 3 % 1000 + last.x;
                last = next;
                i = i + 1;
            }
            let mut a = gc P { x: 1 };
            let b = a;
            a = gc P { x: b.x + 1 };
            a = gc P { x: a.x + 1 };
            sum * 100 + a.x * 10 + b.x
        }";
    let mut sum = 0i64;
    let mut last = 100;
    for i in 0..50 {
        sum = sum * 3 % 1000 + last;
        last = i + 1;
    }
    both_ways(source, &(sum * 100 + 31).to_string());
}

/// What an object in a frame points to is traced, and its address follows
/// the frame block when that grows and moves, whether the other object is
/// in the frame too or on the heap.
#[test]
fn an_object_in_a_frame_is_traced_and_moves_with_it() {
    let program = |inner: &str| {
        format!(
            "{LIST}
            proc leaf(n: i64) -> gc Node {{ gc Node {{ val: n, next: Link::End }} }}
            proc deep(n: i64) -> i64 {{
                let here = gc Node {{ val: n, next: Link::To({inner}) }};
                let below = if n == 0 {{ 0 }} else {{ deep(n - 1) }};
                let next = match here.next {{ Link::To(m) => m.val, Link::End => 1000000 }};
                here.val = here.val + 1;
                below + here.val + next
            }}
            proc main() -> i64 {{ deep(300) }}"
        )
    };
    // n + 1 + 2n, for each n up to 300.
    let expected = (3 * 300 * 301 / 2 + 301).to_string();
    // In the frame both, or the one a call gives on the heap.
    for (inner, allocated) in [
        ("gc Node { val: n * 2, next: Link::End }", 0),
        ("leaf(n * 2)", 301),
    ] {
        let source = program(inner);
        both_ways(&source, &expected);
        assert_eq!(allocations(&source), allocated, "{inner}");
    }
}

/// What is never read again keeps no object alive, though its frame is
/// still running: a local, one of a callee inlined into it, an enum's
/// payload, and one that lives in the frame area, as an array does.
#[test]
fn a_dead_local_lets_its_object_go() {
    let source = format!(
        "const Node = record {{ val: i64 }};
        const Maybe = enum {{ None, Some: gc Node }};
        {CHURN}
        proc watch(n: gc Node) -> (i64, weak gc Node) {{
            let w: weak gc Node = n;
            (n.val, w)
        }}
        proc peek() -> (i64, weak gc Node) {{
            let b = gc Node {{ val: 2 }};
            watch(b)
        }}
        proc gone(w: weak gc Node) -> i64 {{
            match w.upgrade() {{ Some(n) => 0, None => 1 }}
        }}
        proc main() -> i64 {{
            let a = gc Node {{ val: 1 }};
            let w1: weak gc Node = a;
            let r1 = a.val;
            let (r2, w2) = peek();
            let o = Maybe::Some(gc Node {{ val: 3 }});
            let (r3, w3) = match o {{
                Maybe::Some(n) => watch(n),
                Maybe::None => watch(gc Node {{ val: 0 }}),
            }};
            let xs: [2]gc Node = [gc Node {{ val: 4 }}, gc Node {{ val: 5 }}];
            let (r4, w4) = watch(xs[0]);
            churn();
            let read = r1 * 1000 + r2 * 100 + r3 * 10 + r4;
            read * 10000 + gone(w1) * 1000 + gone(w2) * 100 + gone(w3) * 10 + gone(w4)
        }}"
    );
    both_ways(&source, "12341111");
}

/// A frame that called natively waits as an interpreted one does, at the
/// same offset, so what it may still read is traced and the rest is not.
#[test]
fn a_native_frame_waiting_at_a_call_is_traced_by_what_it_reads() {
    let source = "
        const Node = record { val: i64 };
        // An object passed on is allocated; one only read stays in its frame.
        proc val(n: gc Node) -> i64 { n.val }
        // The loops keep both from being inlined.
        proc fill(n: i64) -> i64 {
            let mut i: i64 = 0;
            let mut sum: i64 = 0;
            while i < n { sum = sum + val(gc Node { val: i }); i = i + 1; }
            sum
        }
        proc step(i: i64) -> i64 {
            let mut left: i64 = 1;
            let mut out: i64 = 0;
            while left > 0 {
                let kept = gc Node { val: i };
                let dead = gc Node { val: i };
                let w: weak gc Node = dead;
                let filled = fill(3);
                let gone = match w.upgrade() { Some(n) => 0, None => 1 };
                out = out + val(kept) * gone + filled;
                left = left - 1;
            }
            out
        }
        proc main() -> i64 {
            let mut i: i64 = 0;
            let mut sum: i64 = 0;
            while i < 5000 { sum = sum + step(i); i = i + 1; }
            sum
        }";
    let limits = Limits {
        jit: true,
        gc_stress: GcStress::Full,
        ..Limits::default()
    };
    let ran = run_with(source, limits).expect("it runs");
    // 0 + 1 + .. + 4999, and 3 from each `fill`.
    assert_eq!(ran.result, value("12512500"));
    if cfg!(all(
        unix,
        any(target_arch = "x86_64", target_arch = "aarch64")
    )) {
        let stats = ran.jit.expect("this machine has a back end");
        assert!(stats.failed == 0, "{stats}");
        assert!(stats.calls > 1000, "`step` called `fill` natively: {stats}");
    }
}

/// What is read again stays alive, however it is reached: an enum's
/// payload whose tag isn't read again, a pointer copied out of it, a
/// reference into an object, an array's element, and the object a write
/// goes through while what is written is allocated.
#[test]
fn a_live_local_keeps_its_object() {
    let source = format!(
        "const Node = record {{ val: i64 }};
        const Maybe = enum {{ None, Some: gc Node }};
        const Outer = record {{ inner: gc Inner }};
        const Inner = record {{ node: gc Node }};
        {CHURN}
        // An object passed on is allocated; one only read stays in its frame.
        proc val(n: gc Node) -> i64 {{ n.val }}
        proc payload(o: Maybe) -> i64 {{
            match o {{ Maybe::Some(n) => {{ churn(); n.val }}, Maybe::None => 0 }}
        }}
        proc known() -> i64 {{
            let o = Maybe::Some(gc Node {{ val: 2 }});
            match o {{
                Maybe::Some(n) => {{ let other = gc Node {{ val: 40 }}; n.val + val(other) }},
                Maybe::None => 0,
            }}
        }}
        fn read(r: &i64, other: Maybe) -> i64 {{ r.* }}
        proc replace(o: gc Outer) {{ o.inner.node = gc Node {{ val: 9 }}; }}
        proc main() -> i64 {{
            let a = gc Node {{ val: 1 }};
            // Kept in an enum, so allocated while the reference lives.
            let one = read(&a.val, Maybe::Some(gc Node {{ val: 0 }}));
            let xs: [2]gc Node = [gc Node {{ val: 3 }}, gc Node {{ val: 4 }}];
            churn();
            replace(gc Outer {{ inner: gc Inner {{ node: xs[0] }} }});
            one * 1000 + payload(Maybe::Some(gc Node {{ val: 7 }})) * 100 + known() + xs[1].val
        }}"
    );
    both_ways(&source, "1746");
}

/// An object in a frame may hold the only pointer to one that is
/// allocated. That one lives through collections in the frame itself and
/// in what it calls, also where the frame's object is made again in a loop
/// or in an inlined callee.
#[test]
fn an_object_in_a_frame_keeps_what_it_points_to() {
    let source = format!(
        "const Node = record {{ val: i64 }};
        const Holder = record {{ node: gc Node, add: i64 }};
        {CHURN}
        proc val(n: gc Node) -> i64 {{ n.val }}
        proc inlined(i: i64) -> i64 {{
            let h = gc Holder {{ node: gc Node {{ val: i }}, add: 1 }};
            churn();
            h.node.val + h.add
        }}
        proc main() -> i64 {{
            let first = gc Holder {{ node: gc Node {{ val: 1000 }}, add: 5 }};
            let mut sum: i64 = 0;
            let mut i: i64 = 0;
            while i < 20 {{
                let h = gc Holder {{ node: gc Node {{ val: i }}, add: 2 }};
                let here = val(gc Node {{ val: 3 }});
                sum = sum + h.node.val + h.add + here;
                i = i + 1;
            }}
            sum = sum + inlined(20);
            churn();
            sum + first.node.val + first.add
        }}"
    );
    // i + 5 for each i below 20, 21, and 1005.
    both_ways(&source, "1316");
}

/// Objects made once that only hold one another stay in the frame.
#[test]
fn a_chain_of_objects_stays_in_its_frame() {
    let source = "
        const Link = enum { End, To: gc Node };
        const Node = record { val: i64, next: Link };
        proc chain() -> i64 {
            let a = gc Node { val: 1, next: Link::End };
            let b = gc Node { val: 20, next: Link::To(a) };
            let c = gc Node { val: 300, next: Link::To(b) };
            match c.next {
                Link::To(n) => match n.next {
                    Link::To(m) => c.val + n.val + m.val,
                    Link::End => 0,
                },
                Link::End => 0,
            }
        }
        // A field read out of a held object, and returned as it is.
        proc held() -> i64 {
            let a = gc Node { val: 4000, next: Link::End };
            let b = gc Node { val: 0, next: Link::To(a) };
            match b.next {
                Link::To(n) => n.val,
                Link::End => 0,
            }
        }
        proc main() -> i64 {
            let mut i: i64 = 0;
            let mut sum: i64 = 0;
            while i < 100 { sum = sum + chain() + held(); i = i + 1; }
            sum
        }";
    both_ways(source, "432100");
    let limits = Limits {
        gc_stress: GcStress::Full,
        ..Limits::default()
    };
    let ran = run_with(source, limits).expect("it runs");
    assert_eq!(ran.gc_cycles, 0, "nothing is allocated");
}

/// An object that is read out of one that holds it, or that a weak pointer
/// refers to, or that is made again in a loop, lives as before.
#[test]
fn an_object_held_by_another_outlives_it_where_it_may() {
    let source = format!(
        "const Link = enum {{ End, To: gc Node }};
        const Node = record {{ val: i64, next: Link }};
        const Watch = record {{ seen: weak gc Node }};
        proc churn() {{
            let mut i: i64 = 0;
            while i < 100000 {{
                let g = gc Node {{ val: i, next: Link::End }};
                let w: weak gc Node = g;
                i = i + 1;
            }}
        }}
        proc second(n: gc Node) -> i64 {{ n.val }}
        proc out() -> i64 {{
            let a = gc Node {{ val: 1, next: Link::End }};
            let b = gc Node {{ val: 2, next: Link::To(a) }};
            match b.next {{
                Link::To(n) => {{ churn(); second(n) }},
                Link::End => 0,
            }}
        }}
        proc watched() -> i64 {{
            let a = gc Node {{ val: 4, next: Link::End }};
            let w = gc Watch {{ seen: a }};
            churn();
            let seen = match w.seen.upgrade() {{ Some(n) => n.val, None => 0 }};
            seen + a.val * 10
        }}
        proc list() -> i64 {{
            let mut head = Link::End;
            let mut i: i64 = 0;
            while i < 3 {{
                head = Link::To(gc Node {{ val: i, next: head }});
                i = i + 1;
            }}
            churn();
            match head {{
                Link::To(n) => match n.next {{
                    Link::To(m) => n.val * 10 + m.val,
                    Link::End => 0,
                }},
                Link::End => 0,
            }}
        }}
        proc main() -> i64 {{ out() * 100000 + watched() * 1000 + list() }}"
    );
    // The list's two newest nodes are 2 and 1.
    both_ways(&source, "144021");
}

/// Blocks outside the `gc` heap made and freed again take nothing off what
/// is counted towards the next cycle, whatever a block's size is rounded up
/// to: garbage doesn't fill the heap while it looks as if none was made.
#[test]
fn freed_blocks_do_not_put_off_a_collection() {
    let source = "
        use core::boxed::Box;
        const N = record { a: i64, b: i64, c: i64, d: i64 };
        proc node(i: i64) -> gc N {
            if i > 5 { return node(i - 1); }
            gc N { a: i, b: i, c: i, d: i }
        }
        proc one(i: i64) -> i64 {
            let t = Box::new([i; 129]);
            node(i).a
        }
        proc main() -> i64 {
            let mut i: i64 = 0;
            let mut sum: i64 = 0;
            while i < 80000 { sum = sum + one(i % 2); i = i + 1; }
            let last = Box::new([1i64; 60000]);
            sum
        }";
    for jit in [false, true] {
        let limits = Limits {
            jit,
            heap: Some(4 << 20),
            ..Limits::default()
        };
        let ran = run_with(source, limits).expect("it runs");
        assert_eq!(ran.result, value("40000"));
        assert!(ran.gc_cycles > 1, "{ran:?}");
    }
}

// ---- Marking in slices (Q60.7) ----
//
// Each of these moves a pointer from where a cycle may not have looked yet
// to where it has, over many allocations, so that some cycle starts just
// before the move. With no write barrier there, `GcStress::Incremental`
// fails the run.

/// An object holding one in a field, or a `Vec` of them, and `tick`, which
/// allocates a few times, more or fewer as `i` says, so that cycles start at
/// different places in the loops.
const HOLDERS: &str = "
    use core::collections::Vec;
    const Node = record { val: i64 };
    const Slot = enum { Empty, Full: gc Node };
    const Holder = record { slot: Slot };
    proc keep(n: gc Node) -> gc Node { n }
    proc share(h: gc Holder) -> gc Holder { h }
    proc stock(s: gc Vec(gc Node)) -> gc Vec(gc Node) { s }
    proc tick(i: i64) {
        let mut t: i64 = 0;
        while t < i % 7 {
            let spare = keep(gc Node { val: 0 });
            t = t + 1;
        }
    }
    proc value(slot: Slot) -> i64 {
        match slot { Slot::Full(n) => n.val, Slot::Empty => 1000000 }
    }";

/// The sum of `0..100`, which each loop below gives.
const SUM: &str = "4950";

/// Runs `items`, then `body` 100 times, `i` counting, adding to `sum`.
fn moving(items: &str, body: &str) -> String {
    format!(
        "{HOLDERS}
        {items}
        proc main() -> i64 {{
            let mut sum: i64 = 0;
            let mut i: i64 = 0;
            while i < 100 {{
                {body}
                i = i + 1;
            }}
            sum
        }}"
    )
}

#[test]
fn a_pointer_overwritten_in_an_object_is_kept() {
    let source = moving(
        "",
        "let holder = share(gc Holder { slot: Slot::Full(gc Node { val: i }) });
         tick(i);
         let taken = match &holder.slot { Slot::Full(n) => Slot::Full(n), Slot::Empty => Slot::Empty };
         holder.slot = Slot::Empty;
         tick(i + 3);
         sum = sum + value(taken);",
    );
    both_ways(&source, SUM);
}

#[test]
fn a_pointer_popped_from_a_vec_is_kept() {
    let source = moving(
        "",
        "let shelf = stock(gc Vec::new());
         shelf.push(gc Node { val: i });
         tick(i);
         let taken = shelf.pop();
         tick(i + 3);
         sum = sum + match taken { Some(n) => n.val, None => 1000000 };",
    );
    both_ways(&source, SUM);
}

/// Growing a `Vec` moves its items to a new buffer, born marked, and frees
/// the old one, which may not have been traced yet. The list made after the
/// `Vec` is traced before it, which keeps the buffer unmarked long enough.
#[test]
fn pointers_moved_by_a_growing_vec_are_kept() {
    let source = moving(
        "const Chain = enum { End, To: gc Link };
         const Link = record { next: Chain };
         proc chain() -> Chain {
             let mut head = Chain::End;
             let mut k: i64 = 0;
             while k < 30 {
                 head = Chain::To(gc Link { next: head });
                 k = k + 1;
             }
             head
         }",
        "let shelf = stock(gc Vec::new());
         let mut k: i64 = 0;
         while k < 4 {
             shelf.push(gc Node { val: i });
             k = k + 1;
         }
         let last = keep(gc Node { val: i });
         let ahead = chain();
         tick(i);
         shelf.push(last);
         tick(i + 3);
         while let Some(n) = shelf.pop() {
             sum = sum + n.val;
             tick(3);
         }
         match ahead { Chain::To(link) => {}, Chain::End => { sum = 0; } }",
    );
    // Five of each `i`.
    both_ways(&source, "24750");
}

#[test]
fn a_pointer_taken_through_a_reference_is_kept() {
    let source = moving(
        "proc swap_out(slot: &mut Slot) -> Slot {
            let old = match slot { Slot::Full(n) => Slot::Full(n), Slot::Empty => Slot::Empty };
            slot.* = Slot::Empty;
            old
        }",
        "let mut slot = Slot::Full(gc Node { val: i });
         let holder = share(gc Holder { slot: slot });
         slot = Slot::Empty;
         tick(i);
         let taken = match &holder.slot { Slot::Full(n) => Slot::Full(n), Slot::Empty => Slot::Empty };
         holder.slot = slot;
         tick(i + 3);
         sum = sum + value(taken);",
    );
    both_ways(&source, SUM);
}

/// The object is only weakly held when a cycle may start, so upgrading it
/// then must mark it. Whether it still lives is the collector's choice.
#[test]
fn an_upgraded_weak_pointer_keeps_its_object() {
    let source = moving(
        "proc weakly(n: gc Node) -> weak gc Node { n }",
        "let held = weakly(keep(gc Node { val: i }));
         tick(i);
         sum = sum + match held.upgrade() {
             Some(n) => { tick(i + 3); n.val }
             None => i,
         };",
    );
    both_ways(&source, SUM);
}

/// What a run told of its collector: how many cycles ended, how many bytes
/// they freed, and whether every event came inside a pause.
#[derive(Debug, Default)]
struct Watched {
    paused: bool,
    pauses: u64,
    cycles: u64,
    freed: usize,
}

impl Watched {
    fn see(&mut self, event: GcEvent) {
        match event {
            GcEvent::Pause => {
                assert!(!self.paused, "a pause inside a pause");
                self.paused = true;
                self.pauses += 1;
            }
            GcEvent::Swept {
                kept,
                freed,
                reserved,
            } => {
                assert!(self.paused, "a sweep outside a pause");
                assert!(kept + freed <= reserved, "{event:?}");
                self.cycles += 1;
                self.freed += freed;
            }
            GcEvent::Resume => {
                assert!(self.paused, "a resume with no pause");
                self.paused = false;
            }
        }
    }
}

/// Allocates `count` pairs of objects that point at each other, so that
/// they are on the heap, and keeps one object.
fn allocating(count: u64) -> String {
    format!(
        "const Link = enum {{ End, To: gc Node }};
        const Node = record {{ val: i64, next: Link }};
        proc main() -> i64 {{
            let keep = gc Node {{ val: 7, next: Link::End }};
            let mut i: i64 = 0;
            while i < {count} {{
                let a = gc Node {{ val: i, next: Link::End }};
                let b = gc Node {{ val: i, next: Link::To(a) }};
                a.next = Link::To(b);
                i = i + 1;
            }}
            keep.val
        }}"
    )
}

/// The host sees every cycle, inside a pause, with what it freed; with
/// nothing to collect, it sees nothing.
#[test]
fn a_host_is_told_of_each_pause_and_cycle() {
    let limits = Limits {
        heap: Some(1 << 20),
        ..Limits::default()
    };
    let mut watched = Watched::default();
    let ran = run_watching(&allocating(50_000), limits, &mut |e| watched.see(e)).expect("it runs");
    assert_eq!(ran.result, value("7"));
    assert!(!watched.paused, "{watched:?}");
    assert_eq!(watched.cycles, ran.gc_cycles, "{watched:?}");
    assert!(watched.cycles > 1, "{watched:?}");
    // Each cycle marked in slices takes more than one pause.
    assert!(watched.pauses >= watched.cycles, "{watched:?}");
    assert!(watched.freed > 0, "{watched:?}");

    let mut idle = Watched::default();
    run_watching(&allocating(10), limits, &mut |e| idle.see(e)).expect("it runs");
    assert_eq!((idle.pauses, idle.cycles), (0, 0), "{idle:?}");
}

/// An allocation the heap has no room for collects once more before the run
/// stops, and the host sees that too.
#[test]
fn a_host_is_told_of_the_cycles_before_the_heap_runs_out() {
    let source = "
        const Link = enum { End, To: gc Node };
        const Node = record { val: i64, next: Link };
        proc main() -> i64 {
            let mut head = Link::End;
            let mut i: i64 = 0;
            while i < 1000000 {
                head = Link::To(gc Node { val: i, next: head });
                i = i + 1;
            }
            match &head { Link::To(n) => n.val, Link::End => 0 }
        }";
    let limits = Limits {
        heap: Some(1 << 20),
        ..Limits::default()
    };
    let mut watched = Watched::default();
    let ran = run_watching(source, limits, &mut |e| watched.see(e));
    assert_eq!(ran, Err(RunError::Trap(Trap::OutOfMemory)));
    assert!(!watched.paused, "{watched:?}");
    assert!(watched.cycles > 0 && watched.freed == 0, "{watched:?}");
}

/// The frame areas take no more than the limit.
#[test]
fn the_area_limit_stops_deep_frames_that_hold_arrays() {
    let source = "
        proc deep(n: i64) -> i64 {
            let xs = [n; 64];
            if n == 0 { 0 } else { deep(n - 1) + xs[0] - n }
        }
        proc main() -> i64 { deep(1000) }";
    let ran = run_with(source, Limits::default()).expect("it fits by default");
    assert_eq!(ran.result, value("0"));
    let limits = Limits {
        area_bytes: 16 << 10,
        ..Limits::default()
    };
    assert_eq!(
        run_with(source, limits),
        Err(RunError::Trap(Trap::StackOverflow))
    );
}
