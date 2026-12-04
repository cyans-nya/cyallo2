//! What borrow checking asks of types (`docs/borrow_check.md`): which may
//! hold references (B1.1), which have a destructor anywhere inside (B3.2),
//! and which a drop leaves alone (B3.1).
//!
//! A type not known, or only known through its bounds (a generic `T`),
//! may hold references and may have a destructor: the answers err towards
//! more checking, never less.

use std::collections::{HashMap, HashSet};

use cyallo_air::program::{FileId, Program};
use cyallo_air::types::{TyArg, TyId, TyKind};
use cyallo_air::{Analysis, DefId};
use cyallo_hir::hir::{ItemKind, PointerKind, RoutineKind};

use crate::ty::Types;

/// The `#[lang]` name of the destructor trait.
const DROP: &str = "Drop";

/// The types with a `Drop` impl: a named type, or a type-building routine
/// whose every instance has one.
#[derive(Debug, Default)]
pub struct Destructors(HashSet<DefId>);

impl Destructors {
    /// Finds every `impl Drop for ..` in `program`.
    pub fn find(program: &Program, analysis: &Analysis) -> Self {
        let mut found = HashSet::new();
        let Some(&drop) = analysis.lang.decls.get(DROP) else {
            return Self(found);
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
                found.extend(head);
            }
        }
        Self(found)
    }
}

/// The answers for one body's types, remembered.
pub(super) struct TypeFacts<'a> {
    pub types: Types<'a>,
    destructors: &'a Destructors,
    holds: HashMap<TyId, bool>,
    destructor: HashMap<TyId, bool>,
    invariant: HashMap<TyId, bool>,
}

impl<'a> TypeFacts<'a> {
    pub fn new(types: Types<'a>, destructors: &'a Destructors) -> Self {
        Self {
            types,
            destructors,
            holds: HashMap::new(),
            destructor: HashMap::new(),
            invariant: HashMap::new(),
        }
    }

    /// True if a value of type `ty` may hold a reference (B1.1).
    pub fn holds_regions(&mut self, ty: TyId) -> bool {
        if ty == TyId::NONE {
            return true;
        }
        if let Some(&known) = self.holds.get(&ty) {
            return known;
        }
        // A recursive type holds references only through its other parts.
        self.holds.insert(ty, false);
        let types = self.types;
        let answer = match types.kind(ty) {
            TyKind::Prim(_) | TyKind::Literal(_) => false,
            // A routine value may be a closure that captured references.
            TyKind::Ref { .. } | TyKind::Routine { .. } => true,
            TyKind::Pointer { inner, .. } => self.holds_regions(*inner),
            TyKind::Tuple(items) => items.iter().any(|&t| self.holds_regions(t)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.holds_regions(*elem),
            TyKind::Apply { args, .. } => {
                args.iter().any(|a| matches!(a, TyArg::Region(_)))
                    || self.applied(ty, args, Self::holds_regions)
            }
            TyKind::Named(_) | TyKind::Shape { .. } | TyKind::Enum(_) => {
                self.parts(ty, Self::holds_regions).unwrap_or(false)
            }
            _ => true,
        };
        self.holds.insert(ty, answer);
        answer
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
                self.destructors.0.contains(def)
                    || self.parts(ty, Self::has_destructor).unwrap_or(false)
            }
            TyKind::Apply { def, args } => {
                self.destructors.0.contains(def) || self.applied(ty, args, Self::has_destructor)
            }
            TyKind::Shape { .. } | TyKind::Enum(_) => {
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

    /// True if the references `ty` holds may sit where they can be written
    /// through, so a value flowing in or out must keep exactly their
    /// regions (B4.7): behind a `&mut`, in a `gc` or `rc` object, or in a
    /// type not known.
    pub fn invariant(&mut self, ty: TyId) -> bool {
        if ty == TyId::NONE {
            return true;
        }
        if let Some(&known) = self.invariant.get(&ty) {
            return known;
        }
        self.invariant.insert(ty, false);
        let types = self.types;
        let answer = match types.kind(ty) {
            TyKind::Prim(_) | TyKind::Literal(_) => false,
            // A `proc` closure may hold a `&mut` it captured.
            TyKind::Routine { kind, .. } => *kind != RoutineKind::Fn,
            TyKind::Ref {
                mutable: true,
                inner,
                ..
            }
            | TyKind::Pointer { inner, .. } => self.holds_regions(*inner),
            TyKind::Ref { inner, .. } => self.invariant(*inner),
            TyKind::Tuple(items) => items.iter().any(|&t| self.invariant(t)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.invariant(*elem),
            TyKind::Apply { args, .. } => self.applied(ty, args, Self::invariant),
            TyKind::Named(_) | TyKind::Shape { .. } | TyKind::Enum(_) => {
                self.parts(ty, Self::invariant).unwrap_or(false)
            }
            _ => true,
        };
        self.invariant.insert(ty, answer);
        answer
    }

    /// True if a signature's type `ty` names a region itself: a reference,
    /// or a lifetime argument. A type parameter, `Self` or `T::Item` names
    /// none: the regions it holds come from the types it is given.
    pub fn mentions_region(&self, ty: TyId) -> bool {
        if ty == TyId::NONE {
            return true;
        }
        match self.types.kind(ty) {
            TyKind::Ref { .. } => true,
            TyKind::Prim(_)
            | TyKind::Literal(_)
            | TyKind::Routine { .. }
            | TyKind::Named(_)
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy
            | TyKind::Deferred(..) => false,
            TyKind::Pointer { inner, .. } => self.mentions_region(*inner),
            TyKind::Tuple(items) => items.iter().any(|&t| self.mentions_region(t)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.mentions_region(*elem),
            TyKind::Apply { args, .. } => args.iter().any(|a| match a {
                TyArg::Region(_) => true,
                TyArg::Ty(t) => self.mentions_region(*t),
                TyArg::Value(_) => false,
            }),
            _ => true,
        }
    }

    /// True if `ty` is a reference: `Some(mutable)`.
    pub fn reference(&self, ty: TyId) -> Option<bool> {
        match self.types.kind(ty) {
            TyKind::Ref { mutable, .. } => Some(*mutable),
            _ => None,
        }
    }
}
