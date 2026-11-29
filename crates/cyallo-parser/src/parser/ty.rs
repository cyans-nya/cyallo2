//! Types: paths and type-building calls, tuples, arrays and slices,
//! references, pointer prefixes, `dyn`, shape types and routine types.

use cyallo_lexer::TokenKind;

use super::atom::{lit_kind, starts_path};
use super::{AMPERSAND_LEN, Parser};
use crate::ast::{
    ConstArg, PointerKind, RoutineKind, ShapeField, ShapeKind, TypeId, TypeKind, Variant,
};
use crate::error::{Delimiter, Expected, ItemContext, ParseError, Qualifier};

impl Parser<'_> {
    /// Parses a type.
    pub(crate) fn ty(&mut self) -> TypeId {
        let start = self.start();
        if !self.enter() {
            let span = self.span_from(start);
            return self.ast.alloc_type(TypeKind::Error, span);
        }
        let kind = self.ty_kind(start);
        self.leave();
        let span = self.span_from(start);
        self.ast.alloc_type(kind, span)
    }

    /// See [`Self::ty`].
    fn ty_kind(&mut self, start: u32) -> TypeKind {
        match self.kind() {
            kind if starts_path(kind) => self.path_type(),
            TokenKind::LParen => self.tuple_type(),
            TokenKind::LBracket => {
                let open = self.bump().span;
                let elem = self.ty();
                let kind = if self.eat(TokenKind::Semi) {
                    let len = self.expr();
                    TypeKind::Array { elem, len }
                } else {
                    TypeKind::Slice(elem)
                };
                self.close(Delimiter::Bracket, open);
                kind
            }
            TokenKind::And => {
                self.bump();
                let mutable = self.eat(TokenKind::KwMut);
                let inner = self.ty();
                TypeKind::Ref { mutable, inner }
            }
            TokenKind::AndAnd => {
                // `&&T` is `& &T`.
                self.bump();
                let mutable = self.eat(TokenKind::KwMut);
                let inner = self.ty();
                let span = self.span_from(start + AMPERSAND_LEN);
                let inner = self.ast.alloc_type(TypeKind::Ref { mutable, inner }, span);
                TypeKind::Ref {
                    mutable: false,
                    inner,
                }
            }
            TokenKind::KwGc | TokenKind::KwRc => {
                let kind = if self.bump().kind == TokenKind::KwGc {
                    PointerKind::Gc
                } else {
                    PointerKind::Rc
                };
                let inner = self.ty();
                TypeKind::Pointer { kind, inner }
            }
            TokenKind::KwWeak => self.qualified_pointer(Qualifier::Weak),
            TokenKind::KwPinned => self.qualified_pointer(Qualifier::Pinned),
            TokenKind::KwIndirect => self.qualified_pointer(Qualifier::Indirect),
            TokenKind::KwDyn => {
                self.bump();
                if !starts_path(self.kind()) {
                    self.expected(Expected::Identifier);
                    return TypeKind::Error;
                }
                // PROVISIONAL: `dyn` takes one trait path, with no `+` bounds;
                // how bounds are written is still open (S4).
                let trait_start = self.start();
                let kind = self.path_type();
                let span = self.span_from(trait_start);
                TypeKind::Dyn(self.ast.alloc_type(kind, span))
            }
            TokenKind::KwRecord => self.shape(ShapeKind::Record),
            TokenKind::KwObject => self.shape(ShapeKind::Object),
            TokenKind::KwDynamic => self.shape(ShapeKind::Dynamic),
            TokenKind::KwEnum => self.enum_type(),
            TokenKind::KwTrait => {
                self.bump();
                TypeKind::Trait(self.braced_items(ItemContext::Trait))
            }
            TokenKind::KwFn => self.routine_type(RoutineKind::Fn),
            TokenKind::KwProc => self.routine_type(RoutineKind::Proc),
            // The lexer already reported this token.
            TokenKind::Error => {
                self.bump();
                TypeKind::Error
            }
            _ => {
                self.expected(Expected::Type);
                self.skip_unexpected();
                TypeKind::Error
            }
        }
    }

    /// A path type, with `const` arguments if a `(` follows: `List(i32)`.
    fn path_type(&mut self) -> TypeKind {
        let path = self.path();
        let args = if self.at(TokenKind::LParen) {
            let open = self.bump().span;
            let args = self.comma_list(TokenKind::RParen, |p| Some(p.const_arg()));
            self.close(Delimiter::Paren, open);
            Some(self.ast.alloc_list(args))
        } else {
            None
        };
        TypeKind::Path { path, args }
    }

    /// One argument of a type-building call.
    ///
    /// PROVISIONAL: as for Rust's const generic arguments, an argument is
    /// read as a type unless it starts with a literal, `-` or `{`, which can
    /// only start a value. So `Buf(16)` and `Buf({ N + 1 })` are values,
    /// while `Buf(N)` is a path type that a later stage may resolve to a
    /// constant.
    fn const_arg(&mut self) -> ConstArg {
        let kind = self.kind();
        if lit_kind(kind).is_some() || matches!(kind, TokenKind::Minus | TokenKind::LBrace) {
            ConstArg::Expr(self.expr())
        } else {
            ConstArg::Type(self.ty())
        }
    }

    /// `()`, `(T)`, `(T,)` or `(A, B)`.
    fn tuple_type(&mut self) -> TypeKind {
        let open = self.bump().span;
        if self.eat(TokenKind::RParen) {
            return TypeKind::Tuple(crate::ast::List::EMPTY);
        }
        let first = self.ty();
        if self.eat(TokenKind::RParen) {
            return TypeKind::Paren(first);
        }
        let mut elems = vec![first];
        if self.eat(TokenKind::Comma) {
            elems.extend(self.comma_list(TokenKind::RParen, |p| Some(p.ty())));
        }
        self.close(Delimiter::Paren, open);
        TypeKind::Tuple(self.ast.alloc_list(elems))
    }

    /// `weak gc T`, `weak rc T`, `pinned gc T` or `indirect gc T`.
    ///
    /// PROVISIONAL: a qualifier without the pointer it needs (`weak T`,
    /// `pinned rc T`) is an error; the type after it is still parsed, and
    /// the whole is an `Error` node. The docs list only the four forms.
    fn qualified_pointer(&mut self, qualifier: Qualifier) -> TypeKind {
        let start = self.start();
        self.bump();
        let kind = match (qualifier, self.kind()) {
            (Qualifier::Weak, TokenKind::KwGc) => Some(PointerKind::WeakGc),
            (Qualifier::Weak, TokenKind::KwRc) => Some(PointerKind::WeakRc),
            (Qualifier::Pinned, TokenKind::KwGc) => Some(PointerKind::PinnedGc),
            (Qualifier::Indirect, TokenKind::KwGc) => Some(PointerKind::IndirectGc),
            _ => None,
        };
        match kind {
            Some(kind) => {
                self.bump();
                let inner = self.ty();
                TypeKind::Pointer { kind, inner }
            }
            None => {
                // Skip a pointer word of the wrong kind, then the type.
                if matches!(self.kind(), TokenKind::KwGc | TokenKind::KwRc) {
                    self.bump();
                }
                self.ty();
                let span = self.span_from(start);
                self.diagnostics
                    .push(ParseError::MissingPointer { qualifier, span });
                TypeKind::Error
            }
        }
    }

    /// `record { .. }`, `object { .. }` or `dynamic { .. }`, at the keyword.
    fn shape(&mut self, kind: ShapeKind) -> TypeKind {
        self.bump();
        if !self.at(TokenKind::LBrace) {
            self.expected(Expected::Token(TokenKind::LBrace));
            return TypeKind::Error;
        }
        let open = self.bump().span;
        let mut open_shape = false;
        let fields = self.comma_list(TokenKind::RBrace, |p| {
            if open_shape {
                // Fields after `..`.
                p.expected(Expected::Token(TokenKind::RBrace));
                p.skip_until(&[TokenKind::Comma]);
                return None;
            }
            if p.at(TokenKind::DotDot) {
                let span = p.bump().span;
                if kind != ShapeKind::Dynamic {
                    p.diagnostics
                        .push(ParseError::OpenShapeOutsideDynamic { shape: kind, span });
                }
                open_shape = true;
                return None;
            }
            p.shape_field(kind)
        });
        self.close(Delimiter::Brace, open);
        TypeKind::Shape {
            kind,
            fields: self.ast.alloc_list(fields),
            open: open_shape,
        }
    }

    /// `name: T`, or `name?: T` in `dynamic`.
    fn shape_field(&mut self, kind: ShapeKind) -> Option<ShapeField> {
        let start = self.start();
        let Some(name) = self.expect_ident() else {
            self.skip_until(&[TokenKind::Comma]);
            return None;
        };
        let optional = self.at(TokenKind::Question);
        if optional {
            let span = self.bump().span;
            if kind != ShapeKind::Dynamic {
                self.diagnostics
                    .push(ParseError::OptionalFieldOutsideDynamic { shape: kind, span });
            }
        }
        self.expect(TokenKind::Colon);
        let ty = self.ty();
        Some(ShapeField {
            name,
            optional,
            ty,
            span: self.span_from(start),
        })
    }

    /// `enum { A, B: T }`, at the keyword (S5). A variant is a name, with
    /// an optional payload of exactly one type.
    fn enum_type(&mut self) -> TypeKind {
        self.bump();
        if !self.at(TokenKind::LBrace) {
            self.expected(Expected::Token(TokenKind::LBrace));
            return TypeKind::Error;
        }
        let open = self.bump().span;
        let variants = self.comma_list(TokenKind::RBrace, |p| {
            let start = p.start();
            let Some(name) = p.expect_ident() else {
                p.skip_until(&[TokenKind::Comma]);
                return None;
            };
            let payload = p.eat(TokenKind::Colon).then(|| p.ty());
            Some(Variant {
                name,
                payload,
                span: p.span_from(start),
            })
        });
        self.close(Delimiter::Brace, open);
        TypeKind::Enum(self.ast.alloc_list(variants))
    }

    /// `fn(A, B) -> R` or `proc(A) -> R`, at the keyword.
    ///
    /// The parameters are types only, without names.
    fn routine_type(&mut self, kind: RoutineKind) -> TypeKind {
        self.bump();
        let params = if self.at(TokenKind::LParen) {
            let open = self.bump().span;
            let params = self.comma_list(TokenKind::RParen, |p| Some(p.ty()));
            self.close(Delimiter::Paren, open);
            self.ast.alloc_list(params)
        } else {
            self.expected(Expected::Token(TokenKind::LParen));
            crate::ast::List::EMPTY
        };
        let ret = self.eat(TokenKind::Arrow).then(|| self.ty());
        TypeKind::Routine { kind, params, ret }
    }
}
