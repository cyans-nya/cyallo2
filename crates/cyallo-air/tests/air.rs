//! Loading module trees, resolving names, binding lang items, and
//! analysis on demand.

use cyallo_air::error::AirError;
use cyallo_air::lang::ALL;
use cyallo_air::resolve::item_name;
use cyallo_air::{
    Analysis, Analyzer, ComponentId, DefId, FileId, Local, MemoryLoader, Options, Program,
    RequireError, Required, Res, load_with_core,
};
use cyallo_eval::analyze;

/// Loads `files` (the first is the entry) with `core`, and analyses it.
fn check(files: &[(&str, &str)]) -> (Program, ComponentId, Analysis) {
    let loader = files
        .iter()
        .fold(MemoryLoader::new(), |l, &(path, text)| l.file(path, text));
    let (program, root) = load_with_core(&loader, files[0].0, Options::default());
    let root = root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    (program, root, analysis)
}

/// Every syntax problem in every file, as `path: message`.
fn syntax_errors(program: &Program) -> Vec<String> {
    let mut out = Vec::new();
    for file in &program.files {
        for e in &file.lex_errors {
            out.push(format!("{}: {e}", file.path));
        }
        for e in &file.parse_errors {
            out.push(format!("{}: {e}", file.path));
        }
        for e in &file.lower_errors {
            out.push(format!("{}: {e}", file.path));
        }
    }
    out
}

/// Each analysis error as `path START..END: message`.
fn errors(program: &Program, analysis: &Analysis) -> Vec<String> {
    let mut out: Vec<String> = program.errors.iter().map(ToString::to_string).collect();
    out.extend(placed(program, &analysis.errors));
    out
}

/// Each of `found` as `path `text`: message`, or the message alone.
fn placed(program: &Program, found: &[AirError]) -> Vec<String> {
    let mut out = Vec::new();
    for e in found {
        let at = match e.place() {
            Some((file, span)) => {
                let f = program.file(file);
                let text = String::from_utf8_lossy(
                    &f.source.bytes()[span.start as usize..span.end as usize],
                )
                .into_owned();
                format!("{} `{text}`: ", f.path)
            }
            None => String::new(),
        };
        let warning = if e.is_warning() { "warning: " } else { "" };
        out.push(format!("{at}{warning}{e}"));
    }
    out
}

/// The file of the entry component's root module.
fn entry_file(program: &Program, entry: ComponentId) -> FileId {
    program.module(program.component(entry).root).file
}

/// Loads `files` (the first is the entry) with `core`, as a host would.
fn host(files: &[(&str, &str)]) -> (Analyzer, ComponentId) {
    let loader = files
        .iter()
        .fold(MemoryLoader::new(), |l, &(path, text)| l.file(path, text));
    let (program, root) = load_with_core(&loader, files[0].0, Options::default());
    let analyzer = Analyzer::new(program).expect("a thread starts");
    (analyzer, root.expect("the entry file loads"))
}

fn require(analyzer: &mut Analyzer, component: ComponentId, name: &str) -> Required {
    analyzer.require(component, name).expect("declared")
}

/// The names of items, in order (`impl` blocks as `impl`).
fn names(program: &Program, defs: &[DefId]) -> Vec<String> {
    defs.iter()
        .map(|def| {
            let hir = &program.file(def.file).hir;
            item_name(hir, def.item).map_or_else(|| "impl".to_owned(), |(n, _)| program.name(n))
        })
        .collect()
}

/// What a host that asks for `main` in `files` gets to run.
fn reached(files: &[(&str, &str)]) -> Vec<String> {
    let (mut analyzer, entry) = host(files);
    let required = require(&mut analyzer, entry, "main");
    names(analyzer.program(), &required.new)
}

#[test]
fn core_parses_resolves_and_binds_every_lang_item() {
    let (program, _, analysis) = check(&[("main.ya", "proc main() {}")]);
    assert_eq!(syntax_errors(&program), Vec::<String>::new());
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    for item in ALL {
        assert!(analysis.lang.get(item).is_some(), "{item:?} is not bound");
    }
}

#[test]
fn module_files_are_found_through_mod_items() {
    let files = [
        (
            "app/main.ya",
            "mod a; mod b; proc main() { a::f(); b::c::g(); }",
        ),
        ("app/a.ya", "pub fn f() {}"),
        ("app/b/mod.ya", "pub mod c;"),
        ("app/b/c.ya", "pub fn g() {}"),
    ];
    let (program, root, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let paths: Vec<&str> = program.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.ends_with(&["app/main.ya", "app/a.ya", "app/b/mod.ya", "app/b/c.ya"]));
    assert_eq!(
        program.module(program.component(root).root).children.len(),
        2
    );
    assert_eq!(reached(&files), ["main", "f", "g"]);
}

