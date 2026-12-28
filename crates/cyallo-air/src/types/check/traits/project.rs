//! Which `impl` an associated type path means (Q54): `R::Item` on a type
//! named outright, `<R as It>::Item` (S42), and the trait a parameter's
//! bound gives `T::Item`.
//!
//! A path whose type names no parameter is resolved once, before any body,
//! and recorded for checking and later stages to look up.

use cyallo_hir::LangDecl;
use cyallo_hir::TypeId;
use cyallo_hir::hir::{ItemKind, SegmentName, TypeKind};

use super::{Checker, DefId, FileId, Inst, Prim, TyId, TyKind, VarKind};
use crate::error::AirError;
use crate::res::Res;
use crate::types::check::{Builder, Context};
use crate::types::eval::children;

/// The associated type every built-in operator of a primitive gives, itself.
const OUTPUT: &str = "Output";

/// One lang trait with an operator for each kind of primitive that has one:
/// a number's `Add`, and `bool`'s `BitAnd`.
const OPERATORS: [LangDecl; 2] = [LangDecl::Add, LangDecl::BitAnd];

impl Builder<'_> {
    /// Resolves every associated type path on a type that names no
    /// parameter, reporting those that name nothing or several things.
    pub(in crate::types) fn resolve_named_projections(&mut self, cx: &Context<'_>) {
        let mut written: Vec<(FileId, TypeId, TyId)> = self
            .table
            .written
            .iter()
            .filter(|&(_, &ty)| matches!(self.table.kind(ty), TyKind::Deferred(..)))
            .map(|(&(file, at), &ty)| (file, at, ty))
            .collect();
        // Errors come in the order written, and an inner path first.
        let program = self.program;
        written
            .sort_unstable_by_key(|&(file, at, _)| (file, program.file(file).hir.ty(at).span.end));
        for (file, at, ty) in written {
            let Some(item) = self.program.file(file).hir.item_ids().next() else {
                continue;
            };
            let found = Checker::new(self, cx, DefId { file, item }, None).named_projection(at);
            if let Some(to) = found {
                self.table.written_projections.insert(ty, to);
                self.named_projections.insert(ty);
            }
        }
    }
}

