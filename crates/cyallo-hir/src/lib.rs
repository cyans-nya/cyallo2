//! The Cyallo HIR: the AST with its syntax sugar lowered away.
//!
//! HIR is built per file, and files can be lowered in parallel: lowering
//! reads one file's AST and nothing else, and never resolves a name (see
//! `docs/design_note.md`, "HIR"). Paths, identifiers and labels stay as
//! written.
//!
//! Five constructs are desugared, exactly as the design note writes them:
//!
//! - `'label: for pat in expr body` becomes
//!   `{ let mut <_1> = <lang IntoIterator::into_iter>(expr);
//!   'label: loop { let pat = match <lang Iterator::next>(&mut <_1>)
//!   { <lang Some>(<_2>) => <_2>, <lang None> => break, }; body } }`;
//! - `while cond body` becomes `loop { if cond body else { break } }`;
//! - `while let` becomes the same, the `let` staying in the `if`;
//! - range literals become `<lang Range>{ start, end }` and the other
//!   [`LangItem`] ranges;
//! - `expr?` becomes `match <lang Try::branch>(expr)
//!   { <lang ControlFlow::Continue>(<_1>) => <_1>,
//!   <lang ControlFlow::Break>(<_2>) =>
//!   return <lang FromResidual::from_residual>(<_2>), }`.
//!
//! Everything else is carried over one to one, except parentheses, which
//! group and mean nothing more and are dropped. `if let` and `let` chains
//! are not desugared: they stay an `if` whose condition has a `let`, as in
//! rustc's HIR. Generated code names core
//! items as [`LangItem`]s, never by path, and binds [`GenLocal`]s, which
//! user code cannot name. Every generated node keeps the span of the
//! source construct it came from, and a [`Desugaring`] marker.
//!
//! Lowering never fails. One diagnostic is found here,
//! [`LowerError::BreakWithValueInFor`], and only for an unlabeled `break`:
//! finding the loop of a labeled one is label resolution, which HIR does
//! not do.

pub mod error;
pub mod hir;
pub mod lang;
mod lower;
pub mod operator;
pub mod print;

use cyallo_parser::ast;

pub use error::LowerError;
pub use hir::{ExprId, File, GenLocal, Hir, ItemId, PatId, PathRef, StmtId, TypeId};
pub use lang::{Desugaring, LangDecl, LangField, LangItem};
pub use operator::{Operator, Receiver};

use crate::lower::Lowerer;

/// The result of lowering: the tree, its root, and every problem found.
#[derive(Clone, Debug)]
pub struct Lowered<R> {
    /// All nodes.
    pub hir: Hir,
    /// The node that was lowered.
    pub root: R,
    /// Problems, in the order found. Parse problems are not repeated here.
    pub diagnostics: Vec<LowerError>,
}

/// A whole lowered file.
pub type LoweredFile = Lowered<File>;

/// Lowers a whole parsed file.
pub fn lower_file(ast: &ast::Ast, file: ast::File) -> LoweredFile {
    let mut lowerer = Lowerer::new(ast);
    let root = lowerer.file(file);
    lowerer.finish(root)
}

/// Lowers one parsed expression, such as the root of `parse_expr` or
/// `parse_block_body`.
pub fn lower_expr(ast: &ast::Ast, expr: ast::ExprId) -> Lowered<ExprId> {
    let mut lowerer = Lowerer::new(ast);
    let root = lowerer.expr(expr);
    lowerer.finish(root)
}
