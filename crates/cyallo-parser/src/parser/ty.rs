//! Types: paths and type-building calls, tuples, arrays and slices,
//! references, pointer prefixes, `dyn`, shape types, routine types, bounds
//! (`A + B`, S4) and `world { .. }` (S29).

use crate::ast::Lifetime;
use cyallo_lexer::{Span, TokenKind};

use super::atom::{Angles, lit_kind, starts_path};
use super::{AMPERSAND_LEN, ANGLE_LEN, Parser};
use crate::ast::{
    AssocConstraint, ConstArg, List, PointerKind, RoutineKind, ShapeField, ShapeKind, TypeId,
    TypeKind, Variant, Visibility, WorldEntry, WorldEntryKind,
};
use crate::error::{Delimiter, Edit, Expected, Fix, ItemContext, ParseError, Qualifier};

impl Parser<'_> {
    /// Parses a type.
    pub(crate) fn ty(&mut self) -> TypeId {
        let start = self.start();
        let ty = self.ty_without_range();
        if self.at(TokenKind::KwIn) {
            return self.ranged_type(ty, start);
        }
        ty
    }

    /// Parses the type after a prefix, as after `&`, which leaves an `in`
    /// for the whole type to report: a range is a suffix, so after a prefix
    /// it doesn't show which of the two applies first (S44).
    fn ty_without_range(&mut self) -> TypeId {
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

    /// A type where a bound goes: the type of a `const` or generic
    /// parameter (S4). `A + B` is several bounds at once, and `?Sized`
    /// lifts the implicit `Sized` (Q41.3).
    pub(crate) fn bound_type(&mut self) -> TypeId {
        let start = self.start();
        let first = self.bound_term();
        if !self.at(TokenKind::Plus) {
            return first;
        }
        let bounds = self.ast.list_mark();
        self.ast.list_push(first);
        while self.eat(TokenKind::Plus) {
            let bound = self.bound_term();
            self.ast.list_push(bound);
        }
        let span = self.span_from(start);
        let bounds = self.ast.list_finish(bounds);
        self.ast.alloc_type(TypeKind::Bounds(bounds), span)
    }

    /// One bound: a type, or `?` and one.
    fn bound_term(&mut self) -> TypeId {
        if !self.at(TokenKind::Question) {
            return self.ty();
        }
        let start = self.start();
        self.bump();
        let inner = self.ty();
        let span = self.span_from(start);
        self.ast.alloc_type(TypeKind::Maybe(inner), span)
    }

    /// `<T as Trait>::Name` (S42). `<<` opens two.
    fn qualified_type(&mut self, start: u32) -> TypeKind {
        let two = self.bump().kind == TokenKind::Shl;
        let mut self_ty = self.ty();
        if two {
            let kind = self.qualified_rest(self_ty);
            // It opens at the second `<`.
            let span = self.span_from(start + ANGLE_LEN);
            self_ty = self.ast.alloc_type(kind, span);
        }
        self.qualified_rest(self_ty)
    }

    /// What follows the type in `<T as Trait>::Name`.
    fn qualified_rest(&mut self, self_ty: TypeId) -> TypeKind {
        if !self.expect(TokenKind::KwAs) {
            return TypeKind::Error;
        }
        if !starts_path(self.kind()) {
            self.expected(Expected::Identifier);
            return TypeKind::Error;
        }
        let start = self.start();
        let kind = self.path_type();
        let span = self.span_from(start);
        let trait_ref = self.ast.alloc_type(kind, span);
        if !self.expect(TokenKind::Gt) || !self.expect(TokenKind::PathSep) {
            return TypeKind::Error;
        }
        match self.expect_ident() {
            Some(name) => TypeKind::Qualified {
                self_ty,
                trait_ref,
                name,
            },
            None => TypeKind::Error,
        }
    }

    /// See [`Self::ty`].
    fn ty_kind(&mut self, start: u32) -> TypeKind {
        match self.kind() {
            kind if starts_path(kind) => self.path_type(),
            TokenKind::Lt | TokenKind::Shl => self.qualified_type(start),
            TokenKind::LParen => self.tuple_type(),
            TokenKind::LBracket => self.bracket_type(start),
            TokenKind::And => {
                self.bump();
                let lifetime = self.lifetime();
                let mutable = self.eat(TokenKind::KwMut);
                let inner = self.ty_without_range();
                TypeKind::Ref {
                    lifetime,
                    mutable,
                    inner,
                }
            }
            TokenKind::AndAnd => {
                // `&&T` is `& &T`.
                self.bump();
                let lifetime = self.lifetime();
                let mutable = self.eat(TokenKind::KwMut);
                let inner = self.ty_without_range();
                let span = self.span_from(start + AMPERSAND_LEN);
                let inner = self.ast.alloc_type(
                    TypeKind::Ref {
                        lifetime,
                        mutable,
                        inner,
                    },
                    span,
                );
                TypeKind::Ref {
                    lifetime: None,
                    mutable: false,
                    inner,
                }
            }
            TokenKind::KwGc | TokenKind::KwRc => {
                let kind = if self.bump().kind == TokenKind::KwRc {
                    PointerKind::Rc
                } else if self.eat(TokenKind::KwRef) {
                    PointerKind::GcRef
                } else {
                    PointerKind::Gc
                };
                let inner = self.ty_without_range();
                TypeKind::Pointer { kind, inner }
            }
            TokenKind::KwWeak => self.qualified_pointer(Qualifier::Weak),
            TokenKind::KwPinned => self.qualified_pointer(Qualifier::Pinned),
            TokenKind::KwIndirect => self.qualified_pointer(Qualifier::Indirect),
            TokenKind::KwFrozen => self.qualified_pointer(Qualifier::Frozen),
            TokenKind::KwDyn => {
                self.bump();
                if !starts_path(self.kind()) {
                    self.expected(Expected::Identifier);
                    return TypeKind::Error;
                }
                // `dyn A + B` takes several trait paths (S4).
                let trait_start = self.start();
                let bounds = self.ast.list_mark();
                let mut last;
                loop {
                    let path_start = self.start();
                    let kind = self.path_type();
                    let span = self.span_from(path_start);
                    let bound = self.ast.alloc_type(kind, span);
                    self.ast.list_push(bound);
                    last = bound;
                    if !(self.at(TokenKind::Plus) && starts_path(self.nth(1))) {
                        break;
                    }
                    self.bump();
                }
                let inner = if self.ast.list_len(&bounds) == 1 {
                    // A single trait needs no `Bounds` node.
                    self.ast.list_discard(bounds);
                    last
                } else {
                    let span = self.span_from(trait_start);
                    let bounds = self.ast.list_finish(bounds);
                    self.ast.alloc_type(TypeKind::Bounds(bounds), span)
                };
                // `dyn A + 'a`: the object's lifetime bound, last (S41).
                let lifetime = if self.at(TokenKind::Plus) && self.nth(1) == TokenKind::Lifetime {
                    self.bump();
                    self.lifetime()
                } else {
                    None
                };
                TypeKind::Dyn {
                    traits: inner,
                    lifetime,
                }
            }
            TokenKind::KwRecord => self.shape(ShapeKind::Record),
            TokenKind::KwObject => self.shape(ShapeKind::Object),
            TokenKind::KwDynamic => self.shape(ShapeKind::Dynamic),
            TokenKind::KwEnum => self.enum_type(),
            TokenKind::KwTrait => {
                self.bump();
                // `trait: Eq + Hash { .. }` (S30).
                let supertraits = self.ast.list_mark();
                if self.eat(TokenKind::Colon) {
                    loop {
                        let supertrait = self.ty();
                        self.ast.list_push(supertrait);
                        if !self.eat(TokenKind::Plus) {
                            break;
                        }
                    }
                }
                let supertraits = self.ast.list_finish(supertraits);
                TypeKind::Trait {
                    supertraits,
                    items: self.braced_items(ItemContext::Trait),
                }
            }
            TokenKind::KwFn => self.routine_type(RoutineKind::Fn),
            TokenKind::KwProc => self.routine_type(RoutineKind::Proc),
            TokenKind::KwUnsafe if self.nth(1) == TokenKind::KwProc => {
                self.bump();
                self.routine_type(RoutineKind::UnsafeProc)
            }
            TokenKind::KwUnsafe if self.nth(1) == TokenKind::KwFn => {
                let span = self.bump().span;
                self.diagnostics.push(ParseError::UnsafeFn {
                    span,
                    fix: Fix::one(Edit::replace(self.span(), "proc")),
                });
                self.routine_type(RoutineKind::Fn)
            }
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
        let path = self.type_path();
        self.skip_misplaced_type_arguments();
        // `Iterator(Item = T)` is reported, with a fix, and its constraints
        // are kept as if they were written in brackets.
        // The constraints list stays open while the arguments are read, so
        // `Item = T` among them can join it.
        let constraints = self.ast.list_mark::<AssocConstraint>();
        let mut misplaced = 0_usize;
        let parens_start = self.start();
        let args = if self.at(TokenKind::LParen) {
            let open = self.bump().span;
            let args = self.comma_list(TokenKind::RParen, |p| {
                if p.at(TokenKind::Ident) && p.nth(1) == TokenKind::Eq {
                    let constraint = p.assoc_constraint()?;
                    p.ast.list_push(constraint);
                    misplaced += 1;
                    return None;
                }
                Some(p.const_arg())
            });
            self.close(Delimiter::Paren, open);
            Some(args)
        } else {
            None
        };
        if self.at(TokenKind::LBracket) {
            let open = self.bump().span;
            self.comma_items(TokenKind::RBracket, Self::assoc_constraint);
            self.close(Delimiter::Bracket, open);
        }
        let constraints = self.ast.list_finish(constraints);
        if misplaced > 0 {
            let region = Span {
                start: parens_start,
                end: self.span_from(parens_start).end,
            };
            let written = self.ast.list(constraints);
            let fix = self.constraints_fix(
                region,
                args.map_or(&[][..], |args| self.ast.list(args)),
                written,
            );
            let span = Span {
                start: written[0].span.start,
                end: written[misplaced - 1].span.end,
            };
            self.diagnostics
                .push(ParseError::ConstraintNotInBrackets { span, fix });
        }
        // `Iterator(Item = T)` alone is not a call.
        let args = args.filter(|args| !args.is_empty() || misplaced == 0);
        TypeKind::Path {
            path,
            args,
            constraints,
        }
    }

    /// The fix for constraints written in parentheses: everything from
    /// the `(` to the end of the path type (`region`) rewritten as the
    /// arguments in parentheses, if any are left, then every constraint in
    /// brackets.
    fn constraints_fix(
        &self,
        region: Span,
        args: &[ConstArg],
        constraints: &[AssocConstraint],
    ) -> Fix {
        let join = |spans: &mut dyn Iterator<Item = Span>| -> String {
            spans
                .map(|span| self.text_of(span))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut arg_spans = args.iter().map(|arg| match *arg {
            ConstArg::Type(ty) => self.ast.ty(ty).span,
            ConstArg::Expr(expr) => self.ast.expr(expr).span,
            ConstArg::Lifetime(lifetime) => lifetime.span,
        });
        let mut text = String::new();
        if !args.is_empty() {
            text.push('(');
            text.push_str(&join(&mut arg_spans));
            text.push(')');
        }
        text.push('[');
        text.push_str(&join(&mut constraints.iter().map(|c| c.span)));
        text.push(']');
        Fix {
            edits: vec![Edit { span: region, text }],
        }
    }

    /// One `Item = T` of `[Item = T, ..]` after a path type: a constraint
    /// on the trait's associated `const` items (S34), as Rust's
    /// `<Item = T>`.
    fn assoc_constraint(&mut self) -> Option<AssocConstraint> {
        let start = self.start();
        let Some(name) = self.expect_ident() else {
            self.skip_until(&[TokenKind::Comma]);
            return None;
        };
        self.expect(TokenKind::Eq);
        let ty = self.ty();
        Some(AssocConstraint {
            name,
            ty,
            span: self.span_from(start),
        })
    }

    /// `List<i32>` or `List::[i32]`: reports it and skips the brackets.
    fn skip_misplaced_type_arguments(&mut self) {
        // After the type of a cast, `<` compares.
        if !self.in_cast_type && self.at_closed_angles() {
            self.skip_angles(
                |span, fix| ParseError::TypeArgumentsNotInParens { span, fix },
                Angles::Parens,
                None,
            );
        } else if self.at(TokenKind::PathSep) && self.nth(1) == TokenKind::LBracket {
            let sep = self.bump().span;
            let open = self.span();
            let at = self.pos;
            self.skip_group();
            // `List::[i32]` becomes `List(i32)`.
            let mut edits = vec![Edit::replace(
                Span {
                    start: sep.start,
                    end: open.end,
                },
                "(",
            )];
            if self.prev_kind() == Some(TokenKind::RBracket) {
                edits.push(Edit::replace(self.prev_span_or_start(), ")"));
            }
            self.error_at(
                at,
                ParseError::TypeArgumentsNotInParens {
                    span: open,
                    fix: Fix::many(edits),
                },
            );
        }
    }

    /// The type after `as` or `as?`.
    pub(crate) fn cast_type(&mut self) -> TypeId {
        let around = std::mem::replace(&mut self.in_cast_type, true);
        let ty = self.ty();
        self.in_cast_type = around;
        ty
    }

    /// One argument of a type-building call: a type, or any value.
    ///
    /// Decided (Q24, parser 6; revised): an argument is whatever it parses
    /// as. One that starts with a token only a value starts with, as a
    /// literal, `-`, `!`, `{`, `.{` or `$`, is a value: `Buf(16)`,
    /// `H(.{ on: true })`. Anything else is read as a type, and a plain path
    /// that something other than the argument's end follows goes on as a
    /// value: `Buf(N + 1)`, `H(Options { on: true })`. A path alone, as
    /// `Buf(N)`, stays a path type that a later stage may resolve to a
    /// constant.
    pub(crate) fn const_arg(&mut self) -> ConstArg {
        if let Some(lifetime) = self.lifetime() {
            return ConstArg::Lifetime(lifetime);
        }
        let kind = self.kind();
        if lit_kind(kind).is_some()
            || matches!(
                kind,
                TokenKind::Minus
                    | TokenKind::Bang
                    | TokenKind::LBrace
                    | TokenKind::DotBrace
                    | TokenKind::Dollar
            )
            || self.value_ahead()
        {
            return ConstArg::Expr(self.expr());
        }
        let start = self.start();
        let ty = self.ty();
        if matches!(
            self.kind(),
            TokenKind::Comma | TokenKind::RParen | TokenKind::RBracket | TokenKind::Eof
        ) {
            return ConstArg::Type(ty);
        }
        match self.ast.ty(ty).kind {
            TypeKind::Path {
                path,
                args: None,
                constraints,
            } if constraints.is_empty() => ConstArg::Expr(self.value_after_path(path, start)),
            _ => ConstArg::Type(ty),
        }
    }

    /// True if the argument ahead, which starts like a type, is a value:
    /// a tuple holding one, as `(1, true)`, or an array that ends the
    /// argument, as `[1, 2]`, since an array type has its element type
    /// after the `]`. What braces hold, as a record type's fields, or
    /// brackets, as an array type's length, doesn't count.
    fn value_ahead(&self) -> bool {
        let tuple = self.at(TokenKind::LParen);
        let mut depth = 0usize;
        let mut braces = 0usize;
        for i in 0.. {
            let kind = self.nth(i);
            match kind {
                TokenKind::Eof => return false,
                TokenKind::LBrace | TokenKind::DotBrace => braces += 1,
                TokenKind::RBrace => braces = braces.saturating_sub(1),
                _ if braces > 0 => {}
                TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RParen | TokenKind::RBracket if depth == 0 => return false,
                TokenKind::RParen | TokenKind::RBracket => {
                    depth -= 1;
                    let ends = matches!(
                        self.nth(i + 1),
                        TokenKind::Comma | TokenKind::RParen | TokenKind::RBracket
                    );
                    if depth == 0 && kind == TokenKind::RBracket && ends && i > 0 {
                        return true;
                    }
                }
                TokenKind::Comma if depth == 0 => return false,
                // `u8 in 0..=9` is a type, whatever its ends are.
                TokenKind::KwIn if depth == 0 || (tuple && depth == 1) => return false,
                _ if (depth == 0 || (tuple && depth == 1))
                    && (lit_kind(kind).is_some() || is_value_operator(kind)) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// The value an argument is when the path `path`, read as a type,
    /// goes on as an expression: a typed literal `path { .. }`, or `path`
    /// and what follows it, as `N + 1` or `N.max`.
    fn value_after_path(&mut self, path: crate::ast::Path, start: u32) -> crate::ast::ExprId {
        let head = if self.at(TokenKind::LBrace) {
            let open = self.bump().span;
            let (fields, rest) = self.literal_fields(Delimiter::Brace, open);
            let span = self.span_from(start);
            self.ast.alloc_expr(
                crate::ast::ExprKind::TypedLiteral { path, fields, rest },
                span,
            )
        } else {
            self.ast
                .alloc_expr(crate::ast::ExprKind::Path(path), path.span)
        };
        let expr = self.postfix(head, start);
        self.infix_loop(
            expr,
            start,
            super::prec::Prec::Lowest,
            super::Restrictions::NONE,
        )
    }

    /// `[args]`, at the `[`: the `const` arguments of `::[..]` (S4) or
    /// `.[..]` (S28), read as in a type-building call.
    pub(crate) fn bracket_args(&mut self) -> List<ConstArg> {
        let open = self.bump().span;
        let args = self.comma_list(TokenKind::RBracket, |p| Some(p.const_arg()));
        self.close(Delimiter::Bracket, open);
        args
    }

    /// `world { entries }`, at the contextual word `world` (S29).
    pub(crate) fn world_type(&mut self) -> TypeKind {
        self.bump();
        if !self.at(TokenKind::LBrace) {
            self.expected(Expected::Token(TokenKind::LBrace));
            return TypeKind::Error;
        }
        let open = self.bump().span;
        let entries = self.ast.list_mark();
        while !matches!(self.kind(), TokenKind::RBrace | TokenKind::Eof) {
            let before = self.pos;
            let entry = self.world_entry();
            self.ast.list_push(entry);
            if self.pos == before {
                self.bump();
            }
        }
        self.close(Delimiter::Brace, open);
        TypeKind::World(self.ast.list_finish(entries))
    }

    /// One world entry: `import path [as name] (; | { members })`,
    /// `export item`, or `include path;`.
    fn world_entry(&mut self) -> WorldEntry {
        let start = self.start();
        let kind = if self.at_word(b"import") {
            self.bump();
            self.world_import()
        } else if self.at_word(b"include") {
            self.bump();
            if starts_path(self.kind()) {
                let path = self.path();
                self.expect_item_semi();
                WorldEntryKind::Include(path)
            } else {
                self.expected(Expected::Identifier);
                self.item_resync();
                WorldEntryKind::Error
            }
        } else if self.at_word(b"export") {
            self.bump();
            WorldEntryKind::Export(self.item(ItemContext::World))
        } else {
            self.expected(Expected::WorldEntry);
            self.world_resync();
            WorldEntryKind::Error
        };
        WorldEntry {
            kind,
            span: self.span_from(start),
        }
    }

    /// Skips a broken world entry, keeping brackets balanced: past the
    /// next `;`, or up to the `}` that closes the world. Unlike item
    /// recovery it does not stop at item words such as `use`, since only
    /// contextual words start an entry.
    fn world_resync(&mut self) {
        let mut depth = 0_usize;
        loop {
            match self.kind() {
                TokenKind::Eof => return,
                TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::DotBrace => depth += 1,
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
                _ => {}
            }
            self.bump();
        }
    }

    /// The rest of `import path [as name] (; | { members })`.
    fn world_import(&mut self) -> WorldEntryKind {
        if !starts_path(self.kind()) {
            self.expected(Expected::Identifier);
            self.item_resync();
            return WorldEntryKind::Error;
        }
        let path = self.path();
        let alias = if self.eat(TokenKind::KwAs) {
            self.expect_ident()
        } else {
            None
        };
        let members = if self.at(TokenKind::LBrace) {
            Some(self.braced_items(ItemContext::World))
        } else {
            self.expect_item_semi();
            None
        };
        WorldEntryKind::Import {
            path,
            alias,
            members,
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
        let elems = self.ast.list_mark();
        self.ast.list_push(first);
        if self.eat(TokenKind::Comma) {
            self.comma_items(TokenKind::RParen, |p| Some(p.ty()));
        }
        self.close(Delimiter::Paren, open);
        TypeKind::Tuple(self.ast.list_finish(elems))
    }

    /// `weak gc T`, `weak rc T`, `pinned gc T` or `indirect gc T`.
    ///
    /// A qualifier without the pointer it needs (`weak T`, `pinned rc T`)
    /// is an error (Q24, parser 8); the type after it is still parsed, and
    /// the whole is an `Error` node.
    fn qualified_pointer(&mut self, qualifier: Qualifier) -> TypeKind {
        let start = self.start();
        let word = self.bump().span;
        // `pinned rc T` becomes `pinned gc T`; `weak T` becomes `weak gc T`.
        let pointer_fix = if matches!(self.kind(), TokenKind::KwGc | TokenKind::KwRc) {
            Fix::one(Edit::replace(self.span(), "gc"))
        } else {
            Fix::one(Edit::insert(word.end, " gc"))
        };
        let kind = match (qualifier, self.kind()) {
            (Qualifier::Weak, TokenKind::KwGc) => Some(PointerKind::WeakGc),
            (Qualifier::Weak, TokenKind::KwRc) => Some(PointerKind::WeakRc),
            (Qualifier::Pinned, TokenKind::KwGc) => Some(PointerKind::PinnedGc),
            (Qualifier::Indirect, TokenKind::KwGc) => Some(PointerKind::IndirectGc),
            (Qualifier::Frozen, TokenKind::KwGc) => Some(PointerKind::FrozenGc),
            _ => None,
        };
        match kind {
            Some(mut kind) => {
                self.bump();
                if kind == PointerKind::FrozenGc && self.eat(TokenKind::KwRef) {
                    kind = PointerKind::FrozenGcRef;
                }
                let inner = self.ty_without_range();
                TypeKind::Pointer { kind, inner }
            }
            None => {
                // Skip a pointer word of the wrong kind, then the type.
                if matches!(self.kind(), TokenKind::KwGc | TokenKind::KwRc) {
                    self.bump();
                }
                self.ty();
                let span = self.span_from(start);
                self.diagnostics.push(ParseError::MissingPointer {
                    qualifier,
                    span,
                    fix: pointer_fix,
                });
                TypeKind::Error
            }
        }
    }

    /// `[N]T`, an array, or `[]T`, a slice (S37). A slice is unsized, so it
    /// is written behind a reference, `&[]u8`; that is checked with types.
    /// Rust's `[T; N]` and `[T]` are read too, and reported with a fix.
    fn bracket_type(&mut self, start: u32) -> TypeKind {
        let (after, rust_array) = self.bracket_group(0);
        if rust_array || !super::can_start_type(self.nth(after)) {
            return self.rust_bracket_type(start);
        }
        let open = self.bump().span;
        if self.eat(TokenKind::RBracket) {
            return TypeKind::Slice(self.ty_without_range());
        }
        let len = self.expr();
        self.close(Delimiter::Bracket, open);
        let elem = self.ty_without_range();
        TypeKind::Array { elem, len }
    }

    /// Rust's `[T; N]` or `[T]`, reported with a fix that writes `[N]T` or
    /// `[]T`.
    fn rust_bracket_type(&mut self, start: u32) -> TypeKind {
        let open = self.bump().span;
        let elem = self.ty();
        let len = self.eat(TokenKind::Semi).then(|| self.expr());
        self.close(Delimiter::Bracket, open);
        let span = self.span_from(start);
        let elem_text = self.text_of(self.ast.ty(elem).span);
        let (kind, text) = match len {
            Some(len) => (
                TypeKind::Array { elem, len },
                format!("[{}]{elem_text}", self.text_of(self.ast.expr(len).span)),
            ),
            None => (TypeKind::Slice(elem), format!("[]{elem_text}")),
        };
        self.diagnostics.push(ParseError::RustBracketType {
            span,
            fix: Fix::one(Edit::replace(span, text)),
        });
        kind
    }

    /// A lifetime, `'a` or `'_` (Q33), if one is next.
    pub(crate) fn lifetime(&mut self) -> Option<Lifetime> {
        self.at(TokenKind::Lifetime).then(|| Lifetime {
            span: self.bump().span,
        })
    }

    /// `record { .. }`, `object { .. }` or `dynamic { .. }`, at the keyword.
    fn shape(&mut self, kind: ShapeKind) -> TypeKind {
        self.bump();
        let gives_up = self.marker_header();
        if !self.at(TokenKind::LBrace) {
            self.expected(Expected::Token(TokenKind::LBrace));
            return TypeKind::Error;
        }
        let open = self.bump().span;
        let mut open_shape = false;
        let mut non_exhaustive = false;
        let fields = self.comma_list(TokenKind::RBrace, |p| {
            if open_shape || non_exhaustive {
                // Fields after `..` or `_`.
                p.expected(Expected::Token(TokenKind::RBrace));
                p.skip_until(&[TokenKind::Comma]);
                return None;
            }
            if p.at(TokenKind::Underscore) {
                let span = p.bump().span;
                if kind == ShapeKind::Dynamic {
                    // A view is open with `..`; `_` is for a type that may grow.
                    p.diagnostics.push(ParseError::NonExhaustiveView {
                        span,
                        fix: Fix::one(Edit::replace(span, "..")),
                    });
                    open_shape = true;
                } else {
                    non_exhaustive = true;
                }
                return None;
            }
            if p.at(TokenKind::DotDot) {
                let before = p.prev_kind().zip(p.prev_span());
                let span = p.bump().span;
                if kind == ShapeKind::Record {
                    // Remove the `..` with the comma before it.
                    let remove = match before {
                        Some((TokenKind::Comma, comma)) => Span {
                            start: comma.start,
                            end: span.end,
                        },
                        _ => span,
                    };
                    p.diagnostics.push(ParseError::OpenRecord {
                        span,
                        fix: Fix::one(Edit::delete(remove)),
                    });
                }
                open_shape = true;
                return None;
            }
            p.shape_field(kind)
        });
        self.close(Delimiter::Brace, open);
        TypeKind::Shape {
            kind,
            gives_up,
            fields,
            open: open_shape,
            non_exhaustive,
        }
    }

    /// The markers a record, object, view or enum gives up, after its
    /// keyword: `: !Plain + !Send` (Q34.4). Empty without a `:`. A marker
    /// written without its `!` is reported, with a fix that adds it, and
    /// kept.
    fn marker_header(&mut self) -> List<TypeId> {
        let markers = self.ast.list_mark();
        if self.eat(TokenKind::Colon) {
            loop {
                if !self.eat(TokenKind::Bang) {
                    let span = self.span();
                    self.diagnostics.push(ParseError::MarkerWithoutBang {
                        span,
                        fix: Fix::one(Edit::insert(span.start, "!")),
                    });
                }
                if !starts_path(self.kind()) {
                    self.expected(Expected::Type);
                    break;
                }
                let start = self.start();
                let kind = self.path_type();
                let span = self.span_from(start);
                let marker = self.ast.alloc_type(kind, span);
                self.ast.list_push(marker);
                if !self.eat(TokenKind::Plus) {
                    break;
                }
            }
        }
        self.ast.list_finish(markers)
    }

    /// `name: T`, or `name?: T` in `dynamic`.
    fn shape_field(&mut self, kind: ShapeKind) -> Option<ShapeField> {
        let start = self.start();
        // A field takes its record's visibility; only `priv` narrows it.
        let visibility = if matches!(self.kind(), TokenKind::KwPub | TokenKind::KwPriv) {
            let word = self.bump();
            let fix = Fix::one(Edit::delete(Span {
                start: word.span.start,
                end: self.start(),
            }));
            if kind == ShapeKind::Dynamic {
                self.diagnostics.push(ParseError::PubFieldInView {
                    span: word.span,
                    fix,
                });
                Visibility::Component
            } else if word.kind == TokenKind::KwPub {
                self.diagnostics.push(ParseError::PubOnField {
                    span: word.span,
                    fix,
                });
                Visibility::Component
            } else {
                Visibility::Priv
            }
        } else {
            Visibility::Component
        };
        let Some(name) = self.expect_name() else {
            self.skip_until(&[TokenKind::Comma]);
            return None;
        };
        let optional = self.at(TokenKind::Question);
        if optional {
            let span = self.bump().span;
            if kind != ShapeKind::Dynamic {
                self.diagnostics
                    .push(ParseError::OptionalFieldOutsideDynamic {
                        shape: kind,
                        span,
                        fix: Fix::one(Edit::delete(span)),
                    });
            }
        }
        self.expect(TokenKind::Colon);
        let ty = self.ty();
        Some(ShapeField {
            name,
            visibility,
            optional,
            ty,
            span: self.span_from(start),
        })
    }

    /// `enum { A, B: T }`, at the keyword (S5). A variant is a name, with
    /// an optional payload of exactly one type.
    fn enum_type(&mut self) -> TypeKind {
        self.bump();
        let gives_up = self.marker_header();
        if !self.at(TokenKind::LBrace) {
            self.expected(Expected::Token(TokenKind::LBrace));
            return TypeKind::Error;
        }
        let open = self.bump().span;
        let mut non_exhaustive = false;
        let variants = self.comma_list(TokenKind::RBrace, |p| {
            if non_exhaustive {
                // Variants after `_`.
                p.expected(Expected::Token(TokenKind::RBrace));
                p.skip_until(&[TokenKind::Comma]);
                return None;
            }
            if p.eat(TokenKind::Underscore) {
                non_exhaustive = true;
                return None;
            }
            let start = p.start();
            // A variant takes its enum's visibility (Q30.6).
            if matches!(p.kind(), TokenKind::KwPub | TokenKind::KwPriv) {
                let word = p.bump();
                let fix = Fix::one(Edit::delete(Span {
                    start: word.span.start,
                    end: p.start(),
                }));
                p.diagnostics.push(ParseError::VisibilityOnVariant {
                    span: word.span,
                    fix,
                });
            }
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
        TypeKind::Enum {
            gives_up,
            variants,
            non_exhaustive,
        }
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
            params
        } else {
            self.expected(Expected::Token(TokenKind::LParen));
            crate::ast::List::EMPTY
        };
        let ret = self.eat(TokenKind::Arrow).then(|| self.ty());
        TypeKind::Routine { kind, params, ret }
    }
}

/// An operator only a value has, never a type: in a type, `+` joins
/// bounds, `&` and `*` make references and pointers, and `<` starts the
/// arguments the parser reports as misplaced.
fn is_value_operator(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Minus
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::Caret
            | TokenKind::EqEq
            | TokenKind::Ne
            | TokenKind::Le
            | TokenKind::Ge
            | TokenKind::OrOr
            | TokenKind::AndAnd
            | TokenKind::DotDot
            | TokenKind::DotDotEq
            | TokenKind::PipeGt
            | TokenKind::Dollar
            | TokenKind::DotBrace
            | TokenKind::DotStar
    )
}