#[test]
fn missing_and_doubled_module_files_are_reported() {
    let (program, _, analysis) = check(&[
        ("main.ya", "mod gone; mod twice; proc main() {}"),
        ("twice.ya", ""),
        ("twice/mod.ya", ""),
    ]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "module file not found: neither `gone.ya` nor `gone/mod.ya` exists",
            "module is in two files, `twice.ya` and `twice/mod.ya`; remove one",
        ]
    );
}

#[test]
fn imports_resolve_in_any_order() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "use b::y as z;
         mod a { pub use super::b::*; pub fn x() {} }
         mod b { pub fn y() {} pub use crate::a::x; }
         use core::option::{self, Option};
         proc main() { z(); a::y(); a::x(); let o: Option(i32) = f(); option::Option; }
         fn f() -> Option(i32) { None }",
    )]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
}

#[test]
fn unresolved_and_duplicate_names_are_reported() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "use nowhere::thing;
         fn f() {} const f = 1;
         proc main() { let x = 1; y; super::z; core::nothing; }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `f`: this name is already defined in this module or block",
            "main.ya `nowhere`: cannot find this name",
            "main.ya `y`: cannot find this name",
            "main.ya `super`: `super` in the root module",
            "main.ya `nothing`: cannot find this name",
        ]
    );
}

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
fn a_trait_impl_is_reached_if_the_trait_is_in_scope_at_a_use() {
    let reached_by = |main: &str| {
        let text = format!(
            "mod hidden {{
                     pub const Secret = trait {{ proc m(&self); }};
                     impl Secret for crate::S {{ proc m(&self) {{ secret_helper(); }} }}
                     proc secret_helper() {{}}
                 }}
                 const S = record {{}};
                 const Shown = trait {{ proc m(&self); proc make() -> i32; }};
                 impl Shown for S {{ proc m(&self) {{ helper(); }} proc make() -> i32 {{ 1 }} }}
                 impl Shown for i32 {{ proc m(&self) {{ for_i32(); }} proc make() -> i32 {{ 1 }} }}
                 proc helper() {{}}
                 proc for_i32() {{}}
                 {main}"
        );
        let files = [("main.ya", text.as_str())];
        let (program, _, analysis) = check(&files);
        // Only a call of a member nobody has is an error here, and one
        // that two traits in scope give (Q35.5).
        let unexpected: Vec<String> = errors(&program, &analysis)
            .into_iter()
            .filter(|e| {
                !e.ends_with("`S` has no method `other`")
                    && !e.contains("is given by more than one trait in scope")
            })
            .collect();
        assert_eq!(unexpected, Vec::<String>::new(), "{main}");
        reached(&files)
    };
    // A method call, a path through the type, and one through a primitive.
    for main in [
        "proc main() { let s = S{}; s.m(); }",
        "proc main() { let s = S::make(); let t = S{}; }",
        "proc main() { let s = S{}; i32::make(); }",
        "proc main() { use hidden::Secret as _unused; let s = S{}; s.m(); }",
    ] {
        let names = reached_by(main);
        for name in ["Shown", "helper", "for_i32"] {
            assert!(names.iter().any(|n| n == name), "{main}: {names:?}");
        }
    }
    // `hidden::Secret` is not in scope in `main`, so it is as if it weren't.
    let names = reached_by("proc main() { let s = S{}; s.m(); }");
    assert!(!names.iter().any(|n| n == "secret_helper"), "{names:?}");
    let names = reached_by("use hidden::Secret; proc main() { let s = S{}; s.m(); }");
    assert!(names.iter().any(|n| n == "secret_helper"), "{names:?}");
    // No member of that name is used.
    let names = reached_by("proc main() { let s = S{}; s.other(); }");
    assert!(!names.iter().any(|n| n == "helper"), "{names:?}");
}

