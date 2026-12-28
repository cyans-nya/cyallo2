//! The one rule of every position that names a trait: what is written
//! there is one. A `dyn`, each of several bounds, a supertrait and an
//! `impl`'s trait.

use crate::res::Res;
use cyallo_hir::hir::{ItemKind, TypeId, TypeKind};

use super::{Builder, ConstClass, NominalKind, Prim, TyId, TyKind};
use crate::program::FileId;
use crate::{AirError, DefId};

/// Where a trait is named.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    /// As the one trait of a `dyn` or an `impl`.
    Trait,
    /// As a bound, which may also be `type`, or lift one with `?`.
    Bound,
}

impl Builder<'_> {
    /// Reports each type written in `file` where a trait is named that
    /// isn't one.
    pub(super) fn check_trait_positions(&mut self, file: FileId) {
        let program = self.program;
        let hir = &program.file(file).hir;
        for id in hir.type_ids() {
            match hir.ty(id).kind {
                // Several bounds are each checked as bounds.
                TypeKind::Dyn { traits: inner, .. }
                    if !matches!(hir.ty(inner).kind, TypeKind::Bounds(_)) =>
                {
                    self.require_trait(file, inner, Position::Trait);
                }
                TypeKind::Bounds(list) => {
                    for &bound in hir.list(list) {
                        self.require_trait(file, bound, Position::Bound);
                    }
                }
                TypeKind::Trait { supertraits, .. } => {
                    for &bound in hir.list(supertraits) {
                        self.require_trait(file, bound, Position::Bound);
                    }
                }
                _ => {}
            }
        }
        for item in hir.item_ids() {
            if let ItemKind::Impl {
                trait_ref: Some(named),
                ..
            } = hir.item(item).kind
            {
                self.require_trait(file, named, Position::Trait);
            }
        }
    }

    fn require_trait(&mut self, file: FileId, written: TypeId, position: Position) {
        // What stage 1 didn't build has been reported.
        let Some(ty) = self.table.of(file, written) else {
            return;
        };
        if !self.names_trait(ty, position) {
            let span = self.hir(file).ty(written).span;
            self.errors.extend([AirError::NotATrait { file, span }]);
        }
    }

    fn names_trait(&mut self, ty: TyId, position: Position) -> bool {
        match self.table.kind(ty).clone() {
            TyKind::Named(def) | TyKind::Apply { def, .. } => self.declares_trait(def),
            TyKind::Constrained { base, .. } => self.names_trait(base, position),
            TyKind::Bounds(list) => list.iter().all(|&b| self.names_trait(b, Position::Bound)),
            TyKind::Maybe(_) | TyKind::Prim(Prim::Type) => position == Position::Bound,
            TyKind::Error | TyKind::Unknown => true,
            _ => false,
        }
    }

    /// True if `def` declares a trait, a `constraint` naming bounds
    /// (Q42.2), or a routine that gives one, or is another name for one.
    pub(super) fn declares_trait(&mut self, def: DefId) -> bool {
        let Res::Def(def) = self.followed(Res::Def(def)) else {
            return false;
        };
        let file = def.file;
        match self.hir(file).item(def.item).kind {
            ItemKind::Const { ty, .. } => {
                self.const_class(def) == ConstClass::Nominal(NominalKind::Trait)
                    || ty.is_some_and(|t| self.is_prim(file, t, Prim::Constraint))
            }
            ItemKind::Routine(routine) => {
                routine
                    .ret
                    .is_some_and(|r| self.is_prim(file, r, Prim::Constraint))
                    || self.builds_type(def) && self.tail_is_trait(file, routine.body)
            }
            _ => false,
        }
    }
}
