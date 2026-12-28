//! Types, lowered one to one. An expression inside a type (an array length,
//! a `const` argument) is lowered behind a jump barrier: whether a `break`
//! there could leave a loop outside the type is not HIR's question.

use cyallo_parser::ast::{self, TypeKind as A};

use super::{JumpScope, Lowerer};
use crate::hir::{
    AssocConstraint, ConstArg, ExprId, List, ShapeField, Type, TypeId, TypeKind, Variant,
    WorldEntry, WorldEntryKind,
};

impl Lowerer<'_> {
    /// Lowers the type `id`.
    pub(crate) fn ty(&mut self, id: ast::TypeId) -> TypeId {
        let ty = *self.ast.ty(id);
        let kind = match ty.kind {
            A::Error => TypeKind::Error,
            A::Path {
                path,
                args,
                constraints,
            } => TypeKind::Path {
                path: self.path(path),
                args: args.map(|args| self.const_args(args)),
                constraints: self.assoc_constraints(constraints),
            },
            // Parentheses group and mean nothing more, so no later stage
            // sees them.
            A::Paren(inner) => return self.ty(inner),
            A::Tuple(elems) => TypeKind::Tuple(self.types(elems)),
            A::Array { elem, len } => TypeKind::Array {
                elem: self.ty(elem),
                len: self.type_expr(len),
            },
            A::Slice(elem) => TypeKind::Slice(self.ty(elem)),
            A::Ranged { base, start, end } => TypeKind::Ranged {
                base: self.ty(base),
                start: start.map(|start| self.type_expr(start)),
                end: end.map(|end| self.type_expr(end)),
            },
            A::Ref {
                lifetime,
                mutable,
                inner,
            } => TypeKind::Ref {
                lifetime,
                mutable,
                inner: self.ty(inner),
            },
            A::Pointer { kind, inner } => TypeKind::Pointer {
                kind,
                inner: self.ty(inner),
            },
            A::Dyn { traits, lifetime } => TypeKind::Dyn {
                traits: self.ty(traits),
                lifetime,
            },
            A::Bounds(bounds) => TypeKind::Bounds(self.types(bounds)),
            A::Maybe(inner) => TypeKind::Maybe(self.ty(inner)),
            A::Qualified {
                self_ty,
                trait_ref,
                name,
            } => TypeKind::Qualified {
                self_ty: self.ty(self_ty),
                trait_ref: self.ty(trait_ref),
                name,
            },
            A::World(entries) => TypeKind::World(self.world_entries(entries)),
            A::Shape {
                kind,
                gives_up,
                fields,
                open,
                non_exhaustive,
            } => TypeKind::Shape {
                kind,
                gives_up: self.types(gives_up),
                fields: self.shape_fields(fields),
                open,
                non_exhaustive,
            },
            A::Enum {
                gives_up,
                variants,
                non_exhaustive,
            } => TypeKind::Enum {
                gives_up: self.types(gives_up),
                variants: self.variants(variants),
                non_exhaustive,
            },
            A::Trait { supertraits, items } => TypeKind::Trait {
                supertraits: self.types(supertraits),
                items: self.items(items),
            },
            A::Routine { kind, params, ret } => TypeKind::Routine {
                kind,
                params: self.types(params),
                ret: self.opt_ty(ret),
            },
        };
        self.hir.alloc_type(Type {
            kind,
            span: ty.span,
        })
    }

    /// Lowers an optional type.
    pub(crate) fn opt_ty(&mut self, id: Option<ast::TypeId>) -> Option<TypeId> {
        id.map(|id| self.ty(id))
    }

    /// Lowers a list of types, in order.
    fn types(&mut self, list: ast::List<ast::TypeId>) -> List<TypeId> {
        self.lower_list(list, |l, id| l.ty(id))
    }

    /// Lowers an expression that is part of a type.
    fn type_expr(&mut self, id: ast::ExprId) -> ExprId {
        self.with_scope(JumpScope::Barrier, |l| l.expr(id))
    }

    /// Lowers `[Item = T, ..]` constraints.
    fn assoc_constraints(
        &mut self,
        list: ast::List<ast::AssocConstraint>,
    ) -> List<AssocConstraint> {
        self.lower_list(list, |l, c| AssocConstraint {
            name: c.name,
            ty: l.ty(c.ty),
            span: c.span,
        })
    }

    /// Lowers the entries of a world, unresolved.
    fn world_entries(&mut self, list: ast::List<ast::WorldEntry>) -> List<WorldEntry> {
        self.lower_list(list, |l, entry| WorldEntry {
            kind: match entry.kind {
                ast::WorldEntryKind::Error => WorldEntryKind::Error,
                ast::WorldEntryKind::Import {
                    path,
                    alias,
                    members,
                } => WorldEntryKind::Import {
                    path: l.path(path),
                    alias,
                    members: members.map(|members| l.items(members)),
                },
                ast::WorldEntryKind::Export(item) => WorldEntryKind::Export(l.item(item)),
                ast::WorldEntryKind::Include(path) => WorldEntryKind::Include(l.path(path)),
            },
            span: entry.span,
        })
    }

    /// Lowers `const` arguments: of a type-building call, `::[..]` or
    /// `.[..]`. Each is lowered behind a jump barrier.
    pub(crate) fn const_args(&mut self, list: ast::List<ast::ConstArg>) -> List<ConstArg> {
        self.lower_list(list, |l, arg| match arg {
            ast::ConstArg::Type(ty) => ConstArg::Type(l.ty(ty)),
            ast::ConstArg::Expr(expr) => ConstArg::Expr(l.type_expr(expr)),
            ast::ConstArg::Lifetime(lifetime) => ConstArg::Lifetime(lifetime),
        })
    }

    /// Lowers the fields of a shape type.
    fn shape_fields(&mut self, list: ast::List<ast::ShapeField>) -> List<ShapeField> {
        self.lower_list(list, |l, field| ShapeField {
            name: field.name,
            visibility: field.visibility,
            optional: field.optional,
            ty: l.ty(field.ty),
            span: field.span,
        })
    }

    /// Lowers the variants of an enum type.
    fn variants(&mut self, list: ast::List<ast::Variant>) -> List<Variant> {
        self.lower_list(list, |l, variant| Variant {
            name: variant.name,
            payload: l.opt_ty(variant.payload),
            span: variant.span,
        })
    }
}
