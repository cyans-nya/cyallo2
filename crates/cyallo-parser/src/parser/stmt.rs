//! Blocks and statements (step 2; S1, S2, S21, S25): `{ stmts tail }`,
//! `unsafe { .. }`, `let .. else`, expression statements and `;`.
//!
//! After a broken statement the parser resynchronizes: it skips, keeping
//! brackets balanced, past the next `;`, or up to a `}` or a token that
//! starts a statement of its own (`let`, an item).
//!
//! An item inside a block is a statement too; `item.rs` parses it.

use cyallo_lexer::TokenKind;

use super::{Parser, Restrictions};
use crate::ast::{BinaryOp, ExprId, ExprKind, Label, List, Safety, StmtId, StmtKind};
use crate::error::{Delimiter, Edit, Expected, Fix, ItemContext, ParseError};

/// One parsed piece of a block body.
enum Piece {
    /// A statement.
    Stmt(StmtId),
    /// The last expression, without `;`: the block's value.
    Tail(ExprId),
}

impl Parser<'_> {
    /// A block, at its `{`.
    pub(crate) fn block(&mut self, label: Option<Label>, safety: Safety, start: u32) -> ExprId {
        if !self.enter() {
            return self.error_expr(start);
        }
        let open = self.bump().span;
        let (stmts, tail) = self.block_contents();
        self.close(Delimiter::Brace, open);
        self.leave();
        let span = self.span_from(start);
        self.ast.alloc_expr(
            ExprKind::Block {
                label,
                safety,
                stmts,
                tail,
            },
            span,
        )
    }

    /// The statements of a block without its braces, up to the end of
    /// input, as one unlabeled block.
    pub(crate) fn block_body(&mut self) -> ExprId {
        let start = self.start();
        let (stmts, tail) = self.block_contents();
        let span = self.span_from(start);
        self.ast.alloc_expr(
            ExprKind::Block {
                label: None,
                safety: Safety::Safe,
                stmts,
                tail,
            },
            span,
        )
    }

    /// True at a token that ends a block body: `}`, the end of input, or a
    /// stray `)` or `]`, which an enclosing rule reports.
    fn at_body_end(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket | TokenKind::Eof
        )
    }

    /// Statements and the tail, up to [`Self::at_body_end`].
    fn block_contents(&mut self) -> (List<StmtId>, Option<ExprId>) {
        let stmts = self.ast.list_mark();
        let mut tail = None;
        while !self.at_body_end() {
            let before = self.pos;
            match self.stmt() {
                Piece::Stmt(id) => self.ast.list_push(id),
                Piece::Tail(expr) => {
                    tail = Some(expr);
                    break;
                }
            }
            if self.pos == before {
                break;
            }
        }
        (self.ast.list_finish(stmts), tail)
    }

    /// One statement, or the tail.
    fn stmt(&mut self) -> Piece {
        let start = self.start();
        match self.kind() {
            TokenKind::Semi => {
                let span = self.bump().span;
                Piece::Stmt(self.ast.alloc_stmt(StmtKind::Empty, span))
            }
            TokenKind::KwLet => self.let_stmt(start),
            _ if self.at_item_start() => self.item_stmt(start),
            _ if self.at_struct() => {
                self.rust_struct();
                let span = self.span_from(start);
                Piece::Stmt(self.ast.alloc_stmt(StmtKind::Empty, span))
            }
            _ => self.expr_stmt(start),
        }
    }

    /// `let pat: T = init else { .. };`.
    fn let_stmt(&mut self, start: u32) -> Piece {
        self.bump();
        let pat = self.pat_top();
        let ty = self.eat(TokenKind::Colon).then(|| self.ty());
        let init = self.eat(TokenKind::Eq).then(|| self.expr());
        let otherwise = match init {
            Some(init) if self.at(TokenKind::KwElse) => {
                self.check_let_else(init);
                self.bump();
                Some(self.required_block())
            }
            _ => None,
        };
        if !self.eat(TokenKind::Semi) {
            self.expected(Expected::Token(TokenKind::Semi));
            self.resync();
        }
        let span = self.span_from(start);
        Piece::Stmt(self.ast.alloc_stmt(
            StmtKind::Let {
                pat,
                ty,
                init,
                otherwise,
            },
            span,
        ))
    }

    /// Rust's two rules for the value before `else` in `let .. else`, at
    /// the `else`: it may not end with `}`, and may not be `&&` or `||`.
    fn check_let_else(&mut self, init: ExprId) {
        let span = self.span();
        let value = self.ast.expr(init).span;
        let fix = Fix::many(vec![
            Edit::insert(value.start, "("),
            Edit::insert(value.end, ")"),
        ]);
        if self.prev_kind() == Some(TokenKind::RBrace) {
            self.error(ParseError::LetElseAfterBrace { span, fix });
        } else if self.is_lazy_boolean(init) {
            self.error(ParseError::LetElseAfterLazyBoolean { span, fix });
        }
    }

    /// True if `id` is a `&&` or `||` run written without parentheses. A
    /// run's operators share a level, so the first one tells.
    fn is_lazy_boolean(&self, id: ExprId) -> bool {
        let ExprKind::Binary { rest, .. } = self.ast.expr(id).kind else {
            return false;
        };
        self.ast
            .list(rest)
            .first()
            .is_some_and(|term| matches!(term.op, BinaryOp::And | BinaryOp::Or))
    }

    /// An expression statement, or the tail.
    fn expr_stmt(&mut self, start: u32) -> Piece {
        let (expr, block_like) = self.stmt_expr(start);
        let semi = self.eat(TokenKind::Semi);
        if !semi && self.at_body_end() {
            return Piece::Tail(expr);
        }
        if !semi && !block_like {
            self.expected(Expected::Token(TokenKind::Semi));
            self.resync();
        }
        let span = self.span_from(start);
        Piece::Stmt(self.ast.alloc_stmt(StmtKind::Expr { expr, semi }, span))
    }

    /// The expression of a statement. Returns it, and whether it is a
    /// block-like expression standing alone, which needs no `;`.
    ///
    /// As in Rust, a statement that starts with a block-like expression
    /// (`if`, `match`, a loop, a block) ends after it, so `{ a } - 1` is two
    /// statements. Only `.` (also in `.*`) and `?` continue it, as in
    /// `match x { .. }.f()`; then it is an ordinary expression again.
    ///
    /// A `match` arm's body follows the same rule.
    pub(crate) fn stmt_expr(&mut self, start: u32) -> (ExprId, bool) {
        if !self.starts_block_like() {
            return (self.expr(), false);
        }
        let head = self.atom(Restrictions::NONE);
        let block_like = self.ends_with_block(head);
        let continues = matches!(
            self.kind(),
            TokenKind::Dot | TokenKind::DotStar | TokenKind::Question
        );
        if block_like && !continues {
            return (head, true);
        }
        let expr = self.postfix(head, start);
        let expr = self.infix_loop(expr, start, super::prec::Prec::Lowest, Restrictions::NONE);
        (expr, false)
    }

    /// True at a token that starts a block-like expression.
    pub(crate) fn starts_block_like(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::LBrace
                | TokenKind::KwIf
                | TokenKind::KwMatch
                | TokenKind::KwLoop
                | TokenKind::KwWhile
                | TokenKind::KwFor
                | TokenKind::KwUnsafe
                | TokenKind::Lifetime
        )
    }

    /// An item inside a block (step 3).
    fn item_stmt(&mut self, start: u32) -> Piece {
        let item = self.item(ItemContext::Block);
        let span = self.span_from(start);
        Piece::Stmt(self.ast.alloc_stmt(StmtKind::Item(item), span))
    }

    /// Statement-level recovery: skips, keeping brackets balanced, past the
    /// next `;`, or up to an unmatched closer, the end, `let`, or an item.
    fn resync(&mut self) {
        let mut depth = 0_usize;
        loop {
            match self.kind() {
                TokenKind::Eof => return,
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::DotBrace => {
                    depth += 1;
                }
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                }
                TokenKind::Semi if depth == 0 => {
                    self.bump();
                    return;
                }
                TokenKind::KwLet if depth == 0 => return,
                _ if depth == 0 && self.at_item_start() => return,
                _ => {}
            }
            self.bump();
        }
    }
}
