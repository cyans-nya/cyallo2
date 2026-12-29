//! Typed lowering diagnostics. Lowering never fails: each problem becomes
//! a [`LowerError`] in a list, and the tree keeps the code as written.

use cyallo_lexer::Span;

/// A problem found while lowering to HIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LowerError {
    /// `break value` whose loop is a `for` loop. A `for` loop evaluates to
    /// `()`, so its `break` cannot carry a value (*Assumed*, following
    /// Rust). Only an unlabeled `break` is checked here; see the crate
    /// documentation.
    #[error("`break` with a value inside a `for` loop")]
    BreakWithValueInFor {
        /// The `break` expression, value included.
        break_span: Span,
        /// The `for` loop it leaves.
        for_span: Span,
    },
}

impl LowerError {
    /// Where the problem is.
    pub fn span(&self) -> Span {
        match self {
            Self::BreakWithValueInFor { break_span, .. } => *break_span,
        }
    }
}
