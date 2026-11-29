//! Loading module trees, resolving names, binding lang items, and
//! reachability.

use cyallo_air::lang::ALL;
use cyallo_air::resolve::item_name;
use cyallo_air::{
    Analysis, ComponentId, DefId, Local, MemoryLoader, Program, Res, analyze, load_with_core,
};

/// Loads `files` (the first is the entry) with `core`, and analyses it.
fn check(files: &[(&str, &str)]) -> (Program, ComponentId, Analysis) {
    let loader = files
        .iter()
        .fold(MemoryLoader::new(), |l, &(path, text)| l.file(path, text));
    let (program, root) = load_with_core(&loader, files[0].0);
    let root = root.expect("the entry file loads");
    let analysis = analyze(&program, root);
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
    for e in &analysis.errors {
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
        out.push(format!("{at}{e}"));
    }
    out
}

/// The names of the reachable items, in order (`impl` blocks as `impl`).
fn reached(program: &Program, analysis: &Analysis) -> Vec<String> {
    analysis
        .reachable
        .iter()
        .map(|def| {
            let hir = &program.file(def.file).hir;
            item_name(hir, def.item).map_or_else(|| "impl".to_owned(), |(n, _)| program.name(n))
        })
        .collect()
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
    let (program, root, analysis) = check(&[
        (
            "app/main.ya",
            "mod a; mod b; proc main() { a::f(); b::c::g(); }",
        ),
        ("app/a.ya", "pub fn f() {}"),
        ("app/b/mod.ya", "pub mod c;"),
        ("app/b/c.ya", "pub fn g() {}"),
    ]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let paths: Vec<&str> = program.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.ends_with(&["app/main.ya", "app/a.ya", "app/b/mod.ya", "app/b/c.ya"]));
    assert_eq!(
        program.module(program.component(root).root).children.len(),
        2
    );
    assert_eq!(reached(&program, &analysis), ["main", "f", "g"]);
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
         fn f() {}",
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
            "main.ya `f`: this name is already defined in the module",
            "main.ya `nowhere`: cannot find this name",
            "main.ya `y`: cannot find this name",
            "main.ya `super`: `super` in the root module",
            "main.ya `nothing`: cannot find this name",
        ]
    );
}

#[test]
fn locals_shadow_and_scope_like_rust() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const N = 1;
         proc main() {
             let x = N;
             let x = x + 1;
             match x { N => {}, n if n > 0 => n, _ => {} }
             if let Some(v) = f() { v } else { v };
             g(fn |a: i32| a + x);
         }
         fn f() {} fn g() {}
         const Some = 0;",
    )]);
    // `v` is only bound in the `then` block, so the `else` block can't see it.
    assert_eq!(
        errors(&program, &analysis),
        ["main.ya `v`: cannot find this name"]
    );
    // The `N` pattern names the const, and the bare `n` binds a local.
    let file = program.file(analysis.main.expect("main").file);
    let pattern_res: Vec<Res> = analysis
        .resolution
        .pats
        .iter()
        .filter(|((f, _), _)| *f == analysis.main.expect("main").file)
        .map(|(_, &res)| res)
        .collect();
    assert!(pattern_res.iter().all(|res| matches!(res, Res::Def(_))));
    let locals = analysis
        .resolution
        .exprs
        .values()
        .filter(|res| matches!(res, Res::Local(Local::Binding { .. })))
        .count();
    assert!(locals >= 4, "{locals} in {}", file.path);
}

#[test]
fn generics_and_const_params_are_locals() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "fn max[T: Ord](a: T, b: T) -> T { a }
         fn List(const T: type) -> type { record { items: [T; 4] } }
         impl[T] List(T) { fn first(&self) -> T { self.items[0] } }
         use core::cmp::Ord;
         proc main() { max::[i32](1, 2); }",
    )]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let main_file = analysis.main.expect("main").file;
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
fn enum_variants_resolve_through_their_const_item() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const Shape = enum { Dot, Circle: f64 };
         proc main() { match s { Shape::Dot => {}, Shape::Circle(r) => {} } }",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        ["main.ya `s`: cannot find this name"]
    );
    let variants: Vec<u32> = analysis
        .resolution
        .pats
        .values()
        .filter_map(|res| match res {
            Res::Variant { index, .. } => Some(*index),
            _ => None,
        })
        .collect();
    assert_eq!(variants.len(), 2);
    assert!(variants.contains(&0) && variants.contains(&1));
}

#[test]
fn only_what_main_reaches_is_reachable() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const Point = record { x: f64 };
         impl Point { fn len(&self) -> f64 { helper() } }
         fn helper() -> f64 { 1.0 }
         fn unused() { never() }
         fn never() {}
         proc main() { let p: Point = .{ x: 1.0 }; }",
    )]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    assert_eq!(
        reached(&program, &analysis),
        ["main", "Point", "impl", "helper"]
    );
}

#[test]
fn desugared_code_reaches_lang_items_in_core() {
    let (program, _, analysis) = check(&[("main.ya", "proc main() { for x in 0..3 { } }")]);
    assert_eq!(errors(&program, &analysis), Vec::<String>::new());
    let names = reached(&program, &analysis);
    for name in ["IntoIterator", "Iterator", "Option", "Range"] {
        assert!(names.iter().any(|n| n == name), "{name} not in {names:?}");
    }
    assert!(!names.iter().any(|n| n == "Try"), "{names:?}");
}

#[test]
fn lang_attributes_are_checked() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "#[lang = \"Nope\"] const A = 1;
         #[lang = \"Range\"] const B = record {};
         proc main() {}",
    )]);
    assert_eq!(
        errors(&program, &analysis),
        [
            "main.ya `#[lang = \"Nope\"]`: unknown lang item",
            "main.ya `#[lang = \"Range\"]`: this lang item is already defined",
        ]
    );
}

#[test]
fn a_missing_main_is_reported() {
    let (program, _, analysis) = check(&[("main.ya", "fn f() {}")]);
    assert_eq!(
        errors(&program, &analysis),
        ["the entry file has no `proc main()`"]
    );
    let _: Option<DefId> = analysis.main;
}

#[test]
fn a_typed_literal_names_only_its_path() {
    let (program, _, analysis) = check(&[(
        "main.ya",
        "const Point = record { x: f64 };\nproc main() { let p = Point{ x: 1.0 }; }",
    )]);
    let file = analysis.main.expect("main").file;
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
             'a: loop { 'b: { continue 'b; } break 'a 1; }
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
