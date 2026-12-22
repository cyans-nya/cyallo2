//! Loading a program and building its MIR, for the tests.

use cyallo_air::{Analysis, MemoryLoader, Options, Program, load_with_core};
use cyallo_eval::analyze;
use cyallo_mir::{Mir, build};
use std::alloc::Global;

/// Loads `source` as `main.ya` with `core`, analyses it and builds MIR.
pub fn load(source: &str) -> (Program, Analysis, Mir<Global>) {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    let mir = build(&program, &analysis, Global)
        .unwrap_or_else(|e| panic!("{e}: {:#?}", analysis.errors));
    (program, analysis, mir)
}

/// The file id of `main.ya`.
pub fn main_file(program: &Program) -> cyallo_air::FileId {
    let index = program
        .files
        .iter()
        .position(|f| f.path == "main.ya")
        .expect("main.ya is loaded");
    cyallo_air::FileId(index as u32)
}

/// The MIR problems in `main.ya`, as `` `text`: message ``.
pub fn errors(program: &Program, mir: &Mir<Global>) -> Vec<String> {
    mir.errors
        .iter()
        .filter_map(|e| {
            let (file, span) = e.place()?;
            let f = program.file(file);
            (f.path == "main.ya").then(|| {
                let text = String::from_utf8_lossy(
                    &f.source.bytes()[span.start as usize..span.end as usize],
                )
                .into_owned();
                format!("`{text}`: {e}")
            })
        })
        .collect()
}

/// The analysis problems in `main.ya`, which a test's program should not
/// have.
pub fn air_errors(program: &Program, analysis: &Analysis) -> Vec<String> {
    analysis
        .errors
        .iter()
        .filter(|e| !e.is_warning())
        .filter_map(|e| {
            let (file, _) = e.place()?;
            (program.file(file).path == "main.ya")
                .then(|| e.display(program, &analysis.types).to_string())
        })
        .collect()
}

/// The MIR of `main.ya` as text.
pub fn text(program: &Program, analysis: &Analysis, mir: &Mir<Global>) -> String {
    cyallo_mir::print::file(program, analysis, mir, main_file(program))
}
