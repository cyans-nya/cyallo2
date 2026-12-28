//! A `pub` item's interface should name only `pub` items (Q30.7). Other
//! components can't name an item that isn't `pub`, so a `pub` routine that
//! takes or returns one is usually a mistake. It is a warning, as Rust's
//! lint is, since a value other components can only pass along is
//! sometimes what was meant.
//!
//! The interface of a `pub` item is:
//! - a routine's generic bounds, parameter types and return type, and, for
//!   a type-building `fn`, the type it gives;
//! - a `const`'s declared type, and its value when that is a type;
//! - in such a type, the fields not marked `priv`, the variants' payloads,
//!   and a trait's members.

use cyallo_hir::Hir;
use cyallo_hir::hir::{
    ConstArg, ExprKind, GenericParamKind, ItemId, ItemKind, List, ParamKind, Routine, TypeId,
    TypeKind, Visibility,
};

use crate::error::AirError;
use crate::program::{FileId, Program, to_index};
use crate::res::{DefId, Res};
use crate::resolve::Resolution;

/// Warns about each path in a `pub` interface that names an item that
/// isn't `pub`.
pub fn check(program: &Program, resolution: &Resolution, errors: &mut impl Extend<AirError>) {
    for (index, source) in program.files.iter().enumerate() {
        let mut walk = Walk {
            program,
            resolution,
            file: FileId(to_index(index)),
            hir: &source.hir,
            errors,
        };
        for item in walk.hir.items() {
            if item.visibility == Visibility::Pub {
                walk.item_kind(item.kind);
            }
        }
    }
}

struct Walk<'a, E: Extend<AirError>> {
    program: &'a Program,
    resolution: &'a Resolution,
    file: FileId,
    hir: &'a Hir,
    errors: &'a mut E,
}

impl<E: Extend<AirError>> Walk<'_, E> {
    fn item_kind(&mut self, kind: ItemKind) {
        match kind {
            ItemKind::Const { ty, value, .. } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                if let Some(value) = value {
                    self.type_value(value);
                }
            }
            ItemKind::Routine(routine) => self.routine(routine),
            ItemKind::Error | ItemKind::Impl { .. } | ItemKind::Mod { .. } | ItemKind::Use(_) => {}
        }
    }

    fn routine(&mut self, routine: Routine) {
        for param in self.hir.list(routine.generics) {
            if let GenericParamKind::Type {
                bound: Some(bound), ..
            } = param.kind
            {
                self.ty(bound);
            }
        }
        for param in self.hir.list(routine.params) {
            match param.kind {
                ParamKind::Value { ty, .. } | ParamKind::Const { ty, .. } => self.ty(ty),
                ParamKind::SelfTyped(ty) => self.ty(ty),
                ParamKind::SelfShort(_) | ParamKind::Lifetime(_) => {}
            }
        }
        if let Some(ret) = routine.ret {
            self.ty(ret);
        }
        // A type-building `fn` gives the type its body ends with.
        if let Some(body) = routine.body
            && let ExprKind::Block {
                tail: Some(tail), ..
            } = self.hir.expr(body).kind
        {
            self.type_value(tail);
        }
    }

    /// A value that is a type written out, such as the `record { .. }` a
    /// `const` is.
    fn type_value(&mut self, value: cyallo_hir::ExprId) {
        if let ExprKind::Type(ty) = self.hir.expr(value).kind {
            self.ty(ty);
        }
    }

    fn members(&mut self, items: List<ItemId>) {
        for &member in self.hir.list(items) {
            self.item_kind(self.hir.item(member).kind);
        }
    }

    fn ty(&mut self, id: TypeId) {
        let ty = self.hir.ty(id);
        match ty.kind {
            TypeKind::Path {
                args, constraints, ..
            } => {
                if let Some(&res) = self.resolution.types.get(&(self.file, id)) {
                    self.named(res, ty.span);
                }
                if let Some(args) = args {
                    for &arg in self.hir.list(args) {
                        match arg {
                            ConstArg::Type(ty) => self.ty(ty),
                            ConstArg::Expr(expr) => self.arg(expr),
                            ConstArg::Lifetime(_) => {}
                        }
                    }
                }
                for constraint in self.hir.list(constraints) {
                    self.ty(constraint.ty);
                }
            }
            TypeKind::Qualified {
                self_ty, trait_ref, ..
            } => {
                self.ty(self_ty);
                self.ty(trait_ref);
            }
            TypeKind::Slice(inner)
            | TypeKind::Dyn { traits: inner, .. }
            | TypeKind::Maybe(inner)
            | TypeKind::Ref { inner, .. }
            | TypeKind::Pointer { inner, .. } => self.ty(inner),
            TypeKind::Tuple(list) | TypeKind::Bounds(list) => {
                for &ty in self.hir.list(list) {
                    self.ty(ty);
                }
            }
            TypeKind::Array { elem, .. } => self.ty(elem),
            TypeKind::Ranged { base, .. } => self.ty(base),
            TypeKind::Shape { fields, .. } => {
                for field in self.hir.list(fields) {
                    if field.visibility != Visibility::Priv {
                        self.ty(field.ty);
                    }
                }
            }
            TypeKind::Enum { variants, .. } => {
                for variant in self.hir.list(variants) {
                    if let Some(payload) = variant.payload {
                        self.ty(payload);
                    }
                }
            }
            TypeKind::Trait { supertraits, items } => {
                for &ty in self.hir.list(supertraits) {
                    self.ty(ty);
                }
                self.members(items);
            }
            TypeKind::Routine { params, ret, .. } => {
                for &param in self.hir.list(params) {
                    self.ty(param);
                }
                if let Some(ret) = ret {
                    self.ty(ret);
                }
            }
            // The inside of a `world` isn't resolved, so it names nothing.
            TypeKind::World(_) | TypeKind::Error => {}
        }
    }

    /// An argument that is a value, such as `Helper` in `Vec(Helper)` when
    /// the parser couldn't tell it was a type.
    fn arg(&mut self, expr: cyallo_hir::ExprId) {
        match self.hir.expr(expr).kind {
            ExprKind::Path(_) => {
                if let Some(&res) = self.resolution.exprs.get(&(self.file, expr)) {
                    self.named(res, self.hir.expr(expr).span);
                }
            }
            ExprKind::Type(ty) => self.ty(ty),
            _ => {}
        }
    }

    /// Warns if `res` is an item that isn't `pub`.
    fn named(&mut self, res: Res, span: cyallo_lexer::Span) {
        let def = match res {
            Res::Def(def) | Res::Variant { def, .. } => def,
            Res::Deferred { base: Some(def) } => def,
            _ => return,
        };
        if self.visibility(def) != Visibility::Pub {
            self.errors.extend([AirError::PrivateInPublic {
                file: self.file,
                span,
            }]);
        }
    }

    fn visibility(&self, def: DefId) -> Visibility {
        self.program.file(def.file).hir.item(def.item).visibility
    }
}
