//! What the checker knows about a type when it asks a question of it.
//!
//! Checking fails closed: a question about a type (its fields, its
//! variants, what `.*` gives) is answered from the type when the type is
//! known, and a known type that has no answer is reported where it is
//! asked. Only two other answers are silent: the type holds a problem
//! already reported, or it is one of the few kinds that aren't known yet
//! (see [`Known`]). An inference variable not bound yet is not one of
//! them: the question waits for it ([`super::obligation`]).

use super::{Arc, Checker, Expansion, FieldTy, TyId, TyKind, VarKind};
use crate::types::Variant;

/// What a type is, as far as a question about its structure goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Known {
    /// A type whose structure is known: this one, with variables followed
    /// and aliases replaced.
    Is(TyId),
    /// An inference variable nothing has bound yet, which may become any
    /// type: the question waits for it.
    Unbound(TyId),
    /// A type that stays unknown while this body is checked: a path
    /// through a type not projected yet (`T::Item`), a type only
    /// evaluation tells, a type-building call that stays as written, or
    /// [`TyKind::Unknown`].
    Pending,
    /// A type that holds a problem already reported.
    Reported,
}

/// The answer to a question about a type's structure.
#[derive(Clone, Debug)]
pub(super) enum Lookup<T> {
    /// The type has it.
    Found(T),
    /// The type is known and has none: the caller reports it.
    Missing,
    /// The type is an inference variable not bound yet.
    Unbound(TyId),
    /// The type isn't known while this body is checked.
    Pending,
    /// The type holds a problem already reported.
    Reported,
}

impl<T> Lookup<T> {
    /// The answer, if the type has it. For questions whose callers report
    /// nothing, such as computing markers.
    pub(super) fn found(self) -> Option<T> {
        match self {
            Self::Found(found) => Some(found),
            Self::Missing | Self::Unbound(_) | Self::Pending | Self::Reported => None,
        }
    }
}

impl Checker<'_, '_, '_> {
    /// What `ty` is: known, an unbound variable, pending or reported.
    pub(super) fn known(&mut self, ty: TyId) -> Known {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Error => Known::Reported,
            TyKind::Var(id) => match self.var(id).map(|i| self.vars[i].kind) {
                // A literal's variable becomes a number or text, both known
                // to have no fields or variants.
                Some(VarKind::Int | VarKind::Float | VarKind::Str) => Known::Is(ty),
                Some(VarKind::Any) => Known::Unbound(ty),
                // Another body's variable, seen while it is paused.
                None => Known::Pending,
            },
            TyKind::Deferred(..) | TyKind::Const(_) | TyKind::Unknown => Known::Pending,
            // Opaque, as a parameter is.
            TyKind::Projection { .. } => Known::Is(ty),
            TyKind::Apply { .. } => match self.expansion(ty) {
                Some(Expansion::Stuck) | None => Known::Pending,
                Some(Expansion::Nominal { .. } | Expansion::Native | Expansion::Alias(_)) => {
                    Known::Is(ty)
                }
            },
            // Reduced by `shallow` once its base and ends are known.
            TyKind::InRange { .. } => Known::Pending,
            TyKind::Prim(_)
            | TyKind::Ranged(_)
            | TyKind::Tuple(_)
            | TyKind::Array { .. }
            | TyKind::Slice(_)
            | TyKind::Ref { .. }
            | TyKind::Pointer { .. }
            | TyKind::Named(_)
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy(_)
            | TyKind::Constrained { .. }
            | TyKind::Shape { .. }
            | TyKind::Enum(..)
            | TyKind::Inline(..)
            | TyKind::Dyn(..)
            | TyKind::Bounds(_)
            | TyKind::Maybe(_)
            | TyKind::Literal(_)
            | TyKind::Routine { .. } => Known::Is(ty),
        }
    }

    /// The structure `ty` is written with: a shape, an enum, or anything
    /// else for a type with neither.
    fn body(&mut self, ty: TyId) -> Lookup<TyId> {
        match self.known(ty) {
            Known::Is(ty) => match self.kind(ty) {
                TyKind::Named(def) => match self.named_body(def) {
                    Some(body) => Lookup::Found(body),
                    None => Lookup::Missing,
                },
                TyKind::Apply { .. } => match self.expansion(ty) {
                    Some(Expansion::Nominal { body, .. }) => Lookup::Found(body),
                    // A native type's fields aren't visible.
                    _ => Lookup::Missing,
                },
                _ => Lookup::Found(ty),
            },
            Known::Unbound(var) => Lookup::Unbound(var),
            Known::Pending => Lookup::Pending,
            Known::Reported => Lookup::Reported,
        }
    }

    /// The fields of a record, object or view type, with its arguments put
    /// in.
    pub(super) fn fields(&mut self, ty: TyId) -> Lookup<Arc<[FieldTy]>> {
        match self.body(ty) {
            Lookup::Found(body) => match self.kind(body) {
                TyKind::Shape { fields, .. } => Lookup::Found(fields),
                _ => Lookup::Missing,
            },
            Lookup::Missing => Lookup::Missing,
            Lookup::Unbound(var) => Lookup::Unbound(var),
            Lookup::Pending => Lookup::Pending,
            Lookup::Reported => Lookup::Reported,
        }
    }

    /// The variants of an enum type, with its arguments put in.
    pub(super) fn variants(&mut self, ty: TyId) -> Lookup<Arc<[Variant]>> {
        match self.body(ty) {
            Lookup::Found(body) => match self.kind(body) {
                TyKind::Enum(variants, ..) => Lookup::Found(variants),
                _ => Lookup::Missing,
            },
            Lookup::Missing => Lookup::Missing,
            Lookup::Unbound(var) => Lookup::Unbound(var),
            Lookup::Pending => Lookup::Pending,
            Lookup::Reported => Lookup::Reported,
        }
    }

    /// The fields of `ty`, if it is known to have them.
    pub(super) fn fields_of(&mut self, ty: TyId) -> Option<Arc<[FieldTy]>> {
        self.fields(ty).found()
    }

    /// The variants of `ty`, if it is known to be an enum.
    pub(super) fn variants_of(&mut self, ty: TyId) -> Option<Arc<[Variant]>> {
        self.variants(ty).found()
    }

    /// The type for a question about something not known while checking
    /// this body: never reported, and an unfixed literal isn't either.
    pub(super) fn pending(&mut self) -> TyId {
        self.incomplete = true;
        self.intern(TyKind::Unknown)
    }

    /// The type for something already reported.
    pub(super) fn reported(&mut self) -> TyId {
        self.intern(TyKind::Error)
    }
}
