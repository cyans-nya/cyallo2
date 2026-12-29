//! The gc-effect rule (B5): which loans are gc loans, and which points
//! are gc effects, which may change any `gc` or `rc` object.
//!
//! Where a type or a callee isn't known, the answers err towards a gc
//! loan and a gc effect: that only rejects more.

use crate::mir::MirAlloc;
use cyallo_air::DefId;
use cyallo_air::types::{Chosen, ChosenFor, ParamSig, TyId, TyKind};
use cyallo_hir::hir::{ItemKind, PointerKind, RoutineKind, SelfMode};

use super::At;
use super::closures::Closures;
use super::liveness::drop_acts;
use super::regions::LocalRegions;
use super::sig;
use super::types::TypeFacts;
use crate::error::GcEffect;
use crate::mir::{
    Body, BodyId, Callee, Constant, LocalKind, Operand, Place, Projection, Rvalue, StatementKind,
    TerminatorKind,
};
use crate::ty::{Types, place_ty, steps_ty};

/// B5.1, B5.3: true if `place` goes through a dereference of a `gc` or
/// `rc` pointer that isn't `frozen`.
pub(super) fn through_gc<A: MirAlloc>(
    types: Types<'_>,
    (id, closures): (BodyId, &Closures<A>),
    body: &Body<A>,
    locals: &[LocalRegions],
    place: &Place<A>,
) -> bool {
    place.projection.iter().enumerate().any(|(i, step)| {
        if *step != Projection::Deref {
            return false;
        }
        // A closure's captures are typed where it is made.
        let ty = match closures.place(types, id, body, place.local, &place.projection[..i]) {
            Some(captured) if captured.by_ref.is_some() => return false,
            Some(captured) => captured.ty,
            None => TyId::NONE,
        };
        if ty == TyId::NONE {
            // A temporary MIR didn't type is a reference if a borrow set
            // it; anything else not known may be a `gc` pointer.
            return !(i == 0 && locals[place.local.index()].reference.is_some());
        }
        match types.kind(ty) {
            TyKind::Ref { .. } | TyKind::Error => false,
            TyKind::Pointer { kind, .. } => match kind {
                // B5.3: its fields never change (Q34.2).
                PointerKind::FrozenGc | PointerKind::FrozenGcRef => false,
                PointerKind::Gc
                | PointerKind::GcRef
                | PointerKind::Rc
                | PointerKind::WeakGc
                | PointerKind::WeakRc
                | PointerKind::PinnedGc
                | PointerKind::IndirectGc => true,
            },
            // MIR dereferences only references and pointers, so any other
            // is a type only a later stage knows: it may be a `gc`
            // pointer, and saying so only rejects more.
            TyKind::Prim(_)
            | TyKind::Ranged(_)
            | TyKind::InRange { .. }
            | TyKind::Tuple(_)
            | TyKind::Array { .. }
            | TyKind::Slice(_)
            | TyKind::Named(_)
            | TyKind::Apply { .. }
            | TyKind::Const(_)
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy(_)
            | TyKind::Deferred(..)
            | TyKind::Projection { .. }
            | TyKind::Constrained { .. }
            | TyKind::Shape { .. }
            | TyKind::Enum(..)
            | TyKind::Inline(..)
            | TyKind::Dyn(..)
            | TyKind::Bounds(_)
            | TyKind::Maybe(_)
            | TyKind::Var(_)
            | TyKind::Literal(_)
            | TyKind::Unknown
            | TyKind::Routine { .. } => true,
        }
    })
}

/// B5.5: true if `place` goes into a `gc` or `frozen gc` object that no
/// hold keeps alive, and not by a lasting dereference (B5.7). MIR building
/// holds every other one it borrows from, so this is a borrow it missed.
pub(super) fn unheld<A: MirAlloc>(
    types: Types<'_>,
    closure: (BodyId, &Closures<A>),
    body: &Body<A>,
    place: &Place<A>,
) -> bool {
    derefs(types, closure, body, place).any(|(i, lasting)| {
        !lasting
            && !(i == 0 && body.local(place.local).kind == LocalKind::Hold)
            && derefed_ty(types, closure, body, place, i).is_some_and(|ty| types.is_collected(ty))
    })
}

/// The type `place` dereferences at `i`, or `None` if it is known to be a
/// reference's.
fn derefed_ty<A: MirAlloc>(
    types: Types<'_>,
    (id, closures): (BodyId, &Closures<A>),
    body: &Body<A>,
    place: &Place<A>,
    i: usize,
) -> Option<TyId> {
    match closures.place(types, id, body, place.local, &place.projection[..i]) {
        Some(captured) if captured.by_ref.is_some() => None,
        _ if i == 0 && body.local(place.local).borrow.is_some() => None,
        Some(captured) => Some(captured.ty),
        None => Some(steps_ty(types, body, place.local, &place.projection[..i])),
    }
}

