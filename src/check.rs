//! `cyallo check`: loads a component from disk with `core` and what its
//! manifest imports, checks every declaration in it, and reports every
//! problem from every stage: each recovers and goes on, so one check says
//! as much as it can. It runs nothing, so it asks nothing about `main`.
//! `cyallo run` loads and reports the same way, but stops at the first
//! stage with a problem.

use std::alloc::Global;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::Path;
#[cfg(feature = "tracing")]
use std::path::PathBuf;

use cyallo_air::types::TypeTable;
use cyallo_air::{AirError, Analysis, FileId, Options, Program, ThreadError};
use cyallo_eval::analyze;
use cyallo_highlight::highlight;
use cyallo_lexer::{Span, lex};
use cyallo_manifest::{Disk, Loaded, load, locate};
use cyallo_mir::{BuildError, MirError};

use crate::diagnostics::{Level, ShownSource, label, render_report};

/// A problem to report: where, if it has a place, and what.
pub struct Found {
    at: Option<(FileId, Span)>,
    message: String,
    /// A suggested replacement, in words: `replace `(..)` with `[..]``.
    help: Option<String>,
    /// A warning, which doesn't count as a problem.
    warning: bool,
}

/// What `check` found.
pub struct Checked {
    /// How many problems were reported, not counting warnings.
    pub problems: usize,
}

/// Why `check` could not run.
pub enum CheckError {
    /// Writing the reports failed.
    Write(io::Error),
    /// A report could not be rendered.
    Render(std::fmt::Error),
    /// A thread for the analysis could not be started.
    Thread(ThreadError),
    /// The file `run --gc-trace` names could not be written.
    #[cfg(feature = "tracing")]
    GcTrace { path: PathBuf, source: io::Error },
}

impl From<io::Error> for CheckError {
    fn from(error: io::Error) -> Self {
        Self::Write(error)
    }
}

/// Checks the component `path` belongs to: the nearest folder above it
/// with a `cyallo.toml`, or the file alone if there is none (Q31). `path`
/// may also be a component's folder. Reports go to `err`, and a one-line
/// summary to `out`.
pub fn check(
    path: &Path,
    color: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
    options: Options,
) -> Result<Checked, CheckError> {
    let Some(Analyzed { loaded, analysis }) = load_and_analyze(path, color, err, options)? else {
        writeln!(out, "0 files checked: 1 problem")?;
        return Ok(Checked { problems: 1 });
    };
    let (program, component) = (&loaded.program, loaded.component);
    let mut found = front_end(&loaded);
    if let Some(analysis) = &analysis {
        found.extend(air(program, analysis));
        // MIR goes on past syntax problems, but not past AIR's.
        match cyallo_mir::build(program, analysis, Global) {
            Ok(built) => found.extend(mir(&built.errors)),
            Err(BuildError::Thread(error)) => return Err(CheckError::Thread(error)),
            // AIR's errors are in `found` already.
            Err(BuildError::Unchecked { .. }) => {}
        }
    }
    let Reported { problems, warnings } = report(&loaded, found, color, err)?;

    // The program's own files; `core` is checked too, but not counted.
    let files = (0..program.files.len())
        .filter(|&i| {
            let id = FileId(u32::try_from(i).unwrap_or(u32::MAX));
            program
                .modules
                .iter()
                .any(|m| m.file == id && Some(m.component) == component)
        })
        .count();
    let counted = match problems {
        0 => "no problems".to_owned(),
        n => format!("{n} {}", plural(n, "problem", "problems")),
    };
    let warned = match warnings {
        0 => String::new(),
        n => format!(", {n} {}", plural(n, "warning", "warnings")),
    };
    writeln!(
        out,
        "{files} {} checked: {counted}{warned}",
        plural(files, "file", "files")
    )?;
    Ok(Checked { problems })
}

/// A component loaded from disk, and its analysis if its entry file could
/// be read.
pub struct Analyzed {
    pub loaded: Loaded,
    pub analysis: Option<Analysis>,
}

/// Loads the component `path` belongs to, as [`check`] says: its files
/// lexed, parsed and lowered to HIR. `None` if there is no component to
/// load, which is reported to `err`.
pub fn load_component(
    path: &Path,
    color: bool,
    err: &mut dyn Write,
    options: Options,
) -> Result<Option<Loaded>, CheckError> {
    let root = match locate(path, &Disk) {
        Ok(root) => root,
        Err(problem) => {
            let label = label(Level::Error, color);
            writeln!(err, "{label} {}: {}", problem.path.display(), problem.error)?;
            return Ok(None);
        }
    };
    Ok(Some(load(&root, &Disk, options)))
}