#[test]
fn a_glob_follows_what_its_source_means_in_the_end() {
    // `a`'s explicit `Z` takes a few rounds to resolve, after `use a::*`
    // has first seen the `Z` of `a`'s own glob.
    let (program, _, analysis) = check(&[(
        "main.ya",
        "mod x { pub mod Z { pub const FromGlob = 1; } }
         mod other { pub mod Z { pub const Explicit = 1; } }
         mod a { pub use crate::x::*; pub use crate::p::two::Z; }
         mod p { pub use crate::q::r as two; }
         mod q { pub use crate::other as r; }
         use a::*;
         proc main() { Z::Explicit; }",
    )]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
}

#[test]
fn globs_that_disagree_make_a_name_ambiguous() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "mod x { pub const A = 1; pub const B = 1; pub const C = 1; pub const S = 1; }
         mod y { pub const A = 2; pub const B = 2; pub const C = 2; pub use crate::x::S; }
         mod both { pub use crate::x::*; pub use crate::y::*; }
         use both::*;
         use y::B;
         use both::C as D;
         proc main() { A; B; S; match 1 { C => {} } }
         proc block() { use x::*; use y::*; const B = 3; A; B; S; use A as E; }",
    )]);
    let message = "this name comes from more than one `*` import; import the one you mean by name";
    let mut found = errors(&program, &analysis);
    found.sort();
    let mut expected = ["C", "A", "C", "A", "A"].map(|at| format!("main.ya `{at}`: {message}"));
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn a_module_is_declared_once() {
    let (program, _, analysis) = check(&[
        ("main.ya", "mod a; mod a; mod b {} mod b {} proc main() {}"),
        ("a.ya", "const X = nothing;"),
    ]);
    let own = program.files.iter().filter(|f| f.path == "a.ya");
    assert_eq!(own.count(), 1);
    let twice = "this name is already defined in this module or block";
    assert_eq!(
        errors(&program, &analysis),
        [
            // Loading problems come first, without a place in this helper.
            twice.to_owned(),
            twice.to_owned(),
            "a.ya `nothing`: cannot find this name".to_owned(),
        ]
    );
}

#[test]
fn a_use_imports_only_what_is_there() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "use core::cmp::Ordering;
         use core::cmp::Ordering::Less;
         use core::cmp::Ordering::Gone;
         use core::cmp::Ordering::Less::Deeper;
         use core::option::Option::Some;
         use core::option::Option::Missing;
         use core::cmp::Eq::eq;
         use i32::MIN;
         use i32;
         const Local = enum { A };
         proc main() {
             use Local::A;
             use Local::B;
             Ordering::Less; Less; A; Some(1);
         }",
    )]);
    let mut found = errors(&program, &analysis);
    found.sort();
    let mut expected = ["Gone", "Deeper", "Missing", "eq", "MIN", "B"]
        .map(|at| format!("main.ya `{at}`: cannot find this name"));
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn what_core_adds_is_there_to_use() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "use core::cmp::{Ord, Ordering};
         use core::convert::From;
         use core::option::Option;
         use core::result::Result;
         const Id = record { n: i32 };
         impl From(i32) for Id { fn from(value: i32) -> Self { Self{ n: value } } }
         impl Ord for Id { fn cmp(&self, other: &Self) -> Ordering { Ordering::Equal } }
         proc main() {
             let id = Id::from(1);
             let order = id.cmp(&id).then(Ordering::Less).reverse();
             let o: Option(Result(Id, i32));
         }",
    )]);
    assert_eq!(program.errors, []);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
}

#[test]
fn a_guards_let_binds_in_its_own_arm() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() { match 1 { y if let z = y => { z; }, _ => { z; } } }",
    )]);
    // Only the `z` of the second arm.
    assert_eq!(
        errors(&program, &analysis),
        ["main.ya `z`: cannot find this name"]
    );
}

