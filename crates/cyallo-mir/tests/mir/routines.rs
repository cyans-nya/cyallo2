//! What a call through a routine value may return (`docs/borrow_check.md`,
//! B4.5, B4.8): a written type says, and a closure given one is held to it.

use super::mir_errors;

const GENERAL: &str = "this routine isn't general enough for its type: it needs lifetimes \
     related that the type leaves free";

/// True if one of `source`'s errors is that a routine value doesn't fit its
/// type.
fn too_narrow(source: &str) -> bool {
    mir_errors(source).iter().any(|e| e.ends_with(GENERAL))
}

#[test]
fn a_written_routine_type_gives_only_the_regions_it_names() {
    for source in [
        "fn a['a](f: fn(&i64) -> &i64, v: &'a i64) -> &'a i64 { f(v) }",
        "fn a['a](f: fn(&'a i64) -> &'a i64, v: &'a i64) -> &'a i64 { f(v) }",
        "fn a['a](f: proc() -> &'a i64) -> &'a i64 { unsafe { f() } }",
        "fn a(f: fn(&i64) -> &i64) -> i64 { let n = 1; f(&n).* }",
        "fn H('a) -> type { record { f: fn(&'a i64) -> &'a i64 } } \
         fn a['a](h: &H('a), v: &'a i64) -> &'a i64 { (h.f)(v) }",
    ] {
        assert_eq!(mir_errors(source), Vec::<String>::new(), "{source}");
    }
}

/// Routines that take each kind of routine value.
const TAKING: &str = "fn id['a](f: fn(&'a i64) -> &'a i64, v: &'a i64) -> &'a i64 { f(v) } \
     fn made['a](f: proc() -> &'a i64) -> &'a i64 { unsafe { f() } } \
     fn any(f: fn(&i64) -> &i64) -> i64 { let n = 1; f(&n).* } \
     fn either['a](f: fn(&'a i64, &'a i64) -> &'a i64, v: &'a i64) -> &'a i64 { f(v, v) } \
     fn first['a](f: fn(&'a i64, &i64) -> &'a i64, x: &'a i64, y: &i64) -> &'a i64 { f(x, y) } \
     fn fixed['a](f: fn(&i64) -> &'a i64, v: &i64) -> &'a i64 { f(v) } \
     fn apply[U](f: proc() -> U) -> U { unsafe { f() } } \
     fn H('a) -> type { record { f: fn(&'a i64, &i64) -> &'a i64 } } ";

#[test]
fn a_closure_that_keeps_to_its_type_is_accepted() {
    for body in [
        "let k = 1i64; let x = id(fn |x| x, &k).*;",
        "let x = any(fn |x| x);",
        "let k = 1i64; let x = either(fn |x, y| if true { x } else { y }, &k).*;",
        "let k = 1i64; let j = 2i64; let x = first(fn |x, y| x, &k, &j).*;",
        "let k = 1i64; let s = &k; let x = made(proc [s] || s).*;",
        "let k = 1i64; let s = &k; let x = apply(proc [s] || s).*;",
        "let k = 1i64; let s = &k; let g = proc [s] || s; let x = g().*;",
        "let k = 1i64; let g = fn |x: &i64| x; let x = g(&k).* + id(g, &k).*;",
        "let k = 1i64; let w: fn(&i64) -> &i64 = fn |x| x; let x = id(w, &k).*;",
        "let k = 1i64; let j = 2i64; let h: H('_) = H { f: fn |x, y| x }; let x = (h.f)(&k, &j).*;",
    ] {
        let source = format!("{TAKING} proc main() {{ {body} }}");
        assert_eq!(mir_errors(&source), Vec::<String>::new(), "{body}");
    }
}

#[test]
fn a_closure_that_returns_what_its_type_leaves_out_is_rejected() {
    // The second parameter for the first, in an argument and in a field.
    for body in [
        "let k = 1i64; let j = 2i64; let x = first(fn |x, y| y, &k, &j).*;",
        "let k = 1i64; let j = 2i64; let h: H('_) = H { f: fn |x, y| y }; let x = (h.f)(&k, &j).*;",
        // Its parameter where the type says an outer lifetime.
        "let k = 1i64; let x = fixed(fn |x| x, &k).*;",
    ] {
        let source = format!("{TAKING} proc main() {{ {body} }}");
        assert!(too_narrow(&source), "{body}: {:?}", mir_errors(&source));
    }
    // A capture that doesn't live as long as the result is used, through a
    // written type and through a generic result, which names no region.
    for call in [
        "made(proc [s] || s)",
        "apply(proc [s] || s)",
        "{ let g = proc [s] || s; apply(g) }",
    ] {
        let source = format!(
            "{TAKING} proc main() {{ let kept = 1i64; let mut r = &kept; \
             {{ let mut short = 2i64; let s = &short; r = {call}; short = 3i64; }} let x = r.*; }}"
        );
        let found = mir_errors(&source);
        assert!(
            found.iter().any(|e| e.contains("`short`")),
            "{call}: {found:?}"
        );
    }
}

#[test]
fn a_fn_closure_captures_only_what_it_can_copy() {
    // By copy, so a `Vec` is in the closure and in the routine at once:
    // moved out when called, or freed under a closure that outlived it.
    for body in [
        "let v: Vec(i64) = Vec::[1]; let f: fn() -> usize = fn || v.len();",
        "let v: Vec(i64) = Vec::[1]; let f = fn || take(v); let n = f();",
    ] {
        let source = format!(
            "use core::collections::Vec; fn take(v: Vec(i64)) -> i64 {{ 1 }} proc main() {{ {body} }}"
        );
        let found = mir_errors(&source);
        assert!(
            found.iter().any(|e| e.contains("captures `v` by copy")),
            "{body}: {found:?}"
        );
    }
    // A `Copy` value, a reference, and a `proc` taking a `Vec` by value.
    for body in [
        "let n = 1i64; let f = fn || n + 1; let x = f();",
        "let n = 1i64; let r = &n; let f = fn || r.*; let x = f();",
        "let v: Vec(i64) = Vec::[1]; let f = proc [v] || take(v); let n = f();",
    ] {
        let source = format!(
            "use core::collections::Vec; fn take(v: Vec(i64)) -> i64 {{ 1 }} proc main() {{ {body} }}"
        );
        assert_eq!(mir_errors(&source), Vec::<String>::new(), "{body}");
    }
}

#[test]
fn a_fn_value_is_moved_but_calling_it_does_not_consume_it() {
    // One owner frees what it captured, so a `fn` value is passed on once;
    // a call only uses it, so it can be made again, and a `proc` value is
    // consumed by its call.
    for (body, moved) in [
        ("let f = fn || 1i64; let a = f(); let b = f();", false),
        (
            "let f = fn || 1i64; let a = twice(f); let b = twice(f);",
            true,
        ),
        ("let f = fn || 1i64; let g = f; let a = f();", true),
        (
            "let n = 1i64; let f = proc [n] || n; let a = f(); let b = f();",
            true,
        ),
    ] {
        let source =
            format!("fn twice(f: fn() -> i64) -> i64 {{ f() + f() }} proc main() {{ {body} }}");
        let found = mir_errors(&source);
        assert_eq!(
            found
                .iter()
                .any(|e| e.contains("`f` is used after it was moved")),
            moved,
            "{body}: {found:?}"
        );
    }
}
