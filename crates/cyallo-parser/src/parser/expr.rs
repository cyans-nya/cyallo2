//! Operators: the Pratt loop for infix operators, prefix operators, and
//! postfix calls, fields, indexing, `.*` and `?`.

use cyallo_lexer::{Span, TokenKind};

use super::prec::{Infix, Prec, infix};
use super::{AMPERSAND_LEN, Parser, Restrictions};
use crate::ast::{
    AllocKind, BinaryOp, BinaryTerm, ExprId, ExprKind, LitKind, PipeStage, RangeKind, UnaryOp,
};
use crate::error::{Delimiter, Edit, Expected, Fix, ParseError, Qualifier};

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
        loop {
            // `u8 in 0..=9` where a value goes is a type (S44).
            if self.at(TokenKind::KwIn) {
                lhs = self.ranged_type_expr(lhs, start);
                continue;
            }
            let Some((op, prec)) = infix(self.kind()) else {
                break;
            };
            if prec < min {
                break;
            }
            let op_span = self.span();
            // Looser than `&&`: `||`, a range or an assignment.
            if prec < Prec::And && r.allow_let && self.ast.holds_let(lhs) {
                self.error(ParseError::LetNotUnderAnd { span: op_span });
            }
            lhs = match op {
                Infix::Binary(_) => self.binary_run(lhs, start, prec, r),
                Infix::Pipe => self.pipe_run(lhs, start, r),
                Infix::Assign(op) => {
                    self.bump();
                    let value = self.assigned_value(r);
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
                    let ty = self.cast_type();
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

    /// Every binary operator of level `prec` after `first`, which started
    /// at `start`, as one node. Called at the first of them.
    fn binary_run(&mut self, first: ExprId, start: u32, prec: Prec, r: Restrictions) -> ExprId {
        let terms = self.ast.list_mark();
        while let Some((Infix::Binary(op), level)) = infix(self.kind()) {
            if level != prec {
                break;
            }
            if prec == Prec::Compare && self.ast.list_len(&terms) > 0 {
                self.error(ParseError::ChainedComparison { span: self.span() });
            }
            let term_start = self.start();
            self.bump();
            // `let` may appear on both sides of `&&` only.
            let operand_r = if op == BinaryOp::And {
                r
            } else {
                r.without_let()
            };
            let operand = self.expr_bp(prec.tighter(), operand_r);
            let span = self.span_from(term_start);
            self.ast.list_push(BinaryTerm { op, operand, span });
        }
        let rest = self.ast.list_finish(terms);
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Binary { first, rest }, span)
    }

    /// Every `|> rhs` after `first`, which started at `start`, as one node.
    /// Called at the first `|>`. A right side must use `$`, or be a callee
    /// to call with the value.
    fn pipe_run(&mut self, first: ExprId, start: u32, r: Restrictions) -> ExprId {
        let stages = self.ast.list_mark();
        while self.at(TokenKind::PipeGt) {
            let stage_start = self.start();
            self.bump();
            self.topics.push(0);
            let reported = self.diagnostics.len();
            let rhs = self.expr_bp(Prec::Pipe.tighter(), r.without_let());
            let used = self.topics.pop().unwrap_or(0);
            // With no `$`, the right side is called with the value; one
            // that can't be called is an error, and stays as written.
            let bare = used == 0 && self.is_callee(rhs);
            // A `$` already reported as out of reach explains why
            // none was used.
            if used == 0 && !bare && !self.reported_topic_since(reported) {
                let span = self.ast.expr(rhs).span;
                self.error(ParseError::PipeWithoutTopic { span });
            }
            let span = self.span_from(stage_start);
            self.ast.list_push(PipeStage { rhs, bare, span });
        }
        let stages = self.ast.list_finish(stages);
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Pipe { first, stages }, span)
    }

    /// True if a `$` was reported as outside every `|>` after the first
    /// `mark` diagnostics.
    fn reported_topic_since(&self, mark: usize) -> bool {
        self.diagnostics[mark..]
            .iter()
            .any(|error| matches!(error, ParseError::TopicOutsidePipe { .. }))
    }

    /// True if `id` can be called with a piped value as it stands: a path,
    /// `f.[T]`, a closure, or one of these in parentheses.
    fn is_callee(&self, id: ExprId) -> bool {
        match self.ast.expr(id).kind {
            ExprKind::Path(_) | ExprKind::Specialize { .. } | ExprKind::Closure(_) => true,
            ExprKind::Paren(inner) => self.is_callee(inner),
            _ => false,
        }
    }

    /// The right side of an assignment. Assignment goes right to left, so
    /// `a = b = c` recurses here without passing through [`Self::unary`]:
    /// the level is counted here instead.
    fn assigned_value(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        if !self.enter() {
            return self.error_expr(start);
        }
        let value = self.expr_bp(Prec::Assign, r.without_let());
        self.leave();
        value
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
            self.error(ParseError::InclusiveRangeWithoutEnd {
                span: op_span,
                fix: Fix::one(Edit::replace(op_span, "..")),
            });
        }
        None
    }

    /// `x as T?` and the like: reported, then parsed as if parenthesized.
    ///
    /// Decided (Q24, parser 2): Rust's rule. `v as? T?` would be natural, since `as?`
    /// gives an `Option`, but it needs parentheses here.
    fn postfix_after_cast(&mut self, cast: ExprId, start: u32) -> ExprId {
        if matches!(
            self.kind(),
            TokenKind::Question | TokenKind::Dot | TokenKind::DotStar | TokenKind::LBracket
        ) {
            let cast_span = self.ast.expr(cast).span;
            self.error(ParseError::PostfixAfterCast {
                span: self.span(),
                fix: Fix::many(vec![
                    Edit::insert(cast_span.start, "("),
                    Edit::insert(cast_span.end, ")"),
                ]),
            });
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
            // Closure parameters: a closure without `fn` or `proc`, which
            // `atom` reports. Without these, `return |x| x` would read as
            // two bit-ors of a bare `return`.
            | T::Or
            | T::OrOr
            | T::DotDot
            | T::DotDotEq
            | T::Dollar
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
            | T::KwFrozen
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

    /// The place after `gc ref` or `frozen gc ref` (Q34.5), which began at
    /// `start`.
    fn gc_ref(&mut self, frozen: bool, start: u32, r: Restrictions) -> ExprId {
        let place = self.unary(r);
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::GcRef { frozen, place }, span)
    }

    /// See [`Self::unary`].
    fn unary_inner(&mut self, start: u32, r: Restrictions) -> ExprId {
        let operand_r = r.without_let();
        let op = match self.kind() {
            TokenKind::Minus => UnaryOp::Neg,
            TokenKind::Bang => UnaryOp::Not,
            TokenKind::Star => return self.prefix_deref(start, operand_r),
            // `&'a T` where a value goes is a reference type (S38): no value
            // has a lifetime after its `&`.
            TokenKind::And if self.nth(1) == TokenKind::Lifetime => {
                let ty = self.ty();
                let span = self.span_from(start);
                return self.ast.alloc_expr(ExprKind::Type(ty), span);
            }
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
            // Decided (Q24, parser 1): `gc` and `rc` bind like the other
            // prefix operators (Rust's unary level), so `gc a + b` is
            // `(gc a) + b`. `delete` is an atom instead (S13).
            // `gc ref place` (Q34.5) takes its operand as `gc` does.
            TokenKind::KwGc | TokenKind::KwRc => {
                let kind = if self.bump().kind == TokenKind::KwGc {
                    if self.eat(TokenKind::KwRef) {
                        return self.gc_ref(false, start, operand_r);
                    }
                    AllocKind::Gc
                } else {
                    AllocKind::Rc
                };
                let value = self.unary(operand_r);
                let span = self.span_from(start);
                return self.ast.alloc_expr(ExprKind::Alloc { kind, value }, span);
            }
            // `frozen gc value` (Q34): allocated frozen, so no mutable
            // pointer to it ever exists.
            TokenKind::KwFrozen => {
                let word = self.bump().span;
                if !self.eat(TokenKind::KwGc) {
                    let fix = if self.at(TokenKind::KwRc) {
                        Fix::one(Edit::replace(self.span(), "gc"))
                    } else {
                        Fix::one(Edit::insert(word.end, " gc"))
                    };
                    self.eat(TokenKind::KwRc);
                    self.diagnostics.push(ParseError::MissingPointer {
                        qualifier: Qualifier::Frozen,
                        span: self.span_from(start),
                        fix,
                    });
                } else if self.eat(TokenKind::KwRef) {
                    return self.gc_ref(true, start, operand_r);
                }
                let value = self.unary(operand_r);
                let span = self.span_from(start);
                return self.ast.alloc_expr(
                    ExprKind::Alloc {
                        kind: AllocKind::FrozenGc,
                        value,
                    },
                    span,
                );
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

    /// Rust's `*e`, which is written `e.*` (S39): reported, then read as
    /// the dereference it means. Called at the `*`.
    fn prefix_deref(&mut self, start: u32, r: Restrictions) -> ExprId {
        let star = self.bump().span;
        let mark = self.diagnostics.len();
        let operand = self.unary(r);
        let node = self.ast.expr(operand);
        if !matches!(node.kind, ExprKind::Error) {
            let fix = self.deref_fix(star, operand);
            // Before what the operand reported, so that applying every fix
            // closes the operand before this one's `.*` follows it.
            self.diagnostics
                .insert(mark, ParseError::PrefixDeref { span: star, fix });
        }
        let span = self.span_from(start);
        let kind = ExprKind::Unary {
            op: UnaryOp::Deref,
            operand,
        };
        self.ast.alloc_expr(kind, span)
    }

    /// The edits that turn the `*` at `star` and its `operand` into
    /// `operand.*`.
    fn deref_fix(&self, star: Span, operand: ExprId) -> Fix {
        let span = self.ast.expr(operand).span;
        let wrap = !self.takes_postfix(operand);
        let removed = Span {
            start: star.start,
            end: self.after_space(star.end),
        };
        // `&mut*p` must not become `&mutp.*`.
        let joins_words = !wrap
            && removed.end == star.end
            && self.source[..star.start as usize]
                .last()
                .is_some_and(|&b| b == b'_' || b.is_ascii_alphanumeric());
        let removal = Edit::replace(removed, if joins_words { " " } else { "" });
        Fix::many(if wrap {
            vec![
                removal,
                Edit::insert(span.start, "("),
                Edit::insert(span.end, ").*"),
            ]
        } else {
            vec![removal, Edit::insert(span.end, ".*")]
        })
    }

    /// True if a `.*` written after `id` applies to all of it. Not so after
    /// another prefix operator, whose operand would take it, nor after a
    /// number, which would read the `.` as its own.
    fn takes_postfix(&self, id: ExprId) -> bool {
        match self.ast.expr(id).kind {
            ExprKind::Unary { op, .. } => op == UnaryOp::Deref,
            ExprKind::Lit(kind) => !matches!(kind, LitKind::Int | LitKind::Float),
            ExprKind::Alloc { .. }
            | ExprKind::GcRef { .. }
            | ExprKind::Range { .. }
            | ExprKind::Closure(_)
            | ExprKind::Return(_)
            | ExprKind::Break { .. }
            | ExprKind::Let { .. }
            | ExprKind::Type(_) => false,
            _ => true,
        }
    }

    /// Calls, indexing, fields, tuple indices, `.*` and `?` after `lhs`.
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
                TokenKind::DotStar => {
                    self.bump();
                    let span = self.span_from(start);
                    let kind = ExprKind::Unary {
                        op: UnaryOp::Deref,
                        operand: lhs,
                    };
                    self.ast.alloc_expr(kind, span)
                }
                TokenKind::Question => {
                    self.bump();
                    let span = self.span_from(start);
                    self.ast.alloc_expr(ExprKind::Try(lhs), span)
                }
                // `Vec(i32)::[1, 2]` and `Map(K, V)::{ .. }`: an
                // initializer on a type a call builds (Q27.3).
                TokenKind::PathSep
                    if matches!(self.nth(1), TokenKind::LBracket | TokenKind::LBrace)
                        && self.is_path_call(lhs) =>
                {
                    self.bump();
                    if self.at(TokenKind::LBracket) {
                        self.list_init(lhs, start)
                    } else {
                        self.object_init(lhs, start)
                    }
                }
                _ => return lhs,
            };
        }
    }

    /// True if `expr` calls a path, as `Vec(i32)` does.
    fn is_path_call(&self, expr: ExprId) -> bool {
        matches!(
            self.ast.expr(expr).kind,
            ExprKind::Call { callee, .. } if matches!(self.ast.expr(callee).kind, ExprKind::Path(_))
        )
    }

    /// `(args)`, at the `(`.
    fn call_args(&mut self) -> crate::ast::List<ExprId> {
        let open = self.bump().span;
        let args = self.comma_list(TokenKind::RParen, |p| Some(p.expr()));
        self.close(Delimiter::Paren, open);
        args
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
        if let Some(name) = self.name() {
            if self.at_angle_arguments() {
                self.skip_angle_arguments();
            }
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
