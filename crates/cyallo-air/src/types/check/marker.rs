//! Marker traits (Q34, Q36): `Plain`, `Owned`, `Send` and `Sync` computed
//! from a type's fields, as Rust computes `Send`, and `Copy` declared and
//! checked.
//!
//! A type gives up a computed marker with `#[not(..)]`. A native type,
//! which has no fields, gets them from `core`'s `impl`s, as
//! `impl[T: Plain] Plain for Vec(T) {}`; nothing else may write such an
//! `impl`. A recursive type has a marker unless something in it takes it
//! away, as Rust's auto traits are coinductive.

use cyallo_hir::hir::{ItemKind, ShapeKind};
use rustc_hash::FxHashMap as HashMap;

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
    Plain,
    Owned,
    Send,
    Sync,
    Copy,
}

impl Marker {
    const ALL: [Marker; 5] = [
        Marker::Plain,
        Marker::Owned,
        Marker::Send,
        Marker::Sync,
        Marker::Copy,
    ];

    fn name(self) -> &'static str {
        match self {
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
            TyKind::Prim(p) => m != M::Copy || !matches!(p, "utf8" | "utf16" | "string"),
            TyKind::Tuple(items) => items.into_iter().all(|t| self.has_marker(t, m)),
            TyKind::Array { elem, .. } => self.has_marker(elem, m),
            TyKind::Slice(elem) => m != M::Copy && self.has_marker(elem, m),
            TyKind::Ref { mutable, inner, .. } => match m {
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
            },
            // A `fn` value captures only plain data; a `proc` value may
            // hold anything but a reference.
            TyKind::Routine { kind, .. } => kind == RoutineKind::Fn || m == M::Owned,
            TyKind::Shape { kind, fields, .. } => match kind {
                ShapeKind::Record => fields.into_iter().all(|f| self.has_marker(f.ty, m)),
                ShapeKind::Object | ShapeKind::Dynamic => m == M::Owned,
            },
            TyKind::Enum(variants) => variants
                .into_iter()
                .filter_map(|(_, p)| p)
                .all(|p| self.has_marker(p, m)),
            TyKind::Named(def) | TyKind::Apply { def, .. } => self.named_marker(ty, def, m),
            TyKind::Param { def, index } => {
                let bounds = self.bounds_of(def, index);
                bounds.into_iter().any(|b| self.bound_gives(b, m))
            }
            TyKind::Dyn(bounds) => bounds.into_iter().any(|b| self.bound_gives(b, m)),
            _ => true,
        }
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
        if m != Marker::Copy
            && crate::markers::given_up(self.b.program, def)
                .iter()
                .any(|n| n == m.name())
        {
            return false;
        }
        // An `impl` of it: `core`'s for a native type, or a `Copy`. One
        // of a computed marker outside `core` is reported, and counts for
        // nothing.
        if let Some(&marker) = self.cx.lang.decls.get(m.name())
            && let Some(file) = self.impl_file(ty, marker)
            && (m == Marker::Copy || self.in_core(file))
        {
            return true;
        }
        if m == Marker::Copy {
            return false;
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
            let Some(trait_def) = entry.trait_def else {
                continue;
            };
            let Some(m) = Marker::ALL
                .into_iter()
                .find(|m| cx.lang.decls.get(m.name()) == Some(&trait_def))
            else {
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
            let mut checker = Checker::new(self, cx, entry.def, None);
            let why = checker.copy_problem(entry.self_ty);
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
            let items: Vec<_> = self.program.file(file).hir.item_ids().collect();
            for item in items {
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
