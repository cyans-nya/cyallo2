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
}

impl Destructors {
    /// Finds every `impl Drop for ..` in `program`.
    pub fn find(program: &Program, analysis: AnalysisRef<'_>) -> Self {
        let mut found = Self::default();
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

    /// True if `def` is an `impl Drop for ..` item.
    pub(super) fn is_drop_impl(&self, def: DefId) -> bool {
        self.destructors.impls.contains(&def)
    }

    /// True if `ty` has a destructor anywhere inside it (B3.2): a `Drop`
    /// impl on it, on a field, on an item it owns.
    pub fn has_destructor(&mut self, ty: TyId) -> bool {
        if ty == TyId::NONE {
            return true;
        }
        if let Some(&known) = self.destructor.get(&ty) {
            return known;
        }
        self.destructor.insert(ty, false);
        let types = self.types;
        let answer = match types.kind(ty) {
            TyKind::Prim(_) | TyKind::Literal(_) | TyKind::Ref { .. } => false,
            // A `proc` value may be a closure owning what it captured; a
            // `fn` closure only copies plain data.
            TyKind::Routine { kind, .. } => *kind != RoutineKind::Fn,
            // `gc` values have no destructors (Q28).
            TyKind::Pointer {
                kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::WeakGc,
                ..
            } => false,
            TyKind::Pointer { inner, .. } => self.has_destructor(*inner),
            TyKind::Tuple(items) => items.iter().any(|&t| self.has_destructor(t)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.has_destructor(*elem),
            TyKind::Named(def) => {
                self.destructors.heads.contains(def)
                    || self.parts(ty, Self::has_destructor).unwrap_or(false)
            }
            TyKind::Apply { def, args } => {
                self.destructors.heads.contains(def) || self.applied(ty, args, Self::has_destructor)
            }
            TyKind::Shape { .. } | TyKind::Enum(..) => {
                self.parts(ty, Self::has_destructor).unwrap_or(false)
            }
            _ => true,
        };
        self.destructor.insert(ty, answer);
        answer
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

    /// True if `test` holds for a field or variant payload of `ty`;
    /// `None` if its parts aren't known, as for a native type.
    fn parts(&mut self, ty: TyId, test: fn(&mut Self, TyId) -> bool) -> Option<bool> {
        let types = self.types;
        if let Some(fields) = types.fields(ty) {
            return Some(fields.iter().any(|f| test(self, f.ty)));
        }
        let variants = types.variants(ty)?;
        Some(
            variants
                .iter()
                .filter_map(|(_, payload)| *payload)
                .any(|t| test(self, t)),
        )
    }

    /// For a type a call builds: `test` on its parts if they are known,
    /// or else on its type arguments, as for `Vec(T)`.
    fn applied(&mut self, ty: TyId, args: &[TyArg], test: fn(&mut Self, TyId) -> bool) -> bool {
        if let Some(answer) = self.parts(ty, test) {
            return answer;
        }
        args.iter()
            .any(|a| matches!(a, TyArg::Ty(t) if test(self, *t)))
    }

    /// True if `ty` is a reference: `Some(mutable)`.
    pub fn reference(&self, ty: TyId) -> Option<bool> {
        match self.types.kind(ty) {
            TyKind::Ref { mutable, .. } => Some(*mutable),
            _ => None,
        }
    }
}
