//! Marker traits (Q34, Q36, Q41.2): `Sized`, `Plain`, `Owned`, `Send` and
//! `Sync` computed from a type's fields, as Rust computes `Send`, and
//! `Copy` declared by a type's item with no header (`impl Copy for Pair {}`)
//! and held by each instance whose fields are `Copy` (Q45.7).
//!
//! A type gives up a computed marker with `#[not(..)]`. A native type,
//! which has no fields, gets them from `core`'s `impl`s, as
//! `impl[T: Plain] Plain for Vec(T) {}`; nothing else may write such an
//! `impl`. A recursive type has a marker unless something in it takes it
//! away, as Rust's auto traits are coinductive.

use cyallo_hir::hir::{ItemKind, ShapeKind};
use rustc_hash::FxHashMap as HashMap;

use super::traits::Head;
use super::{Checker, Context};
use crate::error::AirError;
use crate::program::FileId;
use crate::res::DefId;
use crate::types::{
    Builder, ConstClass, Expansion, NominalKind, PointerKind, RoutineKind, TyId, TyKind,
};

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
    const ALL: [Marker; 6] = [
        Marker::Sized,
        Marker::Plain,
        Marker::Owned,
        Marker::Send,
        Marker::Sync,
        Marker::Copy,
    ];

    fn name(self) -> &'static str {
        match self {
            Marker::Sized => "Sized",
            Marker::Plain => "Plain",
            Marker::Owned => "Owned",
            Marker::Send => "Send",
            Marker::Sync => "Sync",
            Marker::Copy => "Copy",
        }
    }
}