impl Checker<'_, '_, '_> {
    /// What the path written at `at` means, if its type names no parameter.
    fn named_projection(&mut self, at: TypeId) -> Option<TyId> {
        let hir = &self.b.program.file(self.file).hir;
        let node = *hir.ty(at);
        let to = match node.kind {
            TypeKind::Qualified {
                self_ty,
                trait_ref,
                name,
            } => {
                let base = self.b.ty(self.file, self_ty);
                let base = self.shallow(base);
                let trait_ty = self.b.ty(self.file, trait_ref);
                if self.names_parameters(base) || self.names_parameters(trait_ty) {
                    return None;
                }
                let found = self.project_as(base, name.name, trait_ty);
                if found.is_none() {
                    self.report_no_associated(node.span, base, trait_ty, name.name);
                }
                found?
            }
            TypeKind::Path { path, .. } => {
                let segments = hir.list(path.segments);
                let SegmentName::Ident(name) = segments.last()?.name else {
                    return None;
                };
                let base = self.named_base(at, segments.len())?;
                self.project_unqualified(node.span, base, name)?
            }
            _ => return None,
        };
        let to = self.resolve(to);
        // No parameter is named, so an `impl` says what each associated
        // type in it is, unless looking for one led back to itself.
        if self.has_opaque(to) {
            self.b.errors.push(AirError::EndlessAssociatedType {
                file: self.file,
                span: node.span,
            });
            return None;
        }
        (!self.b.table.has_var(to)).then_some(to)
    }

    /// True if `ty` has an associated type in it whose own type names no
    /// parameter, and so should have been found.
    fn has_opaque(&self, ty: TyId) -> bool {
        match self.b.table.kind(ty) {
            TyKind::Projection { base, .. } => !self.names_parameters(*base),
            kind => children(kind).any(|t| self.has_opaque(t)),
        }
    }

    /// The type before the last name of the path at `at`, if it is one
    /// named outright: `R` in `R::Item`.
    fn named_base(&mut self, at: TypeId, segments: usize) -> Option<TyId> {
        let res = *self.b.resolution.types.get(&(self.file, at))?;
        match res {
            Res::Deferred { base: Some(def) } => {
                match self.b.program.file(def.file).hir.item(def.item).kind {
                    ItemKind::Const { .. } => {
                        let base = self.const_base(def);
                        Some(self.shallow(base))
                    }
                    _ => Some(self.intern(TyKind::Named(def))),
                }
            }
            Res::Primitive(name) if segments > 1 => {
                let prim = self.b.primitives.get(&name).copied()?;
                Some(self.prim(prim))
            }
            _ => None,
        }
    }

    /// `base::name` through the one `impl` for `base` that has that `const`.
    fn project_unqualified(
        &mut self,
        span: crate::types::Span,
        base: TyId,
        name: cyallo_lexer::Symbol,
    ) -> Option<TyId> {
        let mut found: Vec<usize> = Vec::new();
        for index in self.candidates(base).iter() {
            let entry = self.b.impls.all[index].clone();
            if !self.has_const(&entry, name) {
                continue;
            }
            let mut matched = false;
            self.probe(|c| {
                matched = c.match_impl(&entry, base, None, &mut Inst::default(), 0);
                false
            });
            if matched {
                found.push(index);
            }
        }
        match found[..] {
            [] => {
                if let Some(output) = self.builtin_output(base, name, None) {
                    return Some(output);
                }
                let ty = self.resolve(base);
                self.b.errors.push(AirError::NoAssociatedType {
                    file: self.file,
                    span,
                    ty,
                    name,
                });
                None
            }
            [index] => {
                let entry = self.b.impls.all[index].clone();
                let mut inst = Inst {
                    impl_index: Some(index),
                    ..Inst::default()
                };
                if !self.probe(|c| c.match_impl(&entry, base, None, &mut inst, 0)) {
                    return None;
                }
                inst.self_ty = Some(base);
                self.impl_const(index, name, &inst)
            }
            _ => {
                let impls = found
                    .iter()
                    .filter_map(|&i| {
                        let entry = &self.b.impls.all[i];
                        entry.trait_ty.map(|t| (t, entry.self_ty))
                    })
                    .collect();
                self.b.errors.push(AirError::AmbiguousAssociatedType {
                    file: self.file,
                    span,
                    name,
                    impls,
                });
                None
            }
        }
    }

    /// `<base as trait_ty>::name` as a use of a signature sees it: asked
    /// again once `base` is known, and opaque where nothing says.
    pub(super) fn project_via(
        &mut self,
        base: TyId,
        name: cyallo_lexer::Symbol,
        trait_ty: TyId,
    ) -> TyId {
        let base = self.shallow(base);
        if matches!(self.kind(base), TyKind::Var(_)) {
            let result = self.fresh(VarKind::Any);
            self.awaited.push((result, base, name, Some(trait_ty)));
            return result;
        }
        self.project_as(base, name, trait_ty)
            .unwrap_or_else(|| self.intern(TyKind::Projection { base, name }))
    }

    /// `<base as trait_ty>::name`, `None` if nothing gives it.
    pub(in crate::types::check) fn project_as(
        &mut self,
        base: TyId,
        name: cyallo_lexer::Symbol,
        trait_ty: TyId,
    ) -> Option<TyId> {
        let trait_def = self.trait_def_of(trait_ty)?;
        let base = self.shallow(base);
        self.projecting(base, name, Some(trait_def), |c| {
            c.project_through(base, name, trait_ty, trait_def)
        })
    }

    fn project_through(
        &mut self,
        base: TyId,
        name: cyallo_lexer::Symbol,
        trait_ty: TyId,
        trait_def: DefId,
    ) -> Option<TyId> {
        let param = base;
        if matches!(
            self.kind(param),
            TyKind::Param { .. } | TyKind::ConstParam { .. }
        ) && let Some(value) = self.bound_value(param, name, Some(trait_def))
        {
            return Some(value);
        }
        for index in self.candidates(base).iter() {
            let entry = self.b.impls.all[index].clone();
            if entry.trait_def != Some(trait_def) {
                continue;
            }
            let mut inst = Inst {
                impl_index: Some(index),
                ..Inst::default()
            };
            if self.probe(|c| c.match_impl(&entry, base, Some(trait_ty), &mut inst, 0)) {
                inst.self_ty = Some(base);
                return self.impl_const(index, name, &inst);
            }
        }
        self.builtin_output(base, name, Some(trait_ty))
    }

    /// A primitive's built-in operators give the primitive itself, where
    /// `trait_ty`, if given, takes it.
    pub(super) fn builtin_output(
        &mut self,
        base: TyId,
        name: cyallo_lexer::Symbol,
        trait_ty: Option<TyId>,
    ) -> Option<TyId> {
        let base = self.shallow(base);
        let prim = match self.kind(base) {
            TyKind::Prim(prim) => Some(prim),
            TyKind::Ranged(_) => None,
            _ => return None,
        };
        if self.intern_symbol(OUTPUT) != Some(name) {
            return None;
        }
        let gives = match trait_ty {
            Some(trait_ty) => {
                let trait_def = self.trait_def_of(trait_ty)?;
                let takes = match self.kind(trait_ty) {
                    TyKind::Apply { args, .. } => match args.first() {
                        Some(&crate::types::TyArg::Ty(rhs)) => self.unify(rhs, base),
                        _ => true,
                    },
                    _ => true,
                };
                takes
                    && match prim {
                        Some(prim) => self.builtin(trait_def, prim),
                        None => self.b.table.ranged_impls.contains(&trait_def),
                    }
            }
            None => prim.is_none_or(|prim| self.has_builtin_operator(prim)),
        };
        gives.then_some(base)
    }

    fn has_builtin_operator(&self, prim: Prim) -> bool {
        OPERATORS
            .iter()
            .any(|&decl| super::implements::builtin_rule(decl, prim))
    }

    /// The traits a bound of the parameter `index` of `def` gives the
    /// associated `const` `name` through, each as the bound names it.
    pub(super) fn bound_traits_with(
        &mut self,
        param: TyId,
        name: cyallo_lexer::Symbol,
    ) -> Vec<TyId> {
        let mut found = Vec::new();
        let Some(bound) = self.param_bound(param) else {
            return found;
        };
        for &written in self.bound_traits(bound).iter() {
            let supers = self.b.supertraits(written);
            for at in std::iter::once(written).chain(supers.iter().copied()) {
                if let Some(trait_def) = self.trait_def_of(at)
                    && self.trait_has_const(trait_def, name)
                    && !found.contains(&at)
                {
                    found.push(at);
                }
            }
        }
        found
    }

    /// The bound of the type parameter `param`, in brackets or `const`.
    pub(super) fn param_bound(&mut self, param: TyId) -> Option<TyId> {
        match self.kind(param) {
            TyKind::Param { def, index } => self.bounds_of(def, index),
            TyKind::ConstParam { def, index } => self.const_bound_of(def, index),
            _ => None,
        }
    }

    /// Reports `T::name`, written at `at`, where the bounds of `T`, the
    /// parameter `base`, give `name` in no trait, or in several.
    pub(super) fn check_bound_projection(
        &mut self,
        (file, at): (FileId, TypeId),
        base: TyId,
        name: cyallo_lexer::Symbol,
    ) {
        let found = self.bound_traits_with(base, name);
        let span = self.b.program.file(file).hir.ty(at).span;
        let error = match found[..] {
            [_] => return,
            [] => AirError::NoAssociatedType {
                file,
                span,
                ty: base,
                name,
            },
            _ => AirError::AmbiguousAssociatedType {
                file,
                span,
                name,
                impls: found.into_iter().map(|t| (t, base)).collect(),
            },
        };
        self.b.errors.push(error);
    }

    /// True if the trait `def` declares an associated `const` `name`.
    pub(super) fn trait_has_const(&mut self, def: DefId, name: cyallo_lexer::Symbol) -> bool {
        let (members, _) = self.b.trait_parts(def);
        let hir = &self.b.program.file(def.file).hir;
        members
            .iter()
            .any(|&m| matches!(hir.item(m).kind, ItemKind::Const { name: n, .. } if n.name == name))
    }

    /// True if `ty` names a generic parameter or `Self`, so what it means
    /// depends on where it is used.
    fn names_parameters(&self, ty: TyId) -> bool {
        match self.b.table.kind(ty) {
            TyKind::Param { .. } | TyKind::ConstParam { .. } | TyKind::SelfTy(_) => true,
            TyKind::Deferred(file, written) => {
                matches!(
                    self.b.program.file(*file).hir.ty(*written).kind,
                    TypeKind::Path { path, .. }
                        if self.b.program.file(*file).hir.list(path.segments).first()
                            .is_some_and(|s| s.name == SegmentName::SelfType)
                ) || matches!(
                    self.b.resolution.types.get(&(*file, *written)),
                    Some(Res::Deferred { base: None })
                )
            }
            kind => children(kind).any(|t| self.names_parameters(t)),
        }
    }

    fn report_no_associated(
        &mut self,
        span: crate::types::Span,
        base: TyId,
        trait_ty: TyId,
        name: cyallo_lexer::Symbol,
    ) {
        let ty = self.resolve(base);
        if self.has_error(ty) || self.has_error(trait_ty) {
            return;
        }
        let has_name = self
            .trait_def_of(trait_ty)
            .is_some_and(|t| self.trait_has_const(t, name));
        let error = if has_name && !self.implements(ty, trait_ty, 0) {
            AirError::NotImplemented {
                file: self.file,
                span,
                ty,
                bound: trait_ty,
            }
        } else {
            AirError::NoAssociatedType {
                file: self.file,
                span,
                ty,
                name,
            }
        };
        self.b.errors.push(error);
    }
}