/// AIR for `loaded`, if its entry file could be read.
pub fn analyze_component(loaded: &Loaded) -> Result<Option<Analysis>, CheckError> {
    loaded
        .component
        .map(|_| analyze(&loaded.program))
        .transpose()
        .map_err(CheckError::Thread)
}

/// [`load_component`], then [`analyze_component`].
fn load_and_analyze(
    path: &Path,
    color: bool,
    err: &mut dyn Write,
    options: Options,
) -> Result<Option<Analyzed>, CheckError> {
    let Some(loaded) = load_component(path, color, err, options)? else {
        return Ok(None);
    };
    let analysis = analyze_component(&loaded)?;
    Ok(Some(Analyzed { loaded, analysis }))
}

/// How many problems and warnings [`report`] wrote.
pub struct Reported {
    pub problems: usize,
    pub warnings: usize,
}

/// What loading, the lexer, the parser and HIR lowering found.
pub fn front_end(loaded: &Loaded) -> Vec<Found> {
    let program = &loaded.program;
    let mut found = Vec::new();
    for problem in &loaded.problems {
        found.push(Found {
            at: None,
            message: format!("{}: {}", problem.path.display(), problem.error),
            help: None,
            warning: false,
        });
    }
    for (index, source) in program.files.iter().enumerate() {
        let id = FileId(u32::try_from(index).unwrap_or(u32::MAX));
        let at = |span: Span| Some((id, span));
        for e in &source.lex_errors {
            found.push(Found {
                at: at(e.span()),
                message: e.to_string(),
                help: None,
                warning: false,
            });
        }
        for e in &source.parse_errors {
            found.push(Found {
                at: at(e.span()),
                message: e.to_string(),
                help: e.fix().map(|fix| describe_fix(source.source.bytes(), fix)),
                warning: false,
            });
        }
        for e in &source.lower_errors {
            let cyallo_hir::LowerError::BreakWithValueInFor { break_span, .. } = *e;
            found.push(Found {
                at: at(break_span),
                message: e.to_string(),
                help: None,
                warning: false,
            });
        }
    }
    // An error from loading mentions no type, so an empty table serves.
    let types = TypeTable::default();
    found.extend(
        program
            .errors
            .iter()
            .map(|e| air_problem(e, program, &types)),
    );
    found
}

/// What AIR found.
pub fn air(program: &Program, analysis: &Analysis) -> Vec<Found> {
    (analysis.errors.iter())
        .map(|e| air_problem(e, program, &analysis.types))
        .collect()
}

/// What MIR's checks found.
pub fn mir(errors: &[MirError]) -> Vec<Found> {
    errors
        .iter()
        .map(|error| Found {
            at: error.place(),
            message: error.to_string(),
            help: None,
            warning: error.is_warning(),
        })
        .collect()
}

fn air_problem(error: &AirError, program: &Program, types: &TypeTable) -> Found {
    Found {
        at: error.place(),
        message: error.display(program, types).to_string(),
        help: None,
        warning: error.is_warning(),
    }
}

/// True if any of `found` is more than a warning.
pub fn has_problem(found: &[Found]) -> bool {
    found.iter().any(|problem| !problem.warning)
}

/// Writes every problem and warning in `found` to `err`.
pub fn report(
    loaded: &Loaded,
    mut found: Vec<Found>,
    color: bool,
    err: &mut dyn Write,
) -> Result<Reported, CheckError> {
    let program = &loaded.program;

    // One file's reports together, in the order of its text, whichever stage
    // found them. Problems with no place come first.
    found.sort_by_key(|problem| problem.at.map(|(file, span)| (file, span.start, span.end)));

    // A file is prepared once, for all of its reports.
    let mut prepared = HashMap::new();
    for problem in &found {
        let report = match problem.at {
            Some((file, span)) => {
                let shown = prepared.entry(file).or_insert_with(|| {
                    let source = &program.file(file).source;
                    let spans = highlight(&lex(source, &program.interner));
                    let name = shown_name(loaded, file);
                    ShownSource::new(name, source.bytes(), &spans, color)
                });
                render_report(
                    shown,
                    span,
                    &problem.message,
                    problem.help.as_deref(),
                    problem.warning,
                    color,
                )
                .map_err(CheckError::Render)?
            }
            None => {
                let level = if problem.warning {
                    Level::Warning
                } else {
                    Level::Error
                };
                format!("{} {}", label(level, color), problem.message)
            }
        };
        writeln!(err, "{report}")?;
    }
    let warnings = found.iter().filter(|problem| problem.warning).count();
    Ok(Reported {
        problems: found.len() - warnings,
        warnings,
    })
}