#[test]
fn enum_variants_resolve_through_their_const_item() {
    let (program, root, analysis) = check(&[(
        "main.ya",
        "const Shape = enum { Dot, Circle: f64 };
         proc main() { match s { Shape::Dot => {}, Shape::Circle(r) => {} } }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        ["main.ya `s`: cannot find this name"]
    );
    // Only this file's: `core` has variant patterns of its own.
    let own = entry_file(&program, root);
    let variants: Vec<u32> = analysis
        .resolution
        .pats
        .iter()
        .filter(|((file, _), _)| *file == own)
        .filter_map(|(_, res)| match res {
            Res::Variant { index, .. } => Some(*index),
            _ => None,
        })
        .collect();
    assert_eq!(variants.len(), 2);
    assert!(variants.contains(&0) && variants.contains(&1));
}

#[test]
fn only_what_main_reaches_is_reachable() {
    let files = [(
        "main.ya",
        "const Point = record { x: f64 };
         impl Point { fn len(&self) -> f64 { helper() } }
         fn helper() -> f64 { 1.0 }
         fn unused() { never() }
         fn never() {}
         proc main() { let p: Point = .{ x: 1.0 }; }",
    )];
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    assert_eq!(reached(&files), ["main", "Point", "impl", "helper"]);
}

#[test]
fn desugared_code_reaches_lang_items_in_core() {
    let files = [("main.ya", "proc main() { for x in 0..3 { } }")];
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let names = reached(&files);
    for name in ["IntoIterator", "Iterator", "Option", "Range"] {
        assert!(names.iter().any(|n| n == name), "{name} not in {names:?}");
    }
    assert!(!names.iter().any(|n| n == "Try"), "{names:?}");
}

#[test]
fn only_core_binds_lang_items() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "#[lang = \"Range\"] const B = record {};
         #[lang] mod m {}
         proc main() { #[lang = \"Nope\"] const C = 1; }",
    )]);
    let only = "only `core` can bind lang items";
    let mut found = errors(&program, &analysis);
    found.sort();
    assert_eq!(
        found,
        ["#[lang = \"Nope\"]", "#[lang = \"Range\"]", "#[lang]"]
            .map(|at| format!("main.ya `{at}`: {only}"))
    );
}

#[test]
fn lang_attributes_in_core_are_checked() {
    let core = MemoryLoader::new().file(
        "core.ya",
        "#[lang = \"Nope\"] const A = 1;
         #[lang = \"Range\"] const B = record {};
         #[lang = \"Range\"] const C = record {};",
    );
    let main = MemoryLoader::new().file("main.ya", "proc main() {}");
    let mut program = Program::new(Options::default());
    let core = program.load_component(&core, "core.ya").expect("loads");
    let root = program.load_component(&main, "main.ya").expect("loads");
    let name = program.intern("core").expect("interns");
    program.bind_extern(root, name, core);
    let analysis = analyze(&program).expect("a thread starts");
    let placed: Vec<String> = errors(&program, &analysis)
        .into_iter()
        .filter(|e| e.starts_with("core.ya"))
        .collect();
    assert_eq!(
        placed,
        [
            "core.ya `#[lang = \"Nope\"]`: unknown lang item",
            "core.ya `#[lang = \"Range\"]`: this lang item is already defined",
        ]
    );
}

/// A host that looks up two handlers, which share a check.
const HANDLERS: &str = "proc check_precond() {}
     pub proc fetch() { check_precond(); only_fetch(); }
     pub proc websocket() { check_precond(); }
     proc only_fetch() {}
     proc unused() {}";

#[test]
fn what_two_lookups_share_is_analyzed_once() {
    let (mut analyzer, entry) = host(&[("main.ya", HANDLERS)]);
    let fetch = require(&mut analyzer, entry, "fetch");
    let websocket = require(&mut analyzer, entry, "websocket");
    assert_eq!(
        names(analyzer.program(), &fetch.new),
        ["fetch", "check_precond", "only_fetch"]
    );
    assert_eq!(names(analyzer.program(), &websocket.new), ["websocket"]);
    assert_eq!(fetch.errors, []);
    assert_eq!(websocket.errors, []);
    // Asking again finds nothing new.
    assert_eq!(require(&mut analyzer, entry, "fetch").new, []);
    // No entry point is asked for: `main` is a name like any other.
    assert_eq!(
        analyzer.require(entry, "main").err(),
        Some(RequireError::Missing)
    );
}

#[test]
fn a_lookup_goes_through_imports_and_says_why_it_fails() {
    let ask = |main: &str| {
        let (mut analyzer, entry) = host(&[
            ("main.ya", main),
            (
                "fetcher.ya",
                "pub proc fetch() {} pub const E = enum { V };",
            ),
        ]);
        let found = analyzer.require(entry, "fetch");
        found.map(|r| names(analyzer.program(), &r.new))
    };
    for main in [
        "mod fetcher; use fetcher::fetch;",
        "mod fetcher; use fetcher::fetch as h; use h as fetch;",
        "mod fetcher; use fetcher::*;",
    ] {
        assert_eq!(ask(main), Ok(vec!["fetch".to_owned()]), "{main}");
    }
    assert_eq!(ask("mod fetcher;"), Err(RequireError::Missing));
    for main in [
        "mod fetcher; use fetcher as fetch;",
        "mod fetcher; use fetcher::E::V as fetch;",
    ] {
        assert!(
            matches!(ask(main), Err(RequireError::NotAnItem(_))),
            "{main}"
        );
    }
    assert_eq!(
        ask("mod fetcher; mod b { pub proc fetch() {} } use fetcher::*; use b::*;"),
        Err(RequireError::Ambiguous)
    );
    for main in [
        "mod fetcher; use fetcher::fetsh as fetch;",
        "use gone::fetch;",
        "use gone::*;",
        "mod fetcher; use fetcher::fetch::*;",
    ] {
        assert!(
            matches!(
                ask(main),
                Err(RequireError::Import(AirError::Unresolved { .. }))
            ),
            "{main}: {:?}",
            ask(main)
        );
    }
}

