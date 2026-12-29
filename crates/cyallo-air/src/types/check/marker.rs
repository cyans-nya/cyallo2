//! Marker traits (Q34, Q36, Q41.2): `Sized`, `Plain`, `Owned`, `Send` and
//! `Sync` computed from a type's fields, as Rust computes `Send`, and
//! `Copy` declared by a type's item with no header (`impl Copy for Pair {}`)
//! and held by each instance whose fields are `Copy` (Q45.7).
//!
//! A type gives up a computed marker in its header, `record: !Plain { .. }`
//! (Q34.4), so a marker is a promise its author makes rather than an
//! accident of its fields; the header is part of the type, so a
//! type-building `fn` can give one up per instance. A native type,
//! which has no fields, gets them from `core`'s `impl`s, as
//! `impl[T: Plain] Plain for Vec(T) {}`; nothing else may write such an
//! `impl`. A recursive type has a marker unless something in it takes it
//! away, as Rust's auto traits are coinductive.

use cyallo_hir::LangDecl;
use cyallo_hir::hir::{ItemKind, ShapeKind};
use rustc_hash::FxHashMap as HashMap;

use super::traits::Head;
use super::{Checker, Context};
use crate::error::AirError;
use crate::program::FileId;
use crate::reasons::NotCopy;
use crate::res::DefId;
use crate::types::{
    Builder, ConstClass, Expansion, NominalKind, PointerKind, RoutineKind, TyId, TyKind,
};
use cyallo_lexer::Symbol;

/// A marker trait.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::types) enum Marker {
    Sized,
    Plain,
    Owned,
    Send,
    Sync,
    Copy,
}

impl Marker {
    pub(in crate::types) const ALL: [Marker; 6] = [
        Marker::Sized,
        Marker::Plain,
        Marker::Owned,
        Marker::Send,
        Marker::Sync,
        Marker::Copy,
    ];

    pub(in crate::types) fn decl(self) -> LangDecl {
        match self {
            Marker::Sized => LangDecl::Sized,
            Marker::Plain => LangDecl::Plain,
            Marker::Owned => LangDecl::Owned,
            Marker::Send => LangDecl::Send,
            Marker::Sync => LangDecl::Sync,
            Marker::Copy => LangDecl::Copy,
        }
    }
}

