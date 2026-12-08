//! Items (step 3; S3, S7, S8, S17–S20): `const`, `fn` and `proc`, `impl`,
//! `mod`, `use`, with attributes and `pub`; item lists and whole files;
//! generic parameters `[T: Bound]` (S4) and `#![..]` file attributes (S29).
//!
//! After a broken item the parser resynchronizes to the next item start,
//! past a `;`, or up to the `}` that closes the list.

use cyallo_lexer::{Span, TokenKind};

use super::{Parser, Pure, Restrictions};
use crate::ast::{
    Attribute, ExprKind, File, GenericParam, GenericParamKind, Item, ItemId, ItemKind, List, Param,
    ParamKind, PathSegment, Routine, RoutineKind, Safety, SelfMode, TypeKind, Visibility,
};
use crate::error::{Delimiter, Edit, Expected, Fix, ItemContext, ParseError};

use super::atom::{lit_kind, starts_path};

impl Parser<'_> {
    /// True at a token that starts an item (S20): `fn` or `proc` before a
    /// name, `const`, `impl`, `mod`, `use`, `pub`, `extern`, or an
    /// attribute `#`. `fn |x|` and `fn(..)` are expressions; `const` has no
    /// expression form. `unsafe` before a routine or `impl` counts too:
    /// `unsafe proc` is an item, and the others get their own messages.
    pub(crate) fn at_item_start(&self) -> bool {
        match self.kind() {
            TokenKind::KwFn | TokenKind::KwProc => self.at_routine_name(1),
            TokenKind::KwConst
            | TokenKind::KwImpl
            | TokenKind::KwMod
            | TokenKind::KwUse
            | TokenKind::KwPub
            | TokenKind::KwPriv
            | TokenKind::Pound => true,
            TokenKind::KwUnsafe => self.at_unsafe_item(),
            _ => false,
        }
    }

    /// True if the token at `n`, after `fn` or `proc`, is where an item's
    /// name goes: an identifier or any keyword. A keyword that can't be a
    /// name, such as `self`, is still read as one, to report it there.
    fn at_routine_name(&self, n: usize) -> bool {
        let kind = self.nth(n);
        kind == TokenKind::Ident || kind.is_keyword()
    }

    /// At `unsafe fn name`, `unsafe proc name` or `unsafe impl`.
    fn at_unsafe_item(&self) -> bool {
        self.at(TokenKind::KwUnsafe)
            && match self.nth(1) {
                TokenKind::KwFn | TokenKind::KwProc => self.at_routine_name(2),
                TokenKind::KwImpl => true,
                _ => false,
            }
    }

    /// A whole file: `#![..]` attributes, then items up to the end of
    /// input.
    pub(crate) fn file(&mut self) -> File {
        let attrs = self.ast.list_mark();
        while self.at(TokenKind::Pound) && self.nth(1) == TokenKind::Bang {
            match self.attribute() {
                Some(attr) => {
                    // A component's world is declared in its manifest (Q31).
                    if self.bytes_of(attr.path.span) == b"world" {
                        self.diagnostics.push(ParseError::WorldAttribute {
                            span: attr.span,
                            fix: Fix::one(Edit::delete(attr.span)),
                        });
                    }
                    self.ast.list_push(attr);
                }
                None => break,
            }
        }
        let attrs = self.ast.list_finish(attrs);
        let items = self.item_list(ItemContext::File);
        let end = self.span().end;
        File {
            attrs,
            items,
            span: Span { start: 0, end },
        }
    }

    /// `{ items }`, at the `{`, for `impl`, inline `mod` and `trait`.
    pub(crate) fn braced_items(&mut self, context: ItemContext) -> List<ItemId> {
        if !self.at(TokenKind::LBrace) {
            self.expected(Expected::Token(TokenKind::LBrace));
            self.item_resync();
            return List::EMPTY;
        }
        let open = self.bump().span;
        let items = self.item_list(context);
        self.close(Delimiter::Brace, open);
        items
    }

    /// Items up to the end of input, or up to the `}` of a braced list.
    fn item_list(&mut self, context: ItemContext) -> List<ItemId> {
        let items = self.ast.list_mark();
        loop {
            let at_end = match self.kind() {
                TokenKind::Eof => true,
                TokenKind::RBrace => context != ItemContext::File,
                _ => false,
            };
            if at_end {
                break;
            }
            let before = self.pos;
            if self.at_item_start() {
                let item = self.item(context);
                self.ast.list_push(item);
            } else if self.at_struct() {
                self.rust_struct();
            } else {
                self.not_an_item(context);
            }
            if self.pos == before {
                self.bump();
            }
        }
        self.ast.list_finish(items)
    }

    /// At `struct Name`, as Rust declares a record. `struct` is an ordinary
    /// name, but two names in a row mean nothing else.
    pub(crate) fn at_struct(&self) -> bool {
        self.at_word(b"struct") && self.nth(1) == TokenKind::Ident
    }

    /// Reports `struct Name ..`, and skips it: through its `{..}` or its
    /// `;`, but not into an item that follows or past an enclosing closer.
    pub(crate) fn rust_struct(&mut self) {
        let span = self.span();
        let name = self.nth_tok(1).span;
        let name = self
            .source
            .get(name.start as usize..name.end as usize)
            .map(|text| String::from_utf8_lossy(text).into_owned())
            .unwrap_or_default();
        self.error(ParseError::NoStruct { name, span });
        self.bump();
        let mut depth = 0_usize;
        loop {
            match self.kind() {
                TokenKind::Eof => return,
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::DotBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket => {
                    let Some(outer) = depth.checked_sub(1) else {
                        return;
                    };
                    depth = outer;
                }
                TokenKind::RBrace => {
                    let Some(outer) = depth.checked_sub(1) else {
                        return;
                    };
                    depth = outer;
                    if depth == 0 {
                        self.bump();
                        return;
                    }
                }
                TokenKind::Semi if depth == 0 => {
                    self.bump();
                    return;
                }
                _ if depth == 0 && self.at_item_start() => return,
                _ => {}
            }
            self.bump();
        }
    }

    /// Something that is not an item where only items are allowed:
    /// reported, and skipped to the next item start.
    fn not_an_item(&mut self, context: ItemContext) {
        let start = self.start();
        let is_statement = self.at(TokenKind::KwLet)
            || self.at(TokenKind::Semi)
            || self.can_begin_expr(Restrictions::NONE);
        if !is_statement {
            self.expected(Expected::Item);
        }
        self.skip_to_item(context);
        if is_statement {
            let span = self.span_from(start);
            self.diagnostics
                .push(ParseError::StatementOutsideBlock { span });
        }
    }

    /// Skips, keeping brackets balanced, up to an item start, the `}` that
    /// ends the list, or the end. Stray closers are skipped too.
    fn skip_to_item(&mut self, context: ItemContext) {
        let mut depth = 0_usize;
        loop {
            let kind = self.kind();
            match kind {
                TokenKind::Eof => return,
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::DotBrace => {
                    depth += 1;
                }
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    if depth > 0 {
                        depth -= 1;
                    } else if kind == TokenKind::RBrace && context != ItemContext::File {
                        return;
                    }
                }
                _ if depth == 0 && self.at_item_start() => return,
                _ => {}
            }
            self.bump();
        }
    }

    /// Item-level recovery: skips, keeping brackets balanced, past the next
    /// `;`, or up to an item start, an unmatched closer, or the end.
    pub(crate) fn item_resync(&mut self) {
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
                _ if depth == 0 && self.at_item_start() => return,
                _ => {}
            }
            self.bump();
        }
    }

    /// One item, with its attributes and visibility, written in `context`.
    pub(crate) fn item(&mut self, context: ItemContext) -> ItemId {
        let start = self.start();
        let entered = self.enter();
        let attrs = if entered {
            self.attributes()
        } else {
            List::EMPTY
        };
        let (visibility, pub_span) = if entered {
            self.visibility()
        } else {
            (Visibility::Component, None)
        };
        let native = self.native_attribute(attrs);
        let outer_native = std::mem::replace(&mut self.native_item, native.is_some());
        let outer_topics = std::mem::replace(&mut self.outer_topics, self.topics.len());
        let kind = if entered {
            self.item_kind(context)
        } else {
            ItemKind::Error
        };
        self.native_item = outer_native;
        self.outer_topics = outer_topics;
        if let Some(span) = native
            && !matches!(kind, ItemKind::Routine(_) | ItemKind::Error)
        {
            self.diagnostics.push(ParseError::NativeNotRoutine { span });
        }
        if entered {
            self.leave();
        }
        let span = self.span_from(start);
        self.check_item_context(context, kind, pub_span, span);
        self.ast.alloc_item(Item {
            kind,
            attrs,
            visibility,
            span,
        })
    }

    /// The span of a `#[cyallo::runtime]` or `#[cyallo::runtime(..)]`
    /// among `attrs`, if any.
    fn native_attribute(&self, attrs: List<Attribute>) -> Option<Span> {
        self.ast.list(attrs).iter().find_map(|attr| {
            let segments = self.ast.list(attr.path.segments);
            let is = |segment: &PathSegment, word: &[u8]| {
                self.source
                    .get(segment.span.start as usize..segment.span.end as usize)
                    == Some(word)
            };
            matches!(segments, [a, b] if is(a, b"cyallo") && is(b, b"runtime")).then_some(attr.span)
        })
    }

    /// The item after its attributes and `pub`.
    fn item_kind(&mut self, context: ItemContext) -> ItemKind {
        match self.kind() {
            TokenKind::KwUnsafe if self.at_unsafe_item() => self.unsafe_item(context),
            TokenKind::KwConst => self.const_item(context),
            TokenKind::KwFn | TokenKind::KwProc => self.routine_item(context),
            TokenKind::KwImpl => self.impl_item(),
            TokenKind::KwMod => self.mod_item(),
            TokenKind::KwUse => self.use_item(),
            // After `pub` or an attribute.
            _ if self.at_struct() => {
                self.rust_struct();
                ItemKind::Error
            }
            _ => {
                self.expected(Expected::Item);
                self.item_resync();
                ItemKind::Error
            }
        }
    }

    /// At `unsafe` before an item: `unsafe proc`. Before a `fn` or an
    /// `impl` the word is reported, and the item read as if it weren't
    /// there.
    fn unsafe_item(&mut self, context: ItemContext) -> ItemKind {
        let span = self.bump().span;
        match self.kind() {
            TokenKind::KwProc => {}
            TokenKind::KwFn => self.diagnostics.push(ParseError::UnsafeFn {
                span,
                fix: Fix::one(Edit::replace(self.span(), "proc")),
            }),
            _ => self.diagnostics.push(ParseError::UnsafeImpl {
                span,
                fix: Fix::one(Edit::delete(Span {
                    start: span.start,
                    end: self.start(),
                })),
            }),
        }
        let mut kind = self.item_kind(context);
        if let ItemKind::Routine(routine) = &mut kind
            && routine.kind == RoutineKind::Proc
        {
            routine.kind = RoutineKind::UnsafeProc;
        }
        kind
    }

    /// Reports an item that `context` cannot hold, and `pub` where it means
    /// nothing.
    fn check_item_context(
        &mut self,
        context: ItemContext,
        kind: ItemKind,
        pub_span: Option<Span>,
        span: Span,
    ) {
        let allowed = match context {
            ItemContext::File | ItemContext::Module | ItemContext::Block => true,
            ItemContext::Impl | ItemContext::TraitImpl => matches!(
                kind,
                ItemKind::Const { .. } | ItemKind::Routine(_) | ItemKind::Error
            ),
            // A trait holds routine signatures, each with an optional default
            // body (S7), and associated `const` items. A world's exports and
            // import members are signatures of the same kinds (S29).
            ItemContext::Trait | ItemContext::World => matches!(
                kind,
                ItemKind::Const { .. } | ItemKind::Routine(_) | ItemKind::Error
            ),
        };
        if !allowed {
            self.diagnostics
                .push(ParseError::ItemNotAllowed { context, span });
        }
        if let Some(span) = pub_span
            && matches!(
                context,
                ItemContext::Trait | ItemContext::TraitImpl | ItemContext::World
            )
        {
            let end = self.after_space(span.end);
            self.diagnostics.push(ParseError::VisibilityNotAllowed {
                span,
                fix: Fix::one(Edit::delete(Span {
                    start: span.start,
                    end,
                })),
            });
        }
    }

    /// `#[path]` and `#[path(args)]`, any number (S19). A `#![..]` here
    /// is reported, since file attributes go only at the start of a file,
    /// and dropped.
    fn attributes(&mut self) -> List<Attribute> {
        let attrs = self.ast.list_mark();
        while self.at(TokenKind::Pound) {
            let start = self.start();
            let inner = self.nth(1) == TokenKind::Bang;
            let Some(attr) = self.attribute() else {
                // `attribute` always consumes the `#`, so this ends.
                if self.at(TokenKind::Pound) {
                    continue;
                }
                break;
            };
            if inner {
                let span = self.span_from(start);
                self.diagnostics
                    .push(ParseError::InnerAttributeNotAtStart { span });
            } else {
                self.ast.list_push(attr);
            }
        }
        self.ast.list_finish(attrs)
    }

    /// One attribute, `#[path(args)]` or `#![path(args)]`, at the `#`. The
    /// arguments are kept as a span and not interpreted. `None` if it is
    /// broken past recovery.
    fn attribute(&mut self) -> Option<Attribute> {
        let start = self.start();
        self.bump();
        self.eat(TokenKind::Bang);
        if !self.at(TokenKind::LBracket) {
            self.expected(Expected::Token(TokenKind::LBracket));
            return None;
        }
        let open = self.bump().span;
        if !starts_path(self.kind()) {
            self.expected(Expected::Identifier);
            self.skip_until(&[]);
            self.eat(TokenKind::RBracket);
            return None;
        }
        let path = self.path();
        let args = if self.at(TokenKind::LParen) {
            let open_paren = self.bump().span;
            self.skip_until(&[]);
            let args = Span {
                start: open_paren.end,
                end: self.start(),
            };
            self.close(Delimiter::Paren, open_paren);
            Some(args)
        } else {
            None
        };
        // `#[lang = "Range"]`: one literal after `=`.
        let value = if args.is_none() && self.eat(TokenKind::Eq) {
            if lit_kind(self.kind()).is_some() {
                Some(self.bump().span)
            } else {
                self.expected(Expected::Expression);
                None
            }
        } else {
            None
        };
        self.close(Delimiter::Bracket, open);
        Some(Attribute {
            path,
            args,
            value,
            span: self.span_from(start),
        })
    }

    /// `pub` or `priv`, if present, and its span. With neither, an item is
    /// visible in its whole component (S18). `pub(..)` is reported and read
    /// as `pub`.
    fn visibility(&mut self) -> (Visibility, Option<Span>) {
        if self.at(TokenKind::KwPriv) {
            let span = self.bump().span;
            return (Visibility::Priv, Some(span));
        }
        if !self.at(TokenKind::KwPub) {
            return (Visibility::Component, None);
        }
        let span = self.bump().span;
        if self.at(TokenKind::LParen) {
            let start = self.start();
            self.skip_group();
            let restriction = self.span_from(start);
            self.diagnostics.push(ParseError::RestrictedVisibility {
                span: restriction,
                fix: Fix::one(Edit::delete(restriction)),
            });
        }
        (Visibility::Pub, Some(span))
    }

    /// Consumes the `;` that ends an item, or reports it and resyncs.
    pub(crate) fn expect_item_semi(&mut self) {
        if !self.eat(TokenKind::Semi) {
            self.expected(Expected::Token(TokenKind::Semi));
            self.item_resync();
        }
    }

    /// `const Name: T = value;` (S3), or `const Name: T;` without a value
    /// in a trait or a world.
    fn const_item(&mut self, context: ItemContext) -> ItemKind {
        self.bump();
        let Some(name) = self.expect_ident() else {
            self.item_resync();
            return ItemKind::Error;
        };
        // A `const` declaration is a pure context, wherever it is.
        let pure = Some(Pure::Const);
        let colon = self.eat(TokenKind::Colon);
        // `const Numerical: constraint = Add + Sub;` holds a bound, written
        // as a bound is (Q42.2).
        let bound = colon && self.at_word(b"constraint") && self.nth(1) == TokenKind::Eq;
        let ty = colon.then(|| self.within(pure, Self::ty));
        let value = if ty.is_some() && self.at(TokenKind::Semi) {
            if !matches!(context, ItemContext::Trait | ItemContext::World) {
                let span = self.span();
                self.diagnostics
                    .push(ParseError::MissingConstValue { span });
            }
            None
        } else if self.expect(TokenKind::Eq) {
            Some(if bound {
                let start = self.start();
                let ty = self.within(pure, Self::bound_type);
                let span = self.span_from(start);
                self.ast.alloc_expr(ExprKind::Type(ty), span)
            } else {
                self.within(pure, Self::expr)
            })
        } else {
            Some(self.error_expr(self.start()))
        };
        self.expect_item_semi();
        ItemKind::Const { name, ty, value }
    }

    /// `['a, T, U: Bound, ..]`, at the `[`: lifetimes (Q33) and inferred
    /// `const` parameters (S4).
    fn generic_params(&mut self) -> List<GenericParam> {
        let open = self.bump().span;
        let params = self.comma_list(TokenKind::RBracket, |p| {
            let start = p.start();
            if let Some(lifetime) = p.lifetime() {
                // `'b: 'a + 'c`: the lifetimes it outlives.
                let outlives = p.ast.list_mark();
                if p.eat(TokenKind::Colon) {
                    loop {
                        match p.lifetime() {
                            Some(other) => p.ast.list_push(other),
                            None => {
                                p.expected(Expected::Token(TokenKind::Lifetime));
                                break;
                            }
                        }
                        if !p.eat(TokenKind::Plus) {
                            break;
                        }
                    }
                }
                let outlives = p.ast.list_finish(outlives);
                return Some(GenericParam {
                    kind: GenericParamKind::Lifetime { lifetime, outlives },
                    span: p.span_from(start),
                });
            }
            let Some(name) = p.expect_ident() else {
                p.skip_until(&[TokenKind::Comma]);
                return None;
            };
            let bound = p.eat(TokenKind::Colon).then(|| p.bound_type());
            Some(GenericParam {
                kind: GenericParamKind::Type { name, bound },
                span: p.span_from(start),
            })
        });
        self.close(Delimiter::Bracket, open);
        params
    }

    /// `fn name(params) -> T { .. }` or the same with `proc`. In a trait
    /// the body may be `;`.
    fn routine_item(&mut self, context: ItemContext) -> ItemKind {
        let word = self.bump();
        let kind = if word.kind == TokenKind::KwFn {
            RoutineKind::Fn
        } else {
            RoutineKind::Proc
        };
        let Some(name) = self.expect_name() else {
            self.item_resync();
            return ItemKind::Error;
        };
        let generics = if self.at(TokenKind::LBracket) {
            self.generic_params()
        } else {
            List::EMPTY
        };
        let params = if self.at(TokenKind::LParen) {
            self.params()
        } else {
            self.expected(Expected::Token(TokenKind::LParen));
            List::EMPTY
        };
        let ret = self.eat(TokenKind::Arrow).then(|| self.ty());
        let body = match self.kind() {
            TokenKind::LBrace => {
                let start = self.start();
                let pure = (kind == RoutineKind::Fn).then_some(Pure::Fn {
                    keyword: Some(word.span),
                });
                let body = self.within(pure, |p| p.block(None, Safety::Safe, start));
                if self.native_item {
                    let span = self.span_from(start);
                    self.diagnostics.push(ParseError::NativeWithBody {
                        span,
                        fix: Fix::one(Edit::replace(span, ";")),
                    });
                }
                Some(body)
            }
            TokenKind::Semi => {
                let span = self.bump().span;
                let needs_body = !self.native_item
                    && !matches!(context, ItemContext::Trait | ItemContext::World);
                if needs_body {
                    self.diagnostics.push(ParseError::MissingBody {
                        span,
                        fix: Fix::one(Edit::replace(span, " {}")),
                    });
                }
                None
            }
            _ => {
                self.expected(Expected::Block);
                self.item_resync();
                None
            }
        };
        ItemKind::Routine(Routine {
            kind,
            name,
            generics,
            params,
            ret,
            body,
        })
    }

    /// `(params)`, at the `(`. A `{` ends the list too, so that an
    /// unclosed list does not swallow the body.
    fn params(&mut self) -> List<Param> {
        let open = self.bump().span;
        let params = self.ast.list_mark();
        let mut index = 0_usize;
        while !matches!(
            self.kind(),
            TokenKind::RParen | TokenKind::LBrace | TokenKind::Eof
        ) {
            if let Some(param) = self.param(index) {
                self.ast.list_push(param);
            }
            index += 1;
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        if self.at(TokenKind::LBrace) {
            self.error(ParseError::Unclosed {
                delimiter: Delimiter::Paren,
                open,
                span: self.span(),
                fix: Fix::one(Edit::insert(self.prev_end, ")")),
            });
        } else {
            self.close(Delimiter::Paren, open);
        }
        self.ast.list_finish(params)
    }

    /// One parameter, the `index`-th: `pat: T`, `const N: T`, or a `self`
    /// form (S8).
    fn param(&mut self, index: usize) -> Option<Param> {
        let start = self.start();
        let kind = if let Some(kind) = self.self_param() {
            if index > 0 {
                let span = self.span_from(start);
                self.diagnostics.push(ParseError::SelfNotFirst { span });
            }
            kind
        } else if let Some(lifetime) = self.lifetime() {
            // A lifetime parameter of a type-building `fn` (Q33).
            ParamKind::Lifetime(lifetime)
        } else if self.eat(TokenKind::KwConst) {
            let Some(name) = self.expect_ident() else {
                self.skip_until(&[TokenKind::Comma]);
                return None;
            };
            let ty = if self.expect(TokenKind::Colon) {
                self.bound_type()
            } else {
                let span = self.span_from(self.start());
                self.ast.alloc_type(TypeKind::Error, span)
            };
            self.const_param_default();
            ParamKind::Const { name, ty }
        } else {
            let pat = self.pat_no_alt();
            let ty = self.param_type();
            ParamKind::Value { pat, ty }
        };
        Some(Param {
            kind,
            span: self.span_from(start),
        })
    }

    /// `: T` after a parameter's name or pattern.
    fn param_type(&mut self) -> crate::ast::TypeId {
        if self.expect(TokenKind::Colon) {
            return self.ty();
        }
        let span = self.span_from(self.start());
        self.ast.alloc_type(TypeKind::Error, span)
    }

    /// `self`, `&self`, `&mut self` or `self: T`, if the parameter is one.
    fn self_param(&mut self) -> Option<ParamKind> {
        let kind = match (self.kind(), self.nth(1), self.nth(2)) {
            (TokenKind::KwSelfValue, TokenKind::Colon, _) => {
                self.bump();
                self.bump();
                ParamKind::SelfTyped(self.ty())
            }
            (TokenKind::KwSelfValue, _, _) => {
                self.bump();
                ParamKind::SelfShort(SelfMode::Value)
            }
            (TokenKind::And, TokenKind::KwSelfValue, _) => {
                self.bump();
                self.bump();
                ParamKind::SelfShort(SelfMode::Ref)
            }
            (TokenKind::And, TokenKind::KwMut, TokenKind::KwSelfValue) => {
                self.bump();
                self.bump();
                self.bump();
                ParamKind::SelfShort(SelfMode::RefMut)
            }
            _ => return None,
        };
        Some(kind)
    }

    /// After `const N: T`: a default `= ..` is reported and skipped. A
    /// `const` parameter takes no default; inferred ones go in brackets.
    fn const_param_default(&mut self) {
        if self.at(TokenKind::Eq) {
            let before = self.prev_end;
            let start = self.start();
            self.bump();
            self.expr();
            let span = self.span_from(start);
            self.diagnostics.push(ParseError::ConstParamDefault {
                span,
                fix: Fix::one(Edit::delete(Span {
                    start: before,
                    end: span.end,
                })),
            });
        }
    }

    /// `impl Type { .. }` or `impl Trait for Type { .. }` (S7), with
    /// optional generic parameters: `impl[T: Display] Display for List(T)`.
    fn impl_item(&mut self) -> ItemKind {
        self.bump();
        let bare_type = self.impl_bracket_is_type();
        let generics = if self.at(TokenKind::LBracket) && !bare_type {
            self.generic_params()
        } else {
            List::EMPTY
        };
        let first = self.ty();
        if bare_type {
            let span = self.ast.ty(first).span;
            self.diagnostics.push(ParseError::ImplBracketType {
                span,
                fix: Fix::many(vec![
                    Edit::insert(span.start, "("),
                    Edit::insert(span.end, ")"),
                ]),
            });
        }
        let (trait_ref, self_ty, context) = if self.eat(TokenKind::KwFor) {
            (Some(first), self.ty(), ItemContext::TraitImpl)
        } else {
            (None, first, ItemContext::Impl)
        };
        let items = self.braced_items(context);
        ItemKind::Impl {
            generics,
            trait_ref,
            self_ty,
            items,
        }
    }

    /// Brackets right after `impl` are generics (S37), so an array or slice
    /// self type goes in parentheses: `impl ([]u8) { .. }`. True at brackets
    /// that can't be generics and are a type written without them: `[]u8`,
    /// `[4]u8`, or Rust's `[u8]` before `{` or `for`. The type is read and
    /// reported with a fix.
    fn impl_bracket_is_type(&self) -> bool {
        self.at(TokenKind::LBracket)
            && (!matches!(self.nth(1), TokenKind::Ident | TokenKind::Lifetime)
                || self
                    .nth_after_group(0)
                    .is_some_and(|next| matches!(next, TokenKind::LBrace | TokenKind::KwFor)))
    }

    /// `mod name;`, or `mod name { items }`.
    fn mod_item(&mut self) -> ItemKind {
        self.bump();
        let Some(name) = self.expect_ident() else {
            self.item_resync();
            return ItemKind::Error;
        };
        // An inline module `mod name { .. }`, as in Rust (Q24, parser 9).
        let items = if self.at(TokenKind::LBrace) {
            Some(self.braced_items(ItemContext::Module))
        } else {
            self.expect_item_semi();
            None
        };
        ItemKind::Mod { name, items }
    }

    /// `use tree;` (S17).
    fn use_item(&mut self) -> ItemKind {
        self.bump();
        let tree = self.use_tree(None);
        self.expect_item_semi();
        ItemKind::Use(tree)
    }

    /// Skips a bracketed group, at its opener.
    pub(crate) fn skip_group(&mut self) {
        self.bump();
        self.skip_until(&[]);
        if !self.at(TokenKind::Eof) {
            self.bump();
        }
    }
}
