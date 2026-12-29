//! `gc ref` and `frozen gc ref` (Q34.5): an object and an offset into it.

use cyallo_bytecode::lower::Unlowered;
use cyallo_run::{Limits, RunError};

use super::gc::both_ways;
use super::{run_with, value};

/// Allocates objects the size of the tests' own, full of other values, so
/// that reading through a reference to a freed object gives the wrong
/// answer.
const CHURN: &str = "
    const Pair = record { a: i64, b: i64 };
    proc churn() {
        let mut i: i64 = 0;
        while i < 50 {
            let g = gc Pair { a: 999, b: 999 };
            let w: weak gc Pair = g;
            let h = gc 999i64;
            let x: weak gc i64 = h;
            i = i + g.a - g.b + h.* - 998;
        }
    }";

/// A field, a tuple item, a whole object and a part of another reference,
/// read and written, and handed to a routine that takes `self` as one.
#[test]
fn a_gc_ref_reads_and_writes_into_its_object() {
    both_ways(
        "
        const Pos = record { x: i64, y: i64 };
        const Player = record { pos: Pos, hp: i64, pair: (i64, i64) };
        const Counter = record { n: i64 };
        const Holder = record { c: Counter };
        impl Counter {
            proc bump(self: gc ref Self) { self.n = self.n + 1; }
        }
        proc add(r: gc ref i64, by: i64) { r.* = r.* + by; }
        proc main() -> i64 {
            let p = gc Player { pos: Pos { x: 1, y: 2 }, hp: 10, pair: (3, 4) };
            let pos = gc ref p.pos;
            pos.x = pos.x + 10;
            add(gc ref p.hp, 1);
            let y = gc ref pos.y;
            y.* = 5;
            let second = gc ref p.pair.1;
            add(second, 2);
            let whole = gc ref p.*;
            whole.hp += 1;
            let h = gc Holder { c: Counter { n: 0 } };
            let c = gc ref h.c;
            c.bump();
            c.bump();
            (p.pos.x * 100 + p.pos.y) * 10000 + p.hp * 100 + p.pair.1 * 10 + h.c.n
        }",
        "11051262",
    );
}

/// Each reference here is all that reaches its object: in a register, in
/// an object, in a `gc` `Vec`, and in an enum.
#[test]
fn a_gc_ref_keeps_its_object() {
    let source = format!(
        "{CHURN}
        use core::collections::Vec;
        const Keep = record {{ r: gc ref i64 }};
        proc make(v: i64) -> gc ref i64 {{
            let p = gc Pair {{ a: 0, b: v }};
            gc ref p.b
        }}
        proc main() -> i64 {{
            let local = make(1);
            let field = gc Keep {{ r: make(2) }};
            let list: gc Vec(gc ref i64) = gc Vec::new();
            list.push(make(3));
            let maybe: Option(gc ref i64) = Some(make(4));
            let both = (make(5), make(6));
            churn();
            let listed = match list.get(0) {{ Some(r) => r.*.*, None => 0 }};
            let held = match maybe {{ Some(r) => r.*, None => 0 }};
            local.* * 100000 + field.r.* * 10000 + listed * 1000 + held * 100
                + both.0.* * 10 + both.1.*
        }}"
    );
    both_ways(&source, "123456");
}

/// A lock guard's shape: a record that holds a `frozen gc ref` and hands
/// out references into the object, used across `proc` calls (B5.7).
#[test]
fn a_guard_reads_across_proc_calls() {
    let source = format!(
        "{CHURN}
        use core::ops::Deref;
        const Data = record {{ n: i64, m: i64 }};
        const Outer = record {{ inner: Data }};
        const Guard = record {{ data: frozen gc ref Data }};
        impl Deref for Guard {{
            const Target = Data;
            fn deref(&self) -> &Data {{ &self.data.* }}
        }}
        impl Guard {{
            fn second(&self) -> &i64 {{ &self.data.m }}
        }}
        proc lock() -> Guard {{
            let o = frozen gc Outer {{ inner: Data {{ n: 40, m: 2 }} }};
            Guard {{ data: frozen gc ref o.inner }}
        }}
        proc take(x: &i64) -> i64 {{ churn(); x.* }}
        proc main() -> i64 {{
            let g = lock();
            let d = g.deref();
            let m = g.second();
            churn();
            d.n * 1000 + m.* * 100 + take(&g.data.n) + g.data.m
        }}"
    );
    both_ways(&source, "40242");
}

/// A reference borrowed through a `frozen gc ref` may be kept where the
/// collector doesn't look: it is the `frozen gc ref` itself that keeps the
/// object, as long as the reference is borrowed (B5.7).
#[test]
fn a_borrow_through_a_frozen_gc_ref_may_be_kept_anywhere() {
    let source = format!(
        "{CHURN}
        use core::collections::Vec;
        const Pos = record {{ x: i64 }};
        proc pos(v: i64) -> frozen gc ref Pos {{
            let o = frozen gc Pos {{ x: v }};
            frozen gc ref o.*
        }}
        proc listed(r: frozen gc ref Pos) -> i64 {{
            let mut v: Vec(&i64) = Vec::new();
            v.push(&r.x);
            churn();
            match v.pop() {{ Some(x) => x.*, None => 0 }}
        }}
        fn read(o: frozen gc Pos) -> i64 {{
            let r = frozen gc ref o.x;
            r.*
        }}
        proc main() -> i64 {{
            let r = pos(5);
            let mut v: Vec(&i64) = Vec::new();
            v.push(&r.x);
            churn();
            let kept = match v.pop() {{ Some(x) => x.*, None => 0 }};
            let o = frozen gc Pos {{ x: 7 }};
            kept * 100 + listed(pos(6)) * 10 + read(o)
        }}"
    );
    both_ways(&source, "567");
}

