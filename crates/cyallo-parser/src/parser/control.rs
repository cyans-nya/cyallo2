//! Control flow and closures: `if`, `match`, loops, labels, `break`,
//! `continue`, `return`, and `fn` / `proc` closures. Blocks are in
//! `stmt.rs`.

use cyallo_lexer::{Span, TokenKind};

use super::prec::Infix;
use super::{Parser, Pure, Restrictions};
use crate::ast::{
    Capture, CaptureMode, CaptureTarget, Closure, ClosureKind, ClosureParam, ExprId, ExprKind,
    IfArm, Label, List, MatchArm, Safety,
};
use crate::error::{Delimiter, Edit, Expected, Fix, ParseError};

impl Parser<'_> {
    /// A block where one is required, or an `Error` node if there is none.
    pub(crate) fn required_block(&mut self) -> ExprId {
        let start = self.start();
        if self.at(TokenKind::LBrace) {
            return self.block(None, Safety::Safe, start);
        }
        self.expected(Expected::Block);
        self.error_expr(start)
    }

    /// `if cond { .. }`, with `else if` and `else` arms. The arms are read
    /// in a loop into one node, so a long chain does not deepen the tree.
    pub(crate) fn if_expr(&mut self) -> ExprId {
        let start = self.start();
        let mut arms = Vec::new();
        let mut otherwise = None;
        loop {
            let arm_start = self.start();
            // The `if`.
            self.bump();
            let cond = self.expr_with(Restrictions::CONDITION);
            let then = self.required_block();
            arms.push(IfArm {
                cond,
                then,
                span: self.span_from(arm_start),
            });
            if !self.eat(TokenKind::KwElse) {
                break;
            }
            if !self.at(TokenKind::KwIf) {
                otherwise = Some(self.required_block());
                break;
            }
        }
        let arms = self.ast.alloc_list(arms);
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::If { arms, otherwise }, span)
    }

    /// `match scrutinee { pat if guard => body, .. }`.
    pub(crate) fn match_expr(&mut self) -> ExprId {
        let start = self.start();
        self.bump();
        let scrutinee = self.expr_with(Restrictions::NO_STRUCT);
        let mut arms = Vec::new();
        if self.at(TokenKind::LBrace) {
            let open = self.bump().span;
            while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                let before = self.pos;
                arms.push(self.match_arm());
                if self.pos == before {
                    break;
                }
            }
            self.close(Delimiter::Brace, open);
        } else {
            self.expected(Expected::Token(TokenKind::LBrace));
        }
        let span = self.span_from(start);
        let arms = self.ast.alloc_list(arms);
        self.ast
            .alloc_expr(ExprKind::Match { scrutinee, arms }, span)
    }

    /// One arm and the `,` after it. The comma may be left out after a
    /// body that ends with a block, and after the last arm.
    fn match_arm(&mut self) -> MatchArm {
        let start = self.start();
        let pat = self.pat_top();
        let guard = self
            .eat(TokenKind::KwIf)
            .then(|| self.expr_with(Restrictions::GUARD));
        let body = if self.expect(TokenKind::FatArrow) {
            self.arm_body()
        } else {
            self.skip_until(&[TokenKind::Comma]);
            self.error_expr(self.start())
        };
        let span = self.span_from(start);
        let needs_comma =
            !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) && !self.ends_with_block(body);
        if !self.eat(TokenKind::Comma) && needs_comma {
            self.expected(Expected::Token(TokenKind::Comma));
            self.skip_until(&[TokenKind::Comma]);
            self.eat(TokenKind::Comma);
        }
        MatchArm {
            pat,
            guard,
            body,
            span,
        }
    }

    /// An arm's body. As in Rust, one that starts with a block-like
    /// expression ends after it, so the next arm's pattern is not taken as
    /// a call, an index or an operator on it.
    fn arm_body(&mut self) -> ExprId {
        if !self.starts_block_like() {
            return self.expr();
        }
        // Reached without passing through `unary`: the level is counted here.
        let start = self.start();
        if !self.enter() {
            return self.error_expr(start);
        }
        let (body, _) = self.stmt_expr(start);
        self.leave();
        body
    }

    /// True for expressions that end with a block of their own, after
    /// which a match arm needs no comma.
    pub(crate) fn ends_with_block(&self, id: ExprId) -> bool {
        matches!(
            self.ast.expr(id).kind,
            ExprKind::Block { .. }
                | ExprKind::If { .. }
                | ExprKind::Match { .. }
                | ExprKind::Loop { .. }
                | ExprKind::While { .. }
                | ExprKind::For { .. }
        )
    }

    /// `'label:` before a loop or a block.
    pub(crate) fn labeled(&mut self) -> ExprId {
        let start = self.start();
        let label = Label {
            span: self.bump().span,
        };
        if !self.expect(TokenKind::Colon) {
            return self.error_expr(start);
        }
        match self.kind() {
            TokenKind::KwLoop | TokenKind::KwWhile | TokenKind::KwFor => {
                self.loop_expr(Some(label), start)
            }
            TokenKind::LBrace => self.block(Some(label), Safety::Safe, start),
            _ => {
                self.expected(Expected::LabeledExpression);
                self.error_expr(start)
            }
        }
    }

    /// `loop`, `while` or `for`, at the keyword.
    pub(crate) fn loop_expr(&mut self, label: Option<Label>, start: u32) -> ExprId {
        let keyword = self.bump().kind;
        let kind = match keyword {
            TokenKind::KwWhile => {
                let cond = self.expr_with(Restrictions::CONDITION);
                let body = self.required_block();
                ExprKind::While { label, cond, body }
            }
            TokenKind::KwFor => {
                let pat = self.pat_top();
                self.expect(TokenKind::KwIn);
                let iter = self.expr_with(Restrictions::NO_STRUCT);
                let body = self.required_block();
                ExprKind::For {
                    label,
                    pat,
                    iter,
                    body,
                }
            }
            _ => {
                let body = self.required_block();
                ExprKind::Loop { label, body }
            }
        };
        let span = self.span_from(start);
        self.ast.alloc_expr(kind, span)
    }

    /// `break 'label value`, `continue 'label` or `return value`.
    pub(crate) fn jump(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        let keyword = self.bump().kind;
        let label = if keyword != TokenKind::KwReturn && self.at(TokenKind::Lifetime) {
            Some(Label {
                span: self.bump().span,
            })
        } else {
            None
        };
        let value_r = r.without_let();
        let kind = match keyword {
            TokenKind::KwContinue => ExprKind::Continue { label },
            TokenKind::KwBreak => {
                let value = self
                    .can_begin_expr(value_r)
                    .then(|| self.expr_with(value_r));
                ExprKind::Break { label, value }
            }
            _ => {
                let value = self
                    .can_begin_expr(value_r)
                    .then(|| self.expr_with(value_r));
                ExprKind::Return(value)
            }
        };
        let valueless = matches!(
            kind,
            ExprKind::Continue { .. }
                | ExprKind::Break { value: None, .. }
                | ExprKind::Return(None)
        );
        // Q24, parser 14: nothing can come of `return + 1`; it is a typo.
        if valueless
            && matches!(
                super::prec::infix(self.kind()),
                Some((Infix::Binary(_) | Infix::Assign(_) | Infix::Cast(_), _))
            )
        {
            self.diagnostics.push(ParseError::OperatorAfterJump {
                jump: keyword,
                span: self.span(),
            });
        }
        let span = self.span_from(start);
        self.ast.alloc_expr(kind, span)
    }

    /// At `fn` or `proc`: a closure, or a routine type `fn(..) -> T` used as
    /// a value.
    pub(crate) fn closure_or_routine_type(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        if self.nth(1) == TokenKind::LParen {
            let ty = self.ty();
            let span = self.span_from(start);
            return self.ast.alloc_expr(ExprKind::Type(ty), span);
        }
        self.closure_from(start, false, r)
    }

    /// At `unsafe` before `fn` or `proc` and closure parameters: `unsafe
    /// proc [..] |x| ..` (Q17.7). `unsafe fn` is reported, as for an item,
    /// and read as a `fn` closure.
    pub(crate) fn unsafe_closure(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        let word = self.bump().span;
        if self.at(TokenKind::KwFn) {
            self.diagnostics.push(ParseError::UnsafeFn {
                span: word,
                fix: Fix::one(Edit::replace(self.span(), "proc")),
            });
            return self.closure_from(start, false, r);
        }
        self.closure_from(start, true, r)
    }

    /// The closure at `fn` or `proc`, which began at `start`, `unsafe` if
    /// `unsafe` came first.
    fn closure_from(&mut self, start: u32, unsafe_proc: bool, r: Restrictions) -> ExprId {
        let word = self.bump();
        let kind = match (word.kind, unsafe_proc) {
            (TokenKind::KwFn, _) => ClosureKind::Fn,
            (_, true) => ClosureKind::UnsafeProc,
            (_, false) => ClosureKind::Proc,
        };
        let captures = self.captures(kind, word.span);
        let pure = (kind == ClosureKind::Fn).then_some(Pure::Fn { keyword: None });
        match self.within(pure, |p| p.closure_rest(kind, captures, r)) {
            Some(closure) => {
                let span = self.span_from(start);
                self.ast.alloc_expr(ExprKind::Closure(closure), span)
            }
            None => self.error_expr(start),
        }
    }

    /// `|x| e` with neither `fn` nor `proc`: reported, parsed, and left as
    /// an `Error` node.
    pub(crate) fn closure_without_kind(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        self.error(ParseError::ClosureWithoutKind {
            span: self.span(),
            fix: Fix::one(Edit::insert(start, "fn ")),
        });
        // Parsed only to skip it as a whole.
        let _ = self.closure_rest(ClosureKind::Fn, None, r);
        self.error_expr(start)
    }

    /// The capture list after `fn` or `proc` (the `keyword`), if the
    /// closure kind needs one.
    fn captures(&mut self, kind: ClosureKind, keyword: Span) -> Option<List<Capture>> {
        if !self.at(TokenKind::LBracket) {
            if kind != ClosureKind::Fn {
                self.error(ParseError::ProcWithoutCaptures {
                    span: self.span(),
                    fix: Fix::one(Edit::insert(keyword.end, " []")),
                });
            }
            return None;
        }
        let start = self.start();
        let open = self.bump().span;
        let captures = self.comma_list(TokenKind::RBracket, Self::capture);
        self.close(Delimiter::Bracket, open);
        match kind {
            ClosureKind::Proc | ClosureKind::UnsafeProc => Some(self.ast.alloc_list(captures)),
            ClosureKind::Fn => {
                let span = self.span_from(start);
                self.diagnostics.push(ParseError::FnWithCaptures {
                    span,
                    fix: Fix::one(Edit::replace(keyword, "proc")),
                });
                None
            }
        }
    }

    /// One capture: `x`, `&x`, `&mut x` or `weak x`, or the same with `self`.
    fn capture(&mut self) -> Option<Capture> {
        let start = self.start();
        let mode = if self.eat(TokenKind::And) {
            if self.eat(TokenKind::KwMut) {
                CaptureMode::RefMut
            } else {
                CaptureMode::Ref
            }
        } else if self.eat(TokenKind::KwWeak) {
            CaptureMode::Weak
        } else {
            CaptureMode::Value
        };
        let target = if self.eat(TokenKind::KwSelfValue) {
            CaptureTarget::SelfValue
        } else if let Some(ident) = self.ident() {
            CaptureTarget::Ident(ident.name)
        } else {
            self.expected(Expected::CaptureTarget);
            self.skip_until(&[TokenKind::Comma]);
            return None;
        };
        Some(Capture {
            mode,
            target,
            span: self.span_from(start),
        })
    }

    /// Parameters, return type and body, after the kind and captures.
    fn closure_rest(
        &mut self,
        kind: ClosureKind,
        captures: Option<List<Capture>>,
        r: Restrictions,
    ) -> Option<Closure> {
        let params = self.closure_params()?;
        let ret = self.eat(TokenKind::Arrow).then(|| self.ty());
        // Decided (Q24, parser 4): as in Rust, a closure body reaches as far right as an
        // expression can, so `fn |x| x + 1` is `fn |x| (x + 1)`, and
        // `a + fn |x| x` is allowed.
        let needs_block = ret.is_some() && !self.at(TokenKind::LBrace);
        let error_at = self.span();
        let body = self.expr_with(r.without_let());
        if needs_block {
            let body_span = self.ast.expr(body).span;
            self.diagnostics.push(ParseError::ClosureReturnNeedsBlock {
                span: error_at,
                fix: Fix::many(vec![
                    Edit::insert(body_span.start, "{ "),
                    Edit::insert(body_span.end, " }"),
                ]),
            });
        }
        Some(Closure {
            kind,
            captures,
            params,
            ret,
            body,
        })
    }

    /// `||` or `|p, q: T|`.
    fn closure_params(&mut self) -> Option<List<ClosureParam>> {
        if self.eat(TokenKind::OrOr) {
            return Some(List::EMPTY);
        }
        if !self.at(TokenKind::Or) {
            self.expected(Expected::ClosureParams);
            return None;
        }
        let open = self.bump().span;
        let params = self.comma_list(TokenKind::Or, |p| {
            let start = p.start();
            let pat = p.pat_no_alt();
            let ty = p.eat(TokenKind::Colon).then(|| p.ty());
            Some(ClosureParam {
                pat,
                ty,
                span: p.span_from(start),
            })
        });
        self.close(Delimiter::Bar, open);
        Some(self.ast.alloc_list(params))
    }
}
