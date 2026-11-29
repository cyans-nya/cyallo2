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

pub use ast::{Ast, ExprId, File, ItemId, PatId, StmtId, TypeId};
pub use error::{Expected, ParseError};

use crate::parser::Parser;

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
    rule: impl FnOnce(&mut Parser<'a>) -> R,
) -> Parsed<R> {
    let mut parser = Parser::new(source, lexed);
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
    parse_with(source, lexed, |p| p.expr())
}

/// Parses a whole source file: items up to the end of input. Only
/// declarations are allowed at the top level (S20).
pub fn parse_file(source: &SourceBuffer, lexed: &Lexed) -> Parsed<File> {
    parse_with(source, lexed, |p| p.file())
}

/// Parses the whole input as the inside of a block, without braces:
/// statements, then an optional tail. The root is an unlabeled
/// [`ExprKind::Block`](ast::ExprKind::Block) spanning the statements.
pub fn parse_block_body(source: &SourceBuffer, lexed: &Lexed) -> Parsed<ExprId> {
    parse_with(source, lexed, |p| p.block_body())
}

/// Parses the whole input as one type.
pub fn parse_type(source: &SourceBuffer, lexed: &Lexed) -> Parsed<TypeId> {
    parse_with(source, lexed, |p| p.ty())
}

/// Parses the whole input as one pattern, or-patterns included.
pub fn parse_pat(source: &SourceBuffer, lexed: &Lexed) -> Parsed<PatId> {
    parse_with(source, lexed, |p| p.pat_top())
}