/// The same where what is borrowed from is a guard, or a reference to the
/// `frozen gc ref`, which lowering may leave in registers once it has
/// inlined the callee.
#[test]
fn a_borrow_from_a_guard_in_registers_keeps_the_object() {
    let source = format!(
        "{CHURN}
        use core::collections::Vec;
        const Pos = record {{ x: i64 }};
        const Guard = record {{ data: frozen gc ref Pos }};
        impl Guard {{ fn get(&self) -> &i64 {{ &self.data.x }} }}
        fn out['a](r: &'a frozen gc ref Pos) -> &'a i64 {{ &r.x }}
        proc pos(v: i64) -> frozen gc ref Pos {{
            let o = frozen gc Pos {{ x: v }};
            frozen gc ref o.*
        }}
        proc method() -> i64 {{
            let g = Guard {{ data: pos(1) }};
            let mut v: Vec(&i64) = Vec::new();
            v.push(g.get());
            churn();
            match v.pop() {{ Some(x) => x.*, None => 0 }}
        }}
        proc function() -> i64 {{
            let r = pos(2);
            let mut v: Vec(&i64) = Vec::new();
            v.push(out(&r));
            churn();
            match v.pop() {{ Some(x) => x.*, None => 0 }}
        }}
        proc reborrow() -> i64 {{
            let r = pos(3);
            let a = &r;
            let mut v: Vec(&i64) = Vec::new();
            v.push(&a.*.x);
            churn();
            match v.pop() {{ Some(x) => x.*, None => 0 }}
        }}
        proc main() -> i64 {{ method() * 100 + function() * 10 + reborrow() }}"
    );
    both_ways(&source, "123");
}

/// What is written through a `gc ref` is found by the collector, as
/// through a `gc` pointer, and what it replaces is freed.
#[test]
fn what_is_written_through_a_gc_ref_is_traced() {
    let source = format!(
        "{CHURN}
        use core::collections::Vec;
        const Cell = record {{ n: i64 }};
        const Slot = record {{ cell: gc Cell, list: Vec(i64) }};
        proc list(v: i64) -> Vec(i64) {{ let mut l: Vec(i64) = Vec::new(); l.push(v); l }}
        proc main() -> i64 {{
            let s: gc Slot = gc Slot {{ cell: gc Cell {{ n: 1 }}, list: list(2) }};
            let cell = gc ref s.cell;
            let items = gc ref s.list;
            let mut i: i64 = 0;
            while i < 20 {{
                cell.* = gc Cell {{ n: i }};
                items.* = list(i);
                i = i + 1;
            }}
            churn();
            let last = match s.list.get(0) {{ Some(x) => x.*, None => 0 }};
            cell.n * 100 + last
        }}"
    );
    both_ways(&source, "1919");
}

/// Native code makes and reads `gc ref`s in a hot loop, collecting as it
/// goes.
#[test]
fn translated_code_reaches_through_gc_refs() {
    let source = "
        const Pos = record { x: i64, y: i64 };
        proc make(v: i64) -> gc ref i64 {
            let p = gc Pos { x: 0, y: v };
            gc ref p.y
        }
        proc main() -> i64 {
            let keep = make(1);
            let mut sum: i64 = 0;
            let mut i: i64 = 0;
            while i < 40000 {
                let r = make(i % 10);
                r.* = r.* + keep.*;
                sum = sum + r.*;
                i = i + 1;
            }
            sum
        }";
    let limits = Limits {
        jit: true,
        heap: Some(1 << 20),
        ..Limits::default()
    };
    let ran = run_with(source, limits).expect("it runs");
    assert_eq!(ran.result, value("220000"));
    assert!(ran.gc_cycles > 0, "{ran:?}");
    if cfg!(all(
        unix,
        any(target_arch = "x86_64", target_arch = "aarch64")
    )) {
        let stats = ran.jit.expect("this machine has a back end");
        assert!(stats.entries > 0 && stats.failed == 0, "{stats}");
    }
}

/// What a closure captured is in a block the collector doesn't trace, as
/// for a `gc` pointer.
#[test]
fn a_closure_capturing_a_gc_ref_is_stopped() {
    let source = "
        proc main() -> i64 {
            let p = gc (1i64, 2i64);
            let r = gc ref p.0;
            let f = proc [r] || r.*;
            f()
        }";
    let ran = run_with(source, Limits::default());
    assert!(
        matches!(&ran, Err(RunError::NotLowered(why))
            if why.iter().any(|e| matches!(e.what, Unlowered::GcOutsideGc(_)))),
        "{ran:?}"
    );
}