/// [`Types::derefs`] of `place`.
pub(super) fn derefs<'a, A: MirAlloc>(
    types: Types<'a>,
    closure: (BodyId, &'a Closures<A>),
    body: &'a Body<A>,
    place: &'a Place<A>,
) -> impl Iterator<Item = (usize, bool)> + 'a {
    types.derefs(&place.projection, move |i| {
        derefed_ty(types, closure, body, place, i)
    })
}

/// B5.1: the gc effect at a point, if it is one.
pub(super) fn effect<A: MirAlloc>(
    facts: &mut TypeFacts<'_, A>,
    closure: (BodyId, &Closures<A>),
    body: &Body<A>,
    locals: &[LocalRegions],
    at: &At<'_, A>,
) -> Option<GcEffect> {
    let types = facts.types;
    match at {
        At::Statement(stmt) => match &stmt.kind {
            StatementKind::Assign(dest, value) => {
                let borrows_mut = matches!(
                    value,
                    Rvalue::Ref { mutable: true, place, .. } if through_gc(types, closure, body, locals, place)
                );
                if matches!(value, Rvalue::DeleteProp { .. }) {
                    Some(GcEffect::Prop)
                } else if through_gc(types, closure, body, locals, dest) {
                    Some(GcEffect::Write)
                } else if borrows_mut {
                    // What the `&mut` changes later is changed through no
                    // `gc` pointer, so the borrow counts as the write.
                    Some(GcEffect::BorrowMut)
                } else {
                    None
                }
            }
            StatementKind::SetProp { .. } => Some(GcEffect::Prop),
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => None,
        },
        At::Terminator(term) => match &term.kind {
            TerminatorKind::Call {
                callee,
                args,
                dest,
                chosen,
                ..
            } => {
                if touches_only_arguments(types, callee) {
                    through_gc(types, closure, body, locals, dest).then_some(GcEffect::Write)
                } else if call_may_be_proc(types, body, callee, chosen) {
                    Some(GcEffect::Call)
                } else if args.iter().any(|arg| makes_impure(facts, body, arg)) {
                    Some(GcEffect::ImpureCall)
                } else if through_gc(types, closure, body, locals, dest) {
                    Some(GcEffect::Write)
                } else {
                    None
                }
            }
            TerminatorKind::Drop { place, .. } => {
                let acts = drop_acts(body, place, facts, locals);
                (acts && !facts.is_plain(place_ty(types, body, place))).then_some(GcEffect::Drop)
            }
            TerminatorKind::Goto(_)
            | TerminatorKind::Switch { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => None,
        },
    }
}

/// True if giving `arg` to a `fn` makes the call impure, so that it acts
/// as a call to a `proc` (Q29, Q36.4, Q36.8): it is a `&mut` to data that
/// isn't plain, or it holds a `proc` the `fn` may call.
fn makes_impure<A: MirAlloc>(
    facts: &mut TypeFacts<'_, A>,
    body: &Body<A>,
    arg: &Operand<A>,
) -> bool {
    let types = facts.types;
    match arg {
        Operand::Copy(place) | Operand::Move(place) => {
            let decl = body.local(place.local);
            // A borrow MIR took has only the type of what it refers to.
            if let Some(borrow) = decl.borrow
                && place.projection.is_empty()
            {
                return borrow.mutable && !facts.is_plain(decl.ty) || facts.may_hold_proc(decl.ty);
            }
            let ty = place_ty(types, body, place);
            let mutates = matches!(
                types.kind(ty),
                TyKind::Ref { mutable: true, inner, .. } if !facts.is_plain(*inner)
            );
            mutates || facts.may_hold_proc(ty)
        }
        Operand::Constant(Constant::Routine(def, _)) => types
            .table
            .routines
            .get(def)
            .is_none_or(|sig| sig.kind != RoutineKind::Fn),
        Operand::Constant(_) => false,
    }
}

/// B5.5: true if `place` is itself a `gc T` or `frozen gc T`, whose object
/// a copy of it leaves alone.
pub(super) fn is_pointer<A: MirAlloc>(
    types: Types<'_>,
    (id, closures): (BodyId, &Closures<A>),
    body: &Body<A>,
    place: &Place<A>,
) -> bool {
    let ty = match closures.place(types, id, body, place.local, &place.projection) {
        Some(captured) if captured.by_ref.is_some() => return false,
        Some(captured) => captured.ty,
        None => steps_ty(types, body, place.local, &place.projection),
    };
    types.is_collected(ty)
}

/// B5.1: true if the call is to a native routine of `core` that is given
/// no routine to call, as `Vec::push` or `weak gc T::upgrade`. It is no
/// effect of its own: a `&mut` it is given into an object was one where it
/// was taken.
fn touches_only_arguments<A: MirAlloc>(types: Types<'_>, callee: &Callee<A>) -> bool {
    let def = match callee {
        Callee::Routine(def) => *def,
        Callee::Path(file, expr) => match types.table.resolved.get(&(*file, *expr)) {
            Some(found) => found.def,
            None => return false,
        },
        Callee::Value(_) | Callee::Prop { .. } | Callee::Operator(_) | Callee::Init { .. } => {
            return false;
        }
    };
    let runs_none = types.table.routines.get(&def).is_some_and(|sig| {
        sig.params.iter().all(|param| match param {
            ParamSig::Value(ty) | ParamSig::SelfTyped(ty) => {
                !matches!(types.kind(*ty), TyKind::Routine { .. })
            }
            ParamSig::Const { .. } | ParamSig::SelfShort(_) | ParamSig::Lifetime(_) => true,
        })
    });
    runs_none && cyallo_air::native::is_core_native(types.program, def)
}

/// B5.1: true unless the call is known to call a `fn`.
fn call_may_be_proc<A: MirAlloc>(
    types: Types<'_>,
    body: &Body<A>,
    callee: &Callee<A>,
    chosen: &[Chosen],
) -> bool {
    match callee {
        Callee::Routine(def) => routine_may_be_proc(types, *def, chosen),
        Callee::Path(file, expr) => match types.table.resolved.get(&(*file, *expr)) {
            Some(found) => routine_may_be_proc(types, found.def, chosen),
            None => {
                let member = sig::path_name(types, (*file, *expr))
                    .and_then(|name| self_impl_member(types, chosen, name));
                member.is_none_or(|def| routine_may_be_proc(types, def, chosen))
            }
        },
        Callee::Value(op) => match op {
            Operand::Constant(Constant::Routine(def, chosen)) => {
                routine_may_be_proc(types, *def, chosen)
            }
            Operand::Copy(place) | Operand::Move(place) => !matches!(
                types.kind(place_ty(types, body, place)),
                TyKind::Routine {
                    kind: RoutineKind::Fn,
                    ..
                }
            ),
            // No other constant is known to be a `fn`.
            Operand::Constant(_) => true,
        },
        // Looked up at runtime.
        Callee::Prop { .. } => true,
        // An operator's `impl`, or `FromList`'s or `FromFields`', may be a
        // `proc` for a type that isn't plain (Q29).
        Callee::Operator(_) | Callee::Init { .. } => match self_impl(chosen) {
            Some(def) => impl_has_proc(types, def),
            None => true,
        },
    }
}

/// True unless calling `def` is known to call a `fn`.
fn routine_may_be_proc(types: Types<'_>, def: DefId, chosen: &[Chosen]) -> bool {
    // B4.6: a trait's member whose `impl` was chosen for `Self` calls that
    // `impl`'s member of the same name.
    let def = sig::trait_member_name(types, def)
        .and_then(|name| self_impl_member(types, chosen, name))
        .unwrap_or(def);
    let Some(sig) = types.table.routines.get(&def) else {
        return true;
    };
    match sig.kind {
        RoutineKind::Proc | RoutineKind::UnsafeProc => true,
        // A trait's `fn` member taking `&mut self` or `self` may be a
        // `proc` in an `impl` for a type that isn't plain (Q29, Q36.8):
        // only `&self` holds it to `fn`. An `impl`'s member is what runs.
        RoutineKind::Fn => {
            !sig::is_impl_member(types, def)
                && match sig.params.first() {
                    Some(ParamSig::SelfShort(mode)) => *mode != SelfMode::Ref,
                    Some(ParamSig::SelfTyped(ty)) => {
                        !matches!(types.kind(*ty), TyKind::Ref { mutable: false, .. })
                    }
                    Some(ParamSig::Value(_) | ParamSig::Const { .. } | ParamSig::Lifetime(_))
                    | None => false,
                }
        }
    }
}

/// The `impl` chosen for `Self` at a call.
fn self_impl(chosen: &[Chosen]) -> Option<DefId> {
    chosen
        .iter()
        .find(|c| c.of == ChosenFor::SelfType)
        .map(|c| c.impl_def)
}

/// The member `name` of the `impl` chosen for `Self` at a call.
fn self_impl_member(
    types: Types<'_>,
    chosen: &[Chosen],
    name: cyallo_lexer::Symbol,
) -> Option<DefId> {
    sig::impl_member(types, self_impl(chosen)?, name)
}

/// True if a member of the `impl` item `def` may be a `proc`.
fn impl_has_proc(types: Types<'_>, def: DefId) -> bool {
    let hir = &types.program.file(def.file).hir;
    let ItemKind::Impl { items, .. } = hir.item(def.item).kind else {
        return true;
    };
    hir.list(items).iter().any(|&item| {
        let member = DefId {
            file: def.file,
            item,
        };
        matches!(hir.item(item).kind, ItemKind::Routine(_))
            && types
                .table
                .routines
                .get(&member)
                .is_none_or(|s| s.kind != RoutineKind::Fn)
    })
}