/// The name a file is shown under: its path on disk, or `<core>/path` for
/// `core`'s built-in files.
fn shown_name(loaded: &Loaded, file: FileId) -> String {
    let program = &loaded.program;
    let path = &program.file(file).path;
    let dir = program
        .modules
        .iter()
        .find(|m| m.file == file)
        .and_then(|m| loaded.dir(m.component));
    match dir {
        Some(dir) => dir.join(path).display().to_string(),
        None => format!("<core>/{path}"),
    }
}

/// `one` for 1, `many` otherwise.
fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

/// A fix in words, for a report's help line: each edit as
/// "replace `old` with `new`", "insert `new`" for an empty range, or
/// "remove `old`" for an empty replacement.
fn describe_fix(source: &[u8], fix: &cyallo_parser::error::Fix) -> String {
    let parts: Vec<String> = fix
        .edits
        .iter()
        .map(|edit| {
            let old = source
                .get(edit.span.start as usize..edit.span.end as usize)
                .map(String::from_utf8_lossy)
                .unwrap_or_default();
            if old.is_empty() {
                format!("insert `{}`", edit.text)
            } else if edit.text.is_empty() {
                format!("remove `{old}`")
            } else {
                format!("replace `{old}` with `{}`", edit.text)
            }
        })
        .collect();
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cyallo_air::Options;

    use super::check;

    /// A fresh directory for one test, under the system's temporary
    /// directory.
    fn tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("cyallo-check-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("can create dirs");
            std::fs::write(path, text).expect("can write");
        }
        root
    }

    fn run(root: &PathBuf) -> (usize, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let checked = check(
            &root.join("main.ya"),
            false,
            &mut out,
            &mut err,
            Options::default(),
        )
        .unwrap_or_else(|_| panic!("check runs"));
        let _ = std::fs::remove_dir_all(root);
        (
            checked.problems,
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        )
    }

    #[test]
    fn a_clean_tree_is_summed_up() {
        let root = tree(
            "clean",
            &[
                ("main.ya", "mod util; proc main() { util::f(); }"),
                ("util/mod.ya", "pub fn f() {}"),
            ],
        );
        let (problems, out, err) = run(&root);
        assert_eq!(problems, 0);
        assert_eq!(out, "2 files checked: no problems\n");
        assert_eq!(err, "");
    }

    #[test]
    fn every_declaration_is_checked_and_main_is_not_asked_for() {
        let root = tree("library", &[("main.ya", "fn f() {} fn main(x: i32) {}")]);
        assert_eq!(run(&root).0, 0);
        let root = tree("unused", &[("main.ya", "fn unused() { nope; }")]);
        let (problems, _, err) = run(&root);
        assert_eq!(problems, 1, "{err}");
        assert!(err.contains("cannot find this name"), "{err}");
    }

    #[test]
    fn reports_follow_the_text_of_each_file() {
        let root = tree(
            "order",
            &[
                // A name error before a syntax error, in both files.
                (
                    "main.ya",
                    "mod b;\nfn f() { one; }\nfn g() { let s = \"\\q\"; }\n",
                ),
                ("b.ya", "fn h() { two; }\nfn i( {}\n"),
            ],
        );
        let (problems, _, err) = run(&root);
        assert_eq!(problems, 4, "{err}");
        let places: Vec<usize> = ["main.ya:2:", "main.ya:3:", "b.ya:1:", "b.ya:2:"]
            .iter()
            .map(|place| err.find(place).unwrap_or_else(|| panic!("{place}: {err}")))
            .collect();
        assert!(places.is_sorted(), "{err}");
    }

    #[test]
    fn mir_is_checked_past_a_syntax_problem() {
        let root = tree(
            "recover",
            &[(
                "main.ya",
                "fn f() { let x: i64; let y = x; }\nfn broken( {}\n",
            )],
        );
        let (problems, _, err) = run(&root);
        assert_eq!(problems, 2, "{err}");
    }

    #[test]
    fn a_suggested_fix_is_shown_as_help() {
        let root = tree("help", &[("main.ya", "unsafe fn f() {}")]);
        let (problems, _, err) = run(&root);
        assert_eq!(problems, 1, "{err}");
        assert!(err.contains("replace `fn` with `proc`"), "{err}");
    }

    #[test]
    fn problems_from_every_stage_are_reported_with_their_file() {
        let root = tree(
            "broken",
            &[
                ("main.ya", "mod util; mod gone; proc main() { nope; }"),
                ("util.ya", "fn f() { let s = \"\\q\"; ( }"),
            ],
        );
        let (problems, out, err) = run(&root);
        assert_eq!(problems, 4);
        assert_eq!(out, "2 files checked: 4 problems\n");
        for expected in [
            "invalid escape: unknown escape",
            "expected an expression, found `}`",
            "module file not found",
            "cannot find this name",
            "util.ya:1:",
            "main.ya:1:",
        ] {
            assert!(err.contains(expected), "{expected} missing in:\n{err}");
        }
    }
}
