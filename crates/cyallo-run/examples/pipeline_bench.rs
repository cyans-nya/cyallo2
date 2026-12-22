//! Benchmark: the whole pipeline past parsing, stage by stage, over a
//! generated program that checks cleanly: analysis (AIR), building and
//! checking MIR, and lowering to bytecode.
//!
//! Run: `cargo run --release -p cyallo-run --example pipeline_bench`

use std::alloc::Global;
use std::hint::black_box;
use std::time::{Duration, Instant};

use cyallo_air::{MemoryLoader, Options, analyze, load_with_core};

/// The allocator, as in the `cyallo` binary.
#[global_allocator]
static ALLOCATOR: rustfs_mimalloc::MiMalloc = rustfs_mimalloc::MiMalloc;

/// Module files in the generated program.
const MODULES: usize = 64;

/// Groups of routines in each module file.
const GROUPS: usize = 60;

/// Timed runs of each measurement; the best one is reported.
const RUNS: usize = 5;

/// Milliseconds in a second.
const MS_PER_SECOND: f64 = 1000.0;

/// One module file: per group, an enum `match`, an insertion sort over an
/// array, a binary search giving an `Option`, a pipe, and a `proc` that
/// uses them all; the first group calls the previous module. No name is
/// a primitive's: a `proc f64` would hide the type `f64`.
fn module(index: usize) -> String {
    let mut out = String::new();
    if index > 0 {
        out.push_str(&format!("use super::m{}::run0 as prev;\n", index - 1));
    }
    out.push_str(
        "const Shape = enum { Square: f64, Rect: record { w: f64, h: f64 }, Circle: f64 };\n",
    );
    for g in 0..GROUPS {
        let call_prev = if index > 0 && g == 0 {
            "prev(seed) + "
        } else {
            ""
        };
        out.push_str(&format!(
            "fn area{g}(shape: &Shape) -> f64 {{\n\
             \x20   match shape {{\n\
             \x20       Shape::Square(side) => side * side,\n\
             \x20       Shape::Rect(r) => r.w * r.h,\n\
             \x20       Shape::Circle(radius) => 3.14159 * radius * radius,\n\
             \x20   }}\n\
             }}\n\
             fn sorted{g}(input: [10]i32) -> [10]i32 {{\n\
             \x20   let mut xs = input;\n\
             \x20   for i in 1..10 {{\n\
             \x20       let value = xs[i];\n\
             \x20       let mut j = i;\n\
             \x20       while j > 0 && xs[j - 1] > value {{\n\
             \x20           xs[j] = xs[j - 1];\n\
             \x20           j -= 1;\n\
             \x20       }}\n\
             \x20       xs[j] = value;\n\
             \x20   }}\n\
             \x20   xs\n\
             }}\n\
             fn search{g}(xs: &[]i32, wanted: i32) -> Option(usize) {{\n\
             \x20   let mut low: usize = 0;\n\
             \x20   let mut high = xs.len();\n\
             \x20   while low < high {{\n\
             \x20       let middle = low + (high - low) / 2;\n\
             \x20       if xs[middle] == wanted {{\n\
             \x20           return Some(middle);\n\
             \x20       }} else if xs[middle] < wanted {{\n\
             \x20           low = middle + 1;\n\
             \x20       }} else {{\n\
             \x20           high = middle;\n\
             \x20       }}\n\
             \x20   }}\n\
             \x20   None\n\
             }}\n\
             fn mix{g}(x: usize) -> usize {{\n\
             \x20   x |> $ ^ ($ << 13) |> $ ^ ($ >> 7) |> $ + {g}\n\
             }}\n\
             pub proc run{g}(seed: usize) -> usize {{\n\
             \x20   let shapes: [3]Shape = [\n\
             \x20       Shape::Square(2.0),\n\
             \x20       Shape::Rect(.{{ w: 3.0, h: 1.5 }}),\n\
             \x20       Shape::Circle(1.0),\n\
             \x20   ];\n\
             \x20   let mut total: f64 = 0.0;\n\
             \x20   for i in 0..3 {{ total += area{g}(&shapes[i]); }}\n\
             \x20   let xs = sorted{g}([42, 7, 19, -3, 88, 0, 56, 23, 7, 11]);\n\
             \x20   let found = match search{g}(&xs, 23) {{ Some(at) => at, None => 0 }};\n\
             \x20   {call_prev}mix{g}(seed + found)\n\
             }}\n"
        ));
    }
    out
}

/// The whole program: `main.ya` declaring every module, and the modules.
fn program() -> Vec<(String, String)> {
    let mut main = String::new();
    for i in 0..MODULES {
        main.push_str(&format!("mod m{i};\n"));
    }
    main.push_str(&format!(
        "proc main() {{ let r = m{}::run0(1); debug::println(&r); }}\n",
        MODULES - 1
    ));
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

fn report(what: &str, time: Duration) {
    println!("{what:<28} {:>9.2} ms", time.as_secs_f64() * MS_PER_SECOND);
}

fn main() {
    let files = program();
    // To look at the program: `CYALLO_BENCH_DUMP=dir`.
    if let Some(dir) = std::env::var_os("CYALLO_BENCH_DUMP") {
        let dir = std::path::Path::new(&dir);
        for (path, text) in &files {
            std::fs::write(dir.join(path), text).expect("the dump writes");
        }
        return;
    }
    println!(
        "{} files, {} routines\n",
        files.len(),
        MODULES * GROUPS * 5 + 1
    );
    let loader = files
        .iter()
        .fold(MemoryLoader::new(), |l, (p, t)| l.file(p, t.as_str()));
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    root.expect("the entry loads");

    report(
        "analyse (AIR)",
        best(|| {
            black_box(analyze(&program).expect("a thread starts"));
        }),
    );
    let analysis = analyze(&program).expect("a thread starts");
    report(
        "build and check MIR",
        best(|| {
            black_box(cyallo_mir::build(&program, &analysis, Global).expect("the program checks"));
        }),
    );
    let mir = cyallo_mir::build(&program, &analysis, Global).expect("the program checks");
    report(
        "lower to bytecode",
        best(|| {
            black_box(
                cyallo_bytecode::lower::lower(&program, &analysis, &mir, None)
                    .expect("lowering is allowed"),
            );
        }),
    );
    let lowered = cyallo_bytecode::lower::lower(&program, &analysis, &mir, None)
        .expect("lowering is allowed");
    println!(
        "\n{} routines lowered, {} not",
        lowered.routines.len(),
        lowered.errors.len()
    );
}
