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

impl<A: MirAlloc> Builder<'_, '_, A> {
    /// `value`, borrowing through a hold if it borrows from a `gc` object.
    /// Every assignment comes through here, so no borrow is missed.
    pub(super) fn holding(&mut self, value: Rvalue<A>, span: Span) -> Rvalue<A> {
        match value {
            Rvalue::Ref {
                mutable,
                place,
                two_phase,
            } => Rvalue::Ref {
                mutable,
                place: self.held(place, span),
                two_phase,
            },
            // A property the type doesn't declare is read as a reference
            // into the object.
            Rvalue::GetProp {
                object: Operand::Copy(pointer),
                name,
                feedback,
            } => {
                let mut object = self.held(pointer.project(Projection::Deref), span);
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
        let last = place
            .projection
            .iter()
            .rposition(|step| *step == Projection::Deref);
        let fits = last.is_some_and(|at| {
            place.projection[at + 1..]
                .iter()
                .all(|step| matches!(step, Projection::Field(_) | Projection::TupleField(_)))
                && self.cx.types.is_collected(self.prefix_ty(&place, at))
        });
        if fits {
            Ok(self.held(place, span))
        } else {
            Err(place)
        }
    }

    /// `place`, reached through a hold of the last `gc` object it goes
    /// into; `place` itself if it goes into none.
    fn held(&mut self, mut place: Place<A>, span: Span) -> Place<A> {
        let through = (0..place.projection.len()).rev().find_map(|i| {
            if place.projection[i] != Projection::Deref {
                return None;
            }
            let ty = self.prefix_ty(&place, i);
            self.cx.types.is_collected(ty).then_some((i, ty))
        });
        let Some((at, ty)) = through else {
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
