//! Operators: the Pratt loop for infix operators, prefix operators, and
//! postfix calls, fields, indexing and `?`.

use cyallo_lexer::{Span, TokenKind};

use super::prec::{Infix, Prec, infix};
use super::{AMPERSAND_LEN, Parser, Restrictions};
use crate::ast::{AllocKind, ExprId, ExprKind, RangeKind, UnaryOp};
use crate::error::{Delimiter, Expected, ParseError};

/// Base of a tuple index such as `x.12`.
const TUPLE_INDEX_RADIX: u32 = 10;

impl Parser<'_> {
    /// Parses a whole expression.
    pub(crate) fn expr(&mut self) -> ExprId {
        self.expr_bp(Prec::Lowest, Restrictions::NONE)
    }

    /// Parses a whole expression under `restrictions`.
    pub(crate) fn expr_with(&mut self, restrictions: Restrictions) -> ExprId {
        self.expr_bp(Prec::Lowest, restrictions)
    }

    /// Parses an expression whose infix operators are all at least `min`.
    pub(crate) fn expr_bp(&mut self, min: Prec, r: Restrictions) -> ExprId {
        let start = self.start();
        let lhs = self.unary(r);
        self.infix_loop(lhs, start, min, r)
    }

    /// Takes infix operators of level `min` or tighter after `lhs`, which
    /// started at `start`.
    pub(crate) fn infix_loop(
        &mut self,
        mut lhs: ExprId,
        start: u32,
        min: Prec,
        r: Restrictions,
    ) -> ExprId {
        while let Some((op, prec)) = infix(self.kind()) {
            if prec < min {
                break;
            }
            let op_span = self.span();
            lhs = match op {
                Infix::Binary(op) => {
                    if op.is_comparison() && self.is_comparison(lhs) {
                        self.error(ParseError::ChainedComparison { span: op_span });
                    }
                    self.bump();
                    // `let` may appear on both sides of `&&` only.
                    let rhs_r = if op == crate::ast::BinaryOp::And {
                        r
                    } else {
                        r.without_let()
                    };
                    let rhs = self.expr_bp(prec.tighter(), rhs_r);
                    let span = self.span_from(start);
                    self.ast.alloc_expr(ExprKind::Binary { op, lhs, rhs }, span)
                }
                Infix::Assign(op) => {
                    self.bump();
                    // Right to left: the right side may assign again.
                    let value = self.expr_bp(Prec::Assign, r.without_let());
                    let span = self.span_from(start);
                    self.ast.alloc_expr(
                        ExprKind::Assign {
                            op,
                            place: lhs,
                            value,
                        },
                        span,
                    )
                }
                Infix::Range(kind) => {
                    if self.is_range(lhs) {
                        self.error(ParseError::ChainedRange { span: op_span });
                    }
                    self.bump();
                    let end = self.range_end(kind, op_span, r);
                    let span = self.span_from(start);
                    self.ast.alloc_expr(
                        ExprKind::Range {
                            kind,
                            start: Some(lhs),
                            end,
                        },
                        span,
                    )
                }
                Infix::Cast(kind) => {
                    self.bump();
                    let ty = self.ty();
                    let span = self.span_from(start);
                    let cast = self.ast.alloc_expr(
                        ExprKind::Cast {
                            kind,
                            value: lhs,
                            ty,
                        },
                        span,
                    );
                    self.postfix_after_cast(cast, start)
                }
            };
        }
        lhs
    }

    /// True if `id` is a comparison written without parentheses.
    fn is_comparison(&self, id: ExprId) -> bool {
        matches!(self.ast.expr(id).kind, ExprKind::Binary { op, .. } if op.is_comparison())
    }

    /// True if `id` is a range written without parentheses.
    fn is_range(&self, id: ExprId) -> bool {
        matches!(self.ast.expr(id).kind, ExprKind::Range { .. })
    }

    /// The optional end of a range, after `..` or `..=`.
    fn range_end(&mut self, kind: RangeKind, op_span: Span, r: Restrictions) -> Option<ExprId> {
        if self.can_begin_expr(r) {
            return Some(self.expr_bp(Prec::Range.tighter(), r.without_let()));
        }
        if kind == RangeKind::Inclusive {
            self.error(ParseError::InclusiveRangeWithoutEnd { span: op_span });
        }
        None
    }

    /// `x as T?` and the like: reported, then parsed as if parenthesized.
    ///
    /// PROVISIONAL: Rust's rule. `v as? T?` would be natural, since `as?`
    /// gives an `Option`, but it needs parentheses here.
    fn postfix_after_cast(&mut self, cast: ExprId, start: u32) -> ExprId {
        if matches!(
            self.kind(),
            TokenKind::Question | TokenKind::Dot | TokenKind::LBracket
        ) {
            self.error(ParseError::PostfixAfterCast { span: self.span() });
            return self.postfix(cast, start);
        }
        cast
    }

    /// True if the current token can start an expression.
    pub(crate) fn can_begin_expr(&self, r: Restrictions) -> bool {
        use TokenKind as T;
        match self.kind() {
            T::Ident
            | T::Underscore
            | T::Int
            | T::Float
            | T::Str
            | T::ByteStr
            | T::Char
            | T::Byte
            | T::Lifetime
            | T::Error
            | T::LParen
            | T::LBracket
            | T::DotBrace
            | T::Minus
            | T::Bang
            | T::Star
            | T::And
            | T::AndAnd
            | T::DotDot
            | T::DotDotEq
            | T::KwTrue
            | T::KwFalse
            | T::KwSelfValue
            | T::KwSelfType
            | T::KwSuper
            | T::KwCrate
            | T::KwIf
            | T::KwMatch
            | T::KwLoop
            | T::KwWhile
            | T::KwFor
            | T::KwBreak
            | T::KwContinue
            | T::KwReturn
            | T::KwFn
            | T::KwProc
            | T::KwGc
            | T::KwRc
            | T::KwDelete
            | T::KwLet
            | T::KwRecord
            | T::KwObject
            | T::KwDynamic
            | T::KwDyn
            | T::KwWeak
            | T::KwPinned
            | T::KwIndirect
            | T::KwEnum
            | T::KwTrait
            | T::KwUnsafe => true,
            T::LBrace => !r.no_struct,
            _ => false,
        }
    }

    /// A prefix operator and its operand, or a postfix expression.
    fn unary(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        if !self.enter() {
            return self.error_expr(start);
        }
        let expr = self.unary_inner(start, r);
        self.leave();
        expr
    }

    /// See [`Self::unary`].
    fn unary_inner(&mut self, start: u32, r: Restrictions) -> ExprId {
        let operand_r = r.without_let();
        let op = match self.kind() {
            TokenKind::Minus => UnaryOp::Neg,
            TokenKind::Bang => UnaryOp::Not,
            TokenKind::Star => UnaryOp::Deref,
            TokenKind::And => {
                self.bump();
                let op = if self.eat(TokenKind::KwMut) {
                    UnaryOp::RefMut
                } else {
                    UnaryOp::Ref
                };
                return self.unary_operand(op, start, operand_r);
            }
            TokenKind::AndAnd => {
                // `&&x` is `& &x`: the token holds two operators.
                self.bump();
                let inner_op = if self.eat(TokenKind::KwMut) {
                    UnaryOp::RefMut
                } else {
                    UnaryOp::Ref
                };
                let inner = self.unary_operand(inner_op, start + AMPERSAND_LEN, operand_r);
                let span = self.span_from(start);
                return self.ast.alloc_expr(
                    ExprKind::Unary {
                        op: UnaryOp::Ref,
                        operand: inner,
                    },
                    span,
                );
            }
            // PROVISIONAL: `gc`, `rc` and `delete` bind like the other prefix
            // operators (Rust's unary level), so `gc a + b` is `(gc a) + b`
            // and `delete a.b + 1` is `(delete a.b) + 1`. The docs give no
            // level, and `delete` accepts any operand here: whether it is a
            // place is checked later.
            TokenKind::KwGc | TokenKind::KwRc => {
                let kind = if self.bump().kind == TokenKind::KwGc {
                    AllocKind::Gc
                } else {
                    AllocKind::Rc
                };
                let value = self.unary(operand_r);
                let span = self.span_from(start);
                return self.ast.alloc_expr(ExprKind::Alloc { kind, value }, span);
            }
            TokenKind::KwDelete => {
                self.bump();
                let place = self.unary(operand_r);
                let span = self.span_from(start);
                return self.ast.alloc_expr(ExprKind::Delete(place), span);
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let tok = self.bump();
                let kind = if tok.kind == TokenKind::DotDot {
                    RangeKind::HalfOpen
                } else {
                    RangeKind::Inclusive
                };
                let end = self.range_end(kind, tok.span, r);
                let span = self.span_from(start);
                return self.ast.alloc_expr(
                    ExprKind::Range {
                        kind,
                        start: None,
                        end,
                    },
                    span,
                );
            }
            _ => {
                let atom = self.atom(r);
                return self.postfix(atom, start);
            }
        };
        self.bump();
        self.unary_operand(op, start, operand_r)
    }

    /// The operand of a prefix operator already consumed, and the node.
    fn unary_operand(&mut self, op: UnaryOp, start: u32, r: Restrictions) -> ExprId {
        let operand = self.unary(r);
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Unary { op, operand }, span)
    }

    /// Calls, indexing, fields, tuple indices and `?` after `lhs`.
    pub(crate) fn postfix(&mut self, mut lhs: ExprId, start: u32) -> ExprId {
        loop {
            lhs = match self.kind() {
                TokenKind::LParen => {
                    let args = self.call_args();
                    let span = self.span_from(start);
                    self.ast
                        .alloc_expr(ExprKind::Call { callee: lhs, args }, span)
                }
                TokenKind::LBracket => {
                    let open = self.bump().span;
                    let index = self.expr();
                    self.close(Delimiter::Bracket, open);
                    let span = self.span_from(start);
                    self.ast
                        .alloc_expr(ExprKind::Index { base: lhs, index }, span)
                }
                TokenKind::Dot => {
                    self.bump();
                    match self.dot_suffix(lhs, start) {
                        Some(expr) => expr,
                        None => return self.error_expr(start),
                    }
                }
                TokenKind::Question => {
                    self.bump();
                    let span = self.span_from(start);
                    self.ast.alloc_expr(ExprKind::Try(lhs), span)
                }
                _ => return lhs,
            };
        }
    }

    /// `(args)`, at the `(`.
    fn call_args(&mut self) -> crate::ast::List<ExprId> {
        let open = self.bump().span;
        let args = self.comma_list(TokenKind::RParen, |p| Some(p.expr()));
        self.close(Delimiter::Paren, open);
        self.ast.alloc_list(args)
    }

    /// What follows a `.`: a field, a method call (with `::[..]` after its
    /// name, S4), a tuple index, or `[..]` for dynamic specialization (S28).
    fn dot_suffix(&mut self, base: ExprId, start: u32) -> Option<ExprId> {
        if self.at(TokenKind::LBracket) {
            let args = self.bracket_args();
            let span = self.span_from(start);
            return Some(
                self.ast
                    .alloc_expr(ExprKind::Specialize { base, args }, span),
            );
        }
        if let Some(name) = self.ident() {
            let generics = if self.at(TokenKind::PathSep) && self.nth(1) == TokenKind::LBracket {
                self.bump();
                Some(self.bracket_args())
            } else {
                None
            };
            if self.at(TokenKind::LParen) || generics.is_some() {
                let args = if self.at(TokenKind::LParen) {
                    self.call_args()
                } else {
                    // `x.m::[T]` must be called: report it, and keep the
                    // node as a call without arguments.
                    self.expected(Expected::Token(TokenKind::LParen));
                    crate::ast::List::EMPTY
                };
                let span = self.span_from(start);
                return Some(self.ast.alloc_expr(
                    ExprKind::MethodCall {
                        receiver: base,
                        method: name,
                        generics,
                        args,
                    },
                    span,
                ));
            }
            let span = self.span_from(start);
            return Some(self.ast.alloc_expr(ExprKind::Field { base, name }, span));
        }
        if self.at(TokenKind::Int) {
            let index_span = self.bump().span;
            let Some(index) = self.tuple_index(index_span) else {
                self.error(ParseError::TupleIndexTooLarge { span: index_span });
                return None;
            };
            let span = self.span_from(start);
            return Some(self.ast.alloc_expr(
                ExprKind::TupleIndex {
                    base,
                    index,
                    index_span,
                },
                span,
            ));
        }
        self.expected(Expected::FieldName);
        self.skip_unexpected();
        None
    }

    /// The value of the tuple index at `span`, or `None` if it does not fit.
    ///
    /// After a `.` the lexer makes a tuple-index token of digits only.
    fn tuple_index(&self, span: Span) -> Option<u32> {
        let digits = self
            .source
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default();
        digits.iter().try_fold(0_u32, |value, &byte| {
            let digit = char::from(byte).to_digit(TUPLE_INDEX_RADIX)?;
            value.checked_mul(TUPLE_INDEX_RADIX)?.checked_add(digit)
        })
    }
}
