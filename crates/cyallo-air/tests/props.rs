//! Property tests: on any module tree, loading and analysis finish without
//! panicking, and give the same result every time, although files of one
//! level are parsed in parallel.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use cyallo_air::error::AirError;
use cyallo_air::types::TypeTable;
use cyallo_air::{Analyzer, MemoryLoader, Options, Program, load_with_core};
use cyallo_eval::analyze;
use proptest::collection::vec;
use proptest::prelude::{Strategy, prop_assert_eq, proptest};
use proptest::sample::select;

/// How long one case may take before it counts as a hang.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Most fragments in one file.
const MAX_FRAGMENTS: usize = 12;

/// Pieces of source that exercise loading and resolution: module
/// declarations, imports in every form, items, paths and broken code.
const FRAGMENTS: [&str; 30] = [
    "mod f1;",
    "mod f2;",
    "mod f3;",
    "mod inner { pub fn a() {} pub mod deeper { pub use super::a; } }",
    "pub use crate::f1::*;",
    "use super::*;",
    "use self::inner::deeper::a as b;",
    "use crate::{f1, f2::x};",
    "use core::option::{self, Option};",
    "use f1::x; use f2::x;",
    "pub fn x() { a(); b(); super::x(); }",
    "pub fn a() {}",
    "const T = enum { A, B: i32 };",
    "const T = 1;",
    "proc main() { for i in 0..3 { T::A; T::B(i); } }",
    "fn g[U: Ord](u: U) -> U { let v = u; v }",
    "impl[T] List(T) { fn first(&self) -> T { self.0 } }",
    "fn List(const T: type) -> type { record { a: T } }",
    "proc h() -> Result(i32, E) { let y = f()?; match y { T => 1, n => n } }",
    "const Tr = trait { const Item: type; fn f(&self) -> Self::Item; };",
    "#[lang = \"Range\"] const R = record {};",
    "#[lang = \"Bogus\"] fn z() {}",
    "const W = world { import std::io; export proc main(); };",
    "fn c() { fn inner() {} inner(); let s = .{ x, y: 1 }; }",
    "super::super::nothing;",
    "fn (",
    "use ;",
    "mod ;",
    "} {",
    "\"unterminated",
];

/// A file: some fragments, joined by spaces or line breaks.
fn file() -> impl Strategy<Value = String> {
    vec(select(&FRAGMENTS[..]), 0..MAX_FRAGMENTS).prop_map(|parts| parts.join("\n"))
}

/// The files a tree may have. `f3` sometimes has both forms, which is an
/// error the loader must report, not trip over.
const PATHS: [&str; 6] = [
    "f1.ya",
    "f2/mod.ya",
    "f3.ya",
    "f3/mod.ya",
    "f2/f1.ya",
    "f1/f2.ya",
];

fn tree() -> impl Strategy<Value = Vec<(String, String)>> {
    (file(), vec((select(&PATHS[..]), file()), 0..PATHS.len())).prop_map(|(main, rest)| {
        let mut files = vec![("main.ya".to_owned(), main)];
        files.extend(rest.into_iter().map(|(p, t)| (p.to_owned(), t)));
        files
    })
}

/// Loads and analyses `files`, and describes everything found, so two runs
/// can be compared.
fn run(files: &[(String, String)]) -> String {
    let loader = files
        .iter()
        .fold(MemoryLoader::new(), |l, (p, t)| l.file(p, t.as_str()));
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let paths: Vec<String> = program.files.iter().map(|f| f.path.clone()).collect();
    let analysis = analyze(&program).expect("a thread starts");
    // Rendered, as the ids in an error number names in the order they were
    // met, which two runs need not share.
    let shown = |errors: &[AirError], program: &Program, types: &TypeTable| -> Vec<String> {
        errors
            .iter()
            .map(|e| format!("{:?}: {}", e.place(), e.display(program, types)))
            .collect()
    };
    let checked = shown(&analysis.errors, &program, &analysis.types);
    let load_errors = shown(&program.errors, &program, &analysis.types);
    let paths = format!("{paths:?}");
    let mut analyzer = Analyzer::new(program).expect("a thread starts");
    let required = root.map(|root| {
        let main = analyzer.require(root, "main");
        main.map(|main| {
            let types = &analyzer.analysis().types;
            (main.new, shown(&main.errors, analyzer.program(), types))
        })
    });
    format!("{paths} {load_errors:?} {checked:?} {required:?}")
}

proptest! {
    #[test]
    fn analysis_finishes_and_is_deterministic(files in tree()) {
        let (done, finished) = mpsc::channel();
        let input = files.clone();
        thread::spawn(move || {
            let first = run(&input);
            let second = run(&input);
            let _ = done.send((first, second));
        });
        let (first, second) = finished
            .recv_timeout(TIMEOUT)
            .unwrap_or_else(|_| panic!("analysis panicked or hung on {files:?}"));
        prop_assert_eq!(first, second);
    }
}
