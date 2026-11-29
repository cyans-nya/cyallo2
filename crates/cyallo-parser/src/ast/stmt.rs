//! Statement nodes.

use cyallo_lexer::Span;

use super::{ExprId, ItemId, PatId, TypeId};

/// A statement and its source range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stmt {
    /// What the statement is.
    pub kind: StmtKind,
    /// From its first token to its last, `;` included.
    pub span: Span,
}

/// The kinds of statement (S1, S21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StmtKind {
    /// A statement that could not be parsed. A diagnostic explains it.
    Error,
    /// An item declared inside the block.
    Item(ItemId),
    /// A lone `;`.
    Empty,
    /// `let pat: T = init else { .. };`, each part after the pattern
    /// optional, and `else` only after an initializer.
    Let {
        /// The pattern, possibly an or-pattern.
        pat: PatId,
        /// `: T`, if written.
        ty: Option<TypeId>,
        /// `= init`, if written.
        init: Option<ExprId>,
        /// The `else` block of `let .. else`, which must diverge.
        otherwise: Option<ExprId>,
    },
    /// An expression used as a statement.
    Expr {
        /// The expression.
        expr: ExprId,
        /// True if a `;` followed. Only an expression that ends with a
        /// block (`if`, `match`, a loop, a block) may leave it out.
        semi: bool,
    },
}
