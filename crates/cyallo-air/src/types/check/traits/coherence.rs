//! That no two `impl`s of one trait could both be for one type (Q53).
//!
//! Two headers overlap if they unify, whatever their bounds say, unless a
//! bound is certainly false for the unified type: nothing meets it, and no
//! component loaded later could make something meet it.

use super::{Checker, DefId, ImplEntry, Inst, ItemKind, MAX_GOAL_DEPTH, TyId, TyKind};
use crate::error::AirError;

impl Checker<'_, '_, '_> {
    /// Reports the `impl` at `index` if an earlier one could be for a type
    /// it is for.
    pub(super) fn check_overlap(&mut self, index: usize) {
        let entry = self.b.impls.all[index].clone();
        let Some(trait_def) = entry.trait_def else {
            return;
        };
        let overlapped = (0..index).any(|other| {
            let other = self.b.impls.all[other].clone();
            other.trait_def == Some(trait_def) && self.overlap(&other, &entry)
        });
        if !overlapped {
            return;
        }
        let (Some(trait_ty), hir) = (entry.trait_ty, &self.b.program.file(self.file).hir) else {
            return;
        };
        let ItemKind::Impl { self_ty, .. } = hir.item(entry.def.item).kind else {
            return;
        };
        let span = hir.ty(self_ty).span;
        self.b.errors.push(AirError::OverlappingImpls {
            file: self.file,
            span,
            ty: entry.self_ty,
            trait_ty,
        });
    }

    /// True if some type and trait arguments could be both `a`'s and `b`'s.
    fn overlap(&mut self, a: &ImplEntry, b: &ImplEntry) -> bool {
        let mut overlaps = false;
        // Nothing the probe binds is kept.
        self.probe(|c| {
            let (mut inst_a, mut inst_b) = (Inst::default(), Inst::default());
            let (ty_a, trait_a) = c.header(a, &mut inst_a);
            let (ty_b, trait_b) = c.header(b, &mut inst_b);
            overlaps = c.unify(ty_a, ty_b)
                && match (trait_a, trait_b) {
                    (Some(x), Some(y)) => c.unify(x, y),
                    _ => true,
                }
                && c.may_meet_bounds(a.def, &inst_a, 0)
                && c.may_meet_bounds(b.def, &inst_b, 0);
            false
        });
        overlaps
    }

    /// The self type and trait of `entry`, with fresh variables for its
    /// generic parameters in `inst`.
    fn header(&mut self, entry: &ImplEntry, inst: &mut Inst) -> (TyId, Option<TyId>) {
        self.fresh_generics(entry.def, inst);
        let self_ty = self.inst(entry.self_ty, inst);
        inst.self_ty = Some(self_ty);
        let trait_ty = entry.trait_ty.map(|t| self.inst(t, inst));
        (self_ty, trait_ty)
    }

    /// False if a bound of a generic parameter of the `impl` `def` is
    /// certainly false for what `inst` has for it.
    fn may_meet_bounds(&mut self, def: DefId, inst: &Inst, depth: u32) -> bool {
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Impl { generics, .. } = hir.item(def.item).kind else {
            return true;
        };
        for (i, p) in hir.list(generics).iter().enumerate() {
            let cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound), ..
            } = p.kind
            else {
                continue;
            };
            let Some(&var) = inst.params.get(&(def, crate::program::to_index(i))) else {
                continue;
            };
            let bound = self.b.ty(def.file, bound);
            let bound = self.inst(bound, inst);
            for &trait_ty in self.bound_traits(bound).iter() {
                if !self.may_implement(var, trait_ty, depth) {
                    return false;
                }
            }
        }
        true
    }

    /// False if `ty` certainly doesn't implement `trait_ty`, however its
    /// unknown parts turn out and whatever is loaded later. A later
    /// component can add an `impl` only for a type or trait of its own, so
    /// only a type not yet known at all leaves room for one.
    fn may_implement(&mut self, ty: TyId, trait_ty: TyId, depth: u32) -> bool {
        let Some(trait_def) = self.trait_def_of(trait_ty) else {
            return true;
        };
        if depth >= MAX_GOAL_DEPTH {
            return true;
        }
        let ty = self.resolve(ty);
        if let Some(marker) = self.marker_of(trait_def) {
            return self.b.table.has_var(ty) || self.has_marker(ty, marker);
        }
        match self.kind(ty) {
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error | TyKind::Param { .. } => return true,
            TyKind::Prim(p) if self.builtin(trait_def, p) => return true,
            TyKind::Ranged(_) if self.b.table.ranged_impls.contains(&trait_def) => return true,
            TyKind::Dyn(bounds, _) if bounds.iter().any(|&b| self.trait_includes(b, trait_def)) => {
                return true;
            }
            _ => {}
        }
        self.candidates(ty).iter().any(|index| {
            let entry = self.b.impls.all[index].clone();
            if entry.trait_def != Some(trait_def) {
                return false;
            }
            let mut may = false;
            self.probe(|c| {
                let mut inst = Inst::default();
                let (self_ty, mine) = c.header(&entry, &mut inst);
                may = c.unify(self_ty, ty)
                    && mine.is_none_or(|mine| c.unify(mine, trait_ty))
                    && c.may_meet_bounds(entry.def, &inst, depth + 1);
                false
            });
            may
        })
    }
}
