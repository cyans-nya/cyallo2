//! Local scopes: shadowing, captures, patterns and blocks.

use super::*;

#[test]
fn locals_shadow_and_scope_like_rust() {
    let (program, root, analysis) = check(&[(
        "main.ya",
        "const N = 1;
         proc main() {
             let x = N;
             let x = x + 1;
             match x { N => {}, n if n > 0 => {}, _ => {} }
             if let Some(v) = f() { v } else { v };
             g(fn |a: i32| a + x);
         }
         fn f() {} fn g(h: fn(i32) -> i32) {}
         const Some = 0;",
    )]);
    // `v` is only bound in the `then` block, so the `else` block can't see
    // it. The `const` named `Some` hides the variant, so `Some(v)` names a
    // value, not a variant or type.
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `v`: cannot find this name",
            "main.ya `Some`: this names no type"
        ]
    );
    // The `N` pattern names the const, and the bare `n` binds a local.
    let own = entry_file(&program, root);
    let pattern_res: Vec<Res> = analysis
        .resolution
        .pats
        .iter()
        .filter(|((f, _), _)| *f == own)
        .map(|(_, &res)| res)
        .collect();
    assert!(pattern_res.iter().all(|res| matches!(res, Res::Def(_))));
    let locals = analysis
        .resolution
        .exprs
        .values()
        .filter(|res| matches!(res, Res::Local(Local::Binding { .. })))
        .count();
    assert!(locals >= 4, "{locals} in {}", program.file(own).path);
}

#[test]
fn generics_and_const_params_are_locals() {
    let (program, root, analysis) = check(&[(
        "main.ya",
        "fn max[T: Ord](a: T, b: T) -> T { a }
         fn List(const T: type) -> type { record { items: [T; 4] } }
         impl[T] List(T) { fn first(&self) -> T { self.items[0] } }
         use core::cmp::Ord;
         proc main() { max::[i32](1, 2); }",
    )]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let main_file = entry_file(&program, root);
    let count = |want: fn(&Res) -> bool| {
        analysis
            .resolution
            .types
            .iter()
            .filter(|((file, _), res)| *file == main_file && want(res))
            .count()
    };
    let generic = count(|res| matches!(res, Res::Local(Local::GenericParam { .. })));
    let constant = count(|res| matches!(res, Res::Local(Local::ConstParam { .. })));
    // `T` three times in `max`, twice in the `impl`; `T` once in `List`.
    assert_eq!((generic, constant), (5, 1));
}

#[test]
fn a_variable_is_captured_once() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() {
             let a = 1;
             let b = 2;
             let ok = proc [a, &b] || a;
             let twice = proc [a, b, &mut a, weak b] || a;
             let unknown = proc [c, c] || 1;
         }
         const Counter = record {};
         impl Counter {
             proc run(&self) { let this = proc [self, &self] || 1; }
         }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `&mut a`: this is already captured",
            "main.ya `weak b`: this is already captured",
            "main.ya `c`: cannot find this name",
            "main.ya `c`: this is already captured",
            "main.ya `&self`: this is already captured",
        ]
    );
}

#[test]
fn a_proc_closure_sees_only_what_it_lists() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() {
             let a = 1;
             let b = 2;
             const K = 3;
             let listed = proc [a, &b] || a + b + K;
             let own = proc [] |x| { let y = x; y };
             let by_fn = fn || a + b;
             let unlisted = proc [a] |p| a + b + p;
             let inner_fn = proc [] || fn || a;
             let relisted = proc [] || proc [b] || b;
             let shorthand = proc [] || .{ a };
             let s = Counter{};
             s.run(1);
             generic::[i64](2);
         }
         const Counter = record {};
         impl Counter {
             fn add(&self, step: i64) -> i64 { step }
             proc run(&self, step: i64) {
                 let ok = proc [weak self, step] || self.add(step);
                 let bad = proc [] || self.add(1);
             }
         }
         proc generic[T](const N: usize) {
             let fixed = proc [] || { let x: T; N };
         }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `b`: this is not in the capture list of the `proc` closure",
            "main.ya `a`: this is not in the capture list of the `proc` closure",
            "main.ya `b`: this is not in the capture list of the `proc` closure",
            "main.ya `a`: this is not in the capture list of the `proc` closure",
            "main.ya `self`: this is not in the capture list of the `proc` closure",
        ]
    );
}

