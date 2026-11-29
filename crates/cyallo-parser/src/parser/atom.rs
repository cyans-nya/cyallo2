//! Expression atoms: literals, paths, `Type{ .. }` and `.{ .. }`, tuples,
//! arrays, and the dispatch to the control-flow forms.

use cyallo_lexer::syntax::KEYWORDS;
use cyallo_lexer::{Symbol, TokenKind};

use super::{Parser, Restrictions};
use crate::ast::{
    ExprId, ExprKind, FieldInit, LitKind, LiteralRest, Path, PathSegment, Safety, SegmentName,
};
use crate::error::{Delimiter, Expected, ParseError};

/// The literal kind of a token, or `None` if it is not a literal.
pub(crate) fn lit_kind(kind: TokenKind) -> Option<LitKind> {
    let lit = match kind {
        TokenKind::Int => LitKind::Int,
        TokenKind::Float => LitKind::Float,
        TokenKind::Str => LitKind::Str,
        TokenKind::ByteStr => LitKind::ByteStr,
        TokenKind::Char => LitKind::Char,
        TokenKind::Byte => LitKind::Byte,
        TokenKind::KwTrue => LitKind::Bool(true),
        TokenKind::KwFalse => LitKind::Bool(false),
        _ => return None,
    };
    Some(lit)
}

/// The symbol of a keyword: the interner seeds keyword `i` as symbol `i`.
fn keyword_symbol(kind: TokenKind) -> Option<Symbol> {
    let index = KEYWORDS.iter().position(|&(_, k)| k == kind)?;
    u32::try_from(index).ok().map(Symbol)
}

/// True if `kind` can start a path.
pub(crate) fn starts_path(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident
            | TokenKind::KwSelfValue
            | TokenKind::KwSelfType
            | TokenKind::KwSuper
            | TokenKind::KwCrate
    )
}

