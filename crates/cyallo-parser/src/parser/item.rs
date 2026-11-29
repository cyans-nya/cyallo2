//! Items (step 3; S3, S7, S8, S17–S20): `const`, `fn` and `proc`, `impl`,
//! `mod`, `use`, with attributes and `pub`; item lists and whole files;
//! generic parameters `[T: Bound]` (S4) and `#![..]` file attributes (S29).
//!
//! After a broken item the parser resynchronizes to the next item start,
//! past a `;`, or up to the `}` that closes the list.

use cyallo_lexer::{Span, TokenKind};

use super::{Parser, Restrictions};
use crate::ast::{
    Attribute, File, GenericParam, Item, ItemId, ItemKind, List, Param, ParamKind, Routine,
    RoutineKind, Safety, SelfMode, TypeKind, Visibility,
};
use crate::error::{Delimiter, Expected, ItemContext, ParseError};

use super::atom::{lit_kind, starts_path};

impl Parser<'_> {
    /// True at a token that starts an item (S20): `fn` or `proc` before a
    /// name, `const`, `impl`, `mod`, `use`, `pub`, `extern`, or an
    /// attribute `#`. `fn |x|` and `fn(..)` are expressions; `const` has no
    /// expression form.
    pub(crate) fn at_item_start(&self) -> bool {
        match self.kind() {
            TokenKind::KwFn | TokenKind::KwProc => self.nth(1) == TokenKind::Ident,
            TokenKind::KwConst
            | TokenKind::KwImpl
            | TokenKind::KwMod
            | TokenKind::KwUse
            | TokenKind::KwPub
            | TokenKind::KwExtern
            | TokenKind::Pound => true,
            _ => false,
        }
    }

    /// A whole file: `#![..]` attributes, then items up to the end of
    /// input.
    pub(crate) fn file(&mut self) -> File {
        let mut attrs = Vec::new();
        while self.at(TokenKind::Pound) && self.nth(1) == TokenKind::Bang {
            match self.attribute() {
                Some(attr) => attrs.push(attr),
                None => break,
            }
        }
        let attrs = self.ast.alloc_list(attrs);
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
        let mut items = Vec::new();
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
                items.push(self.item(context));
            } else {
                self.not_an_item(context);
            }
            if self.pos == before {
                self.bump();
            }
        }
        self.ast.alloc_list(items)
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
            (Visibility::Private, None)
        };
        let kind = if entered {
            self.item_kind(context)
        } else {
            ItemKind::Error
        };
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

    /// The item after its attributes and `pub`.
    fn item_kind(&mut self, context: ItemContext) -> ItemKind {
        match self.kind() {
            TokenKind::KwConst => self.const_item(context),
            TokenKind::KwFn | TokenKind::KwProc => self.routine_item(context),
            TokenKind::KwImpl => self.impl_item(),
            TokenKind::KwMod => self.mod_item(),
            TokenKind::KwUse => self.use_item(),
            TokenKind::KwExtern => {
                let start = self.start();
                self.skip_item();
                let span = self.span_from(start);
                self.diagnostics
                    .push(ParseError::ExternNotDesigned { span });
                ItemKind::Error
            }
            _ => {
                self.expected(Expected::Item);
                self.item_resync();
                ItemKind::Error
            }
        }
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
            self.diagnostics
                .push(ParseError::VisibilityNotAllowed { span });
        }
    }

    /// `#[path]` and `#[path(args)]`, any number (S19). A `#![..]` here
    /// is reported, since file attributes go only at the start of a file,
    /// and dropped.
    fn attributes(&mut self) -> List<Attribute> {
        let mut attrs = Vec::new();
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
                attrs.push(attr);
            }
        }
        self.ast.alloc_list(attrs)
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

    /// `pub`, if present, and its span. `pub(..)` is reported (S18) and
    /// read as `pub`.
    fn visibility(&mut self) -> (Visibility, Option<Span>) {
        if !self.at(TokenKind::KwPub) {
            return (Visibility::Private, None);
        }
        let span = self.bump().span;
        if self.at(TokenKind::LParen) {
            let start = self.start();
            self.skip_group();
            let restriction = self.span_from(start);
            self.diagnostics
                .push(ParseError::RestrictedVisibility { span: restriction });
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
        let ty = self.eat(TokenKind::Colon).then(|| self.ty());
        let value = if ty.is_some() && self.at(TokenKind::Semi) {
            if !matches!(context, ItemContext::Trait | ItemContext::World) {
                let span = self.span();
                self.diagnostics
                    .push(ParseError::MissingConstValue { span });
            }
            None
        } else if self.expect(TokenKind::Eq) {
            Some(self.expr())
        } else {
            Some(self.error_expr(self.start()))
        };
        self.expect_item_semi();
        ItemKind::Const { name, ty, value }
    }

    /// `[T, U: Bound, ..]`, at the `[`: inferred `const` parameters (S4).
    fn generic_params(&mut self) -> List<GenericParam> {
        let open = self.bump().span;
        let params = self.comma_list(TokenKind::RBracket, |p| {
            let start = p.start();
            let Some(name) = p.expect_ident() else {
                p.skip_until(&[TokenKind::Comma]);
                return None;
            };
            let bound = p.eat(TokenKind::Colon).then(|| p.bound_type());
            Some(GenericParam {
                name,
                bound,
                span: p.span_from(start),
            })
        });
        self.close(Delimiter::Bracket, open);
        self.ast.alloc_list(params)
    }

    /// `fn name(params) -> T { .. }` or the same with `proc`. In a trait
    /// the body may be `;`.
    fn routine_item(&mut self, context: ItemContext) -> ItemKind {
        let kind = if self.bump().kind == TokenKind::KwFn {
            RoutineKind::Fn
        } else {
            RoutineKind::Proc
        };
        let Some(name) = self.expect_ident() else {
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
                Some(self.block(None, Safety::Safe, start))
            }
            TokenKind::Semi => {
                let span = self.bump().span;
                if !matches!(context, ItemContext::Trait | ItemContext::World) {
                    self.diagnostics.push(ParseError::MissingBody { span });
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
        let mut params = Vec::new();
        let mut index = 0_usize;
        while !matches!(
            self.kind(),
            TokenKind::RParen | TokenKind::LBrace | TokenKind::Eof
        ) {
            params.extend(self.param(index));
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
            });
        } else {
            self.close(Delimiter::Paren, open);
        }
        self.ast.alloc_list(params)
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
            let start = self.start();
            self.bump();
            self.expr();
            let span = self.span_from(start);
            self.diagnostics
                .push(ParseError::ConstParamDefault { span });
        }
    }

    /// `impl Type { .. }` or `impl Trait for Type { .. }` (S7), with
    /// optional generic parameters: `impl[T: Display] Display for List(T)`.
    fn impl_item(&mut self) -> ItemKind {
        self.bump();
        let generics = if self.impl_has_generics() {
            self.generic_params()
        } else {
            List::EMPTY
        };
        let first = self.ty();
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

    /// True if the `[` after `impl` opens generic parameters rather than a
    /// slice type, as in `impl [u8] { .. }`: the brackets are generics
    /// unless a `{` or `for` directly follows the matching `]`.
    fn impl_has_generics(&self) -> bool {
        if !self.at(TokenKind::LBracket) {
            return false;
        }
        let mut depth = 0_usize;
        let mut n = 0;
        loop {
            match self.nth(n) {
                TokenKind::Eof => return false,
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::DotBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return !matches!(self.nth(n + 1), TokenKind::LBrace | TokenKind::KwFor);
                    }
                }
                _ => {}
            }
            n += 1;
        }
    }

    /// `mod name;`, or `mod name { items }`.
    fn mod_item(&mut self) -> ItemKind {
        self.bump();
        let Some(name) = self.expect_ident() else {
            self.item_resync();
            return ItemKind::Error;
        };
        // PROVISIONAL: an inline module `mod name { .. }`, as in Rust. The
        // docs show only `mod name;` (S17).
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
        let tree = self.use_tree();
        self.expect_item_semi();
        ItemKind::Use(tree)
    }

    /// Skips one item: its attributes and `pub`, then up to and including
    /// a `;`, or the closing `}` of its body for items that have one. Used
    /// for `extern`, which is not designed.
    fn skip_item(&mut self) {
        let has_body = matches!(
            self.kind(),
            TokenKind::KwFn
                | TokenKind::KwProc
                | TokenKind::KwImpl
                | TokenKind::KwMod
                | TokenKind::KwExtern
        );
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
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                    if depth == 0 && kind == TokenKind::RBrace && has_body {
                        self.bump();
                        return;
                    }
                }
                TokenKind::Semi if depth == 0 => {
                    self.bump();
                    return;
                }
                _ => {}
            }
            self.bump();
        }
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