#[test]
fn self_needs_a_self_parameter() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() {
             let a = self;
             let b = proc [self] || 1;
         }
         const Counter = record {};
         const Show = trait { proc show(&self) { self; } };
         impl Counter {
             proc by_value(self) { let f = fn || self; self::main; }
             proc typed(self: gc Self) { self; }
             proc without() { self.x; }
             proc nested(&self) { proc inner() { self; } }
         }",
    )]);
    let none = "there is no `self` here: this routine has no `self` parameter";
    assert_eq!(
        errors(&program, &analysis),
        ["self", "self", "self", "self"].map(|at| format!("main.ya `{at}`: {none}"))
    );
}

#[test]
fn a_name_is_bound_once_and_by_every_alternative() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() {
             let (a, a) = (1, 1);
             let twice = fn |b, b| 1;
             f(1, 2);
             match 1 { x | 2 => { x; }, _ => {} }
             match (1, 1) { (y, 1) | (1, z) => { y; z; }, _ => {} }
             match (1, 1) { (v, v | v) => {}, _ => {} }
         }
         proc f(c: i32, c: i32) {}
         proc g[T, T](const N: usize, N: i32) {}",
    )]);
    let twice = "this name is already bound by this pattern or parameter list";
    let some = "not every alternative of the or-pattern binds this name";
    // A value parameter named `N` is also a capitalised binding.
    let capital = "warning: no `const` of this name is in scope, so this is a new binding, which matches anything; a binding is named in lower case";
    assert_eq!(
        errors(&program, &analysis),
        [
            ("a", twice),
            ("b", twice),
            ("x", some),
            ("y", some),
            ("z", some),
            ("v", twice),
            ("c", twice),
            ("T", twice),
            ("N", capital),
            ("N", twice),
        ]
        .map(|(at, message)| format!("main.ya `{at}`: {message}"))
    );
}

#[test]
fn the_alternatives_bind_a_name_in_the_same_way() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() {
             match t { (ref a, 1) | (1, a) => {}, _ => {} }
             match t { (b, 1) | (1, mut b) => {}, _ => {} }
             match t { (ref c, 1) | (1, ref mut c) => {}, _ => {} }
             match t { (ref mut d, 1) | (1, ref mut d) | (ref mut d, 2) => {}, _ => {} }
             match t { Some(e | e) | ref e => {}, _ => {} }
         }",
    )]);
    let message =
        "the alternatives bind this name differently: use the same `ref` and `mut` in each";
    let found: Vec<String> = errors(&program, &analysis)
        .into_iter()
        .filter(|error| !error.contains("cannot find this name"))
        .collect();
    assert_eq!(
        found,
        ["a", "b", "c", "e"].map(|at| format!("main.ya `{at}`: {message}"))
    );
}

#[test]
fn the_alternatives_of_an_or_pattern_bind_one_local() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() {
             match (1, 1) { (w, 1) | (1, w) | (w, 2) => { w; }, _ => {} }
             let (p, q) = (1, 2);
             let p = p;
         }",
    )]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let alternatives = &analysis.resolution.alternatives;
    let mut firsts: Vec<_> = alternatives.values().collect();
    firsts.dedup();
    assert_eq!((alternatives.len(), firsts.len()), (2, 1));
}