impl Checker<'_, '_, '_> {
    /// The marker the trait `def` is, if it is one.
    pub(super) fn marker_of(&self, def: DefId) -> Option<Marker> {
        Marker::ALL
            .into_iter()
            .find(|m| self.cx.lang.decl(m.decl()) == Some(def))
    }

    /// Notes whether `ty`, resolved, is `Copy`, for MIR.
    pub(super) fn record_copy(&mut self, ty: TyId) {
        if !self.b.table.copy.contains_key(&ty) {
            let copy = self.has_marker(ty, Marker::Copy);
            self.b.table.copy.insert(ty, copy);
        }
    }

    /// True if `ty` has the marker `m`. A type not known yet has it.
    pub(super) fn has_marker(&mut self, ty: TyId, m: Marker) -> bool {
        let ty = self.shallow(ty);
        let cacheable = !self.b.table.has_var(ty);
        if cacheable && let Some(&known) = self.b.marker_cache.get(&(ty, m)) {
            return known;
        }
        // Coinductive: a type that contains itself has the marker unless
        // something else in it takes it away. That "yes" is provisional
        // while the type it assumes is still being worked out.
        if let Some(&depth) = self.b.marking.get(&(ty, m)) {
            self.marker_low = self.marker_low.min(depth);
            return true;
        }
        let depth = self.b.marking.len();
        self.b.marking.insert((ty, m), depth);
        let outer_low = std::mem::replace(&mut self.marker_low, usize::MAX);
        let found = self.compute_marker(ty, m);
        self.b.marking.remove(&(ty, m));
        let low = self.marker_low;
        self.marker_low = outer_low.min(low);
        // A "no" is final. A "yes" is final only if every assumption it
        // made was about this type or one inside it; one about a type
        // around it may still turn out wrong.
        if cacheable && (!found || low >= depth) {
            self.b.marker_cache.insert((ty, m), found);
        }
        found
    }

    fn compute_marker(&mut self, ty: TyId, m: Marker) -> bool {
        use Marker as M;
        match self.kind(ty) {
            TyKind::Ranged(_) => true,
            TyKind::InRange { .. } => match self.shallow(ty) {
                to if to == ty => true,
                to => self.has_marker(to, m),
            },
            TyKind::Prim(p) => match m {
                M::Sized => p.is_sized(),
                M::Copy => !p.is_text(),
                _ => true,
            },
            TyKind::Tuple(items) => items.iter().copied().all(|t| self.has_marker(t, m)),
            TyKind::Array { elem, .. } => self.has_marker(elem, m),
            TyKind::Slice(elem) => !matches!(m, M::Copy | M::Sized) && self.has_marker(elem, m),
            // A reference or pointer is sized whatever it points to: a
            // reference to something unsized carries its length.
            TyKind::Ref { .. } | TyKind::Pointer { .. } if m == M::Sized => true,
            TyKind::Ref { mutable, inner, .. } => match m {
                M::Sized => true,
                M::Plain => self.has_marker(inner, M::Plain),
                M::Owned => false,
                M::Send if mutable => self.has_marker(inner, M::Send),
                M::Send | M::Sync => self.has_marker(inner, M::Sync),
                M::Copy => !mutable,
            },
            TyKind::Pointer { kind, inner } => match (kind, m) {
                (_, M::Owned) => self.has_marker(inner, M::Owned),
                (PointerKind::FrozenGc | PointerKind::FrozenGcRef, M::Send | M::Sync) => {
                    self.has_marker(inner, M::Sync)
                }
                (_, M::Plain | M::Send | M::Sync) => false,
                // `gc` pointers are identities, copied freely; `pinned`
                // and `indirect` ones are registrations, moved.
                (
                    PointerKind::Gc
                    | PointerKind::FrozenGc
                    | PointerKind::WeakGc
                    | PointerKind::GcRef
                    | PointerKind::FrozenGcRef,
                    M::Copy,
                ) => true,
                (_, M::Copy) => false,
                (_, M::Sized) => true,
            },
            // A routine value owns what it captured, so it is moved, not
            // copied. A `fn` value captures only plain data; a `proc` value
            // may hold anything but a reference.
            TyKind::Routine { kind, .. } => match m {
                M::Copy => false,
                M::Owned | M::Sized => true,
                _ => kind == RoutineKind::Fn,
            },
            // A marker its header gives up (Q34.4). `Sized` and `Copy`
            // can't be: the first follows from the fields, the second is
            // opted into.
            TyKind::Shape { given_up, .. } | TyKind::Enum(_, given_up, _)
                if given_up.contains(m.decl()) =>
            {
                false
            }
            TyKind::Shape { kind, fields, .. } => match kind {
                ShapeKind::Record => fields.iter().all(|f| self.has_marker(f.ty, m)),
                // An object may gain properties, so it lives behind `gc`.
                ShapeKind::Object | ShapeKind::Dynamic => m == M::Owned,
            },
            TyKind::Enum(variants, ..) => variants
                .iter()
                .cloned()
                .filter_map(|(_, p)| p)
                .all(|p| self.has_marker(p, m)),
            TyKind::Named(def) | TyKind::Apply { def, .. } => self.named_marker(ty, def, m),
            // A generic parameter is `Sized` unless its bound says
            // `?Sized` (Q41.3).
            TyKind::Param { def, index } if m == M::Sized => {
                let bounds = self.bounds_of(def, index);
                !bounds.into_iter().any(|b| self.lifts_sized(b))
            }
            TyKind::ConstParam { def, index } if m == M::Sized => self
                .const_bound_of(def, index)
                .is_none_or(|b| !self.lifts_sized(b)),
            // What a body can't see into has only what a declared bound
            // gives it.
            TyKind::Param { def, index } => {
                let bounds = self.bounds_of(def, index);
                bounds.into_iter().any(|b| self.bound_gives(b, m))
            }
            TyKind::ConstParam { def, index } => self
                .const_bound_of(def, index)
                .is_some_and(|b| self.bound_gives(b, m)),
            // `Self` in a default method is `Sized`, and has what the
            // trait requires.
            TyKind::SelfTy(of) => {
                let bound = of.map(|t| self.intern(TyKind::Named(t)));
                m == M::Sized || bound.is_some_and(|b| self.bound_gives(b, m))
            }
            TyKind::Projection { base, name } => m == M::Sized || self.assoc_gives(base, name, m),
            // Written outside the body asking, so nothing is known of it.
            TyKind::Deferred(..) => m == M::Sized,
            TyKind::Dyn(..) if m == M::Sized => false,
            TyKind::Dyn(bounds, _) => bounds.iter().copied().any(|b| self.bound_gives(b, m)),
            // Not known yet, or in error: it is asked again, or reported.
            // A literal is a number.
            TyKind::Literal(_)
            | TyKind::Var(_)
            | TyKind::Unknown
            | TyKind::Error
            | TyKind::Const(_)
            | TyKind::Inline(..) => true,
            // Bounds, not types of values.
            TyKind::Bounds(_) | TyKind::Maybe(_) | TyKind::Constrained { .. } => true,
        }
    }

    /// True if the associated type `name` of `base`, which the body can't
    /// see into, has `m` by the bound its trait declares for it.
    fn assoc_gives(&mut self, base: TyId, name: Symbol, m: Marker) -> bool {
        let base = self.shallow(base);
        let bound = match self.kind(base) {
            TyKind::Param { def, index } => self.bounds_of(def, index),
            TyKind::ConstParam { def, index } => self.const_bound_of(def, index),
            TyKind::SelfTy(of) => of.map(|t| self.intern(TyKind::Named(t))),
            _ => None,
        };
        let Some(bound) = bound else {
            return false;
        };
        let mut traits = Vec::new();
        for &t in self.bound_traits(bound).iter() {
            traits.push(t);
            traits.extend(self.b.supertraits(t).iter().copied());
        }
        traits.into_iter().any(|t| {
            let Some(def) = self.trait_def_of(t) else {
                return false;
            };
            self.declared_bound(def, name)
                .is_some_and(|b| self.bound_gives(b, m))
        })
    }

    /// Checks one type given to a type-building `fn`.
    fn check_type_arg(&mut self, u: &crate::types::TypeArgUse) {
        if self.b.table.has_var(u.ty) || self.has_error(u.ty) {
            return;
        }
        let bound = self.const_bound_of(u.def, u.index);
        let Some(param) = self.const_param_name(u.def, u.index) else {
            return;
        };
        let shown = u.ty;
        let lifted = bound.is_some_and(|b| self.lifts_sized(b));
        if !lifted && !self.has_marker(u.ty, Marker::Sized) {
            self.b.errors.push(AirError::NotSized {
                file: u.file,
                span: u.span,
                ty: shown,
                param,
            });
        }
        let Some(bound) = bound else { return };
        if !self.names_const_param(bound)
            && let Some(unmet) = self.unmet_constraint(u.ty, bound)
        {
            self.b.errors.push(AirError::BoundNotMet {
                file: u.file,
                span: u.span,
                ty: shown,
                bound: unmet,
                param,
            });
        }
        for trait_ty in self.bound_traits(bound).iter().copied() {
            // A bound naming another parameter, as `From(T)`, waits for
            // the call's other arguments; not checked yet.
            if self.names_const_param(trait_ty) || self.implements(u.ty, trait_ty, 0) {
                continue;
            }
            self.b.errors.push(AirError::BoundNotMet {
                file: u.file,
                span: u.span,
                ty: shown,
                bound: trait_ty,
                param,
            });
        }
    }

    /// True if a trait-building call's arguments name a `const` parameter.
    fn names_const_param(&self, trait_ty: TyId) -> bool {
        let TyKind::Apply { args, .. } = self.b.table.kind(trait_ty) else {
            return false;
        };
        args.iter().any(|a| {
            matches!(a, crate::types::TyArg::Ty(t)
                if matches!(self.b.table.kind(*t), TyKind::ConstParam { .. } | TyKind::Param { .. }))
        })
    }

    /// The name of the routine `def`'s parameter `index`.
    pub(super) fn const_param_name(&self, def: DefId, index: u32) -> Option<Symbol> {
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Routine(r) = hir.item(def.item).kind else {
            return None;
        };
        match hir.list(r.params).get(index as usize).map(|p| p.kind) {
            Some(cyallo_hir::hir::ParamKind::Const { name, .. }) => Some(name.name),
            _ => None,
        }
    }

    /// True if `bound` is or includes `?Sized`.
    pub(super) fn lifts_sized(&mut self, bound: TyId) -> bool {
        self.lifts(bound, Marker::Sized)
    }

    /// True if `bound` is or includes `?m`: `?Sized`, or `?Plain`.
    fn lifts(&mut self, bound: TyId, m: Marker) -> bool {
        match self.kind(bound) {
            TyKind::Maybe(inner) => self.is_marker_trait(inner, m),
            TyKind::Bounds(list) => list.iter().copied().any(|b| self.lifts(b, m)),
            _ => false,
        }
    }

    /// True if `ty` names the marker `m`.
    fn is_marker_trait(&self, ty: TyId, m: Marker) -> bool {
        matches!(self.b.table.kind(ty), TyKind::Named(d)
            if self.cx.lang.decl(m.decl()) == Some(*d))
    }

    /// True if `ty` is `Self` or a generic parameter bounded by `?Plain`: one a `fn`
    /// may take `&mut` to as if it were plain, the call becoming impure
    /// where it is given data that isn't (Q36.8).
    pub(super) fn is_maybe_plain(&mut self, ty: TyId) -> bool {
        match self.kind(ty) {
            TyKind::Param { def, index } => {
                let bounds = self.bounds_of(def, index);
                bounds.into_iter().any(|b| self.lifts(b, Marker::Plain))
            }
            // Whether `Self` is plain is each `impl`'s to say: a member of
            // one for data that isn't is a `proc` (Q29, Q36.8).
            TyKind::SelfTy(_) => true,
            _ => false,
        }
    }

    /// True if the bound `bound` is the marker `m`, requires it, or is
    /// `Copy` where `m` is `Plain`.
    fn bound_gives(&mut self, bound: TyId, m: Marker) -> bool {
        let Some(want) = self.cx.lang.decl(m.decl()) else {
            return true;
        };
        if self.trait_includes(bound, want) {
            return true;
        }
        m == Marker::Plain
            && self
                .cx
                .lang
                .decl(LangDecl::Copy)
                .is_some_and(|copy| self.trait_includes(bound, copy))
    }

    /// True if an `impl` of `trait_def` matches `ty`. Nothing stays bound.
    fn has_impl(&mut self, ty: TyId, trait_def: DefId) -> bool {
        self.impl_file(ty, trait_def).is_some()
    }

    /// The file of an `impl` of `trait_def` that matches `ty`. Nothing
    /// stays bound.
    fn impl_file(&mut self, ty: TyId, trait_def: DefId) -> Option<FileId> {
        let mut found = None;
        self.probe(|c| {
            found = match c.impl_for(ty, trait_def, &super::traits::Inst::default()) {
                super::traits::ImplFor::One(index, _) => Some(index),
                super::traits::ImplFor::Several(indices) => indices.first().copied(),
                super::traits::ImplFor::None => None,
            }
            .map(|index| c.b.impls.all[index].def.file);
            false
        });
        found
    }

    /// True if the type item `def`, a `const` or a type-building `fn`,
    /// has an `impl Copy`.
    fn opted_copy(&self, def: DefId) -> bool {
        let Some(copy) = self.cx.lang.decl(LangDecl::Copy) else {
            return false;
        };
        self.b.impls.by_head.get(&Head::Def(def)).is_some_and(|at| {
            at.iter()
                .any(|&i| self.b.impls.all[i].trait_def == Some(copy))
        })
    }

    /// True if `file` is part of `core`.
    fn in_core(&self, file: FileId) -> bool {
        let core = self
            .cx
            .lang
            .decl(LangDecl::Option)
            .map(|d| self.b.component_of(d.file));
        core.is_some() && core == Some(self.b.component_of(file))
    }

    /// The marker `m` of the named type or call `ty`, whose item is `def`.
    fn named_marker(&mut self, ty: TyId, def: DefId, m: Marker) -> bool {
        // `Copy` is opted into by the type's item (Q45.7). A named type's
        // one instance was checked at its `impl`; an instance of a
        // type-building `fn` is `Copy` if its fields are.
        if m == Marker::Copy {
            return self.opted_copy(def)
                && (matches!(self.kind(ty), TyKind::Named(_)) || self.copy_problem(ty).is_none());
        }
        // `core`'s `impl` of it for a native type. One of a computed
        // marker outside `core` is reported, and counts for nothing.
        if let Some(marker) = self.cx.lang.decl(m.decl())
            && let Some(file) = self.impl_file(ty, marker)
            && self.in_core(file)
        {
            return true;
        }
        let body = match self.kind(ty) {
            TyKind::Named(d) => match self.named_body(d) {
                Some(body) => body,
                None => return true,
            },
            _ => match self.expansion(ty) {
                Some(Expansion::Nominal { body, .. }) => body,
                Some(Expansion::Alias(to)) => return self.has_marker(to, m),
                // A native type without `core`'s `impl` has none.
                Some(Expansion::Native) => return false,
                _ => return true,
            },
        };
        self.compute_marker(body, m)
    }
}

