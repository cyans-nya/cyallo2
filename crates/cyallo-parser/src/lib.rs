//! The Cyallo parser: tokens in, a typed AST out.
//!
//! Built in three steps (see `docs/design_note.md`, "To AST"). Step 1:
//! expressions, types and patterns. Step 2: statements and blocks. Step 3:
//! items and whole files, with [`parse_file`].
//!
//! Parsing never fails: every problem is a [`ParseError`] in
//! [`Parsed::diagnostics`], and the tree has an `Error` node where the
//! problem was.

pub mod ast;
pub mod describe;
pub mod error;
mod parser;
pub mod print;

use cyallo_lexer::{Lexed, SourceBuffer};

pub use ast::{Ast, DEFAULT_MAX_HEIGHT, ExprId, File, ItemId, PatId, StmtId, TypeId};
pub use error::{Expected, ParseError};

use crate::parser::Parser;

/// Choices a caller of the parser can make. Each `parse_*` function uses
/// the defaults; its `parse_*_with` form takes these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseOptions {
    /// The most nodes on any path from a node of the tree down to a leaf.
    /// What would be taller becomes an `Error` node, and one
    /// [`ParseError::TreeTooTall`] is reported. Later passes recurse over
    /// the tree, so a higher limit needs a bigger stack.
    pub max_tree_height: u32,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            max_tree_height: DEFAULT_MAX_HEIGHT,
        }
    }
}

/// The result of a parse: the tree, its root, and every problem found.
#[derive(Clone, Debug)]
pub struct Parsed<R> {
    /// All nodes.
    pub ast: Ast,
    /// The node that was parsed.
    pub root: R,
    /// Problems, in the order found. Lexing problems are not repeated
    /// here; they stay in [`Lexed::diagnostics`].
    pub diagnostics: Vec<ParseError>,
}

/// Parses `lexed`, the tokens of `source`, with `rule`, and checks that
/// nothing is left over.
fn parse_with<'a, R>(
    source: &'a SourceBuffer,
    lexed: &Lexed,
    options: ParseOptions,
    rule: impl FnOnce(&mut Parser<'a>) -> R,
) -> Parsed<R> {
    let mut parser = Parser::new(source, lexed, options);
    let root = rule(&mut parser);
    parser.finish();
    Parsed {
        ast: parser.ast,
        root,
        diagnostics: parser.diagnostics,
    }
}

/// Parses the whole input as one expression.
pub fn parse_expr(source: &SourceBuffer, lexed: &Lexed) -> Parsed<ExprId> {
    parse_expr_with(source, lexed, ParseOptions::default())
}

/// [`parse_expr`], with `options`.
pub fn parse_expr_with(
    source: &SourceBuffer,
    lexed: &Lexed,
    options: ParseOptions,
) -> Parsed<ExprId> {
    parse_with(source, lexed, options, |p| p.expr())
}

/// Parses a whole source file: items up to the end of input. Only
/// declarations are allowed at the top level (S20).
pub fn parse_file(source: &SourceBuffer, lexed: &Lexed) -> Parsed<File> {
    parse_file_with(source, lexed, ParseOptions::default())
}

/// [`parse_file`], with `options`.
pub fn parse_file_with(
    source: &SourceBuffer,
    lexed: &Lexed,
    options: ParseOptions,
) -> Parsed<File> {
    parse_with(source, lexed, options, |p| p.file())
}

/// Parses the whole input as the inside of a block, without braces:
/// statements, then an optional tail. The root is an unlabeled
/// [`ExprKind::Block`](ast::ExprKind::Block) spanning the statements.
pub fn parse_block_body(source: &SourceBuffer, lexed: &Lexed) -> Parsed<ExprId> {
    parse_block_body_with(source, lexed, ParseOptions::default())
}

/// [`parse_block_body`], with `options`.
pub fn parse_block_body_with(
    source: &SourceBuffer,
    lexed: &Lexed,
    options: ParseOptions,
) -> Parsed<ExprId> {
    parse_with(source, lexed, options, |p| p.block_body())
}

/// Parses the whole input as one type.
pub fn parse_type(source: &SourceBuffer, lexed: &Lexed) -> Parsed<TypeId> {
    parse_type_with(source, lexed, ParseOptions::default())
}

/// [`parse_type`], with `options`.
pub fn parse_type_with(
    source: &SourceBuffer,
    lexed: &Lexed,
    options: ParseOptions,
) -> Parsed<TypeId> {
    parse_with(source, lexed, options, |p| p.ty())
}

/// Parses the whole input as one pattern, or-patterns included.
pub fn parse_pat(source: &SourceBuffer, lexed: &Lexed) -> Parsed<PatId> {
    parse_pat_with(source, lexed, ParseOptions::default())
}

/// [`parse_pat`], with `options`.
pub fn parse_pat_with(
    source: &SourceBuffer,
    lexed: &Lexed,
    options: ParseOptions,
) -> Parsed<PatId> {
    parse_with(source, lexed, options, |p| p.pat_top())
}