#[test]
fn a_use_in_a_block_is_seen_by_the_whole_block() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "mod shapes {
             pub const Shape = enum { Dot, Line };
             pub const ORIGIN = 0;
             pub mod deep { pub const D = 1; }
         }
         proc main() {
             let early = Dot;
             use shapes::Shape::Dot;
         }
         proc paths() {
             use shapes::{self as s, deep};
             use deep::D;
             use s::Shape as Alias;
             let a: Alias = Alias::Line;
             let b = (D, deep::D, s::ORIGIN);
         }
         proc globs() {
             use shapes::*;
             const ORIGIN = 2;
             let a = (ORIGIN, deep::D);
             let b: Shape = Shape::Dot;
         }
         proc nested() {
             use shapes::ORIGIN;
             const LOCAL = 1;
             let hidden = 1;
             fn inner() { (ORIGIN, LOCAL, hidden); }
             let f = proc [] || (ORIGIN, LOCAL);
         }
         proc patterns() {
             use shapes::ORIGIN;
             match 1 { ORIGIN => {}, other => {} }
         }",
    )]);
    // `Dot` is visible before its `use`; only `hidden`, a variable, is not.
    assert_eq!(
        errors(&program, &analysis),
        ["main.ya `hidden`: cannot find this name"]
    );
}

#[test]
fn a_block_declares_a_name_once_and_no_modules() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "mod m { pub const A = 1; pub const B = 2; }
         proc main() {
             use m::A;
             use m::A;
             const A = 3;
             const C = 1;
             const C = 2;
             use m::B as C;
             use m::nothing;
             mod later;
             mod inline {}
         }",
    )]);
    let twice = "this name is already defined in this module or block";
    let module = "a module can't be declared in a block";
    let mut found = errors(&program, &analysis);
    found.sort();
    let mut expected = [
        format!("main.ya `A`: {twice}"),
        format!("main.ya `C`: {twice}"),
        format!("main.ya `C`: {twice}"),
        format!("main.ya `later`: {module}"),
        format!("main.ya `inline`: {module}"),
        "main.ya `nothing`: cannot find this name".to_owned(),
    ];
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn a_return_needs_a_routine_or_closure() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const A = return 1;
         const B = A?;
         const C = record { x: [u8; return] };
         const D = loop { return };
         const E = fn || return 1;
         proc main() {
             if c { return; }
             let f = fn |x| x?;
             const F = return;
             let a: [u8; return] = 1;
             let b = [0; 1];
         }
         proc g(c: bool) -> i32 { loop { return 1; } }",
    )]);
    let ret = "`return` outside a routine or closure";
    let question = "`?` returns on failure, and there is no routine or closure to return from";
    let found: Vec<String> = errors(&program, &analysis)
        .into_iter()
        .filter(|e| e.ends_with(ret) || e.ends_with(question))
        .collect();
    assert_eq!(
        found,
        [
            ("return 1", ret),
            ("?", question),
            ("return", ret),
            ("return", ret),
            ("return", ret),
            ("return", ret),
        ]
        .map(|(at, message)| format!("main.ya `{at}`: {message}"))
    );
}

#[test]
fn the_self_type_needs_an_impl_or_trait() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const Bad = record { next: rc Self };
         const One: Self = 1;
         proc takes(a: rc Self) {}
         proc gives() -> Self { loop {} }
         proc bound[T: Into(Self)](a: T) {}
         proc main() { let x: Self = 1; Self { a: 1 }; Self::new(); }
         const P = record { a: i32 };
         const T = trait { const X: type; fn a(b: Self::X) -> Self; };
         const N: constraint = T + Into(Self);
         impl Into(Self) for P {
             proc ok(self) -> Self { let f = fn |p: Self| p; self }
             proc nested() { proc inner(a: Self) {} }
         }
         proc after(a: Self) {}",
    )]);
    let none = "there is no `Self` here: it is the type an `impl` or a trait is for";
    let found: Vec<String> = errors(&program, &analysis)
        .into_iter()
        .filter(|e| e.ends_with(none))
        .collect();
    assert_eq!(found, vec![format!("main.ya `Self`: {none}"); 10]);
}
