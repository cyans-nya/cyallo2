//! Ranged integer types, `u8 in 0..=9` (S44).
//!
//! The range is a suffix, and every other form of type is a prefix, so a
//! range after a prefixed type, `&u8 in 0..=9`, is an error rather than a
//! rule of precedence to remember: the ranged type gets a name first. An
//! end is included, so one range has one spelling.

use cyallo_lexer::{Span, TokenKind};

use super::prec::Prec;
use super::{Parser, Restrictions};
use crate::ast::{ExprId, ExprKind, List, RangeKind, TypeId, TypeKind, UnaryOp};
use crate::error::{Edit, Expected, Fix, ParseError};

/// How tightly a range's ends bind. Looser operators end the type: `|`
/// closes a closure's parameters, `|d: u8 in 0..=9| d`, and a comparison
/// after a cast, `n as u8 in 0..=9 < m`, compares.
const END: Prec = Prec::BitXor;

/// The ends of a range, each `None` if not written.
struct Ends {
    start: Option<ExprId>,
    end: Option<ExprId>,
}

impl Parser<'_> {
    /// The rest of `base in 0..=9`, at the `in`. `base` started at `start`.
    pub(super) fn ranged_type(&mut self, base: TypeId, start: u32) -> TypeId {
        let prefixed = matches!(
            self.ast.ty(base).kind,
            TypeKind::Ref { .. }
                | TypeKind::Pointer { .. }
                | TypeKind::Array { .. }
                | TypeKind::Slice(_)
        );
        if prefixed {
            self.range_after_prefix(start);
            return base;
        }
        self.bump();
        let Some(Ends { start: first, end }) = self.range_ends() else {
            return base;
        };
        let span = self.span_from(start);
        self.ast.alloc_type(
            TypeKind::Ranged {
                base,
                start: first,
                end,
            },
            span,
        )
    }

    /// The rest of `lhs in 0..=9` where a value goes, at the `in`: a type,
    /// as in `const Digit = u8 in 0..=9;`. It never tests whether `lhs` is
    /// in the range.
    pub(super) fn ranged_type_expr(&mut self, lhs: ExprId, start: u32) -> ExprId {
        let lhs_span = self.ast.expr(lhs).span;
        let base = match self.ast.expr(lhs).kind {
            ExprKind::Path(path) => self.ast.alloc_type(
                TypeKind::Path {
                    path,
                    args: None,
                    constraints: List::EMPTY,
                },
                lhs_span,
            ),
            ExprKind::Type(ty) => ty,
            // `&u8` and `gc u8` parse as values until checking.
            ExprKind::Unary {
                op: UnaryOp::Ref | UnaryOp::RefMut,
                ..
            }
            | ExprKind::Alloc { .. }
            | ExprKind::GcRef { .. } => {
                self.range_after_prefix(start);
                return lhs;
            }
            _ => {
                let span = self.bump().span;
                self.range_ends();
                self.error(ParseError::RangeAfterValue { span });
                return lhs;
            }
        };
        let ty = self.ranged_type(base, start);
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Type(ty), span)
    }

    /// Reports the range at the `in` after a prefixed type, which started
    /// at `start`, and skips it.
    fn range_after_prefix(&mut self, start: u32) {
        self.bump();
        self.range_ends();
        let span = self.span_from(start);
        self.error(ParseError::RangeAfterPrefix { span });
    }

    /// The range after `in`; `None`, and reported, if there is none.
    fn range_ends(&mut self) -> Option<Ends> {
        let start = if matches!(self.kind(), TokenKind::DotDot | TokenKind::DotDotEq) {
            None
        } else {
            Some(self.expr_bp(END, Restrictions::NO_STRUCT))
        };
        let kind = match self.kind() {
            TokenKind::DotDot => RangeKind::HalfOpen,
            TokenKind::DotDotEq => RangeKind::Inclusive,
            _ => {
                self.expected(Expected::Token(TokenKind::DotDotEq));
                return None;
            }
        };
        let op_span = self.bump().span;
        // What can follow a type, as the `|` after a closure's parameters,
        // starts no end.
        let has_end = self.can_begin_expr(Restrictions::NO_STRUCT)
            && !matches!(
                self.kind(),
                TokenKind::Or | TokenKind::OrOr | TokenKind::And | TokenKind::AndAnd
            );
        let end = has_end.then(|| self.expr_bp(END, Restrictions::NO_STRUCT));
        match (kind, end) {
            (RangeKind::HalfOpen, Some(end)) => self.exclusive_end(op_span, end),
            (RangeKind::Inclusive, None) => self.error(ParseError::InclusiveRangeWithoutEnd {
                span: op_span,
                fix: Fix::one(Edit::replace(op_span, "..")),
            }),
            // `u8 in ..` leaves out both.
            (RangeKind::HalfOpen, None) if start.is_none() => {
                self.expected(Expected::Expression);
                return None;
            }
            (RangeKind::HalfOpen, None) | (RangeKind::Inclusive, Some(_)) => {}
        }
        Some(Ends { start, end })
    }

    /// Reports `..` before a written end, with a fix that writes the last
    /// value: `0..10` is `0..=9`.
    fn exclusive_end(&mut self, op_span: Span, end: ExprId) {
        let end_node = *self.ast.expr(end);
        let text = self.text_of(end_node.span);
        let last = match text.parse::<u128>().ok().and_then(|n| n.checked_sub(1)) {
            Some(last) => last.to_string(),
            None if matches!(end_node.kind, ExprKind::Binary { .. }) => format!("({text}) - 1"),
            None => format!("{text} - 1"),
        };
        self.error(ParseError::ExclusiveRangeType {
            span: op_span,
            fix: Fix::many(vec![
                Edit::replace(op_span, "..="),
                Edit::replace(end_node.span, last),
            ]),
        });
    }
}
