//! What the server knows about one open document: its problems, and its
//! names. Nothing here speaks the protocol; positions are byte offsets.
//!
//! A document is analysed within the module tree it belongs to, with
//! `core` bound as `core`. *Assumed (a tooling convention, from old
//! cyallo's default root files):* the tree's entry file is the nearest
//! `main.ya` or `lib.ya` in an enclosing directory whose module tree
//! includes the document. If there is none, the document is analysed as an
//! entry file itself. Files are read from disk, or from the editor when
//! they are open there. A missing `proc main()` is not reported: a library
//! or a module need not have one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cyallo_air::describe::{self, NameAt};
use cyallo_air::{
    AirError, Analysis, ComponentId, FileId, Loader, Program, analyze, load_with_core,
};
use cyallo_lexer::Span;

/// The names a tree's entry file may have, in the order tried.
const ENTRY_FILES: [&str; 2] = ["main.ya", "lib.ya"];

/// How many enclosing directories are searched for an entry file.
const MAX_LEVELS_UP: usize = 8;

/// Which part of the compiler found a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The lexer.
    Lexer,
    /// The parser.
    Parser,
    /// Lowering to HIR.
    Hir,
    /// Loading and name resolution.
    Air,
}

impl Stage {
    /// The name shown as the problem's source in the editor.
    pub fn name(self) -> &'static str {
        match self {
            Self::Lexer => "cyallo lexer",
            Self::Parser => "cyallo parser",
            Self::Hir => "cyallo hir",
            Self::Air => "cyallo air",
        }
    }
}

/// A problem in the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Where.
    pub span: Span,
    /// What, as the error's message.
    pub message: String,
    /// Which stage found it.
    pub stage: Stage,
}

/// A place in a file on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The file.
    pub path: PathBuf,
    /// The range in it.
    pub span: Span,
    /// The file's text, to turn the range into lines and columns.
    pub text: Vec<u8>,
}

/// Reads files below a directory, preferring the editor's text for open
/// ones.
struct EditorLoader<'a> {
    root: &'a Path,
    open: &'a HashMap<PathBuf, String>,
}

impl Loader for EditorLoader<'_> {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        if path.split('/').any(|part| part == "..") {
            return None;
        }
        let full = self.root.join(path);
        match self.open.get(&full) {
            Some(text) => Some(text.as_bytes().to_vec()),
            None => std::fs::read(full).ok(),
        }
    }
}

/// One analysed document.
pub struct DocumentAnalysis {
    root: PathBuf,
    program: Program,
    analysis: Analysis,
    component: ComponentId,
    file: FileId,
}

impl DocumentAnalysis {
    /// Analyses the document at `path`. `open` holds the text of every
    /// document open in the editor, this one included, by path.
    pub fn new(path: &Path, open: &HashMap<PathBuf, String>) -> Option<Self> {
        for dir in path.ancestors().skip(1).take(MAX_LEVELS_UP) {
            for name in ENTRY_FILES {
                let entry = dir.join(name);
                if entry == path {
                    // The document is an entry file itself.
                    return Self::load(dir, name, path, open);
                }
                if (open.contains_key(&entry) || entry.is_file())
                    && let Some(found) = Self::load(dir, name, path, open)
                {
                    return Some(found);
                }
            }
        }
        let name = path.file_name()?.to_str()?;
        Self::load(path.parent()?, name, path, open)
    }

    /// Loads the tree whose entry is `dir/entry`, and analyses it, if the
    /// tree includes the document at `path`.
    fn load(dir: &Path, entry: &str, path: &Path, open: &HashMap<PathBuf, String>) -> Option<Self> {
        let loader = EditorLoader { root: dir, open };
        let (program, component) = load_with_core(&loader, entry);
        let component = component?;
        let file = program.modules.iter().find_map(|m| {
            let own = m.component == component && dir.join(&program.file(m.file).path) == path;
            own.then_some(m.file)
        })?;
        let analysis = analyze(&program, component);
        Some(Self {
            root: dir.to_path_buf(),
            program,
            analysis,
            component,
            file,
        })
    }

    /// Every problem in the document, from every stage, in that order.
    pub fn problems(&self) -> Vec<Problem> {
        let file = self.program.file(self.file);
        let mut problems = Vec::new();
        let mut add = |span: Span, message: String, stage: Stage| {
            problems.push(Problem {
                span,
                message,
                stage,
            });
        };
        for e in &file.lex_errors {
            add(e.span(), e.to_string(), Stage::Lexer);
        }
        for e in &file.parse_errors {
            add(e.span(), e.to_string(), Stage::Parser);
        }
        for e in &file.lower_errors {
            let cyallo_hir::LowerError::BreakWithValueInFor { break_span, .. } = *e;
            add(break_span, e.to_string(), Stage::Hir);
        }
        for e in self.program.errors.iter().chain(&self.analysis.errors) {
            if let Some(span) = self.span_here(e) {
                add(span, e.to_string(), Stage::Air);
            }
        }
        problems
    }

    /// The range of an analysis problem, if it is in this document.
    fn span_here(&self, error: &AirError) -> Option<Span> {
        // A problem with no place is about `core` or reading files, or is a
        // missing `main`, which a module file need not have.
        error
            .place()
            .filter(|&(file, _)| file == self.file)
            .map(|(_, span)| span)
    }

    /// The resolved name under `offset`.
    fn name_at(&self, offset: u32) -> Option<NameAt> {
        describe::name_at(&self.program, &self.analysis, self.file, offset)
    }

    /// Where the name under `offset` is defined, if that is in a file on
    /// disk (not in `core`, which is built in).
    pub fn definition(&self, offset: u32) -> Option<Place> {
        let name = self.name_at(offset)?;
        let (file, span) = describe::definition(&self.program, &self.analysis, name.res)?;
        if !self.is_own(file) {
            return None;
        }
        let source = self.program.file(file);
        Some(Place {
            path: self.root.join(&source.path),
            span,
            text: source.source.bytes().to_vec(),
        })
    }

    /// The range of the name under `offset`, and what it refers to.
    pub fn hover(&self, offset: u32) -> Option<(Span, String)> {
        let name = self.name_at(offset)?;
        let text = describe::describe(&self.program, &self.analysis, name.res, self.file);
        Some((name.span, text))
    }

    /// True if `file` belongs to the document's component, not to `core`.
    fn is_own(&self, file: FileId) -> bool {
        self.program
            .modules
            .iter()
            .any(|m| m.file == file && m.component == self.component)
    }
}
