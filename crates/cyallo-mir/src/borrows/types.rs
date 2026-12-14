//! What borrow checking asks of types (`docs/borrow_check.md`) besides
//! their regions: which have a destructor anywhere inside (B3.2), and
//! which a drop leaves alone (B3.1).
//!
//! A type not known, or only known through its bounds (a generic `T`),
//! may hold references and may have a destructor: the answers err towards
//! more checking, never less.

use std::collections::{HashMap, HashSet};

use cyallo_air::program::{FileId, Program};
use cyallo_air::types::{TyArg, TyId, TyKind};
use cyallo_air::{AnalysisRef, DefId};
use cyallo_hir::hir::{ItemKind, PointerKind, RoutineKind};

use crate::ty::Types;

/// The `#[lang]` name of the marker for values that hold no references.
const OWNED: &str = "Owned";

/// The `#[lang]` name of the destructor trait.
const DROP: &str = "Drop";

/// The types with a `Drop` impl: a named type, or a type-building routine
/// whose every instance has one; and those `impl` items.
#[derive(Debug, Default)]
pub struct Destructors {
    heads: HashSet<DefId>,
    impls: HashSet<DefId>,
    /// True if one is for no named type, so it may be for any.
    open: bool,
    /// The `Owned` marker: a type bounded by it holds no references.
    owned_marker: Option<DefId>,
}

impl Destructors {
    /// Finds every `impl Drop for ..` in `program`.
    pub fn find(program: &Program, analysis: AnalysisRef<'_>) -> Self {
        let mut found = Self {
            owned_marker: analysis.lang.decls.get(OWNED).copied(),
            ..Self::default()
        };
        let Some(&drop) = analysis.lang.decls.get(DROP) else {
            return found;
        };
        let table = &analysis.types;
        for (index, file) in program.files.iter().enumerate() {
            let file_id = FileId(index as u32);
            for item in file.hir.item_ids() {
                let ItemKind::Impl {
                    trait_ref: Some(trait_ref),
                    self_ty,
                    ..
                } = file.hir.item(item).kind
                else {
                    continue;
                };
                let is_drop = table
                    .of(file_id, trait_ref)
                    .is_some_and(|t| matches!(table.kind(t), TyKind::Named(d) if *d == drop));
                if !is_drop {
                    continue;
                }
                let head = table
                    .of(file_id, self_ty)
                    .and_then(|t| match table.kind(t) {
                        TyKind::Named(def) | TyKind::Apply { def, .. } => Some(*def),
                        _ => None,
                    });
                found.open |= head.is_none();
                found.heads.extend(head);
                found.impls.insert(DefId {
                    file: file_id,
                    item,
                });
            }
        }
        found
    }

    /// True if a value of the type `def` declares or builds may have a
    /// `Drop` impl.
    pub(crate) fn may_have(&self, def: DefId) -> bool {
        self.open || self.heads.contains(&def)
    }
}

/// The answers for one body's types, remembered.
pub(super) struct TypeFacts<'a> {
    pub types: Types<'a>,
    destructors: &'a Destructors,
    destructor: HashMap<TyId, bool>,
}

impl<'a> TypeFacts<'a> {
    pub fn new(types: Types<'a>, destructors: &'a Destructors) -> Self {
        Self {
            types,
            destructors,
            destructor: HashMap::new(),
        }
    }

    /// True if the trait `def` is the `Owned` marker.
    pub(super) fn is_owned_marker(&self, def: DefId) -> bool {
        self.destructors.owned_marker == Some(def)
    }

    /// True if `def` is an `impl Drop for ..` item.
    pub(super) fn is_drop_impl(&self, def: DefId) -> bool {
        self.destructors.impls.contains(&def)
    }

