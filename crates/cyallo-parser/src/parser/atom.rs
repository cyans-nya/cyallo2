//! Expression atoms: literals, paths, `Type{ .. }` and `.{ .. }`, tuples,
//! arrays, and the dispatch to the control-flow forms.

use cyallo_lexer::{Span, TokenKind};

use super::{Parser, Pure, Restrictions, keyword_symbol};
use crate::ast::{
    ExprId, ExprKind, FieldInit, LitKind, LiteralRest, Path, PathSegment, Safety, SegmentName,
};
use crate::error::{Delimiter, Edit, Expected, Fix, ParseError};

/// The angle brackets in one `<<` or `>>` token.
const ANGLES_IN_A_SHIFT: u32 = 2;

/// Where a path is written, which changes what may follow a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathPlace {
    /// In a `use` tree, where `::*` and `::{` end the path.
    Use,
    /// As a type, where arguments go in parentheses.
    Type,
    /// Anywhere else.
    Other,
}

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
            TokenKind::KwDelete => self.delete(),
            TokenKind::Underscore => {
                let span = self.bump().span;
                self.ast.alloc_expr(ExprKind::Underscore, span)
            }
            // The value piped into the nearest `|>`'s right side.
            TokenKind::Dollar => {
                let span = self.bump().span;
                match self.topics[self.outer_topics..].last_mut() {
                    Some(count) => *count += 1,
                    None => self.error(ParseError::TopicOutsidePipe { span }),
                }
                self.ast.alloc_expr(ExprKind::Topic, span)
            }
            // `<T as Trait>::Name` as a value, as in `const Item = ..` (S42).
            TokenKind::Lt | TokenKind::Shl => {
                let ty = self.ty();
                let span = self.span_from(start);
                self.ast.alloc_expr(ExprKind::Type(ty), span)
            }
            TokenKind::LParen => self.paren_or_tuple(),
            // `[4]u8` or `[3][4]f32` (S37): a type follows the brackets.
            TokenKind::LBracket if self.at_array_type() => {
                let ty = self.ty();
                let span = self.span_from(start);
                self.ast.alloc_expr(ExprKind::Type(ty), span)
            }
            TokenKind::LBracket => self.array(),
            TokenKind::DotBrace => {
                let open = self.bump().span;
                let (fields, rest) = self.literal_fields(Delimiter::DotBrace, open);
                let span = self.span_from(start);
                self.ast
                    .alloc_expr(ExprKind::AnonLiteral { fields, rest }, span)
            }
            TokenKind::LBrace => self.block(None, Safety::Safe, start),
            // `unsafe proc(..)` as a value, as `proc(..)` is.
            TokenKind::KwUnsafe
                if matches!(self.nth(1), TokenKind::KwFn | TokenKind::KwProc)
                    && self.nth(2) == TokenKind::LParen =>
            {
                let ty = self.ty();
                let span = self.span_from(start);
                self.ast.alloc_expr(ExprKind::Type(ty), span)
            }
            // `unsafe proc [..] |x| ..`, and `unsafe fn |x| ..`, reported.
            TokenKind::KwUnsafe if matches!(self.nth(1), TokenKind::KwFn | TokenKind::KwProc) => {
                self.unsafe_closure(r)
            }
            TokenKind::KwUnsafe => {
                let word = self.bump().span;
                if self.at(TokenKind::LBrace) {
                    match self.pure {
                        Some(Pure::Fn { keyword }) => {
                            self.diagnostics.push(ParseError::UnsafeBlockInFn {
                                span: word,
                                fix: keyword.map(|k| Fix::one(Edit::replace(k, "proc"))),
                            });
                        }
                        Some(Pure::Const) => self
                            .diagnostics
                            .push(ParseError::UnsafeBlockInConst { span: word }),
                        None => {}
                    }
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
            // Decided (Q24, parser 7): a type in expression position, as the value of a
            // type-building `fn` (`fn List(..) -> type { record { .. } }`).
            // Only words that start nothing but a type lead here, and array
            // types above; `gc T`, `&T`, `(A, B)` and paths parse as the
            // expression of the same shape, for a later stage to read as a
            // type.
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
        self.path_with(PathPlace::Other)
    }

    /// The path of a path type.
    pub(crate) fn type_path(&mut self) -> Path {
        self.path_with(PathPlace::Type)
    }

    /// A path in a `use` tree: like [`Self::path`], but it stops before a
    /// `::` that a `*` or `{` follows.
    pub(crate) fn use_path(&mut self) -> Path {
        self.path_with(PathPlace::Use)
    }

    /// See [`Self::path`] and [`Self::use_path`].
    fn path_with(&mut self, place: PathPlace) -> Path {
        let start = self.start();
        let segments = self.ast.list_mark();
        let mut may_take_super = true;
        loop {
            let tok = self.nth_tok(0);
            let first = self.ast.list_len(&segments) == 0;
            let name = match tok.kind {
                TokenKind::Ident => tok.symbol.map(SegmentName::Ident),
                TokenKind::KwSuper if may_take_super => Some(SegmentName::Super),
                TokenKind::KwSelfValue if first => Some(SegmentName::SelfValue),
                TokenKind::KwSelfType if first => Some(SegmentName::SelfType),
                TokenKind::KwCrate if first => Some(SegmentName::Crate),
                // After `::`, a keyword is a plain name (S36), so paths such
                // as `std::gc::pin` (S14) parse without `r#gc`.
                kind if !first && kind.is_keyword() => keyword_symbol(kind).map(SegmentName::Ident),
                _ => None,
            };
            let Some(name) = name else {
                self.expected(Expected::Identifier);
                break;
            };
            self.bump();
            may_take_super = matches!(name, SegmentName::Super | SegmentName::SelfValue);
            self.ast.list_push(PathSegment {
                name,
                span: tok.span,
            });
            let use_suffix = matches!(self.nth(1), TokenKind::Star | TokenKind::LBrace);
            if place == PathPlace::Use && self.at(TokenKind::PathSep) && use_suffix {
                break;
            }
            if self.at_angle_arguments() {
                if place == PathPlace::Type {
                    let sep = self.bump().span;
                    self.skip_angles(
                        |span, fix| ParseError::TypeArgumentsNotInParens { span, fix },
                        Angles::Parens,
                        Some(sep),
                    );
                } else {
                    self.skip_angle_arguments();
                }
            }
            // `::[` and `::{` start explicit arguments (S4) or an
            // initializer, not a segment.
            if self.at(TokenKind::PathSep)
                && matches!(self.nth(1), TokenKind::LBracket | TokenKind::LBrace)
            {
                break;
            }
            if !self.eat(TokenKind::PathSep) {
                break;
            }
        }
        let span = self.span_from(start);
        Path {
            segments: self.ast.list_finish(segments),
            span,
        }
    }

    /// True at `::<`, which is never valid here.
    pub(crate) fn at_angle_arguments(&self) -> bool {
        self.at(TokenKind::PathSep) && matches!(self.nth(1), TokenKind::Lt | TokenKind::Shl)
    }

    /// True at a `<` that a `>` closes, before anything that would end the
    /// construct around them.
    pub(crate) fn at_closed_angles(&self) -> bool {
        if !matches!(self.kind(), TokenKind::Lt | TokenKind::Shl) {
            return false;
        }
        let mut open = 0_u32;
        let mut groups = 0_u32;
        for n in 0.. {
            match self.nth(n) {
                TokenKind::Lt => open += 1,
                TokenKind::Shl => open += ANGLES_IN_A_SHIFT,
                TokenKind::Gt => open = open.saturating_sub(1),
                TokenKind::Shr => open = open.saturating_sub(ANGLES_IN_A_SHIFT),
                TokenKind::LParen | TokenKind::LBracket => groups += 1,
                TokenKind::RParen | TokenKind::RBracket if groups > 0 => groups -= 1,
                TokenKind::Semi if groups > 0 => {}
                TokenKind::Eof
                | TokenKind::Semi
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket => return false,
                _ => {}
            }
            if open == 0 {
                break;
            }
        }
        true
    }

    /// At `::<`: reports it and skips through the matching `>`, so that
    /// what follows is parsed as if the `::<..>` were not there.
    pub(crate) fn skip_angle_arguments(&mut self) {
        // The `::`.
        self.bump();
        self.skip_angles(
            |span, fix| ParseError::AngleBracketArguments { span, fix },
            Angles::Brackets,
            None,
        );
    }

    /// At a `<`: skips through the matching `>`, and reports the error
    /// `make` builds, with a fix that writes the outer pair as `outer` and
    /// any pair inside as parentheses, and removes `remove` (a `::` before
    /// the `<`) if given.
    pub(crate) fn skip_angles(
        &mut self,
        make: impl FnOnce(Span, Fix) -> ParseError,
        outer: Angles,
        remove: Option<Span>,
    ) {
        let at = self.pos;
        let span = self.span();
        let (open_text, close_text) = outer.texts();
        let mut edits: Vec<Edit> = remove.into_iter().map(Edit::delete).collect();
        let mut open = 0_u32;
        loop {
            let tok = self.span();
            match self.kind() {
                TokenKind::Lt => {
                    edits.push(Edit::replace(tok, if open == 0 { open_text } else { "(" }));
                    open += 1;
                }
                TokenKind::Shl => {
                    let first = if open == 0 { open_text } else { "(" };
                    edits.push(Edit::replace(tok, format!("{first}(")));
                    open += ANGLES_IN_A_SHIFT;
                }
                TokenKind::Gt => {
                    open = open.saturating_sub(1);
                    edits.push(Edit::replace(tok, if open == 0 { close_text } else { ")" }));
                }
                TokenKind::Shr => {
                    open = open.saturating_sub(ANGLES_IN_A_SHIFT);
                    let last = if open == 0 { close_text } else { ")" };
                    edits.push(Edit::replace(tok, format!("){last}")));
                }
                TokenKind::LParen | TokenKind::LBracket => {
                    self.skip_group();
                    continue;
                }
                // The `>` is missing: leave the rest to the caller.
                TokenKind::Eof
                | TokenKind::Semi
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket => break,
                _ => {}
            }
            self.bump();
            if open == 0 {
                break;
            }
        }
        // Close what is still open, where the arguments stop.
        for depth in (0..open).rev() {
            edits.push(Edit::insert(
                self.prev_end,
                if depth == 0 { close_text } else { ")" },
            ));
        }
        self.error_at(at, make(span, Fix::many(edits)));
    }

    /// A path, `Path{ .. }` where a literal is allowed, `path::[args](..)`
    /// (S4), the initializers `path::[..]` and `path::{..}`, or
    /// `world { .. }` (S29).
    /// `delete o.score` (S13): its operand is a field path, a path and
    /// then `.name`s, never a general expression, so what follows applies
    /// to the delete: `delete o.score?` is `(delete o.score)?`.
    fn delete(&mut self) -> ExprId {
        let start = self.start();
        self.bump();
        let operand_start = self.start();
        let mut place = if starts_path(self.kind()) {
            let path = self.path();
            self.ast.alloc_expr(ExprKind::Path(path), path.span)
        } else {
            self.expected(Expected::Identifier);
            self.error_expr(operand_start)
        };
        let mut fields = 0;
        while self.at(TokenKind::Dot) && self.at_name(1) {
            self.bump();
            let Some(name) = self.name() else { break };
            let span = self.span_from(operand_start);
            place = self
                .ast
                .alloc_expr(ExprKind::Field { base: place, name }, span);
            fields += 1;
        }
        if fields == 0 && !matches!(self.ast.expr(place).kind, ExprKind::Error) {
            self.diagnostics.push(ParseError::DeleteNotField {
                span: self.span_from(operand_start),
            });
        }
        let span = self.span_from(start);
        self.ast.alloc_expr(ExprKind::Delete(place), span)
    }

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
        // Decided (Q24, parser 3): `Path {` is a typed literal except in the head of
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
            // Decided by syntax: with a `(` after the `]` this instantiates
            // a generic routine and calls it, and anything else is a list.
            // To call what a list gives, put the list in parentheses.
            if self.nth_after_group(0) == Some(TokenKind::LParen) {
                let args = self.bracket_args();
                let span = self.span_from(start);
                return self
                    .ast
                    .alloc_expr(ExprKind::Instantiate { target, args }, span);
            }
            return self.list_init(target, start);
        }
        // Never ambiguous with a block, so allowed in the head of `if` and
        // the others too.
        if self.at(TokenKind::PathSep) && self.nth(1) == TokenKind::LBrace {
            self.bump();
            return self.object_init(target, start);
        }
        target
    }

    /// `{ fields }` after `target::`, at the `{`.
    pub(crate) fn object_init(&mut self, target: ExprId, start: u32) -> ExprId {
        let open = self.bump().span;
        let (fields, rest) = self.literal_fields(Delimiter::Brace, open);
        let span = self.span_from(start);
        self.ast.alloc_expr(
            ExprKind::ObjectInit {
                target,
                fields,
                rest,
            },
            span,
        )
    }

    /// `[elements]` or `[x; n]` after `target::`, at the `[`. The repeat
    /// form hands `FromList` the array `[x; n]` (Q27.5).
    pub(crate) fn list_init(&mut self, target: ExprId, start: u32) -> ExprId {
        let open = self.bump().span;
        let mut count = None;
        let elements = if self.at(TokenKind::RBracket) {
            crate::ast::List::EMPTY
        } else {
            let first = self.expr();
            if self.eat(TokenKind::Semi) {
                count = Some(self.expr());
                self.ast.list_one(first)
            } else {
                let elements = self.ast.list_mark();
                self.ast.list_push(first);
                if self.eat(TokenKind::Comma) {
                    self.comma_items(TokenKind::RBracket, |p| Some(p.expr()));
                }
                self.ast.list_finish(elements)
            }
        };
        self.close(Delimiter::Bracket, open);
        let span = self.span_from(start);
        self.ast.alloc_expr(
            ExprKind::ListInit {
                target,
                elements,
                count,
            },
            span,
        )
    }

    /// The fields of a literal and its closer, after `{` or `.{`:
    /// `a: 1, b, ..base`.
    pub(crate) fn literal_fields(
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
            // A keyword names a field only with `: value`: shorthand would
            // make it a variable.
            let name = if p.nth(1) == TokenKind::Colon {
                p.expect_name()
            } else {
                p.expect_ident()
            };
            let Some(name) = name else {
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
        (fields, rest)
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
        let elems = self.ast.list_mark();
        self.ast.list_push(first);
        if self.eat(TokenKind::Comma) {
            self.comma_items(TokenKind::RParen, |p| Some(p.expr()));
        }
        self.close(Delimiter::Paren, open);
        let span = self.span_from(start);
        let elems = self.ast.list_finish(elems);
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
        let elems = self.ast.list_mark();
        self.ast.list_push(first);
        if self.eat(TokenKind::Comma) {
            self.comma_items(TokenKind::RBracket, |p| Some(p.expr()));
        }
        self.close(Delimiter::Bracket, open);
        let span = self.span_from(start);
        let elems = self.ast.list_finish(elems);
        self.ast.alloc_expr(ExprKind::Array(elems), span)
    }

    /// `let pat = scrutinee`, allowed only in a condition or a guard.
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

/// What a fix writes `<..>` as.
#[derive(Clone, Copy)]
pub(crate) enum Angles {
    /// `(..)`: a type's arguments.
    Parens,
    /// `[..]`: explicit arguments after `::`.
    Brackets,
}

impl Angles {
    /// The opener and the closer.
    fn texts(self) -> (&'static str, &'static str) {
        match self {
            Self::Parens => ("(", ")"),
            Self::Brackets => ("[", "]"),
        }
    }
}
