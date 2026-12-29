//! What borrow checking asks of types (`docs/borrow_check.md`) besides
//! their regions: which have a destructor anywhere inside (B3.2), and
//! which a drop leaves alone (B3.1).
//!
//! A type not known, or only known through its bounds (a generic `T`),
//! may hold references and may have a destructor: the answers err towards
//! more checking, never less.

use crate::map::{Map, Set, map_in, set_in};
use crate::mir::MirAlloc;
use cyallo_air::program::{FileId, Program};
use cyallo_air::types::{TyArg, TyId, TyKind};
use cyallo_air::{AnalysisRef, DefId};
use cyallo_hir::LangDecl;
use cyallo_hir::hir::{ItemKind, PointerKind, RoutineKind, ShapeKind};

use crate::ty::Types;

/// The types with a `Drop` impl: a named type, or a type-building routine
/// whose every instance has one; and those `impl` items.
#[derive(Debug)]
pub struct Destructors<A: MirAlloc> {
    heads: Set<DefId, A>,
    impls: Set<DefId, A>,
    /// True if one is for no named type, so it may be for any.
    open: bool,
    /// The `Owned` marker: a type bounded by it holds no references.
    owned_marker: Option<DefId>,
}

impl<A: MirAlloc> Destructors<A> {
    /// Finds every `impl Drop for ..` in `program`.
    pub fn find(program: &Program, analysis: AnalysisRef<'_>, alloc: A) -> Self {
        let mut found = Self {
            owned_marker: analysis.lang.decl(LangDecl::Owned),
            heads: set_in(alloc.clone()),
            impls: set_in(alloc),
            open: false,
        };
        let Some(drop) = analysis.lang.decl(LangDecl::Drop) else {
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
                let head =
                    table
                        .of(file_id, self_ty)
                        .and_then(|t| match table.kind(table.named(t)) {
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
pub(super) struct TypeFacts<'a, A: MirAlloc> {
    pub types: Types<'a>,
    destructors: &'a Destructors<A>,
    destructor: Map<TyId, bool, A>,
    /// Whether each type is not plain (B5.1), as `destructor`.
    impure: Map<TyId, bool, A>,
    /// Whether dropping each built or named type does nothing.
    trivial: Map<TyId, bool, A>,
    /// The types one search for what isn't plain has entered, kept for
    /// the next.
    impure_seen: Set<TyId, A>,
    alloc: A,
}

impl<'a, A: MirAlloc> TypeFacts<'a, A> {
    pub fn new(types: Types<'a>, destructors: &'a Destructors<A>, alloc: A) -> Self {
        Self {
            types,
            destructors,
            destructor: map_in(alloc.clone()),
            impure: map_in(alloc.clone()),
            trivial: map_in(alloc.clone()),
            impure_seen: set_in(alloc.clone()),
            alloc,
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
        let mut seen = set_in(self.alloc.clone());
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
    fn reaches_destructor(&mut self, ty: TyId, seen: &mut Set<TyId, A>) -> bool {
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
            TyKind::Prim(_)
            | TyKind::Ranged(_)
            | TyKind::InRange { .. }
            | TyKind::Literal(_)
            | TyKind::Ref { .. } => false,
            // A routine value may be a closure owning what it captured.
            TyKind::Routine { .. } => true,
            // `gc` values have no destructors (Q28).
            TyKind::Pointer {
                kind:
                    PointerKind::Gc
                    | PointerKind::FrozenGc
                    | PointerKind::WeakGc
                    | PointerKind::GcRef
                    | PointerKind::FrozenGcRef,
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

    /// True if `ty` is plain (B5.1): it holds no `gc` or `rc` pointer, no
    /// object, and no `proc` value, and its header doesn't give `Plain`
    /// up. A type not known, or only known through its bounds, isn't:
    /// that only makes more drops gc effects, which rejects more.
    ///
    /// Only finished searches are remembered, as for
    /// [`has_destructor`](Self::has_destructor).
    pub fn is_plain(&mut self, ty: TyId) -> bool {
        let mut seen = std::mem::replace(&mut self.impure_seen, set_in(self.alloc.clone()));
        seen.clear();
        let impure = self.reaches_impure(ty, &mut seen);
        if impure {
            self.impure.insert(ty, true);
        } else {
            self.impure.extend(seen.drain().map(|t| (t, false)));
        }
        self.impure_seen = seen;
        !impure
    }

    /// Searches what `ty` holds for what isn't plain, entering each type
    /// once.
    fn reaches_impure(&mut self, ty: TyId, seen: &mut Set<TyId, A>) -> bool {
        if ty == TyId::NONE {
            return true;
        }
        if let Some(&known) = self.impure.get(&ty) {
            return known;
        }
        if !seen.insert(ty) {
            return false;
        }
        let types = self.types;
        match types.kind(ty) {
            TyKind::Prim(_) | TyKind::Ranged(_) | TyKind::InRange { .. } | TyKind::Literal(_) => {
                false
            }
            TyKind::Ref { inner, .. } => self.reaches_impure(*inner, seen),
            TyKind::Pointer { .. } => true,
            TyKind::Routine { kind, .. } => *kind != RoutineKind::Fn,
            TyKind::Tuple(items) => items.iter().any(|&t| self.reaches_impure(t, seen)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.reaches_impure(*elem, seen),
            TyKind::Shape { given_up, .. } | TyKind::Enum(_, given_up, _)
                if given_up.contains(LangDecl::Plain) =>
            {
                true
            }
            // An object may gain properties, so it lives behind `gc`.
            TyKind::Shape {
                kind: ShapeKind::Object | ShapeKind::Dynamic,
                ..
            } => true,
            TyKind::Shape { .. } | TyKind::Enum(..) | TyKind::Named(_) => {
                types.gives_up(ty, LangDecl::Plain) || self.impure_parts(ty, seen).unwrap_or(true)
            }
            TyKind::Apply { args, .. } => {
                if types.gives_up(ty, LangDecl::Plain) {
                    return true;
                }
                if let Some(answer) = self.impure_parts(ty, seen) {
                    return answer;
                }
                args.iter()
                    .any(|a| matches!(a, TyArg::Ty(t) if self.reaches_impure(*t, seen)))
            }
            // Not known here, or only through bounds: saying it isn't
            // plain only rejects more.
            TyKind::Error
            | TyKind::Const(_)
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy(_)
            | TyKind::Deferred(..)
            | TyKind::Projection { .. }
            | TyKind::Constrained { .. }
            | TyKind::Inline(..)
            | TyKind::Dyn(..)
            | TyKind::Bounds(_)
            | TyKind::Maybe(_)
            | TyKind::Var(_)
            | TyKind::Unknown => true,
        }
    }

    /// True if a `fn` given a `ty` may find a `proc` in it to call. A type
    /// not known, or only known through its bounds, may hold one: that
    /// only rejects more.
    pub fn may_hold_proc(&mut self, ty: TyId) -> bool {
        let mut seen = std::mem::replace(&mut self.impure_seen, set_in(self.alloc.clone()));
        seen.clear();
        let found = self.reaches_proc(ty, &mut seen);
        self.impure_seen = seen;
        found
    }

    fn reaches_proc(&mut self, ty: TyId, seen: &mut Set<TyId, A>) -> bool {
        if ty == TyId::NONE {
            return true;
        }
        if !seen.insert(ty) {
            return false;
        }
        let types = self.types;
        match types.kind(ty) {
            // A trait object's `proc` methods take `&mut self`, which is
            // answered as a `&mut` to data that isn't plain.
            TyKind::Prim(_)
            | TyKind::Ranged(_)
            | TyKind::InRange { .. }
            | TyKind::Literal(_)
            | TyKind::Dyn(..) => false,
            TyKind::Routine { kind, .. } => *kind != RoutineKind::Fn,
            TyKind::Ref { inner, .. } => self.reaches_proc(*inner, seen),
            // A `fn` can read through only a `frozen gc` pointer (Q36.5).
            TyKind::Pointer { kind, inner } => kind.is_frozen() && self.reaches_proc(*inner, seen),
            TyKind::Tuple(items) => items.iter().any(|&t| self.reaches_proc(t, seen)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.reaches_proc(*elem, seen),
            TyKind::Shape { .. } | TyKind::Enum(..) | TyKind::Named(_) => {
                self.proc_parts(ty, seen).unwrap_or(true)
            }
            TyKind::Apply { args, .. } => self.proc_parts(ty, seen).unwrap_or_else(|| {
                args.iter()
                    .any(|a| matches!(a, TyArg::Ty(t) if self.reaches_proc(*t, seen)))
            }),
            TyKind::Error
            | TyKind::Const(_)
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy(_)
            | TyKind::Deferred(..)
            | TyKind::Projection { .. }
            | TyKind::Constrained { .. }
            | TyKind::Inline(..)
            | TyKind::Bounds(_)
            | TyKind::Maybe(_)
            | TyKind::Var(_)
            | TyKind::Unknown => true,
        }
    }

    /// As [`Self::impure_parts`], for a `proc`.
    fn proc_parts(&mut self, ty: TyId, seen: &mut Set<TyId, A>) -> Option<bool> {
        let types = self.types;
        if let Some(fields) = types.fields(ty) {
            return Some(fields.iter().any(|f| self.reaches_proc(f.ty, seen)));
        }
        let variants = types.variants(ty)?;
        Some(
            variants
                .iter()
                .filter_map(|(_, payload)| *payload)
                .any(|t| self.reaches_proc(t, seen)),
        )
    }

    /// True if a field or variant payload of `ty` isn't plain; `None` if
    /// its parts aren't known.
    fn impure_parts(&mut self, ty: TyId, seen: &mut Set<TyId, A>) -> Option<bool> {
        let types = self.types;
        if let Some(fields) = types.fields(ty) {
            return Some(fields.iter().any(|f| self.reaches_impure(f.ty, seen)));
        }
        let variants = types.variants(ty)?;
        Some(
            variants
                .iter()
                .filter_map(|(_, payload)| *payload)
                .any(|t| self.reaches_impure(t, seen)),
        )
    }

    /// True if dropping a value of type `ty` does nothing (B3.1): it is
    /// `Copy`, a reference, a `gc` pointer, or made only of those with no
    /// `Drop` impl.
    pub fn trivial_drop(&mut self, ty: TyId) -> bool {
        if ty == TyId::NONE {
            return false;
        }
        let types = self.types;
        match types.kind(ty) {
            TyKind::Ref { .. } => true,
            TyKind::Routine { .. } => false,
            TyKind::Pointer {
                kind:
                    PointerKind::Gc
                    | PointerKind::FrozenGc
                    | PointerKind::WeakGc
                    | PointerKind::GcRef
                    | PointerKind::FrozenGcRef,
                ..
            } => true,
            TyKind::Tuple(items) => items.iter().all(|&t| self.trivial_drop(t)),
            TyKind::Array { elem, .. } => self.trivial_drop(*elem),
            TyKind::Named(def) | TyKind::Apply { def, .. } if self.destructors.may_have(*def) => {
                false
            }
            // Kept, as a type may be a part many times over.
            _ => match self.trivial.get(&ty) {
                Some(&known) => known,
                None => {
                    let trivial = types.is_copy(ty) || self.trivial_parts(ty);
                    self.trivial.insert(ty, trivial);
                    trivial
                }
            },
        }
    }

    /// True if `ty` is a record or enum without a `Drop` impl, as the
    /// caller checked, whose fields or payloads all drop trivially. One
    /// that holds itself does so behind a pointer, where this ends.
    fn trivial_parts(&mut self, ty: TyId) -> bool {
        let types = self.types;
        // An object may gain properties, so what it holds isn't known.
        if let TyKind::Shape {
            kind: ShapeKind::Object | ShapeKind::Dynamic,
            ..
        } = types.kind(ty)
        {
            return false;
        }
        if let Some(fields) = types.fields(ty) {
            return fields.iter().all(|f| self.trivial_drop(f.ty));
        }
        types.variants(ty).is_some_and(|variants| {
            variants
                .iter()
                .filter_map(|(_, payload)| *payload)
                .all(|t| self.trivial_drop(t))
        })
    }

    /// True if a field or variant payload of `ty` reaches a destructor;
    /// `None` if its parts aren't known, as for a native type.
    fn parts(&mut self, ty: TyId, seen: &mut Set<TyId, A>) -> Option<bool> {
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
    fn applied(&mut self, ty: TyId, args: &[TyArg], seen: &mut Set<TyId, A>) -> bool {
        if let Some(answer) = self.parts(ty, seen) {
            return answer;
        }
        args.iter()
            .any(|a| matches!(a, TyArg::Ty(t) if self.reaches_destructor(*t, seen)))
    }
}
