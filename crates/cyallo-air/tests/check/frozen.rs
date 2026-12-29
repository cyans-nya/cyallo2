use crate::{check, errors};

/// The message for a `frozen gc` object holding `ty`, at `at`.
fn not_sync(at: &str, ty: &str) -> String {
    format!(
        "`{at}`: `{ty}` isn't `Sync`, so a `frozen gc` object, which tasks may share, can't hold it: nothing reachable from one may change without synchronization, as through a `gc` or `rc` pointer, an `object` or a `dynamic`; a generic type needs the bound `T: Sync`"
    )
}

#[test]
fn a_frozen_object_holds_only_sync_data() {
    // Q34.2: no mutable `gc` pointer, `rc` pointer or `dynamic` inside, at
    // any depth.
    let (program, analysis) = check(
        "const N = record { x: i64 };
         const H = record { n: gc N };
         const Opted = record: !Sync { x: i64 };
         proc main(n: gc N, r: rc N, w: weak gc N) {
             let direct = frozen gc H { n: gc N { x: 1 } };
             let deep = frozen gc (1i32, Option::Some(n));
             let counted = frozen gc r;
             let opted = frozen gc Opted { x: 1 };
             let weak = frozen gc w;
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            not_sync("frozen gc H { n: gc N { x: 1 } }", "H"),
            not_sync("frozen gc (1i32, Option::Some(n))", "(i32, Option(gc N))"),
            not_sync("frozen gc r", "rc N"),
            not_sync("frozen gc Opted { x: 1 }", "Opted"),
            not_sync("frozen gc w", "weak gc N"),
        ]
    );
}

#[test]
fn sync_data_may_be_frozen() {
    // Plain data, collections of it, other `frozen gc` pointers, and a
    // type that contains itself through one.
    let (program, analysis) = check(
        "use core::text::Utf8;
         use core::collections::Vec;
         const P = record { x: i64, name: Utf8, all: Vec(i64), next: Option(frozen gc P) };
         const Pair = record { a: frozen gc P, b: frozen gc P };
         fn read(p: frozen gc P) -> i64 { p.x }
         proc main(name: Utf8) {
             let p = frozen gc P { x: 1, name: name, all: Vec::new(), next: Option::None };
             let pair = frozen gc Pair { a: p, b: p };
             let n = read(pair.a);
         }",
    );
    assert_eq!(errors(&program, &analysis), [""; 0]);
}

#[test]
fn a_written_frozen_type_needs_sync() {
    // Wherever it is written, though no object is made.
    let (program, analysis) = check(
        "const N = record { x: i64 };
         const H = record { n: gc N };
         const Held = record { h: frozen gc H };
         const Shared = frozen gc H;
         fn take(a: frozen gc H, b: Option(frozen gc (gc N))) {}
         fn give(s: Shared) {}",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            not_sync("frozen gc H", "H"),
            not_sync("frozen gc H", "H"),
            not_sync("frozen gc (gc N)", "gc N"),
            not_sync("Shared", "H"),
        ]
    );
}

#[test]
fn a_generic_type_needs_the_bound() {
    let (program, analysis) = check(
        "proc make[T](x: T) -> frozen gc T { frozen gc x }
         proc bounded[T: Sync](x: T) -> frozen gc T { frozen gc x }
         fn Open(const T: type) -> type { record { item: frozen gc T } }
         fn Closed(const T: Sync) -> type { record { item: frozen gc T } }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            not_sync("frozen gc T", "T"),
            not_sync("frozen gc x", "T"),
            not_sync("frozen gc T", "T"),
        ]
    );
}

#[test]
fn a_bounded_generic_refuses_what_is_not_sync() {
    // Nor may a type that isn't `Sync` implement a trait that requires it,
    // so the trait's default methods may freeze `self`.
    let (program, analysis) = check(
        "const N = record { x: i64 };
         const Local = record: !Sync { x: i64 };
         const Safe = trait: Sync {};
         impl Safe for Local {}
         proc share[T: Sync](x: T) -> frozen gc T { frozen gc x }
         proc main(n: gc N) {
             let fine = share(1i32);
             let shared = share(n);
         }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            "`Local`: `Local` doesn't implement `Sync`",
            "`share`: `gc N` doesn't implement `Sync`, which `T` requires here",
        ]
    );
}

#[test]
fn self_in_a_frozen_type_is_what_the_impl_is_for() {
    // In a trait, `Self` waits for each `impl`; a default method that
    // freezes one needs the trait to require `Sync`.
    let (program, analysis) = check(
        "const Keep = record { x: i64 };
         const Loose = record { n: gc Keep };
         const Get = trait { fn get(s: frozen gc Self) -> i64; };
         const Share = trait: Copy { proc share(self) { let s = frozen gc self; } };
         const Safe = trait: Copy + Sync { proc share(self) { let s = frozen gc self; } };
         impl Get for Keep { fn get(s: frozen gc Self) -> i64 { s.x } }
         impl Loose { fn get(s: frozen gc Self) -> i64 { 0 } }",
    );
    assert_eq!(
        errors(&program, &analysis),
        [
            not_sync("frozen gc self", "Self"),
            not_sync("frozen gc Self", "Loose"),
        ]
    );
}