#[test]
fn errors_are_those_of_what_a_lookup_reaches() {
    let text = "proc shared() { in_shared; }
         pub proc fetch() { shared(); in_fetch; }
         pub proc websocket() { shared(); loop {} break; }
         proc unused() { in_unused; return; }";
    let files = [("main.ya", text)];
    // A tool sees them all.
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis).len(), 4);

    let (mut analyzer, entry) = host(&files);
    let fetch = require(&mut analyzer, entry, "fetch");
    let websocket = require(&mut analyzer, entry, "websocket");
    let found = |r: &Required| {
        let mut found = placed(analyzer.program(), &r.errors);
        found.sort();
        found
    };
    let missing = |name: &str| format!("main.ya `{name}`: cannot find this name");
    assert_eq!(found(&fetch), [missing("in_fetch"), missing("in_shared")]);
    // `shared` was walked for `fetch`, and still counts here.
    assert_eq!(
        found(&websocket),
        [
            "main.ya `break`: `break` outside a loop".to_owned(),
            missing("in_shared"),
        ]
    );
}

#[test]
fn an_impl_waits_for_both_of_its_sides() {
    let (mut analyzer, entry) = host(&[(
        "main.ya",
        "const S = record {};
         const Show = trait { proc show(&self); };
         impl Show for S { proc show(&self) { in_impl(); } }
         proc in_impl() {}
         pub proc makes() { let s = S{}; }
         pub proc shows(x: &dyn Show) {}",
    )]);
    let makes = require(&mut analyzer, entry, "makes");
    assert_eq!(names(analyzer.program(), &makes.new), ["makes", "S"]);
    let shows = require(&mut analyzer, entry, "shows");
    assert_eq!(
        names(analyzer.program(), &shows.new),
        ["shows", "Show", "impl", "in_impl"]
    );
}

#[test]
fn problems_on_an_unused_impl_are_not_a_runs() {
    let files = [(
        "main.ya",
        "const S = record {};
         impl Missing for S { proc f(&self) { nope; } }
         impl Gone { proc g(&self) {} }
         proc main() {}
         #[lang = \"Range\"] const Mine = record {};
         pub proc uses_mine() { let m = Mine{}; }",
    )];
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis).len(), 4);
    let (mut analyzer, entry) = host(&files);
    let main = require(&mut analyzer, entry, "main");
    assert_eq!(
        placed(analyzer.program(), &main.errors),
        Vec::<String>::new()
    );
    let mine = require(&mut analyzer, entry, "uses_mine");
    assert_eq!(
        placed(analyzer.program(), &mine.errors),
        ["main.ya `#[lang = \"Range\"]`: only `core` can bind lang items"]
    );
}

#[test]
fn a_typed_literal_names_only_its_path() {
    let (program, root, analysis) = check(&[(
        "main.ya",
        "const Point = record { x: f64 };\nproc main() { let p = Point{ x: 1.0 }; }",
    )]);
    let file = entry_file(&program, root);
    let names = cyallo_air::describe::names_in(&program, &analysis, file);
    let source = program.file(file).source.bytes();
    let texts: Vec<&[u8]> = names
        .iter()
        .map(|n| &source[n.span.start as usize..n.span.end as usize])
        .collect();
    assert_eq!(texts, [b"f64".as_slice(), b"Point"]);
}