impl Builder<'_> {
    /// Records what later stages ask of every type: whether each is
    /// `Copy`, and for a reference whether its target is `Sized`. Each
    /// body has answered for the types it uses, which code run while
    /// checking needs; this answers for the rest, as a field's type no
    /// expression has. A parameter takes its bounds from its declaration,
    /// so no body is needed.
    pub(in crate::types) fn record_markers(&mut self, cx: &Context<'_>) {
        let Some(entry) = cx.lang.decl(LangDecl::Sized) else {
            return;
        };
        let types: Vec<TyId> = self
            .table
            .ids()
            .filter(|&ty| !self.table.has_var(ty))
            .collect();
        let mut checker = Checker::new(self, cx, entry, None);
        for ty in types {
            checker.record_copy(ty);
            if let TyKind::Ref { inner, .. } = *checker.b.table.kind(ty) {
                let sized = checker.has_marker(inner, Marker::Sized);
                checker.b.table.sized.insert(inner, sized);
            }
        }
    }

    /// Checks each type given to a type-building `fn` against the
    /// parameter's bound and the implicit `Sized` (Q41.3, Q42.1), and that
    /// no bound lifts anything but `Sized` and `Plain`.
    pub(in crate::types) fn check_type_args(&mut self, cx: &Context<'_>) {
        let Some(entry) = cx.lang.decl(LangDecl::Sized) else {
            return;
        };
        let uses = std::mem::take(&mut self.type_args);
        let maybes: Vec<(FileId, cyallo_lexer::Span, TyId)> = self
            .program
            .files
            .iter()
            .enumerate()
            .flat_map(|(i, f)| {
                let file = FileId(crate::program::to_index(i));
                f.hir
                    .type_ids()
                    .filter_map(move |t| match f.hir.ty(t).kind {
                        cyallo_hir::hir::TypeKind::Maybe(inner) => {
                            Some((file, f.hir.ty(t).span, inner))
                        }
                        _ => None,
                    })
            })
            .filter_map(|(file, span, inner)| Some((file, span, self.table.of(file, inner)?)))
            .collect();
        let mut checker = Checker::new(self, cx, entry, None);
        for (file, span, inner) in maybes {
            if !checker.is_marker_trait(inner, Marker::Sized)
                && !checker.is_marker_trait(inner, Marker::Plain)
                && !checker.has_error(inner)
            {
                checker
                    .b
                    .errors
                    .push(AirError::MaybeNotSized { file, span });
            }
        }
        for u in &uses {
            checker.check_type_arg(u);
        }
    }

    /// Checks every `impl` of a marker: a computed marker's `impl` only in
    /// `core`, and a `Copy` type plain, without a destructor and with
    /// `Copy` fields.
    pub(in crate::types) fn check_markers(&mut self, cx: &Context<'_>) {
        let core = cx
            .lang
            .decl(LangDecl::Option)
            .map(|d| self.component_of(d.file));
        for index in 0..self.impls.all.len() {
            let entry = self.impls.all[index].clone();
            let m = entry.trait_def.and_then(|trait_def| {
                Marker::ALL
                    .into_iter()
                    .find(|m| cx.lang.decl(m.decl()) == Some(trait_def))
            });
            let self_fn = match self.table.kind(entry.self_ty) {
                TyKind::Named(d) if self.builds_type(*d) => Some(*d),
                _ => None,
            };
            // Only `impl Copy` names a type-building `fn` alone.
            if let Some(d) = self_fn
                && m != Some(Marker::Copy)
            {
                let (_, self_span) = self.impl_parts(entry.def);
                let expected = crate::program::to_index(self.wanted(d).len());
                self.errors.push(AirError::TypeArgumentCount {
                    file: entry.def.file,
                    span: self_span,
                    expected,
                    found: 0,
                });
                continue;
            }
            let Some(m) = m else {
                continue;
            };
            let span = self.impl_trait_span(entry.def);
            if m != Marker::Copy {
                if core != Some(self.component_of(entry.def.file)) {
                    self.errors.push(AirError::MarkerImpl {
                        file: entry.def.file,
                        span,
                        marker: m.decl(),
                    });
                }
                continue;
            }
            let (header, self_span) = self.impl_parts(entry.def);
            if header {
                self.errors.push(AirError::CopyHeader {
                    file: entry.def.file,
                    span,
                });
                continue;
            }
            match self.table.kind(entry.self_ty).clone() {
                // Each instance is checked where it is used.
                TyKind::Named(_) if self_fn.is_some() => continue,
                TyKind::Named(d) if self.is_type_item(d) => {}
                TyKind::Error => continue,
                _ => {
                    self.errors.push(AirError::CopyNotItem {
                        file: entry.def.file,
                        span: self_span,
                    });
                    continue;
                }
            }
            let mut checker = Checker::new(self, cx, entry.def, None);
            let why = checker.copy_problem(entry.self_ty);
            // Gives its buffers back to the builder, which is used next.
            drop(checker);
            if let Some(why) = why {
                let shown = entry.self_ty;
                self.errors.push(AirError::BadCopy {
                    file: entry.def.file,
                    span,
                    ty: shown,
                    why,
                });
            }
        }
    }

    /// True if `def` declares a nominal type: a record, object, view or
    /// enum, or a type-building `fn`.
    fn is_type_item(&mut self, def: DefId) -> bool {
        match self.hir(def.file).item(def.item).kind {
            ItemKind::Const { .. } => matches!(
                self.const_class(def),
                ConstClass::Nominal(
                    NominalKind::Record
                        | NominalKind::Object
                        | NominalKind::Dynamic
                        | NominalKind::Enum
                )
            ),
            ItemKind::Routine(_) => self.builds_type(def),
            _ => false,
        }
    }

    /// Whether the `impl` `def` has a header (`impl[T] ..`), and where its
    /// self type is written.
    fn impl_parts(&self, def: DefId) -> (bool, cyallo_lexer::Span) {
        let hir = self.hir(def.file);
        match hir.item(def.item).kind {
            ItemKind::Impl {
                generics, self_ty, ..
            } => (!generics.is_empty(), hir.ty(self_ty).span),
            _ => (false, hir.item(def.item).span),
        }
    }

    /// The trait written in the `impl` `def`, or the `impl` itself.
    fn impl_trait_span(&self, def: DefId) -> cyallo_lexer::Span {
        let hir = self.hir(def.file);
        match hir.item(def.item).kind {
            ItemKind::Impl {
                trait_ref: Some(t), ..
            } => hir.ty(t).span,
            _ => hir.item(def.item).span,
        }
    }

    /// The component `file` belongs to.
    pub(in crate::types) fn component_of(
        &self,
        file: FileId,
    ) -> Option<crate::program::ComponentId> {
        self.file_components.get(file.0 as usize).copied().flatten()
    }
}

