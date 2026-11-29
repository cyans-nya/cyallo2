//! `cyallo check`: loads a module tree from disk with `core`, resolves its
//! names, and reports every problem from every stage.

use std::io::{self, Write};
use std::path::Path;

use cyallo_air::{ComponentId, DirLoader, FileId, Program, analyze, load_with_core};
use cyallo_highlight::highlight;
use cyallo_lexer::{Interner, Span, lex};

use crate::diagnostics::{ShownSource, render_report};

/// A problem to report: where, if it has a place, and what.
struct Found {
    at: Option<(FileId, Span)>,
    message: String,
}

/// What `check` found.
pub struct Checked {
    /// How many problems were reported.
    pub problems: usize,
}

/// Why `check` could not run.
pub enum CheckError {
    /// Writing the reports failed.
    Write(io::Error),
    /// A report could not be rendered.
    Render(std::fmt::Error),
}

impl From<io::Error> for CheckError {
    fn from(error: io::Error) -> Self {
        Self::Write(error)
    }
}

/// Checks the component whose entry file is `file`. Reports go to `err`,
/// and a one-line summary to `out`.
pub fn check(
    file: &Path,
    color: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Checked, CheckError> {
    let root = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let entry = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let (program, component) = load_with_core(&DirLoader::new(root), entry);
    let mut found = Vec::new();
    for (index, source) in program.files.iter().enumerate() {
        let id = FileId(u32::try_from(index).unwrap_or(u32::MAX));
        let at = |span: Span| Some((id, span));
        for e in &source.lex_errors {
            found.push(Found {
                at: at(e.span()),
                message: e.to_string(),
            });
        }
        for e in &source.parse_errors {
            found.push(Found {
                at: at(e.span()),
                message: e.to_string(),
            });
        }
        for e in &source.lower_errors {
            let cyallo_hir::LowerError::BreakWithValueInFor { break_span, .. } = *e;
            found.push(Found {
                at: at(break_span),
                message: e.to_string(),
            });
        }
    }
    let analysis = component.map(|c| analyze(&program, c));
    let air_errors = program
        .errors
        .iter()
        .chain(analysis.iter().flat_map(|a| a.errors.iter()));
    for error in air_errors {
        found.push(Found {
            at: error.place(),
            message: error.to_string(),
        });
    }

    for problem in &found {
        let report = match problem.at {
            Some((file, span)) => {
                let name = shown_name(&program, component, root, file);
                let bytes = program.file(file).source.bytes();
                let spans = match cyallo_lexer::SourceBuffer::new(bytes.to_vec()) {
                    Ok(buffer) => highlight(&lex(&buffer, &Interner::new())),
                    Err(_) => Vec::new(),
                };
                let shown = ShownSource::new(name, bytes, &spans, color);
                render_report(&shown, span, &problem.message, color).map_err(CheckError::Render)?
            }
            None => format!("error: {}", problem.message),
        };
        writeln!(err, "{report}")?;
    }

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
    let reached = analysis.as_ref().map_or(0, |a| a.reachable.len());
    match found.len() {
        0 => writeln!(
            out,
            "{files} {} checked: no problems; {reached} declarations reachable from main",
            plural(files, "file", "files")
        )?,
        n => writeln!(
            out,
            "{files} {} checked: {n} {}",
            plural(files, "file", "files"),
            plural(n, "problem", "problems")
        )?,
    }
    Ok(Checked {
        problems: found.len(),
    })
}

/// The name a file is shown under: its path on disk, or `<core>/path` for
/// `core`'s built-in files.
fn shown_name(
    program: &Program,
    component: Option<ComponentId>,
    root: &Path,
    file: FileId,
) -> String {
    let path = &program.file(file).path;
    let own = program
        .modules
        .iter()
        .any(|m| m.file == file && Some(m.component) == component);
    if own {
        root.join(path).display().to_string()
    } else {
        format!("<core>/{path}")
    }
}

/// `one` for 1, `many` otherwise.
fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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
        let checked = check(&root.join("main.ya"), false, &mut out, &mut err)
            .unwrap_or_else(|_| panic!("check runs"));
        let _ = std::fs::remove_dir_all(root);
        (
            checked.problems,
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        )
    }

    #[test]
    fn a_clean_tree_reports_what_main_reaches() {
        let root = tree(
            "clean",
            &[
                ("main.ya", "mod util; proc main() { util::f(); }"),
                ("util/mod.ya", "pub fn f() {}"),
            ],
        );
        let (problems, out, err) = run(&root);
        assert_eq!(problems, 0);
        assert_eq!(
            out,
            "2 files checked: no problems; 2 declarations reachable from main\n"
        );
        assert_eq!(err, "");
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