#[test]
fn jumps_follow_rusts_rules() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "proc main() {
             break;
             'a: loop { 'b: { continue 'b; } break 'a 1; };
             loop { break 'nowhere; }
             'w: while true { break 'w 1; }
             while x { break 2; }
             'f: for i in xs { break 'f 3; }
             loop { 'blk: { break; } }
             while break {}
             loop { let c = fn || { continue; }; }
             loop { 'w2: while break 'w2 {} }
         }
         fn g() { continue; }",
    )]);
    let jumps: Vec<String> = errors(&program, &analysis)
        .into_iter()
        .filter(|e| !e.contains("cannot find this name"))
        .collect();
    assert_eq!(
        jumps,
        [
            "main.ya `break`: `break` outside a loop",
            "main.ya `continue 'b`: `continue` can only go to a loop, and this label is a block's",
            "main.ya `'nowhere`: no enclosing loop or block has this label",
            "main.ya `break 'w 1`: `break` with a value leaves a `while` loop, whose value is always `()`",
            "main.ya `break 2`: `break` with a value leaves a `while` loop, whose value is always `()`",
            "main.ya `break 'f 3`: `break` with a value leaves a `for` loop, whose value is always `()`",
            "main.ya `break`: an unlabeled `break` or `continue` inside a labeled block; name the loop with a label",
            "main.ya `break`: an unlabeled `break` or `continue` in a `while` condition; name the loop with a label",
            "main.ya `continue`: `continue` outside a loop",
            "main.ya `continue`: `continue` outside a loop",
        ]
    );
    // `break 'a 1` goes to the outer loop, and `break 'w2` in a condition is fine.
    assert!(analysis.jumps.targets.len() >= 2);
}

/// Long chains of every shape that once overflowed a stack, through loading
/// (parsing and lowering) and analysis on the default stack.
#[test]
fn very_long_chains_do_not_overflow_the_front_end() {
    let length = 100_000;
    let bodies = [
        format!("{}1", "a = ".repeat(length)),
        format!("if a {{}} {}", "else if a {} ".repeat(length)),
        format!("a{}", " + a".repeat(length)),
        format!("a{}", ".f()".repeat(length)),
        format!("a{}", "?".repeat(length)),
        format!("a{}", " as i32".repeat(length)),
    ];
    for body in bodies {
        let text = format!("proc main() {{ let a = 0; {body}; }}");
        let (program, ..) = check(&[("main.ya", text.as_str())]);
        assert_eq!(program.errors, []);
    }
}

#[test]
fn a_chain_at_the_height_limit_gets_through_the_front_end() {
    // `?` has the deepest lowering, so it needs the most stack per level.
    let text = format!("proc main() {{ let a = 0; a{}; }}", "?".repeat(1000));
    let (program, ..) = check(&[("main.ya", text.as_str())]);
    assert!(program.files.iter().all(|f| f.parse_errors.is_empty()));
}

#[test]
fn the_tree_height_limit_reaches_every_file() {
    let loader = MemoryLoader::new()
        .file("main.ya", "mod other; proc main() {}")
        .file(
            "other.ya",
            "fn f(a: u8) { a????????????????????????????????; }",
        );
    let options = Options {
        max_tree_height: 16,
        ..Options::default()
    };
    let (program, _) = load_with_core(&loader, "main.ya", options);
    let too_tall: Vec<&str> = program
        .files
        .iter()
        .filter(|f| !f.parse_errors.is_empty())
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(too_tall, ["other.ya"]);
}

#[test]
fn initializers_resolve_their_target_and_contents() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const List = record {}; const Params = record {}; \
         proc main() { let a = 1; List::[a]; Params::{ a, b: a }; Missing::[nope]; }",
    )]);
    assert_eq!(program.errors, []);
    // `Missing` and `nope`, and nothing in the first two initializers. That
    // `List` and `Params` have no initializers is a type error, apart.
    let unresolved: Vec<_> = analysis
        .errors
        .iter()
        .filter(|e| matches!(e, AirError::Unresolved { .. }))
        .collect();
    assert_eq!(unresolved.len(), 2, "{:?}", analysis.errors);
}

