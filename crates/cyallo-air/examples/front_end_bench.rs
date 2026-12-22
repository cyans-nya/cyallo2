//! Benchmark: the front end, stage by stage, over a generated program of
//! many module files; then loading the whole tree (files of one level are
//! parsed in parallel) and analysing it.
//!
//! Run: `cargo run --release -p cyallo-air --example front_end_bench`

use std::hint::black_box;
use std::time::{Duration, Instant};

use cyallo_air::{Analyzer, MemoryLoader, Options, analyze, load_with_core};
use cyallo_hir::lower_file;
use cyallo_lexer::{Interner, SourceBuffer, lex};
use cyallo_parser::parse_file;

/// The allocator, as in the `cyallo` binary.
#[global_allocator]
static ALLOCATOR: rustfs_mimalloc::MiMalloc = rustfs_mimalloc::MiMalloc;

/// Module files in the generated program.
const MODULES: usize = 64;

/// Functions in each module file.
const FUNCTIONS: usize = 400;

/// Timed runs of each measurement; the best one is reported.
const RUNS: usize = 5;

/// Bytes in a MiB, for the MB/s figures.
const MIB: f64 = 1024.0 * 1024.0;

/// Milliseconds in a second.
const MS_PER_SECOND: f64 = 1000.0;

/// One module file: functions that call each other and the previous
/// module, with loops, ranges, `?`, matches and literals, so every stage
/// has work.
fn module(index: usize) -> String {
    let mut out = String::new();
    if index > 0 {
        out.push_str(&format!("use super::m{}::f0 as prev;\n", index - 1));
    }
    out.push_str("const Shape = enum { Dot, Circle: f64, Rect: record { w: f64, h: f64 } };\n");
    for f in 0..FUNCTIONS {
        let next = (f + 1) % FUNCTIONS;
        out.push_str(&format!(
            "pub proc f{f}(xs: &[i64], s: Shape) -> Result(i64, E) {{\n\
             \x20   let mut total = 0;\n\
             \x20   for i in 0..xs.len() {{ total += xs[i] * {f}; }}\n\
             \x20   let k = match s {{ Shape::Dot => 0, Shape::Circle(r) => 1, _ => 2 }};\n\
             \x20   while total > 100 {{ total -= k; }}\n\
             \x20   let p = .{{ x: total, y: \"f{f}\" }};\n\
             \x20   let n = f{next}(xs, s)?;\n\
             \x20   Ok(total + n)\n\
             }}\n"
        ));
    }
    if index > 0 {
        out.push_str("fn uses_prev() { prev(); }\n");
    }
    out
}

/// The whole program: `main.ya` declaring every module, and the modules.
fn program() -> Vec<(String, String)> {
    let mut main = String::new();
    for i in 0..MODULES {
        main.push_str(&format!("mod m{i};\n"));
    }
    main.push_str(&format!("proc main() {{ m{}::f0(); }}\n", MODULES - 1));
    let mut files = vec![("main.ya".to_owned(), main)];
    files.extend((0..MODULES).map(|i| (format!("m{i}.ya"), module(i))));
    files
}

/// The best of `RUNS` timings of `f`.
fn best(mut f: impl FnMut()) -> Duration {
    (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed()
        })
        .min()
        .unwrap_or_default()
}

fn report(what: &str, bytes: usize, time: Duration) {
    let rate = bytes as f64 / MIB / time.as_secs_f64();
    println!(
        "{what:<34} {:>8.2} ms  {rate:>8.1} MB/s",
        time.as_secs_f64() * MS_PER_SECOND
    );
}

fn main() {
    let files = program();
    let bytes: usize = files.iter().map(|(_, text)| text.len()).sum();
    println!(
        "{} files, {:.1} MiB, {} functions\n",
        files.len(),
        bytes as f64 / MIB,
        MODULES * FUNCTIONS
    );
    let buffers: Vec<SourceBuffer> = files
        .iter()
        .map(|(_, text)| SourceBuffer::new(text.as_str()).expect("small enough"))
        .collect();

    let interner = Interner::new();
    report(
        "lex (one thread)",
        bytes,
        best(|| {
            for buffer in &buffers {
                black_box(lex(buffer, &interner));
            }
        }),
    );
    let lexed: Vec<_> = buffers.iter().map(|b| lex(b, &interner)).collect();
    report(
        "parse (one thread)",
        bytes,
        best(|| {
            for (buffer, lexed) in buffers.iter().zip(&lexed) {
                black_box(parse_file(buffer, lexed));
            }
        }),
    );
    let parsed: Vec<_> = buffers
        .iter()
        .zip(&lexed)
        .map(|(b, l)| parse_file(b, l))
        .collect();
    report(
        "lower to HIR (one thread)",
        bytes,
        best(|| {
            for p in &parsed {
                black_box(lower_file(&p.ast, p.root));
            }
        }),
    );

    let loader = files
        .iter()
        .fold(MemoryLoader::new(), |l, (p, t)| l.file(p, t.as_str()));
    report(
        "load tree, with core (parallel)",
        bytes,
        best(|| {
            black_box(load_with_core(&loader, "main.ya", Options::default()));
        }),
    );
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    let root = root.expect("the entry loads");
    report(
        "analyse everything, as a tool",
        bytes,
        best(|| {
            black_box(analyze(&program).expect("a thread starts"));
        }),
    );
    // As a host would, to run it. Loading is in the time too, since an
    // analyzer takes the program.
    let mut reached = 0;
    report(
        "load, then analyse what main reaches",
        bytes,
        best(|| {
            let (program, _) = load_with_core(&loader, "main.ya", Options::default());
            let mut analyzer = Analyzer::new(program).expect("a thread starts");
            reached = analyzer.require(root, "main").expect("main").new.len();
            black_box(analyzer);
        }),
    );
    println!("\n{reached} declarations reachable from main");
}