impl Checker<'_, '_, '_> {
    /// The marker the trait `def` is, if it is one.
    pub(super) fn marker_of(&self, def: DefId) -> Option<Marker> {
        Marker::ALL
            .into_iter()
            .find(|m| self.cx.lang.decls.get(m.name()) == Some(&def))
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
            TyKind::Prim(p) => match m {
                M::Sized => p.is_sized(),
                M::Copy => !p.is_text(),
                _ => true,
            },
            TyKind::Tuple(items) => items.into_iter().all(|t| self.has_marker(t, m)),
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
                (PointerKind::FrozenGc, M::Send | M::Sync) => self.has_marker(inner, M::Sync),
                (_, M::Plain | M::Send | M::Sync) => false,
                // `gc` pointers are identities, copied freely; `pinned`
                // and `indirect` ones are registrations, moved.
                (PointerKind::Gc | PointerKind::FrozenGc | PointerKind::WeakGc, M::Copy) => true,
                (_, M::Copy) => false,
                (_, M::Sized) => true,
            },
            // A `fn` value captures only plain data; a `proc` value may
            // hold anything but a reference.
            TyKind::Routine { kind, .. } => {
                kind == RoutineKind::Fn || matches!(m, M::Owned | M::Sized)
            }
            TyKind::Shape { kind, fields, .. } => match kind {
                ShapeKind::Record => fields.into_iter().all(|f| self.has_marker(f.ty, m)),
                // An object may gain properties, so it lives behind `gc`.
                ShapeKind::Object | ShapeKind::Dynamic => m == M::Owned,
            },
            TyKind::Enum(variants) => variants
                .into_iter()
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
            TyKind::Param { def, index } => {
                let bounds = self.bounds_of(def, index);
                bounds.into_iter().any(|b| self.bound_gives(b, m))
            }
            TyKind::Dyn(_) if m == M::Sized => false,
            TyKind::Dyn(bounds) => bounds.into_iter().any(|b| self.bound_gives(b, m)),
            _ => true,
        }
    }

    /// Checks one type given to a type-building `fn`.
    fn check_type_arg(&mut self, u: &crate::types::TypeArgUse) {
        if self.b.table.has_var(u.ty) || self.has_error(u.ty) {
            return;
        }
        let bound = self.const_bound_of(u.def, u.index);
        let param = self.const_param_name(u.def, u.index);
        let shown = self.b.table.display(self.b.program, u.ty);
        let lifted = bound.is_some_and(|b| self.lifts_sized(b));
        if !lifted && !self.has_marker(u.ty, Marker::Sized) {
            self.b.errors.push(AirError::NotSized {
                file: u.file,
                span: u.span,
                ty: shown.clone(),
                param: param.clone(),
            });
        }
        let Some(bound) = bound else { return };
        for trait_ty in self.bound_traits(bound) {
            // A bound naming another parameter, as `From(T)`, waits for
            // the call's other arguments; not checked yet.
            if self.names_const_param(trait_ty) || self.implements(u.ty, trait_ty, 0) {
                continue;
            }
            self.b.errors.push(AirError::BoundNotMet {
                file: u.file,
                span: u.span,
                ty: shown.clone(),
                bound: self.b.table.display(self.b.program, trait_ty),
                param: param.clone(),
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
    fn const_param_name(&self, def: DefId, index: u32) -> String {
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Routine(r) = hir.item(def.item).kind else {
            return String::new();
        };
        match hir.list(r.params).get(index as usize).map(|p| p.kind) {
            Some(cyallo_hir::hir::ParamKind::Const { name, .. }) => self.b.program.name(name.name),
            _ => String::new(),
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
            TyKind::Bounds(list) => list.into_iter().any(|b| self.lifts(b, m)),
            _ => false,
        }
    }

    /// True if `ty` names the marker `m`.
    fn is_marker_trait(&self, ty: TyId, m: Marker) -> bool {
        matches!(self.b.table.kind(ty), TyKind::Named(d)
            if self.cx.lang.decls.get(m.name()) == Some(d))
    }

    /// True if `ty` is a generic parameter bounded by `?Plain`: one a `fn`
    /// may take `&mut` to as if it were plain, the call becoming impure
    /// where it is given data that isn't (Q36.8).
    pub(super) fn is_maybe_plain(&mut self, ty: TyId) -> bool {
        let TyKind::Param { def, index } = self.kind(ty) else {
            return false;
        };
        let bounds = self.bounds_of(def, index);
        bounds.into_iter().any(|b| self.lifts(b, Marker::Plain))
    }

    /// True if the bound `bound` is the marker `m`, requires it, or is
    /// `Copy` where `m` is `Plain`.
    fn bound_gives(&mut self, bound: TyId, m: Marker) -> bool {
        let Some(&want) = self.cx.lang.decls.get(m.name()) else {
            return true;
        };
        if self.trait_includes(bound, want, 0) {
            return true;
        }
        m == Marker::Plain
            && self
                .cx
                .lang
                .decls
                .get("Copy")
                .is_some_and(|&copy| self.trait_includes(bound, copy, 0))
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
            found = c
                .impl_for(ty, trait_def, &super::traits::Inst::default())
                .map(|(index, _)| c.b.impls.all[index].def.file);
            false
        });
        found
    }

    /// True if the type item `def`, a `const` or a type-building `fn`,
    /// has an `impl Copy`.
    fn opted_copy(&self, def: DefId) -> bool {
        let Some(&copy) = self.cx.lang.decls.get(Marker::Copy.name()) else {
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
            .decls
            .get("Option")
            .map(|d| self.b.component_of(d.file));
        core.is_some() && core == Some(self.b.component_of(file))
    }

    /// The marker `m` of the named type or call `ty`, whose item is `def`.
    fn named_marker(&mut self, ty: TyId, def: DefId, m: Marker) -> bool {
        // A type can't give up `Sized`: its size follows from its fields.
        if !matches!(m, Marker::Copy | Marker::Sized)
            && crate::markers::given_up(self.b.program, def)
                .iter()
                .any(|n| n == m.name())
        {
            return false;
        }
        // `Copy` is opted into by the type's item (Q45.7). A named type's
        // one instance was checked at its `impl`; an instance of a
        // type-building `fn` is `Copy` if its fields are.
        if m == Marker::Copy {
            return self.opted_copy(def)
                && (matches!(self.kind(ty), TyKind::Named(_)) || self.copy_problem(ty).is_none());
        }
        // `core`'s `impl` of it for a native type. One of a computed
        // marker outside `core` is reported, and counts for nothing.
        if let Some(&marker) = self.cx.lang.decls.get(m.name())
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
        match self.kind(body) {
            TyKind::Shape { .. } | TyKind::Enum(_) => self.compute_marker(body, m),
            _ => true,
        }
    }
}

impl Builder<'_> {
    /// Notes, for every reference type in the table, whether what it
    /// points to is `Sized`, for lowering to lay references out (Q41.2).
    pub(in crate::types) fn record_sized(&mut self, cx: &Context<'_>) {
        let Some(&entry) = cx.lang.decls.get(Marker::Sized.name()) else {
            return;
        };
        let inners: Vec<(TyId, TyId)> = self
            .table
            .ids()
            .filter_map(|ty| match self.table.kind(ty) {
                TyKind::Ref { inner, .. } if !self.table.has_var(*inner) => Some((ty, *inner)),
                _ => None,
            })
            .collect();
        let mut checker = Checker::new(self, cx, entry, None);
        let found: Vec<(TyId, bool)> = inners
            .into_iter()
            .map(|(_, inner)| (inner, checker.has_marker(inner, Marker::Sized)))
            .collect();
        drop(checker);
        self.table.sized.extend(found);
    }

    /// Checks each type given to a type-building `fn` against the
    /// parameter's bound and the implicit `Sized` (Q41.3, Q42.1), and that
    /// no bound lifts anything but `Sized` and `Plain`.
    pub(in crate::types) fn check_type_args(&mut self, cx: &Context<'_>) {
        let Some(&entry) = cx.lang.decls.get(Marker::Sized.name()) else {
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

    /// Checks every `impl` of a marker and every `#[not(..)]`: a computed
    /// marker's `impl` only in `core`, a `Copy` type plain, without a
    /// destructor and with `Copy` fields, and `#[not(..)]` only on a type.
    pub(in crate::types) fn check_markers(&mut self, cx: &Context<'_>) {
        let core = cx
            .lang
            .decls
            .get("Option")
            .map(|d| self.component_of(d.file));
        let impls = self.impls.all.clone();
        for entry in impls {
            let m = entry.trait_def.and_then(|trait_def| {
                Marker::ALL
                    .into_iter()
                    .find(|m| cx.lang.decls.get(m.name()) == Some(&trait_def))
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
                        marker: m.name(),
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
                let shown = self.table.display(self.program, entry.self_ty);
                self.errors.push(AirError::BadCopy {
                    file: entry.def.file,
                    span,
                    ty: shown,
                    why,
                });
            }
        }
        for index in 0..self.program.files.len() {
            let file = FileId(crate::program::to_index(index));
            let program = self.program;
            for item in program.file(file).hir.item_ids() {
                let def = DefId { file, item };
                let spans = crate::markers::not_attributes(self.program, def);
                if spans.is_empty() || self.is_type_item(def) {
                    continue;
                }
                for span in spans {
                    self.errors.push(AirError::NotOnType { file, span });
                }
            }
        }
    }

    /// True if `def` declares a type a marker can be given up from: a
    /// record, object, view or enum, or a type-building `fn`.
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
    fn copy_problem(&mut self, ty: TyId) -> Option<String> {
        if !self.has_marker(ty, Marker::Plain) {
            return Some("it isn't plain data".to_owned());
        }
        if let Some(&drop) = self.cx.lang.decls.get("Drop")
            && self.has_impl(ty, drop)
        {
            return Some("it has a destructor (`Drop`)".to_owned());
        }
        let fields = self.fields_of(ty).unwrap_or_default();
        for field in fields {
            if !self.has_marker(field.ty, Marker::Copy) {
                let shown = self.resolve(field.ty);
                return Some(format!(
                    "its field `{}` is a `{}`, which isn't `Copy`",
                    self.b.program.name(field.name),
                    self.b.table.display(self.b.program, shown)
                ));
            }
        }
        None
    }
}

/// The (type, marker) pairs being computed, for recursive types, each with
/// how deep it is.
pub(in crate::types) type Marking = HashMap<(TyId, Marker), usize>;