#[test]
fn the_prelude_is_in_every_module_and_ranks_last() {
    let (program, root, analysis) = check(&[
        (
            "main.ya",
            "mod m;
             proc main() {
                 let a = Some(1);
                 let b: Option(i32) = None;
                 let r: Result(i32, i32) = Ok(1);
                 match a { Some(v) => v, None => 0 };
                 m::f();
             }",
        ),
        (
            "m.ya",
            "const Ok = 5; pub fn f() -> Result(i32, i32) { Err(Ok + 1) }",
        ),
    ]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    // In `main.ya`, `Some` and `None` are `Option`'s variants.
    let main_file = program.module(program.component(root).root).file;
    let variants = analysis
        .resolution
        .exprs
        .iter()
        .filter(|((file, _), res)| *file == main_file && matches!(res, Res::Variant { .. }))
        .count();
    assert!(variants >= 2, "{variants}");
    // In `m.ya`, its own `Ok` shadows the prelude's.
    let m_root = program.module(program.component(root).root).children[0].1;
    let m_file = program.module(m_root).file;
    let own_const = analysis.resolution.exprs.iter().any(|((file, _), res)| {
        *file == m_file && matches!(res, Res::Def(def) if def.file == m_file)
    });
    assert!(own_const);
}

#[test]
fn visibility_has_three_levels() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "mod a {
             priv fn hidden() {}
             fn component_wide() {}
             pub fn exported() {}
             priv use self::component_wide as again;
             use self::hidden as reexported;
             mod inner { fn f() { super::hidden(); crate::a::hidden(); } }
             pub mod open { pub fn g() {} priv fn h() {} }
         }
         mod b {
             use super::a::*;
             fn f() { exported(); component_wide(); hidden(); }
         }
         proc main() {
             a::exported();
             a::component_wide();
             a::hidden();
             a::again();
             a::reexported();
             a::open::g();
             a::open::h();
             a::inner::f();
         }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `hidden`: this item is `priv`: it is visible only in its module and the modules inside it",
            "main.ya `again`: this item is `priv`: it is visible only in its module and the modules inside it",
            "main.ya `h`: this item is `priv`: it is visible only in its module and the modules inside it",
            // A glob from outside brings only what the importer can see.
            "main.ya `hidden`: cannot find this name",
        ]
    );
}

#[test]
fn only_pub_items_cross_components() {
    let loader = MemoryLoader::new()
        .file(
            "main.ya",
            "proc main() { lib::shown(); lib::inside(); lib::m::deep(); }",
        )
        .file(
            "lib.ya",
            "pub fn shown() {} fn inside() {} pub mod m { pub fn deep() {} }",
        );
    let (mut program, root) = load_with_core(&loader, "main.ya", Options::default());
    let root = root.expect("the entry loads");
    let lib = program
        .load_component(&loader, "lib.ya")
        .expect("the library loads");
    let name = program.intern("lib").expect("the interner has room");
    program.bind_extern(root, name, lib);
    let analysis = analyze(&program).expect("a thread starts");
    assert_eq!(
        errors(&program, &analysis),
        ["main.ya `inside`: this item isn't `pub`: it is visible only in its own component"]
    );
}

#[test]
fn only_named_records_hide_fields() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "pub const Secret = record { priv inner: i32, shown: i32 };
         fn List(const T: type) -> type { record { priv items: [4]T } }
         fn take(p: record { priv x: f64, y: f64 }) {}
         pub const Grows = record { x: i32, _ };
         fn give() -> record { x: i32, _ } { .{ x: 1 } }
         proc main() {}",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `priv x: f64`: a record written inline has no routines of its own to build it, so its fields take no `priv`; name the record with a `const` to hide a field",
            "main.ya `record { x: i32, _ }`: no other component can name a record written inline, so it can't be marked `_` to grow later; name the record with a `const`",
        ]
    );
}

/// An `impl` goes on a named type: a record or enum written in its header
/// is a type of its own that nothing else can name (Q46.3).
#[test]
fn an_impl_goes_on_a_named_type() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const Show = trait { fn show(&self) -> i32; };
         const Point = record { x: i32 };
         impl Show for Point { fn show(&self) -> i32 { self.x } }
         impl Show for record { x: i32 } { fn show(&self) -> i32 { self.x } }
         impl enum { A, B } { fn a() -> i32 { 1 } }
         proc main() {}",
    )]);
    let inline = "a record or enum written here is a type of its own that nothing else \
                  can name, so this `impl` could never be used; name the type with a `const` \
                  and implement that";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("main.ya `record {{ x: i32 }}`: {inline}"),
            format!("main.ya `enum {{ A, B }}`: {inline}"),
        ]
    );
}

/// A `pub` interface that names an item other components can't name is
/// a warning (Q30.7). A `priv` field isn't part of the interface.
#[test]
fn pub_interfaces_name_pub_items() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const Helper = record { x: i32 };
         priv const Inner = enum { A, B };
         pub const Shown = record { x: i32 };
         pub fn make(h: &Helper, s: Shown) -> Option(Inner) { None }
         pub const Wrapper = record { h: Helper, priv hidden: Inner };
         pub const Choice = enum { One: Inner, Two: Shown };
         pub fn Boxed(const T: type) -> type { record { value: T, helper: Helper } }
         pub const Visitor = trait { fn visit(&self, h: Helper); };
         pub const Fine: Shown = Shown{ x: 1 };
         fn internal(h: Helper) -> Inner { Inner::A }
         proc main() {}",
    )]);
    let message = "warning: this item isn't `pub`, but a `pub` item's interface names it: other components can't name it";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("main.ya `Helper`: {message}"),
            format!("main.ya `Inner`: {message}"),
            format!("main.ya `Helper`: {message}"),
            format!("main.ya `Inner`: {message}"),
            format!("main.ya `Helper`: {message}"),
            format!("main.ya `Helper`: {message}"),
        ]
    );
}