impl Parser<'_> {
    /// An expression atom, before any postfix operator.
    pub(crate) fn atom(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        let kind = self.kind();
        if let Some(lit) = lit_kind(kind) {
            let span = self.bump().span;
            return self.ast.alloc_expr(ExprKind::Lit(lit), span);
        }
        match kind {
            _ if starts_path(kind) => self.path_expr(r),
            TokenKind::Underscore => {
                let span = self.bump().span;
                self.ast.alloc_expr(ExprKind::Underscore, span)
            }
            TokenKind::LParen => self.paren_or_tuple(),
            TokenKind::LBracket => self.array(),
            TokenKind::DotBrace => {
                let open = self.bump().span;
                let (fields, rest) = self.literal_fields(Delimiter::DotBrace, open);
                let span = self.span_from(start);
                self.ast
                    .alloc_expr(ExprKind::AnonLiteral { fields, rest }, span)
            }
            TokenKind::LBrace => self.block(None, Safety::Safe, start),
            TokenKind::KwUnsafe => {
                self.bump();
                if self.at(TokenKind::LBrace) {
                    return self.block(None, Safety::Unsafe, start);
                }
                self.expected(Expected::Token(TokenKind::LBrace));
                self.error_expr(start)
            }
            TokenKind::Lifetime => self.labeled(),
            TokenKind::KwIf => self.if_expr(),
            TokenKind::KwMatch => self.match_expr(),
            TokenKind::KwLoop | TokenKind::KwWhile | TokenKind::KwFor => {
                self.loop_expr(None, start)
            }
            TokenKind::KwBreak | TokenKind::KwContinue | TokenKind::KwReturn => self.jump(r),
            TokenKind::KwFn | TokenKind::KwProc => self.closure_or_routine_type(r),
            TokenKind::Or | TokenKind::OrOr => self.closure_without_kind(r),
            TokenKind::KwLet => self.let_expr(r),
            // PROVISIONAL: a type in expression position, as the value of a
            // type-building `fn` (`fn List(..) -> type { record { .. } }`).
            // Only words that start nothing but a type lead here; `gc T`,
            // `&T`, `[T; N]`, `(A, B)` and paths parse as the expression of
            // the same shape, for a later stage to read as a type.
            TokenKind::KwRecord
            | TokenKind::KwObject
            | TokenKind::KwDynamic
            | TokenKind::KwDyn
            | TokenKind::KwWeak
            | TokenKind::KwPinned
            | TokenKind::KwIndirect
            | TokenKind::KwEnum
            | TokenKind::KwTrait => {
                let ty = self.ty();
                let span = self.span_from(start);
                self.ast.alloc_expr(ExprKind::Type(ty), span)
            }
            // The lexer already reported this token.
            TokenKind::Error => {
                self.bump();
                self.error_expr(start)
            }
            _ => {
                self.expected(Expected::Expression);
                self.skip_unexpected();
                self.error_expr(start)
            }
        }
    }

    /// A path, at a token for which [`starts_path`] holds.
    ///
    /// `crate`, `self` and `Self` may only come first, and `super` only
    /// after other `super` or `self` segments, as in Rust.
    pub(crate) fn path(&mut self) -> Path {
        self.path_with(false)
    }

    /// A path in a `use` tree: like [`Self::path`], but it stops before a
    /// `::` that a `*` or `{` follows.
    pub(crate) fn use_path(&mut self) -> Path {
        self.path_with(true)
    }

    /// See [`Self::path`] and [`Self::use_path`].
    fn path_with(&mut self, stop_before_use_suffix: bool) -> Path {
        let start = self.start();
        let mut segments = Vec::new();
        let mut may_take_super = true;
        loop {
            let tok = self.nth_tok(0);
            let first = segments.is_empty();
            let name = match tok.kind {
                TokenKind::Ident => tok.symbol.map(SegmentName::Ident),
                TokenKind::KwSuper if may_take_super => Some(SegmentName::Super),
                TokenKind::KwSelfValue if first => Some(SegmentName::SelfValue),
                TokenKind::KwSelfType if first => Some(SegmentName::SelfType),
                TokenKind::KwCrate if first => Some(SegmentName::Crate),
                // PROVISIONAL: after `::`, a keyword is a plain name, so the
                // paths the docs use, such as `std::gc::pin` (S14), parse.
                // Rust would need a raw identifier, `r#gc`.
                kind if !first && kind.is_keyword() => keyword_symbol(kind).map(SegmentName::Ident),
                _ => None,
            };
            let Some(name) = name else {
                self.expected(Expected::Identifier);
                break;
            };
            self.bump();
            may_take_super = matches!(name, SegmentName::Super | SegmentName::SelfValue);
            segments.push(PathSegment {
                name,
                span: tok.span,
            });
            let use_suffix = matches!(self.nth(1), TokenKind::Star | TokenKind::LBrace);
            if stop_before_use_suffix && self.at(TokenKind::PathSep) && use_suffix {
                break;
            }
            // `::[` starts explicit `const` arguments (S4), not a segment.
            if self.at(TokenKind::PathSep) && self.nth(1) == TokenKind::LBracket {
                break;
            }
            if !self.eat(TokenKind::PathSep) {
                break;
            }
        }
        let span = self.span_from(start);
        Path {
            segments: self.ast.alloc_list(segments),
            span,
        }
    }

    /// A path, `Path{ .. }` where a literal is allowed, `path::[args]`
    /// (S4), or `world { .. }` (S29).
    fn path_expr(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        // `world` is a contextual word: `world {` starts a world, and
        // `world` is an ordinary name everywhere else.
        if self.at_word(b"world") && self.nth(1) == TokenKind::LBrace {
            let kind = self.world_type();
            let span = self.span_from(start);
            let ty = self.ast.alloc_type(kind, span);
            return self.ast.alloc_expr(ExprKind::Type(ty), span);
        }
        let path = self.path();
        // PROVISIONAL: `Path {` is a typed literal except in the head of
        // `if`, `while`, `match` and `for`, as in Rust; so `if x == T{..} {`
        // needs parentheses around `T{..}`. `.{` is never ambiguous.
        if !r.no_struct && self.at(TokenKind::LBrace) {
            let open = self.bump().span;
            let (fields, rest) = self.literal_fields(Delimiter::Brace, open);
            let span = self.span_from(start);
            return self
                .ast
                .alloc_expr(ExprKind::TypedLiteral { path, fields, rest }, span);
        }
        let target = self.ast.alloc_expr(ExprKind::Path(path), path.span);
        if self.at(TokenKind::PathSep) && self.nth(1) == TokenKind::LBracket {
            self.bump();
            let args = self.bracket_args();
            let span = self.span_from(start);
            return self
                .ast
                .alloc_expr(ExprKind::Instantiate { target, args }, span);
        }
        target
    }

    /// The fields of a literal and its closer, after `{` or `.{`:
    /// `a: 1, b, ..base`.
    fn literal_fields(
        &mut self,
        delimiter: Delimiter,
        open: cyallo_lexer::Span,
    ) -> (crate::ast::List<FieldInit>, Option<LiteralRest>) {
        let mut rest = None;
        let fields = self.comma_list(TokenKind::RBrace, |p| {
            if rest.is_some() {
                // Fields after `..`: report once at the first of them.
                p.expected(Expected::Token(TokenKind::RBrace));
                p.skip_until(&[TokenKind::Comma]);
                return None;
            }
            let start = p.start();
            if p.eat(TokenKind::DotDot) {
                let base = (!p.at(TokenKind::RBrace) && !p.at(TokenKind::Comma)).then(|| p.expr());
                rest = Some(LiteralRest {
                    base,
                    span: p.span_from(start),
                });
                return None;
            }
            let Some(name) = p.expect_ident() else {
                p.skip_until(&[TokenKind::Comma]);
                return None;
            };
            let value = p.eat(TokenKind::Colon).then(|| p.expr());
            Some(FieldInit {
                name,
                value,
                span: p.span_from(start),
            })
        });
        self.close(delimiter, open);
        (self.ast.alloc_list(fields), rest)
    }

    /// `()`, `(e)`, `(a,)` or `(a, b)`.
    fn paren_or_tuple(&mut self) -> ExprId {
        let start = self.start();
        let open = self.bump().span;
        if self.eat(TokenKind::RParen) {
            let span = self.span_from(start);
            return self
                .ast
                .alloc_expr(ExprKind::Tuple(crate::ast::List::EMPTY), span);
        }
        let first = self.expr();
        if self.eat(TokenKind::RParen) {
            let span = self.span_from(start);
            return self.ast.alloc_expr(ExprKind::Paren(first), span);
        }
        let mut elems = vec![first];
        if self.eat(TokenKind::Comma) {
            elems.extend(self.comma_list(TokenKind::RParen, |p| Some(p.expr())));
        }
        self.close(Delimiter::Paren, open);
        let span = self.span_from(start);
        let elems = self.ast.alloc_list(elems);
        self.ast.alloc_expr(ExprKind::Tuple(elems), span)
    }

    /// `[a, b]` or `[value; count]`.
    fn array(&mut self) -> ExprId {
        let start = self.start();
        let open = self.bump().span;
        if self.eat(TokenKind::RBracket) {
            let span = self.span_from(start);
            return self
                .ast
                .alloc_expr(ExprKind::Array(crate::ast::List::EMPTY), span);
        }
        let first = self.expr();
        if self.eat(TokenKind::Semi) {
            let count = self.expr();
            self.close(Delimiter::Bracket, open);
            let span = self.span_from(start);
            return self.ast.alloc_expr(
                ExprKind::Repeat {
                    value: first,
                    count,
                },
                span,
            );
        }
        let mut elems = vec![first];
        if self.eat(TokenKind::Comma) {
            elems.extend(self.comma_list(TokenKind::RBracket, |p| Some(p.expr())));
        }
        self.close(Delimiter::Bracket, open);
        let span = self.span_from(start);
        let elems = self.ast.alloc_list(elems);
        self.ast.alloc_expr(ExprKind::Array(elems), span)
    }

    /// `let pat = scrutinee`, allowed only in a condition.
    fn let_expr(&mut self, r: Restrictions) -> ExprId {
        let start = self.start();
        self.bump();
        let pat = self.pat_top();
        self.expect(TokenKind::Eq);
        // As in Rust, the scrutinee stops before `&&` and `||`, so that
        // `let` conditions can be chained with `&&`.
        let scrutinee = self.expr_bp(super::prec::Prec::Compare, r.without_let());
        let span = self.span_from(start);
        if !r.allow_let {
            self.diagnostics
                .push(ParseError::LetOutsideCondition { span });
        }
        self.ast.alloc_expr(ExprKind::Let { pat, scrutinee }, span)
    }
}
