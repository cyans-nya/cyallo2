//! What the server knows about one open document: its problems, and its
//! names. Nothing here speaks the protocol; positions are byte offsets.
//!
//! A document is analysed within the component it belongs to (Q31): the
//! nearest folder above it with a `cyallo.toml`, with `core` and what the
//! manifest imports bound by name. A file with no manifest above it is a
//! component of its own. If the component's module tree doesn't include
//! the document, it is analysed alone. Files are read from disk, or from
//! the editor when they are open there, manifests included. Every
//! declaration is checked; there is no entry point to ask about.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cyallo_air::describe::{self, NameAt};
use cyallo_air::{AirError, Analysis, ComponentId, FileId, Options, Program, ThreadError};
use cyallo_eval::analyze;
use cyallo_lexer::Span;
use cyallo_manifest::{ComponentRoot, Files, ManifestProblem, load, locate};
use cyallo_parser::error::Fix;

/// Which part of the compiler found a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Reading `cyallo.toml`.
    Manifest,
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
            Self::Manifest => "cyallo manifest",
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
    /// A suggested replacement that fixes it, if the stage knows one.
    pub fix: Option<Fix>,
    /// A warning rather than an error.
    pub warning: bool,
}

/// A place in a file on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place<'a> {
    /// The file.
    pub path: PathBuf,
    /// The range in it.
    pub span: Span,
    /// The file's text, to turn the range into lines and columns. Borrowed
    /// from the analysis, not copied.
    pub text: &'a [u8],
}

/// Files on disk, with the editor's text first for open ones.
struct EditorFiles<'a> {
    open: &'a HashMap<PathBuf, String>,
}

impl Files for EditorFiles<'_> {
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        match self.open.get(path) {
            Some(text) => Some(text.as_bytes().to_vec()),
            None => std::fs::read(path).ok(),
        }
    }
}

/// One analysed document.
pub struct DocumentAnalysis {
    /// The folder of each component read from disk.
    dirs: Vec<(ComponentId, PathBuf)>,
    program: Program,
    analysis: Analysis,
    file: FileId,
    /// The manifests that couldn't be used to load it.
    manifests: Vec<ManifestProblem>,
}

impl DocumentAnalysis {
    /// Analyses the document at `path`. `open` holds the text of every
    /// document open in the editor, this one included, by path. `None` if
    /// the document can't be loaded, or isn't a `.ya` file: an open
    /// `cyallo.toml` is only read, to find components.
    pub fn new(
        path: &Path,
        open: &HashMap<PathBuf, String>,
        options: Options,
    ) -> Result<Option<Self>, ThreadError> {
        if path.extension().is_none_or(|e| e != "ya") {
            return Ok(None);
        }
        let files = EditorFiles { open };
        // A manifest that can't be read leaves the document on its own,
        // and is reported on it.
        let mut manifests = Vec::new();
        let alone = || ComponentRoot {
            dir: path.parent().unwrap_or(Path::new(".")).to_path_buf(),
            entry: path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned(),
            manifest: None,
        };
        let root = locate(path, &files).unwrap_or_else(|problem| {
            manifests.push(problem);
            alone()
        });
        let found = match Self::load(&root, path, &files, options, &mut manifests)? {
            Some(found) => Some(found),
            None => Self::load(&alone(), path, &files, options, &mut manifests)?,
        };
        Ok(found.map(|found| Self { manifests, ..found }))
    }

    /// Loads the component at `root`, and analyses it, if its module tree
    /// includes the document at `path`.
    fn load(
        root: &ComponentRoot,
        path: &Path,
        files: &EditorFiles<'_>,
        options: Options,
        manifests: &mut impl Extend<ManifestProblem>,
    ) -> Result<Option<Self>, ThreadError> {
        let loaded = load(root, files, options);
        manifests.extend(loaded.problems);
        let Some(component) = loaded.component else {
            return Ok(None);
        };
        let program = loaded.program;
        let file = program.modules.iter().find_map(|m| {
            let own = m.component == component && root.dir.join(&program.file(m.file).path) == path;
            own.then_some(m.file)
        });
        let Some(file) = file else {
            return Ok(None);
        };
        let analysis = analyze(&program)?;
        Ok(Some(Self {
            dirs: loaded.dirs,
            program,
            analysis,
            file,
            manifests: Vec::new(),
        }))
    }

    /// Every problem in the document, from every stage, in that order.
    pub fn problems(&self) -> Vec<Problem> {
        let file = self.program.file(self.file);
        let mut problems = Vec::new();
        let mut add =
            |span: Span, message: String, stage: Stage, fix: Option<Fix>, warning: bool| {
                problems.push(Problem {
                    span,
                    message,
                    stage,
                    fix,
                    warning,
                });
            };
        for problem in &self.manifests {
            // It is about another file: shown at the document's start.
            let message = format!("{}: {}", problem.path.display(), problem.error);
            add(
                Span { start: 0, end: 0 },
                message,
                Stage::Manifest,
                None,
                false,
            );
        }
        for e in &file.lex_errors {
            add(e.span(), e.to_string(), Stage::Lexer, None, false);
        }
        for e in &file.parse_errors {
            add(
                e.span(),
                e.to_string(),
                Stage::Parser,
                e.fix().cloned(),
                false,
            );
        }
        for e in &file.lower_errors {
            let cyallo_hir::LowerError::BreakWithValueInFor { break_span, .. } = *e;
            add(break_span, e.to_string(), Stage::Hir, None, false);
        }
        for e in self.program.errors.iter().chain(&self.analysis.errors) {
            if let Some(span) = self.span_here(e) {
                let message = e.display(&self.program, &self.analysis.types).to_string();
                add(span, message, Stage::Air, None, e.is_warning());
            }
        }
        problems
    }

    /// The range of an analysis problem, if it is in this document.
    fn span_here(&self, error: &AirError) -> Option<Span> {
        // A problem with no place is about `core` or reading files.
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
    pub fn definition(&self, offset: u32) -> Option<Place<'_>> {
        let name = self.name_at(offset)?;
        let (file, span) = describe::definition(&self.program, &self.analysis, name.res)?;
        let dir = self.dir_of(file)?;
        let source = self.program.file(file);
        Some(Place {
            path: dir.join(&source.path),
            span,
            text: source.source.bytes(),
        })
    }

    /// The range of the name under `offset`, and what it refers to.
    pub fn hover(&self, offset: u32) -> Option<(Span, String)> {
        let name = self.name_at(offset)?;
        let text = describe::describe(&self.program, &self.analysis, name.res, self.file);
        Some((name.span, text))
    }

    /// True if `file` belongs to the document's component, not to `core`.
    /// The folder of the component `file` is in, if it was read from disk
    /// (not `core`).
    fn dir_of(&self, file: FileId) -> Option<&Path> {
        let component = self
            .program
            .modules
            .iter()
            .find(|m| m.file == file)?
            .component;
        self.dirs
            .iter()
            .find(|(id, _)| *id == component)
            .map(|(_, dir)| dir.as_path())
    }
}
