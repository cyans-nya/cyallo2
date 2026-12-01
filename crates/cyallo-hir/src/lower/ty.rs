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
            A::Paren(inner) => TypeKind::Paren(self.ty(inner)),
            A::Tuple(elems) => TypeKind::Tuple(self.types(elems)),
            A::Array { elem, len } => TypeKind::Array {
                elem: self.ty(elem),
                len: self.type_expr(len),
            },
            A::Slice(elem) => TypeKind::Slice(self.ty(elem)),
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
            A::Dyn(inner) => TypeKind::Dyn(self.ty(inner)),
            A::Bounds(bounds) => TypeKind::Bounds(self.types(bounds)),
            A::World(entries) => TypeKind::World(self.world_entries(entries)),
            A::Shape {
                kind,
                fields,
                open,
                non_exhaustive,
            } => TypeKind::Shape {
                kind,
                fields: self.shape_fields(fields),
                open,
                non_exhaustive,
            },
            A::Enum {
                variants,
                non_exhaustive,
            } => TypeKind::Enum {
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
        let ast = self.ast;
        let ids = ast.list(list).iter().map(|&id| self.ty(id)).collect();
        self.list(ids)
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
        let ast = self.ast;
        let constraints = ast
            .list(list)
            .iter()
            .map(|c| AssocConstraint {
                name: c.name,
                ty: self.ty(c.ty),
                span: c.span,
            })
            .collect();
        self.list(constraints)
    }

    /// Lowers the entries of a world, unresolved.
    fn world_entries(&mut self, list: ast::List<ast::WorldEntry>) -> List<WorldEntry> {
        let ast = self.ast;
        let entries = ast
            .list(list)
            .iter()
            .map(|entry| WorldEntry {
                kind: match entry.kind {
                    ast::WorldEntryKind::Error => WorldEntryKind::Error,
                    ast::WorldEntryKind::Import {
                        path,
                        alias,
                        members,
                    } => WorldEntryKind::Import {
                        path: self.path(path),
                        alias,
                        members: members.map(|members| self.items(members)),
                    },
                    ast::WorldEntryKind::Export(item) => WorldEntryKind::Export(self.item(item)),
                    ast::WorldEntryKind::Include(path) => WorldEntryKind::Include(self.path(path)),
                },
                span: entry.span,
            })
            .collect();
        self.list(entries)
    }

    /// Lowers `const` arguments: of a type-building call, `::[..]` or
    /// `.[..]`. Each is lowered behind a jump barrier.
    pub(crate) fn const_args(&mut self, list: ast::List<ast::ConstArg>) -> List<ConstArg> {
        let ast = self.ast;
        let args = ast
            .list(list)
            .iter()
            .map(|&arg| match arg {
                ast::ConstArg::Type(ty) => ConstArg::Type(self.ty(ty)),
                ast::ConstArg::Expr(expr) => ConstArg::Expr(self.type_expr(expr)),
                ast::ConstArg::Lifetime(lifetime) => ConstArg::Lifetime(lifetime),
            })
            .collect();
        self.list(args)
    }

    /// Lowers the fields of a shape type.
    fn shape_fields(&mut self, list: ast::List<ast::ShapeField>) -> List<ShapeField> {
        let ast = self.ast;
        let fields = ast
            .list(list)
            .iter()
            .map(|field| ShapeField {
                name: field.name,
                visibility: field.visibility,
                optional: field.optional,
                ty: self.ty(field.ty),
                span: field.span,
            })
            .collect();
        self.list(fields)
    }

    /// Lowers the variants of an enum type.
    fn variants(&mut self, list: ast::List<ast::Variant>) -> List<Variant> {
        let ast = self.ast;
        let variants = ast
            .list(list)
            .iter()
            .map(|variant| Variant {
                name: variant.name,
                payload: self.opt_ty(variant.payload),
                span: variant.span,
            })
            .collect();
        self.list(variants)
    }
}
