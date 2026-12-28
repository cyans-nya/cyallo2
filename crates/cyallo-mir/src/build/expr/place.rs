//! Places: where an expression's value lives, and reaching it through pointers.

use super::{
    Access, Builder, Callee, Constant, ExprId, ExprKind, FieldAccess, LocalName, Operand, Operator,
    PathValue, Place, Projection, Rvalue, Span, TyId, UnaryOp,
};
use crate::mir::MirAlloc;
use crate::mir::collect_in;

impl<'a, A: MirAlloc> Builder<'a, '_, A> {
    /// The place `expr` is, as a value to match or borrow: a property is
    /// read into a temporary, and so is anything that isn't a place.
    pub(crate) fn as_place_value(&mut self, expr: ExprId) -> Place<A> {
        match self.as_place(expr) {
            Access::Place(place) => place,
            Access::Prop { object, name } => {
                let span = self.span(expr);
                let feedback = self.feedback();
                let temp = self.temp(self.cx.ty(expr), span);
                self.assign(
                    self.place(temp),
                    Rvalue::GetProp {
                        object,
                        name,
                        feedback,
                    },
                    span,
                );
                self.place(temp)
            }
        }
    }

    /// Where the value of `expr` is.
    pub(crate) fn as_place(&mut self, expr: ExprId) -> Access<A> {
        self.place_of(expr, false)
    }

    /// [`Self::as_place`], where `written` says the place is written at
    /// once: `a[i] = v` indexes by `i` itself even if `i` is `mut`, as
    /// nothing runs in between. Not where the old value is dropped first,
    /// which runs code.
    pub(super) fn place_of(&mut self, expr: ExprId, written: bool) -> Access<A> {
        let node = *self.cx.hir.expr(expr);
        let span = node.span;
        match node.kind {
            ExprKind::Path(path) => match self.path_value(expr, path) {
                PathValue::Place(place) => Access::Place(place),
                other => {
                    let operand = self.materialize(expr, other);
                    Access::Place(match operand {
                        Operand::Copy(p) | Operand::Move(p) => p,
                        Operand::Constant(_) => self.error_place(span),
                    })
                }
            },
            ExprKind::Generated(local) => match self.generated.get(&local.number()) {
                Some(&local) => Access::Place(self.place(local)),
                // A `$` read in a closure inside the `|>` stage: a capture.
                // In an expression built on its own, as a `const` argument
                // is, whose `let` isn't part of it: the value piped in.
                None => {
                    let ty = self.cx.ty(expr);
                    match self.capture(LocalName::Generated(local.number()), ty) {
                        Some(place) => Access::Place(place),
                        None => match self.cx.hir.piped_value(local) {
                            Some(piped) => Access::Place(self.as_place_value(piped)),
                            None => Access::Place(self.error_place(span)),
                        },
                    }
                }
            },
            ExprKind::Field { base, name } => {
                let (place, ty) = self.through_pointers(base);
                match self.cx.types.field_access(ty, name.name) {
                    FieldAccess::Fixed => {
                        Access::Place(place.project(Projection::Field(name.name)))
                    }
                    FieldAccess::Dynamic => Access::Prop {
                        object: self.object_operand(place),
                        name: name.name,
                    },
                }
            }
            ExprKind::TupleIndex { base, index, .. } => {
                let (place, _) = self.through_pointers(base);
                Access::Place(place.project(Projection::TupleField(index)))
            }
            ExprKind::Index { base, index } => {
                let (place, ty) = self.through_pointers(base);
                if self.cx.types.elem(ty).is_some()
                    && !self.cx.types.is_record_index(self.cx.ty(index))
                {
                    // Whatever runs before the place is used can't change
                    // an immutable variable, so it needs no copy.
                    let at_once = written
                        && matches!(self.cx.hir.expr(index).kind, ExprKind::Path(_))
                        && self.cx.types.is_copy(self.cx.ty(expr));
                    let at = self.as_operand(index);
                    let local = match self.variable(&at) {
                        Some(local) if at_once || !self.body.locals[local.index()].mutable => local,
                        _ => self.index_copy(at, index, span),
                    };
                    Access::Place(place.project(Projection::Index(local)))
                } else {
                    // `Index::index(&base, i)`, then what it refers to; or
                    // `IndexMut::index_mut(&mut base, i)` where that changes.
                    let key = (self.cx.file, expr);
                    let mutable = self.cx.analysis.types.index_muts.contains(&key);
                    let operator = if mutable {
                        Operator::IndexMut
                    } else {
                        Operator::Index
                    };
                    let referent = self.place_ty(&place);
                    let borrowed = self.borrow_temp(mutable, referent, span);
                    self.assign(
                        self.place(borrowed),
                        Rvalue::Ref {
                            mutable,
                            place,
                            // The index may read the base (B2.6).
                            two_phase: mutable,
                        },
                        span,
                    );
                    let at = self.as_operand(index);
                    let result = self.borrow_temp(mutable, self.cx.ty(expr), span);
                    let chosen = self.chosen_at(expr);
                    self.call_chosen(
                        self.place(result),
                        Callee::Operator(operator),
                        collect_in(
                            [Operand::Move(self.place(borrowed)), at],
                            self.alloc.clone(),
                        ),
                        chosen,
                        span,
                    );
                    Access::Place(self.place(result).project(Projection::Deref))
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                let place = self.as_place_value(operand);
                Access::Place(place.project(Projection::Deref))
            }
            _ => {
                let ty = self.cx.ty(expr);
                let temp = self.temp(ty, span);
                self.into(self.place(temp), expr);
                Access::Place(self.place(temp))
            }
        }
    }

    /// The object operand for a property of the value at `place`: the
    /// pointer or reference it was reached through.
    pub(super) fn object_operand(&self, place: Place<A>) -> Operand<A> {
        let mut pointer = place;
        if pointer.projection.last() == Some(&Projection::Deref) {
            pointer.projection.pop();
        }
        Operand::Copy(pointer)
    }

    /// The place of `expr`, looking through references and pointers as
    /// field access does, and the type found there.
    pub(super) fn through_pointers(&mut self, expr: ExprId) -> (Place<A>, TyId) {
        let mut place = self.as_place_value(expr);
        let mut ty = self.cx.ty(expr);
        for _ in 0..cyallo_air::types::MAX_NESTING {
            match self.cx.types.deref(ty) {
                Some(inner) => {
                    place = place.project(Projection::Deref);
                    ty = inner;
                }
                None => break,
            }
        }
        (place, ty)
    }

    /// A place for an expression AIR gave no meaning: never read, since
    /// the problem is already reported.
    pub(super) fn error_place(&mut self, span: Span) -> Place<A> {
        let temp = self.temp(TyId::NONE, span);
        self.assign(
            self.place(temp),
            Rvalue::Use(Operand::Constant(Constant::Error)),
            span,
        );
        self.place(temp)
    }
}
