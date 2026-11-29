//! Statement nodes.

use cyallo_lexer::Span;

use super::{ExprId, ItemId, PatId, TypeId};
use crate::lang::Desugaring;

/// A statement, its source range, and the desugaring that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stmt {
    /// What the statement is.
    pub kind: StmtKind,
    /// The source the statement came from. For a generated node, the
    /// construct it was generated from.
    pub span: Span,
    /// `None` if the user wrote it; otherwise the desugaring that made it.
    pub desugaring: Option<Desugaring>,
}

/// The kinds of statement, the same as the AST's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StmtKind {
    /// A statement that could not be parsed. The parser reported it.
    Error,
    /// An item declared inside the block.
    Item(ItemId),
    /// A lone `;`.
    Empty,
    /// `let pat: T = init else { .. };`, each part after the pattern
    /// optional.
    Let {
        /// The pattern, possibly an or-pattern.
        pat: PatId,
        /// `: T`, if written.
        ty: Option<TypeId>,
        /// `= init`, if written.
        init: Option<ExprId>,
        /// The `else` block of `let .. else`.
        otherwise: Option<ExprId>,
    },
    /// An expression used as a statement.
    Expr {
        /// The expression.
        expr: ExprId,
        /// True if a `;` followed.
        semi: bool,
    },
}
