//! Patterns (S23): bindings, `_`, literals, ranges, tuples, variants,
//! `Type{ .. }` and `.{ .. }`, or-patterns, `ref` / `ref mut`, `@`.

use cyallo_lexer::TokenKind;

use super::Parser;
use super::atom::{lit_kind, starts_path};
use crate::ast::{BindingMode, FieldPat, List, LitKind, PatId, PatKind, RangeKind};
use crate::error::{Delimiter, Edit, Expected, Fix, ParseError};

impl Parser<'_> {
    /// A pattern that may be an or-pattern, with an optional leading `|`.
    pub(crate) fn pat_top(&mut self) -> PatId {
        let start = self.start();
        self.eat(TokenKind::Or);
        let first = self.pat_no_alt();
        if !self.at(TokenKind::Or) {
            return first;
        }
        let alts = self.ast.list_mark();
        self.ast.list_push(first);
        while self.eat(TokenKind::Or) {
            let alt = self.pat_no_alt();
            self.ast.list_push(alt);
        }
        let span = self.span_from(start);
        let alts = self.ast.list_finish(alts);
        self.ast.alloc_pat(PatKind::Or(alts), span)
    }

    /// A pattern without a top-level `|`, as closure parameters need.
    pub(crate) fn pat_no_alt(&mut self) -> PatId {
        let start = self.start();
        if !self.enter() {
            let span = self.span_from(start);
            return self.ast.alloc_pat(PatKind::Error, span);
        }
        let kind = self.pat_kind(start);
        self.leave();
        let span = self.span_from(start);
        self.ast.alloc_pat(kind, span)
    }

    /// See [`Self::pat_no_alt`].
    fn pat_kind(&mut self, start: u32) -> PatKind {
        let kind = self.kind();
        if lit_kind(kind).is_some() || kind == TokenKind::Minus {
            let lit = self.lit_pat();
            return self.maybe_range(lit, start);
        }
        match kind {
            TokenKind::Underscore => {
                self.bump();
                PatKind::Wild
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let tok = self.bump();
                if tok.kind == TokenKind::DotDot && !self.can_begin_range_end() {
                    // [`Self::element_pat`] takes the ones that belong.
                    self.diagnostics
                        .push(ParseError::RestPatternOutsideTuple { span: tok.span });
                    return PatKind::Error;
                }
                let range_kind = if tok.kind == TokenKind::DotDot {
                    RangeKind::HalfOpen
                } else {
                    RangeKind::Inclusive
                };
                let end = self.range_pat_end(range_kind, tok.span);
                PatKind::Range {
                    kind: range_kind,
                    start: None,
                    end,
                }
            }
            TokenKind::KwRef | TokenKind::KwMut => self.binding(),
            TokenKind::Ident
                if !matches!(
                    self.nth(1),
                    TokenKind::PathSep
                        | TokenKind::LParen
                        | TokenKind::LBrace
                        | TokenKind::DotDot
                        | TokenKind::DotDotEq
                ) =>
            {
                self.binding()
            }
            _ if starts_path(kind) => self.path_pat(start),
            TokenKind::LParen => self.tuple_pat(),
            TokenKind::DotBrace => {
                let open = self.bump().span;
                let (fields, rest) = self.field_pats(Delimiter::DotBrace, open);
                PatKind::AnonStruct { fields, rest }
            }
            // The lexer already reported this token.
            TokenKind::Error => {
                self.bump();
                PatKind::Error
            }
            _ => {
                self.expected(Expected::Pattern);
                self.skip_unexpected();
                PatKind::Error
            }
        }
    }

    /// A literal pattern, possibly negated: `1`, `-1`, `"s"`, `true`.
    fn lit_pat(&mut self) -> PatKind {
        let start = self.start();
        let negative = self.eat(TokenKind::Minus);
        match lit_kind(self.kind()) {
            Some(kind) => {
                let lit = self.bump().span;
                if negative && !matches!(kind, LitKind::Int | LitKind::Float) {
                    let span = self.span_from(start);
                    self.diagnostics.push(ParseError::NegatedPattern { span });
                    return PatKind::Error;
                }
                PatKind::Lit {
                    negative,
                    kind,
                    lit,
                }
            }
            None => {
                self.expected(Expected::RangePatternEnd);
                PatKind::Error
            }
        }
    }

    /// `x`, `mut x`, `ref x` or `ref mut x`, with an optional `@ p`.
    fn binding(&mut self) -> PatKind {
        let mode = self.binding_mode();
        let Some(name) = self.expect_ident() else {
            return PatKind::Error;
        };
        let sub = self.eat(TokenKind::At).then(|| self.pat_no_alt());
        PatKind::Binding { mode, name, sub }
    }

    /// Consumes `mut`, `ref` or `ref mut`, if present.
    fn binding_mode(&mut self) -> BindingMode {
        if self.eat(TokenKind::KwRef) {
            if self.eat(TokenKind::KwMut) {
                BindingMode::RefMut
            } else {
                BindingMode::Ref
            }
        } else if self.eat(TokenKind::KwMut) {
            BindingMode::ValueMut
        } else {
            BindingMode::Value
        }
    }

    /// A pattern that starts with a path: `a::B`, `Some(p)`, `Point{ .. }`,
    /// or a range from a constant, `A..=B`.
    fn path_pat(&mut self, start: u32) -> PatKind {
        let path = self.path();
        match self.kind() {
            TokenKind::LParen => {
                let elems = self.pat_elems();
                PatKind::TupleStruct { path, elems }
            }
            TokenKind::LBrace => {
                let open = self.bump().span;
                let (fields, rest) = self.field_pats(Delimiter::Brace, open);
                PatKind::Struct { path, fields, rest }
            }
            _ => self.maybe_range(PatKind::Path(path), start),
        }
    }

    /// `start..`, `start..end` or `start..=end` if a range operator follows
    /// the pattern `kind`; otherwise `kind` itself.
    fn maybe_range(&mut self, kind: PatKind, start: u32) -> PatKind {
        let range_kind = match self.kind() {
            TokenKind::DotDot => RangeKind::HalfOpen,
            TokenKind::DotDotEq => RangeKind::Inclusive,
            _ => return kind,
        };
        let begin_span = self.span_from(start);
        let begin = self.ast.alloc_pat(kind, begin_span);
        let op_span = self.bump().span;
        let end = if range_kind == RangeKind::HalfOpen && !self.can_begin_range_end() {
            None
        } else {
            self.range_pat_end(range_kind, op_span)
        };
        PatKind::Range {
            kind: range_kind,
            start: Some(begin),
            end,
        }
    }

    /// True if the current token can start the end of a range pattern.
    fn can_begin_range_end(&self) -> bool {
        let kind = self.kind();
        lit_kind(kind).is_some() || kind == TokenKind::Minus || starts_path(kind)
    }

    /// The end of a range pattern, after `..` or `..=`.
    fn range_pat_end(&mut self, kind: RangeKind, op_span: cyallo_lexer::Span) -> Option<PatId> {
        let start = self.start();
        let end = if lit_kind(self.kind()).is_some() || self.at(TokenKind::Minus) {
            self.lit_pat()
        } else if starts_path(self.kind()) {
            PatKind::Path(self.path())
        } else {
            if kind == RangeKind::Inclusive {
                self.error(ParseError::InclusiveRangeWithoutEnd {
                    span: op_span,
                    fix: Fix::one(Edit::replace(op_span, "..")),
                });
            } else {
                self.expected(Expected::RangePatternEnd);
            }
            return None;
        };
        let span = self.span_from(start);
        Some(self.ast.alloc_pat(end, span))
    }

    /// `()`, `(p)`, `(p,)` or `(p, q)`.
    fn tuple_pat(&mut self) -> PatKind {
        let open = self.bump().span;
        if self.eat(TokenKind::RParen) {
            return PatKind::Tuple(List::EMPTY);
        }
        let mut had_rest = false;
        let first = self.element_pat(&mut had_rest);
        // `(..)` is a tuple with a rest, not a `..` in parentheses.
        if !had_rest && self.eat(TokenKind::RParen) {
            return PatKind::Paren(first);
        }
        let elems = self.ast.list_mark();
        self.ast.list_push(first);
        if self.eat(TokenKind::Comma) {
            self.comma_items(TokenKind::RParen, |p| Some(p.element_pat(&mut had_rest)));
        }
        self.close(Delimiter::Paren, open);
        PatKind::Tuple(self.ast.list_finish(elems))
    }

    /// `(p, q)` after a variant path.
    fn pat_elems(&mut self) -> List<PatId> {
        let open = self.bump().span;
        let mut had_rest = false;
        let elems = self.comma_list(TokenKind::RParen, |p| Some(p.element_pat(&mut had_rest)));
        self.close(Delimiter::Paren, open);
        elems
    }

    /// An element of a tuple or variant pattern, where `..` may stand once
    /// for the elements not written.
    fn element_pat(&mut self, had_rest: &mut bool) -> PatId {
        let alone = matches!(self.nth(1), TokenKind::Comma | TokenKind::RParen);
        if !(self.at(TokenKind::DotDot) && alone) {
            return self.pat_top();
        }
        let before = self.prev_kind().zip(self.prev_span());
        let span = self.bump().span;
        if std::mem::replace(had_rest, true) {
            // Remove the `..` with the comma next to it.
            let remove = if self.at(TokenKind::Comma) {
                cyallo_lexer::Span {
                    start: span.start,
                    end: self.span().end,
                }
            } else if let Some((TokenKind::Comma, comma)) = before {
                cyallo_lexer::Span {
                    start: comma.start,
                    end: span.end,
                }
            } else {
                span
            };
            self.diagnostics.push(ParseError::SecondRestPattern {
                span,
                fix: Fix::one(Edit::delete(remove)),
            });
            return self.ast.alloc_pat(PatKind::Error, span);
        }
        self.ast.alloc_pat(PatKind::Rest, span)
    }

    /// The fields of a struct pattern and its closer, after `{` or `.{`:
    /// `f, g: p, ref mut h, ..`.
    fn field_pats(
        &mut self,
        delimiter: Delimiter,
        open: cyallo_lexer::Span,
    ) -> (List<FieldPat>, bool) {
        let mut rest = false;
        let fields = self.comma_list(TokenKind::RBrace, |p| {
            if rest {
                // Fields after `..`.
                p.expected(Expected::Token(TokenKind::RBrace));
                p.skip_until(&[TokenKind::Comma]);
                return None;
            }
            if p.eat(TokenKind::DotDot) {
                rest = true;
                return None;
            }
            p.field_pat()
        });
        self.close(delimiter, open);
        (fields, rest)
    }

    /// `f: p`, or a shorthand `f`, `mut f`, `ref f`, `ref mut f`.
    fn field_pat(&mut self) -> Option<FieldPat> {
        let start = self.start();
        if self.at_name(0) && self.nth(1) == TokenKind::Colon {
            let name = self.name()?;
            self.bump();
            let pat = self.pat_top();
            return Some(FieldPat {
                name,
                pat,
                shorthand: false,
                span: self.span_from(start),
            });
        }
        let mode = self.binding_mode();
        let Some(name) = self.expect_ident() else {
            self.skip_until(&[TokenKind::Comma]);
            return None;
        };
        let span = self.span_from(start);
        let pat = self.ast.alloc_pat(
            PatKind::Binding {
                mode,
                name,
                sub: None,
            },
            span,
        );
        Some(FieldPat {
            name,
            pat,
            shorthand: true,
            span,
        })
    }
}