    /// True if `ty` has a destructor anywhere inside it (B3.2): a `Drop`
    /// impl on it, on a field, on an item it owns.
    ///
    /// Only finished searches are remembered: while a type that reaches
    /// itself is being walked, nothing is known about the types on the
    /// way, so a `false` among them is not an answer yet.
    pub fn has_destructor(&mut self, ty: TyId) -> bool {
        let mut seen = HashSet::new();
        let found = self.reaches_destructor(ty, &mut seen);
        if found {
            self.destructor.insert(ty, true);
        } else {
            // Nothing within reach of any type the search entered.
            self.destructor.extend(seen.into_iter().map(|t| (t, false)));
        }
        found
    }

    /// Searches what `ty` holds, entering each type once.
    fn reaches_destructor(&mut self, ty: TyId, seen: &mut HashSet<TyId>) -> bool {
        if ty == TyId::NONE {
            return true;
        }
        if let Some(&known) = self.destructor.get(&ty) {
            return known;
        }
        if !seen.insert(ty) {
            return false;
        }
        let types = self.types;
        match types.kind(ty) {
            TyKind::Prim(_) | TyKind::Literal(_) | TyKind::Ref { .. } => false,
            // A `proc` value may be a closure owning what it captured; a
            // `fn` closure only copies plain data.
            TyKind::Routine { kind, .. } => *kind != RoutineKind::Fn,
            // `gc` values have no destructors (Q28).
            TyKind::Pointer {
                kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::WeakGc,
                ..
            } => false,
            TyKind::Pointer { inner, .. } => self.reaches_destructor(*inner, seen),
            TyKind::Tuple(items) => items.iter().any(|&t| self.reaches_destructor(t, seen)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => {
                self.reaches_destructor(*elem, seen)
            }
            TyKind::Named(def) => {
                self.destructors.heads.contains(def) || self.parts(ty, seen).unwrap_or(false)
            }
            TyKind::Apply { def, args } => {
                self.destructors.heads.contains(def) || self.applied(ty, args, seen)
            }
            TyKind::Shape { .. } | TyKind::Enum(..) => self.parts(ty, seen).unwrap_or(false),
            _ => true,
        }
    }

    /// True if dropping a value of type `ty` does nothing (B3.1): it is
    /// `Copy`, a reference, a `gc` pointer, or made only of those.
    pub fn trivial_drop(&self, ty: TyId) -> bool {
        if ty == TyId::NONE {
            return false;
        }
        match self.types.kind(ty) {
            TyKind::Ref { .. } => true,
            TyKind::Routine { kind, .. } => *kind == RoutineKind::Fn,
            TyKind::Pointer {
                kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::WeakGc,
                ..
            } => true,
            TyKind::Tuple(items) => items.iter().all(|&t| self.trivial_drop(t)),
            TyKind::Array { elem, .. } => self.trivial_drop(*elem),
            _ => self.types.is_copy(ty),
        }
    }

    /// True if a field or variant payload of `ty` reaches a destructor;
    /// `None` if its parts aren't known, as for a native type.
    fn parts(&mut self, ty: TyId, seen: &mut HashSet<TyId>) -> Option<bool> {
        let types = self.types;
        if let Some(fields) = types.fields(ty) {
            return Some(fields.iter().any(|f| self.reaches_destructor(f.ty, seen)));
        }
        let variants = types.variants(ty)?;
        Some(
            variants
                .iter()
                .filter_map(|(_, payload)| *payload)
                .any(|t| self.reaches_destructor(t, seen)),
        )
    }

    /// For a type a call builds: its parts if they are known, or else its
    /// type arguments, as for `Vec(T)`.
    fn applied(&mut self, ty: TyId, args: &[TyArg], seen: &mut HashSet<TyId>) -> bool {
        if let Some(answer) = self.parts(ty, seen) {
            return answer;
        }
        args.iter()
            .any(|a| matches!(a, TyArg::Ty(t) if self.reaches_destructor(*t, seen)))
    }

    /// True if `ty` is a reference: `Some(mutable)`.
    pub fn reference(&self, ty: TyId) -> Option<bool> {
        match self.types.kind(ty) {
            TyKind::Ref { mutable, .. } => Some(*mutable),
            _ => None,
        }
    }
}
