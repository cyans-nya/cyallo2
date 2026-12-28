//! Loading module trees, resolving names, binding lang items, and
//! analysis on demand.

use cyallo_air::error::AirError;
use cyallo_air::lang::ALL;
use cyallo_air::resolve::item_name;
use cyallo_air::types::TypeTable;
use cyallo_air::{
    Analysis, Analyzer, ComponentId, DefId, FileId, Local, MemoryLoader, Options, Program,
    RequireError, Required, Res, load_with_core,
};
use cyallo_eval::analyze;

#[path = "air/lookups.rs"]
mod lookups;
#[path = "air/scopes.rs"]
mod scopes;
#[path = "air/visibility.rs"]
mod visibility;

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
    let mut out: Vec<String> = (program.errors.iter())
        .map(|e| e.display(program, &analysis.types).to_string())
        .collect();
    out.extend(placed(program, &analysis.types, &analysis.errors));
    out
}

/// Each of `found` as `path `text`: message`, or the message alone.
fn placed(program: &Program, types: &TypeTable, found: &[AirError]) -> Vec<String> {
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
        out.push(format!("{at}{warning}{}", e.display(program, types)));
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

/// An `impl` written with other names for its trait and type is reached with
/// them, as is one for a type only checking knows.
#[test]
fn an_impl_is_reached_through_what_its_header_names() {
    let decls = "const S = record {}; const V = S; const C: type = if true { S } else { u8 }; \
         const T = trait { fn go(&self); }; const U = T; \
         fn call[Y: T](y: Y) {} proc main() { call(S {}); }";
    for header in ["T for S", "U for S", "T for V", "U for V", "T for C"] {
        let source = format!("{decls} impl {header} {{ fn go(&self) {{}} }}");
        let found = reached(&[("main.ya", &source)]);
        assert!(found.contains(&"impl".to_owned()), "{header}: {found:?}");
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
        "use core::cmp::{Eq, Ord, Ordering, PartialEq, PartialOrd};
         use core::convert::From;
         use core::option::Option;
         use core::result::Result;
         const Id = record { n: i32 };
         impl From(i32) for Id { fn from(value: i32) -> Self { Self{ n: value } } }
         impl PartialEq for Id { fn eq(&self, other: &Self) -> bool { true } }
         impl Eq for Id {}
         impl PartialOrd for Id { fn partial_cmp(&self, other: &Self) -> Option(Ordering) { None } }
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