impl Checker<'_, '_, '_> {
    /// Why `ty` can't be `Copy`, if it can't.
    fn copy_problem(&mut self, ty: TyId) -> Option<NotCopy> {
        if !self.has_marker(ty, Marker::Plain) {
            return Some(NotCopy::NotPlain);
        }
        if let Some(drop) = self.cx.lang.decl(LangDecl::Drop)
            && self.has_impl(ty, drop)
        {
            return Some(NotCopy::HasDrop);
        }
        // A record's fields, or an enum's payloads: it has one or neither.
        for field in self.fields_of(ty).iter().flat_map(|fields| fields.iter()) {
            if !self.has_marker(field.ty, Marker::Copy) {
                let shown = self.resolve(field.ty);
                return Some(NotCopy::Field {
                    name: field.name,
                    ty: shown,
                });
            }
        }
        for &(name, payload) in self.variants_of(ty).iter().flat_map(|v| v.iter()) {
            if let Some(payload) = payload
                && !self.has_marker(payload, Marker::Copy)
            {
                let shown = self.resolve(payload);
                return Some(NotCopy::Variant { name, ty: shown });
            }
        }
        None
    }
}

/// The (type, marker) pairs being computed, for recursive types, each with
/// how deep it is.
pub(in crate::types) type Marking = HashMap<(TyId, Marker), usize>;
