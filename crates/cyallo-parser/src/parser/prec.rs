//! Operator precedence: Rust's table (S12 in `docs/syntax.md`), with `as?`
//! binding like `as`, and `|>` looser than all but assignment.

use cyallo_lexer::TokenKind;

use crate::ast::{AssignOp, BinaryOp, CastKind, RangeKind};

/// Precedence levels, loosest first. An operator is taken while its level
/// is at least the level the caller asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Prec {
    /// Anything: the level of a whole expression.
    Lowest,
    /// `=` and compound assignment, right to left.
    Assign,
    /// `|>`, left to right.
    Pipe,
    /// `..` and `..=`, which do not chain.
    Range,
    /// `||`.
    Or,
    /// `&&`.
    And,
    /// `==`, `!=`, `<`, `<=`, `>`, `>=`, which do not chain.
    Compare,
    /// `|`.
    BitOr,
    /// `^`.
    BitXor,
    /// `&`.
    BitAnd,
    /// `<<` and `>>`.
    Shift,
    /// `+` and `-`.
    Additive,
    /// `*`, `/` and `%`.
    Multiplicative,
    /// `as` and `as?`.
    Cast,
}

impl Prec {
    /// The next tighter level, for the right operand of a left-associative
    /// operator.
    pub(crate) fn tighter(self) -> Self {
        match self {
            Self::Lowest => Self::Assign,
            Self::Assign => Self::Pipe,
            Self::Pipe => Self::Range,
            Self::Range => Self::Or,
            Self::Or => Self::And,
            Self::And => Self::Compare,
            Self::Compare => Self::BitOr,
            Self::BitOr => Self::BitXor,
            Self::BitXor => Self::BitAnd,
            Self::BitAnd => Self::Shift,
            Self::Shift => Self::Additive,
            Self::Additive => Self::Multiplicative,
            Self::Multiplicative | Self::Cast => Self::Cast,
        }
    }
}

/// What an infix token does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Infix {
    /// A binary operator.
    Binary(BinaryOp),
    /// An assignment.
    Assign(AssignOp),
    /// A range operator; its end is optional.
    Range(RangeKind),
    /// A cast; its right side is a type.
    Cast(CastKind),
    /// `|>`, the chain operator.
    Pipe,
}

/// The infix meaning of `kind` and its level, or `None` if it is not an
/// infix operator.
pub(crate) fn infix(kind: TokenKind) -> Option<(Infix, Prec)> {
    use Infix::{Assign, Binary, Cast, Pipe, Range};
    use TokenKind as T;
    let found = match kind {
        T::Star => (Binary(BinaryOp::Mul), Prec::Multiplicative),
        T::Slash => (Binary(BinaryOp::Div), Prec::Multiplicative),
        T::Percent => (Binary(BinaryOp::Rem), Prec::Multiplicative),
        T::Plus => (Binary(BinaryOp::Add), Prec::Additive),
        T::Minus => (Binary(BinaryOp::Sub), Prec::Additive),
        T::Shl => (Binary(BinaryOp::Shl), Prec::Shift),
        T::Shr => (Binary(BinaryOp::Shr), Prec::Shift),
        T::And => (Binary(BinaryOp::BitAnd), Prec::BitAnd),
        T::Caret => (Binary(BinaryOp::BitXor), Prec::BitXor),
        T::Or => (Binary(BinaryOp::BitOr), Prec::BitOr),
        T::EqEq => (Binary(BinaryOp::Eq), Prec::Compare),
        T::Ne => (Binary(BinaryOp::Ne), Prec::Compare),
        T::Lt => (Binary(BinaryOp::Lt), Prec::Compare),
        T::Le => (Binary(BinaryOp::Le), Prec::Compare),
        T::Gt => (Binary(BinaryOp::Gt), Prec::Compare),
        T::Ge => (Binary(BinaryOp::Ge), Prec::Compare),
        T::AndAnd => (Binary(BinaryOp::And), Prec::And),
        T::OrOr => (Binary(BinaryOp::Or), Prec::Or),
        T::PipeGt => (Pipe, Prec::Pipe),
        T::DotDot => (Range(RangeKind::HalfOpen), Prec::Range),
        T::DotDotEq => (Range(RangeKind::Inclusive), Prec::Range),
        T::Eq => (Assign(AssignOp::Assign), Prec::Assign),
        T::PlusEq => (Assign(AssignOp::Add), Prec::Assign),
        T::MinusEq => (Assign(AssignOp::Sub), Prec::Assign),
        T::StarEq => (Assign(AssignOp::Mul), Prec::Assign),
        T::SlashEq => (Assign(AssignOp::Div), Prec::Assign),
        T::PercentEq => (Assign(AssignOp::Rem), Prec::Assign),
        T::CaretEq => (Assign(AssignOp::BitXor), Prec::Assign),
        T::AndEq => (Assign(AssignOp::BitAnd), Prec::Assign),
        T::OrEq => (Assign(AssignOp::BitOr), Prec::Assign),
        T::ShlEq => (Assign(AssignOp::Shl), Prec::Assign),
        T::ShrEq => (Assign(AssignOp::Shr), Prec::Assign),
        T::KwAs => (Cast(CastKind::As), Prec::Cast),
        T::AsQuestion => (Cast(CastKind::Checked), Prec::Cast),
        _ => return None,
    };
    Some(found)
}
