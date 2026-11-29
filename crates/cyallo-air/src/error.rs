//! Typed AIR diagnostics.

use std::fmt;

use cyallo_lexer::{SourceError, Span};

use crate::program::FileId;

/// A problem found while loading a component or resolving its names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AirError {
    /// The entry file could not be read.
    EntryNotFound {
        /// The path asked for.
        path: String,
    },
    /// A file is too large to hold.
    Source {
        /// The file.
        path: String,
        /// Why.
        error: SourceError,
    },
    /// `mod name;` with neither `name.ya` nor `name/mod.ya`.
    ModuleNotFound {
        /// The file with the `mod` item.
        file: FileId,
        /// The `mod` item.
        span: Span,
        /// The two paths tried.
        tried: [String; 2],
    },
    /// `mod name;` with both `name.ya` and `name/mod.ya`.
    ModuleFileConflict {
        /// The file with the `mod` item.
        file: FileId,
        /// The `mod` item.
        span: Span,
        /// The two files found.
        found: [String; 2],
    },
    /// Two items, or an item and an import, with one name in one module.
    DuplicateName {
        /// The file of the second one.
        file: FileId,
        /// The second one's name.
        span: Span,
    },
    /// A name or path that refers to nothing.
    Unresolved {
        /// The file.
        file: FileId,
        /// The name, or the path segment that failed.
        span: Span,
    },
    /// `super` in the root module.
    SuperAtRoot {
        /// The file.
        file: FileId,
        /// The `super` segment.
        span: Span,
    },
    /// `#[lang = ".."]` with a name the compiler doesn't know.
    UnknownLangItem {
        /// The file.
        file: FileId,
        /// The attribute.
        span: Span,
    },
    /// `#[lang = ".."]` given twice for one name.
    DuplicateLangItem {
        /// The file of the second one.
        file: FileId,
        /// The second attribute.
        span: Span,
    },
    /// A lang item `core` must provide is missing, or lacks a member that
    /// desugared code uses (such as `Iterator`'s `next`).
    MissingLangItem {
        /// The name, as written in `#[lang = ".."]`, or `Name::member`.
        name: &'static str,
    },
    /// The entry file has no `proc main()` (S20).
    NoMain,
    /// `break` outside a loop or labeled block.
    BreakOutsideLoop {
        /// The file.
        file: FileId,
        /// The `break`.
        span: Span,
    },
    /// `continue` outside a loop.
    ContinueOutsideLoop {
        /// The file.
        file: FileId,
        /// The `continue`.
        span: Span,
    },
    /// `break 'a` or `continue 'a` with no enclosing `'a:`.
    UndeclaredLabel {
        /// The file.
        file: FileId,
        /// The label.
        span: Span,
    },
    /// `continue 'a` where `'a` labels a block, not a loop.
    ContinueToBlock {
        /// The file.
        file: FileId,
        /// The `continue`.
        span: Span,
    },
    /// `break value` that leaves a `while` or `for` loop, which evaluates
    /// to `()`.
    BreakWithValueInLoop {
        /// The file.
        file: FileId,
        /// The `break`.
        span: Span,
        /// `while` or `for`.
        kind: LoopKind,
    },
    /// An unlabeled `break` or `continue` directly inside a labeled block:
    /// it would leave the loop around the block, which is easy to misread.
    UnlabeledJumpInLabeledBlock {
        /// The file.
        file: FileId,
        /// The `break` or `continue`.
        span: Span,
    },
    /// An unlabeled `break` or `continue` in a `while` condition.
    JumpInWhileCondition {
        /// The file.
        file: FileId,
        /// The `break` or `continue`.
        span: Span,
    },
}

/// The loops whose value is always `()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopKind {
    /// `while` and `while let`.
    While,
    /// `for`.
    For,
}

impl AirError {
    /// The file and range the problem is about, if it has one.
    pub fn place(&self) -> Option<(FileId, Span)> {
        match *self {
            Self::ModuleNotFound { file, span, .. }
            | Self::ModuleFileConflict { file, span, .. }
            | Self::DuplicateName { file, span }
            | Self::Unresolved { file, span }
            | Self::SuperAtRoot { file, span }
            | Self::UnknownLangItem { file, span }
            | Self::DuplicateLangItem { file, span }
            | Self::BreakOutsideLoop { file, span }
            | Self::ContinueOutsideLoop { file, span }
            | Self::UndeclaredLabel { file, span }
            | Self::ContinueToBlock { file, span }
            | Self::BreakWithValueInLoop { file, span, .. }
            | Self::UnlabeledJumpInLabeledBlock { file, span }
            | Self::JumpInWhileCondition { file, span } => Some((file, span)),
            Self::EntryNotFound { .. }
            | Self::Source { .. }
            | Self::MissingLangItem { .. }
            | Self::NoMain => None,
        }
    }
}

impl fmt::Display for AirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EntryNotFound { path } => write!(f, "cannot read the entry file `{path}`"),
            Self::Source { path, error } => write!(f, "`{path}`: {error}"),
            Self::ModuleNotFound { tried, .. } => write!(
                f,
                "module file not found: neither `{}` nor `{}` exists",
                tried[0], tried[1]
            ),
            Self::ModuleFileConflict { found, .. } => write!(
                f,
                "module is in two files, `{}` and `{}`; remove one",
                found[0], found[1]
            ),
            Self::DuplicateName { .. } => f.write_str("this name is already defined in the module"),
            Self::Unresolved { .. } => f.write_str("cannot find this name"),
            Self::SuperAtRoot { .. } => f.write_str("`super` in the root module"),
            Self::UnknownLangItem { .. } => f.write_str("unknown lang item"),
            Self::DuplicateLangItem { .. } => f.write_str("this lang item is already defined"),
            Self::MissingLangItem { name } => write!(f, "`core` has no lang item `{name}`"),
            Self::NoMain => f.write_str("the entry file has no `proc main()`"),
            Self::BreakOutsideLoop { .. } => f.write_str("`break` outside a loop"),
            Self::ContinueOutsideLoop { .. } => f.write_str("`continue` outside a loop"),
            Self::UndeclaredLabel { .. } => f.write_str("no enclosing loop or block has this label"),
            Self::ContinueToBlock { .. } => {
                f.write_str("`continue` can only go to a loop, and this label is a block's")
            }
            Self::BreakWithValueInLoop { kind, .. } => write!(
                f,
                "`break` with a value leaves a `{}` loop, whose value is always `()`",
                match kind {
                    LoopKind::While => "while",
                    LoopKind::For => "for",
                }
            ),
            Self::UnlabeledJumpInLabeledBlock { .. } => f.write_str(
                "an unlabeled `break` or `continue` inside a labeled block; name the loop with a label",
            ),
            Self::JumpInWhileCondition { .. } => f.write_str(
                "an unlabeled `break` or `continue` in a `while` condition; name the loop with a label",
            ),
        }
    }
}

impl std::error::Error for AirError {}
