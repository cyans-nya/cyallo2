//! Instantiating a generic item's signature, and projecting associated types.

use std::sync::Arc;

use cyallo_hir::hir::ParamKind;

use super::{
    Checker, DefId, ExprId, ExprKind, FileId, ImplEntry, Inst, ItemKind, SegmentName, Symbol, TyId,
    TyKind, TypeId, TypeKind, VarKind,
};
use crate::error::AirError;
use crate::types::ParamSig;
use crate::types::Region;
use crate::types::TyArg;

impl Checker<'_, '_, '_> {
    /// Runs `f`, undoing every variable it bound if it gives false.
    pub(in crate::types::check) fn probe(&mut self, f: impl FnOnce(&mut Self) -> bool) -> bool {
        let len = self.vars.len();
        let mark = self.trail.len();
        self.probing += 1;
        let ok = f(self);
        self.probing -= 1;
        if !ok {
            self.rebound += 1;
            // A variable is bound only once, so unbinding undoes it.
            for slot in self.trail.drain(mark..) {
                if slot < len {
                    self.vars[slot].bound = None;
                }
            }
            self.vars.truncate(len);
        } else if self.probing == 0 {
            self.trail.clear();
        }
        ok
    }

    /// Fresh variables for the generic parameters of `def` (an `impl` or a
    /// routine), added to `inst`.
    pub(super) fn fresh_generics(&mut self, def: DefId, inst: &mut Inst) {
        let count = match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => {
                self.b.program.file(def.file).hir.list(generics).len()
            }
            ItemKind::Routine(r) => self.b.program.file(def.file).hir.list(r.generics).len(),
            _ => 0,
        };
        for i in 0..count {
            let var = self.fresh(VarKind::Any);
            inst.params.insert((def, crate::program::to_index(i)), var);
        }
    }

    /// `ty` with `inst` put in: `Self`, generic parameters, a trait-building
    /// `fn`'s parameters, and `Self::Item` and the like.
    pub(in crate::types::check) fn inst(&mut self, ty: TyId, inst: &Inst) -> TyId {
        self.inst_depth(ty, inst, 0)
    }

    pub(super) fn inst_depth(&mut self, ty: TyId, inst: &Inst, depth: u32) -> TyId {
        if depth > crate::types::MAX_NESTING {
            return ty;
        }
        match self.kind(ty) {
            TyKind::SelfTy(_) => return inst.self_ty.unwrap_or(ty),
            TyKind::Param { def, index } => {
                if let Some(&t) = inst.params.get(&(def, index)) {
                    return t;
                }
            }
            TyKind::ConstParam { def, index } => {
                if let Some(&t) = inst.const_params.get(&(def, index)) {
                    return t;
                }
            }
            TyKind::Deferred(file, written) => {
                return match self.projection(file, written, inst) {
                    Some(t) => t,
                    None => self.fresh(VarKind::Any),
                };
            }
            TyKind::Projection { base, name } => {
                let base = self.inst_depth(base, inst, depth + 1);
                return self.opaque_projection(base, name, inst.trait_def);
            }
            // A lifetime of the `impl` or routine means nothing at the use.
            _ => {
                if !inst.own
                    && let Some(unnamed) = self.unnamed_region(ty)
                {
                    return self.inst_depth(unnamed, inst, depth + 1);
                }
            }
        }
        self.map(ty, &mut |c, t| Some(c.inst_depth(t, inst, depth + 1)))
    }

    /// The arguments for the `count` parameters of the type-building `fn`
    /// `def`, none of them written: a variable for each, and a region left
    /// to the borrow checker for a lifetime (Q52).
    pub(in crate::types::check) fn open_args(&mut self, def: DefId) -> Arc<[TyArg]> {
        let ItemKind::Routine(r) = self.b.program.file(def.file).hir.item(def.item).kind else {
            return Arc::default();
        };
        let program = self.b.program;
        program
            .file(def.file)
            .hir
            .list(r.params)
            .iter()
            .map(|p| match p.kind {
                ParamKind::Lifetime(_) => TyArg::Region(Region::Inferred),
                _ => TyArg::Ty(self.fresh(VarKind::Any)),
            })
            .collect()
    }

    /// `ty` with the lifetimes it names at its top left to the borrow
    /// checker, if it names any there.
    fn unnamed_region(&mut self, ty: TyId) -> Option<TyId> {
        let kind = match self.kind(ty) {
            TyKind::Ref {
                region: Region::Named(_),
                mutable,
                inner,
            } => TyKind::Ref {
                region: Region::Inferred,
                mutable,
                inner,
            },
            TyKind::Dyn(bounds, Region::Named(_)) => TyKind::Dyn(bounds, Region::Inferred),
            TyKind::Apply { def, args }
                if args
                    .iter()
                    .any(|a| matches!(a, TyArg::Region(Region::Named(_)))) =>
            {
                let args = args
                    .iter()
                    .map(|a| match a {
                        TyArg::Region(Region::Named(_)) => TyArg::Region(Region::Inferred),
                        other => other.clone(),
                    })
                    .collect();
                TyKind::Apply { def, args }
            }
            _ => return None,
        };
        Some(self.intern(kind))
    }

    /// `ty`, taken from a declaration, without the lifetime names that
    /// declaration gave it, which mean nothing where it is used (Q52).
    pub(in crate::types::check) fn without_names(&mut self, ty: TyId) -> TyId {
        let ty = self.unnamed_region(ty).unwrap_or(ty);
        self.map(ty, &mut |c, t| Some(c.without_names(t)))
    }

    /// `Self::Item` or `I::Item`, written at `ty` in `file`: the associated
    /// `const` of the type the path starts with.
    pub(in crate::types::check) fn projection(
        &mut self,
        file: FileId,
        ty: TypeId,
        inst: &Inst,
    ) -> Option<TyId> {
        // One on a type named outright is resolved already.
        let written = self.b.table.written.get(&(file, ty)).copied();
        if let Some(id) = written
            && self.b.named_projections.contains(&id)
        {
            return self.b.table.written_projections.get(&id).copied();
        }
        let hir = &self.b.program.file(file).hir;
        let path = match hir.ty(ty).kind {
            TypeKind::Path { path, .. } => path,
            TypeKind::Qualified {
                self_ty,
                trait_ref,
                name,
            } => {
                let base = self.b.ty(file, self_ty);
                let base = self.inst(base, inst);
                let trait_ty = self.b.ty(file, trait_ref);
                let trait_ty = self.inst(trait_ty, inst);
                return Some(self.project_via(base, name.name, trait_ty));
            }
            _ => return None,
        };
        let segments = hir.list(path.segments);
        let [first, .., last] = segments else {
            return None;
        };
        let SegmentName::Ident(name) = last.name else {
            return None;
        };
        let mut param = None;
        let base = match first.name {
            SegmentName::SelfType => inst.self_ty?,
            SegmentName::Ident(name_of) => {
                // A type parameter of the `impl` or routine, by name: in
                // brackets, or a `const` one.
                let generic = inst
                    .params
                    .iter()
                    .find(|((def, index), _)| self.generic_name(*def, *index) == Some(name_of));
                if let Some((&(def, index), &found)) = generic {
                    param = Some(self.intern(TyKind::Param { def, index }));
                    found
                } else {
                    let (&(def, index), &found) = inst
                        .const_params
                        .iter()
                        .find(|((def, i), _)| self.const_param_name(*def, *i) == Some(name_of))?;
                    param = Some(self.intern(TyKind::ConstParam { def, index }));
                    found
                }
            }
            _ => return None,
        };
        // `Self::Item` inside an `impl`: its own `const`.
        if matches!(first.name, SegmentName::SelfType)
            && let Some(index) = inst.impl_index
            && let Some(t) = self.projecting(base, name, self.b.impls.all[index].trait_def, |c| {
                c.impl_const(index, name, inst)
            })
        {
            return Some(t);
        }
        // The trait a parameter's bound means it through.
        let via = param.and_then(|param| {
            let found = self.bound_traits_with(param, name);
            (found.len() == 1).then(|| found[0])
        });
        if let (Some(via), Some(id)) = (via, written) {
            self.b.table.projection_traits.insert(id, via);
        }
        let concrete = self.shallow(base);
        let found = match via {
            Some(via)
                if !matches!(
                    self.kind(concrete),
                    TyKind::Param { .. } | TyKind::ConstParam { .. } | TyKind::Projection { .. }
                ) =>
            {
                let via = self.inst(via, inst);
                return Some(self.project_via(concrete, name, via));
            }
            _ => self.project(base, name, inst.trait_def),
        };
        match found {
            Some(found) => Some(found),
            // Only of a type the body can't see into is it a type of its
            // own; of any other, the answer isn't known yet.
            None => {
                let base = self.shallow(base);
                match self.kind(base) {
                    TyKind::Param { .. }
                    | TyKind::ConstParam { .. }
                    | TyKind::SelfTy(_)
                    | TyKind::Projection { .. } => {
                        Some(self.intern(TyKind::Projection { base, name }))
                    }
                    // Asked again once the variable is bound.
                    TyKind::Var(_) => {
                        let result = self.fresh(VarKind::Any);
                        self.awaited.push((result, base, name, None));
                        Some(result)
                    }
                    _ => None,
                }
            }
        }
    }

    /// The associated type `name` of `base`, itself opaque where `base`
    /// doesn't say what it is.
    fn opaque_projection(&mut self, base: TyId, name: Symbol, of: Option<DefId>) -> TyId {
        self.project(base, name, of)
            .unwrap_or_else(|| self.intern(TyKind::Projection { base, name }))
    }

    /// The type written at `at` in the body being checked, its paths
    /// through parameters checked against their bounds, and `Self` in it
    /// what it is here.
    pub(in crate::types::check) fn annotation(&mut self, at: TypeId) -> TyId {
        let ty = self.b.ty(self.file, at);
        self.record_projections(ty);
        self.self_in(ty)
    }

    /// Records in the table what each `Self::Item` and `I::Item` in `ty`, a
    /// type of this item's signature, means there, for the borrow checker to
    /// lay out in its place (Q55).
    pub(in crate::types::check) fn record_projections(&mut self, ty: TyId) {
        let TyKind::Deferred(file, written) = self.kind(ty) else {
            self.map(ty, &mut |c, t| {
                c.record_projections(t);
                Some(t)
            });
            return;
        };
        let Some(to) = self.own_projection(file, written) else {
            return;
        };
        if let TyKind::Projection { base, name } = self.kind(to)
            && matches!(
                self.kind(base),
                TyKind::Param { .. } | TyKind::ConstParam { .. }
            )
        {
            self.check_bound_projection((file, written), base, name);
        }
        // A lifetime another declaration wrote says nothing here.
        if !self.leaves_a_region_open(to) {
            self.b.table.written_projections.insert(ty, to);
        }
    }

    fn leaves_a_region_open(&mut self, ty: TyId) -> bool {
        let open = match self.kind(ty) {
            TyKind::Ref { region, .. } | TyKind::Dyn(_, region) => region == Region::Inferred,
            TyKind::Apply { args, .. } => args
                .iter()
                .any(|a| matches!(a, TyArg::Region(Region::Inferred))),
            TyKind::Var(_) => true,
            _ => false,
        };
        if open {
            return true;
        }
        let mut found = false;
        self.map(ty, &mut |c, t| {
            found = found || c.leaves_a_region_open(t);
            Some(t)
        });
        found
    }

    /// What the `Self::Item` or `I::Item` written at `written` means in the
    /// body being checked.
    pub(in crate::types::check) fn own_projection(
        &mut self,
        file: FileId,
        written: TypeId,
    ) -> Option<TyId> {
        let mut inst = Inst {
            self_ty: self
                .self_ty
                .or_else(|| self.trait_def.map(|t| self.intern(TyKind::SelfTy(Some(t))))),
            trait_def: self.trait_def,
            own: true,
            ..Inst::default()
        };
        let def = self.def;
        self.own_const_params(def, &mut inst);
        // The routine's generic parameters, and its `impl`'s.
        let impl_def = self.b.table.member_impls.get(&def).copied();
        inst.impl_index =
            impl_def.and_then(|imp| self.b.impls.all.iter().position(|e| e.def == imp));
        for owner in impl_def.into_iter().chain([def]) {
            for index in 0..self.generic_count(owner) {
                if self.generic_name(owner, index).is_some() {
                    let param = self.intern(TyKind::Param { def: owner, index });
                    inst.params.insert((owner, index), param);
                }
            }
        }
        self.projection(file, written, &inst)
    }

    /// Puts each `const` parameter of the routine `def` that stands for a
    /// type into `inst` as itself, for a path through it to mean that
    /// parameter's.
    pub(in crate::types::check) fn own_const_params(&mut self, def: DefId, inst: &mut Inst) {
        let Some(sig) = self.b.table.routines.get(&def) else {
            return;
        };
        // By index: making each parameter's type changes the table.
        for index in 0..crate::program::to_index(sig.params.len()) {
            let param = self.b.table.routines[&def].params.get(index as usize);
            if !matches!(param, Some(ParamSig::Const { is_type: true, .. })) {
                continue;
            }
            let param = self.intern(TyKind::ConstParam { def, index });
            inst.const_params.insert((def, index), param);
        }
    }

    /// How many generic parameters the `impl` or routine `def` declares,
    /// lifetimes among them.
    fn generic_count(&self, def: DefId) -> u32 {
        let hir = &self.b.program.file(def.file).hir;
        let generics = match hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => generics,
            ItemKind::Routine(r) => r.generics,
            _ => return 0,
        };
        crate::program::to_index(hir.list(generics).len())
    }

    pub(in crate::types::check) fn generic_name(&self, def: DefId, index: u32) -> Option<Symbol> {
        let hir = &self.b.program.file(def.file).hir;
        let generics = match hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => generics,
            ItemKind::Routine(r) => r.generics,
            _ => return None,
        };
        match hir.list(generics).get(index as usize)?.kind {
            cyallo_hir::hir::GenericParamKind::Type { name, .. } => Some(name.name),
            cyallo_hir::hir::GenericParamKind::Lifetime { .. } => None,
        }
    }

    /// The associated `const` `name` of `base`'s type: from an `impl` for
    /// it that has one, or from a bound such as `Iterator[Item = T]`.
    pub(in crate::types::check) fn project(
        &mut self,
        base: TyId,
        name: Symbol,
        trait_def: Option<DefId>,
    ) -> Option<TyId> {
        let base = self.shallow(base);
        self.projecting(base, name, trait_def, |c| {
            c.project_inner(base, name, trait_def)
        })
    }

    /// Runs `look`, which looks for the associated `const` `name` of
    /// `base`, meant through `trait_def` if given: `None` if that is being
    /// looked for already, as `Item = I::Item` in a blanket `impl` would
    /// look for itself.
    pub(super) fn projecting(
        &mut self,
        base: TyId,
        name: Symbol,
        trait_def: Option<DefId>,
        look: impl FnOnce(&mut Self) -> Option<TyId>,
    ) -> Option<TyId> {
        let sought = (base, name, trait_def);
        if self.projections.contains(&sought) {
            return None;
        }
        self.projections.push(sought);
        let found = look(self);
        self.projections.pop();
        found
    }

    pub(super) fn project_inner(
        &mut self,
        base: TyId,
        name: Symbol,
        trait_def: Option<DefId>,
    ) -> Option<TyId> {
        let base = self.shallow(base);
        // A type not known yet would match any `impl`, a blanket one first,
        // and fix the answer too early: `IntoIterator::into_iter(x)`'s
        // `Self::IntoIter` before `x`'s type is in.
        if matches!(self.kind(base), TyKind::Var(_)) {
            return None;
        }
        if matches!(
            self.kind(base),
            TyKind::Param { .. } | TyKind::ConstParam { .. }
        ) {
            return self.bound_value(base, name, trait_def);
        }
        for index in self.candidates(base).iter() {
            let entry = self.b.impls.all[index].clone();
            if trait_def.is_some_and(|t| entry.trait_def != Some(t)) {
                continue;
            }
            if !self.has_const(&entry, name) {
                continue;
            }
            let mut inst = Inst {
                impl_index: Some(index),
                ..Inst::default()
            };
            let matched = self.probe(|c| c.match_impl(&entry, base, None, &mut inst, 0));
            if matched {
                inst.self_ty = Some(base);
                return self.impl_const(index, name, &inst);
            }
        }
        match trait_def {
            None => self.builtin_output(base, name, None),
            Some(_) => None,
        }
    }

    /// What a bound of the parameter `param` fixes its `const` `name` to:
    /// through `trait_def`, where two traits fix one of that name.
    pub(super) fn bound_value(
        &mut self,
        param: TyId,
        name: Symbol,
        trait_def: Option<DefId>,
    ) -> Option<TyId> {
        let bound = self.param_bound(param)?;
        let constraints = self.b.constraints(bound);
        let mut named = constraints.iter().filter(|c| c.name == name);
        let first = named.clone().next()?;
        named
            .find(|c| trait_def.is_some() && self.trait_def_of(c.trait_ty) == trait_def)
            .or(Some(first))
            .map(|c| c.ty)
    }

    pub(super) fn has_const(&self, entry: &ImplEntry, name: Symbol) -> bool {
        let hir = &self.b.program.file(entry.def.file).hir;
        entry
            .members
            .iter()
            .any(|&m| matches!(hir.item(m).kind, ItemKind::Const { name: n, .. } if n.name == name))
    }

    /// The value of the associated `const` `name` in the `impl` at
    /// `index`, with `inst` put in.
    pub(super) fn impl_const(&mut self, index: usize, name: Symbol, inst: &Inst) -> Option<TyId> {
        let entry = self.b.impls.all[index].clone();
        let file = entry.def.file;
        let value = entry.members.iter().find_map(|&m| {
            match self.b.program.file(file).hir.item(m).kind {
                ItemKind::Const {
                    name: n,
                    value: Some(v),
                    ..
                } if n.name == name => Some(v),
                _ => None,
            }
        })?;
        // Values that keep asking of bigger types name none. The error
        // type is what stops it: nothing looks into that again.
        if self.projections.len() >= crate::types::MAX_NESTING as usize {
            let span = self.b.program.file(file).hir.expr(value).span;
            self.b
                .report_once(AirError::EndlessAssociatedType { file, span });
            return Some(self.intern(TyKind::Error));
        }
        let mut inst = inst.clone();
        inst.impl_index = Some(index);
        match self.b.expr_type(file, value) {
            Some(ty) => Some(self.inst(ty, &inst)),
            None => self.path_projection(file, value, &inst),
        }
    }

    /// A value such as `I::Item`, written as an expression.
    pub(super) fn path_projection(
        &mut self,
        file: FileId,
        value: ExprId,
        inst: &Inst,
    ) -> Option<TyId> {
        let hir = &self.b.program.file(file).hir;
        let ExprKind::Path(cyallo_hir::hir::PathRef::Written(path)) = hir.expr(value).kind else {
            return None;
        };
        let segments = hir.list(path.segments);
        let [first, .., last] = segments else {
            return None;
        };
        let (SegmentName::Ident(param), SegmentName::Ident(name)) = (first.name, last.name) else {
            return None;
        };
        let base = inst
            .params
            .iter()
            .find(|((def, index), _)| self.generic_name(*def, *index) == Some(param))
            .map(|(_, &t)| t)?;
        self.project(base, name, None)
    }
}
