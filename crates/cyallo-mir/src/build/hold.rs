//! Holding a `gc` object while a reference into it lasts (B5.5).
//!
//! `&g.x` copies the pointer it borrows through into a local of its own,
//! a [`LocalKind::Hold`], and borrows through that: `_h = copy g; &_h.*.x`.
//! The hold lives as a temporary does, until the end of its statement. It
//! keeps the object alive until then, whatever becomes of `g`, and the
//! borrow checker rejects a reference that would outlive it.

use cyallo_air::types::TyId;
use cyallo_lexer::Span;

use super::Builder;
use crate::mir::{LocalId, LocalKind, MirAlloc, Operand, Place, Projection, Rvalue, StatementKind};
use crate::ty::walk_ty;

/// What a lasting dereference (B5.7) is reached by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lasting {
    /// As it is: the reference is borrowed through.
    Borrowed,
    /// Through a hold, as any other.
    Held,
}

impl<A: MirAlloc> Builder<'_, '_, A> {
    /// `value`, borrowing through a hold if it borrows from a `gc` object.
    /// Every assignment comes through here, so no borrow is missed.
    pub(super) fn holding(&mut self, value: Rvalue<A>, span: Span) -> Rvalue<A> {
        match value {
            Rvalue::Ref {
                mutable,
                place,
                two_phase,
            } => {
                let first = self.derefs(&place).next();
                if first.is_some_and(|(_, lasting)| lasting) {
                    self.body.locals[place.local.index()].kept = true;
                }
                Rvalue::Ref {
                    mutable,
                    place: self.held(place, span, Lasting::Borrowed),
                    two_phase,
                }
            }
            // A property the type doesn't declare is read as a reference
            // into the object.
            Rvalue::GetProp {
                object: Operand::Copy(pointer),
                name,
                feedback,
            } => {
                // Held even through a `frozen gc ref`: liveness keeps one
                // for a borrow, not for a property.
                let pointer = pointer.project(Projection::Deref);
                let mut object = self.held(pointer, span, Lasting::Held);
                object.projection.pop();
                Rvalue::GetProp {
                    object: Operand::Copy(object),
                    name,
                    feedback,
                }
            }
            other => other,
        }
    }

    /// B5.6: `place`, a method's receiver, reached through a hold made now,
    /// to be borrowed once the arguments are evaluated: `Ok` if it is a
    /// `gc` object or a field in one, which is there however the arguments
    /// change the object. Any other place as it is, to be borrowed now.
    pub(super) fn held_first(&mut self, place: Place<A>, span: Span) -> Result<Place<A>, Place<A>> {
        // A lasting one is borrowed now: it is the reference itself that
        // keeps the object, and the arguments may write it.
        let last = self.derefs(&place).last();
        let fits = last.is_some_and(|(at, lasting)| {
            !lasting
                && place.projection[at + 1..]
                    .iter()
                    .all(|step| matches!(step, Projection::Field(_) | Projection::TupleField(_)))
                && self.cx.types.is_collected(self.prefix_ty(&place, at))
        });
        if fits {
            Ok(self.held(place, span, Lasting::Borrowed))
        } else {
            Err(place)
        }
    }

    /// `place`, reached through a hold of the last `gc` object it goes
    /// into; `place` itself if it goes into none, or into that one by a
    /// lasting dereference that `lasting` lets be borrowed (B5.7).
    fn held(&mut self, mut place: Place<A>, span: Span, lasting: Lasting) -> Place<A> {
        let through = self
            .derefs(&place)
            .filter_map(|(i, lasts)| {
                let ty = self.prefix_ty(&place, i);
                let borrowed = lasts && lasting == Lasting::Borrowed;
                self.cx.types.is_collected(ty).then_some((i, borrowed, ty))
            })
            .last();
        let Some((at, false, ty)) = through else {
            return place;
        };
        if at == 0 && self.body.local(place.local).kind == LocalKind::Hold {
            return place;
        }
        let hold = self.new_local(LocalKind::Hold, ty, None, span);
        self.push(StatementKind::StorageLive(hold), span);
        self.scope_hold(hold);
        let mut rest = self.place(hold);
        rest.projection.extend_from_slice(&place.projection[at..]);
        place.projection.truncate(at);
        self.push(
            StatementKind::Assign(self.place(hold), Rvalue::Use(Operand::Copy(place))),
            span,
        );
        rest
    }

    /// [`crate::ty::Types::derefs`] of `place`.
    fn derefs<'p>(&'p self, place: &'p Place<A>) -> impl Iterator<Item = (usize, bool)> + 'p {
        self.cx.types.derefs(&place.projection, move |i| {
            let steps = &place.projection[..i];
            match self.captured_field(place.local, steps) {
                // The reference a capture by reference is.
                Some((TyId::NONE, [])) => None,
                Some((ty, rest)) => Some(walk_ty(self.cx.types, ty, rest)),
                None => crate::ty::derefed_ty(self.cx.types, &self.body, place.local, steps),
            }
        })
    }

    /// The type of the first `len` steps of `place`. A closure's captures
    /// are typed as they are outside it.
    fn prefix_ty(&self, place: &Place<A>, len: usize) -> TyId {
        let steps = &place.projection[..len];
        match self.captured_field(place.local, steps) {
            Some((ty, rest)) => walk_ty(self.cx.types, ty, rest),
            None => crate::ty::steps_ty(self.cx.types, &self.body, place.local, steps),
        }
    }

    /// Notes that the innermost statement frees `hold` when it ends; for
    /// what a desugaring binds, when the binding is freed.
    fn scope_hold(&mut self, hold: LocalId) {
        let binding = self.scopes.last().and_then(|s| s.binding);
        let place = binding.and_then(|binding| {
            self.scopes.iter_mut().rev().find_map(|scope| {
                let at = scope.locals.iter().position(|&l| l == binding)?;
                Some((scope, at))
            })
        });
        match place {
            // Before the binding, so it is freed after it.
            Some((scope, at)) => scope.locals.insert(at, hold),
            None => self.scope_local(hold),
        }
    }
}