/// A bare capitalised name in a pattern that names no `const` is probably
/// a misspelling that now matches anything: a warning (Q24, AIR 3). A
/// `const` in scope, `X @ pat` and lower-case names are quiet.
#[test]
fn capitalised_bindings_warn() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const MAX = 10;
         proc main() {
             match 3 { MAX => {}, Maxx => {}, _ => {} }
             let Whole @ 1 = 1;
             let small = 2;
         }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `Maxx`: warning: no `const` of this name is in scope, so this is a new binding, which matches anything; a binding is named in lower case"
        ]
    );
}

/// A type gives up computed markers in its header (Q34.4): each must be
/// one of them.
#[test]
fn marker_headers_name_markers() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "use core::marker::{Copy, Plain, Send, Sync, Sized};
         pub const A = record: !Plain + !Send { x: i32 };
         pub const B = enum: !Sync { X, Y };
         pub const C = record: !Copy + !Sized + !A { x: i32 };
         fn Sink(const T: type) -> type { object: !Send { x: T } }
         proc main() {}",
    )]);
    let unknown =
        "not a computed marker: a type's header can give up `!Plain`, `!Owned`, `!Send` or `!Sync`";
    assert_eq!(
        errors(&program, &analysis),
        [
            format!("main.ya `Copy`: {unknown}"),
            format!("main.ya `Sized`: {unknown}"),
            format!("main.ya `A`: {unknown}"),
        ]
    );
}

#[test]
fn recovered_code_is_analysed_but_never_runs() {
    // The parser reads `Iterator(Item = i32)` as the constraint it meant, so
    // later stages go on and find the unresolved `nope`, but the program
    // must not run.
    let (mut analyzer, root) = host(&[(
        "main.ya",
        "proc main() { let x: Iterator(Item = i32) = nope; }",
    )]);
    let required = require(&mut analyzer, root, "main");
    assert!(analyzer.program().has_syntax_errors());
    assert!(!required.errors.is_empty(), "later stages still report");
    assert!(!analyzer.may_run(&required));

    // A syntax problem elsewhere blocks it too, even in code `main` never reaches.
    let (mut analyzer, root) = host(&[
        ("main.ya", "mod other; proc main() {}"),
        ("other.ya", "fn unused() { let = 1; }"),
    ]);
    let required = require(&mut analyzer, root, "main");
    assert!(required.errors.is_empty());
    assert!(!analyzer.may_run(&required));

    let (mut analyzer, root) = host(&[("main.ya", "proc main() {}")]);
    let required = require(&mut analyzer, root, "main");
    assert!(analyzer.may_run(&required));
}

#[test]
fn question_mark_reaches_the_try_impls_of_option_and_result() {
    let files = [(
        "main.ya",
        "fn half(n: i32) -> Option(i32) { if n % 2 == 0 { Some(n / 2) } else { None } }
         fn quarter(n: i32) -> Option(i32) { let h = half(n)?; half(h) }
         fn parse(n: i32) -> Result(i32, i32) { if n > 0 { Ok(n) } else { Err(n) } }
         fn twice(n: i32) -> Result(i32, i32) { let v = parse(n)?; Ok(v * 2) }
         proc main() { quarter(8); twice(3); }",
    )];
    let (program, _, analysis) = check(&files);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let names = reached(&files);
    for name in ["Try", "FromResidual", "ControlFlow", "Option", "Result"] {
        assert!(names.iter().any(|n| n == name), "{name} not in {names:?}");
    }
    // The `Try` and `FromResidual` impls of both types, and `From(T) for T`.
    let impls = names.iter().filter(|n| *n == "impl").count();
    assert!(impls >= 4, "{impls} impls in {names:?}");
}

#[test]
fn only_built_in_components_declare_native_routines() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "#[cyallo::runtime] fn len(x: i32) -> i32;
         const T = record { x: i32 };
         impl T { #[cyallo::runtime(blocking)] proc read(&self); }
         proc main() {}",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `#[cyallo::runtime]`: only built-in components may declare `#[cyallo::runtime]` routines",
            "main.ya `#[cyallo::runtime(blocking)]`: only built-in components may declare `#[cyallo::runtime]` routines",
        ]
    );
}
