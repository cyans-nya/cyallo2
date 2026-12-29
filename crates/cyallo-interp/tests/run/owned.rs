//! `Vec(T)` and `Box(T)`, lowered per instance (Q43.16).

use cyallo_interp::{Trap, Vm};

use super::lowered;

/// Calls `name` in `source`, and counts the heap blocks left live after.
fn run_counting(source: &str, name: &str) -> (Result<Vec<u64>, Trap>, usize) {
    let (_, lowered) = lowered(source);
    let errors: Vec<String> = lowered.errors.iter().map(ToString::to_string).collect();
    assert_eq!(errors, Vec::<String>::new(), "everything lowers");
    let function = lowered.module.function(name).expect("lowered");
    let mut vm = Vm::new(&lowered.module).expect("the bytecode verifies");
    let result = vm.call(function, &[]);
    (result, vm.live_blocks())
}

/// Asserts that `name` gives `value` and leaves nothing on the heap.
fn gives(source: &str, name: &str, value: i64) {
    let (result, live) = run_counting(source, name);
    assert_eq!(result, Ok(vec![value as u64]), "{name}");
    assert_eq!(live, 0, "{name} frees everything it allocated");
}

#[test]
fn a_vec_grows_and_gives_its_items_back() {
    let source = "use core::collections::Vec;
        use core::option::Option;
        proc main() -> i64 {
            let mut v: Vec(i64) = Vec::new();
            let mut i = 0i64;
            while i < 100i64 { v.push(i); i += 1i64; }
            let mut total: i64 = v.len().truncate_into();
            match v.get(42usize) { Option::Some(x) => total += x.* * 1000i64, Option::None => {} }
            match v.get(100usize) { Option::Some(_) => total = -1i64, Option::None => {} }
            match v.pop() { Option::Some(x) => total += x * 1000000i64, Option::None => {} }
            total + v.len().truncate_into() * 1000000000i64
        }";
    gives(source, "main", 100 + 42_000 + 99_000_000 + 99_000_000_000);
}

#[test]
fn an_empty_vec_allocates_nothing_and_pops_none() {
    let source = "use core::collections::Vec;
        use core::option::Option;
        proc main() -> i64 {
            let mut v: Vec(i64) = Vec::new();
            match v.pop() { Option::Some(_) => 1i64, Option::None => 7i64 }
        }";
    gives(source, "main", 7);
}

#[test]
fn a_vec_from_a_list_and_of_records() {
    let source = "use core::collections::Vec;
        use core::option::Option;
        const P = record { a: i32, b: u8, c: i64 };
        proc main() -> i64 {
            let mut v: Vec(P) = Vec::[P { a: 1, b: 2u8, c: 3i64 }, P { a: 4, b: 5u8, c: 6i64 }];
            v.push(P { a: 7, b: 8u8, c: 9i64 });
            let mut total = 0i64;
            while let Option::Some(p) = v.pop() {
                total = total * 10i64 + p.a as i64 + p.b as i64 + p.c;
            }
            total
        }";
    // Popped last first: 24, then 15, then 6.
    gives(source, "main", (24 * 10 + 15) * 10 + 6);
}

#[test]
fn items_that_live_in_memory_move_in_and_out() {
    let source = "use core::collections::Vec;
        use core::option::Option;
        proc main() -> i64 {
            let mut v: Vec([3]i64) = Vec::new();
            v.push([1i64, 2i64, 3i64]);
            v.push([4i64, 5i64, 6i64]);
            match v.pop() { Option::Some(a) => a[0] * 100i64 + a[1] * 10i64 + a[2], Option::None => 0i64 }
        }";
    gives(source, "main", 456);
}

#[test]
fn dropping_a_vec_drops_its_items() {
    let source = "use core::collections::Vec;
        use core::boxed::Box;
        proc main() -> i64 {
            let mut outer: Vec(Vec(Box(i64))) = Vec::new();
            let mut i = 0i64;
            while i < 3i64 {
                let mut inner: Vec(Box(i64)) = Vec::new();
                inner.push(Box::new(i));
                inner.push(Box::new(i + 10i64));
                outer.push(inner);
                i += 1i64;
            }
            outer.len().truncate_into()
        }";
    gives(source, "main", 3);
}

#[test]
fn a_box_holds_a_value_and_frees_it() {
    let source = "use core::boxed::Box;
        const P = record { x: i64, y: i64 };
        proc main() -> i64 {
            let b = Box::new(P { x: 40i64, y: 2i64 });
            let p = b.get();
            p.x + p.y
        }";
    gives(source, "main", 42);
}

#[test]
fn zero_sized_items_are_counted_not_stored() {
    let source = "use core::collections::Vec;
        proc main() -> i64 {
            let mut v: Vec(()) = Vec::new();
            v.push(());
            v.push(());
            v.len().truncate_into()
        }";
    gives(source, "main", 2);
}

#[test]
fn a_generic_length_is_found_from_the_array_passed() {
    // `N` is filled from `[2]i64`, as `from_list`'s is from its list.
    let source = "fn last[N: usize](a: [N]i64) -> i64 { a[N - 1usize] }
        proc main() -> i64 { last([5i64, 6i64]) * 10i64 + last([7i64, 8i64, 9i64]) }";
    gives(source, "main", 69);
}

#[test]
fn a_vec_of_rc_values_releases_each() {
    let source = "use core::collections::Vec;
        const P = record { x: i64 };
        proc main() -> i64 {
            let shared = rc P { x: 5i64 };
            let mut v: Vec(rc P) = Vec::new();
            v.push(shared);
            v.push(rc P { x: 6i64 });
            v.len().truncate_into()
        }";
    gives(source, "main", 2);
}
