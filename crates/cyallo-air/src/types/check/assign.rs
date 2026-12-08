//! What the left side of an assignment may be: a place, or for `=`, a
//! destructuring target made of places.
//!
//! A place is a variable or parameter, `*p`, or a field, tuple field or
//! element of a place or of what a reference or pointer refers to. Anything
//! else would take the write into a temporary and lose it.

use cyallo_hir::ExprId;
use cyallo_hir::hir::{ExprKind, UnaryOp};

use super::Checker;
use crate::error::{AirError, Unassignable};
use crate::res::{Local, Res};
use crate::types::TyKind;

impl Checker<'_, '_, '_> {
    /// Adds to `self.targets` each expression the left side `target` writes
    /// to: `target` itself, or where `destructures`, as it does for `=`,
    /// the parts of a tuple. `_` takes nothing.
    pub(super) fn gather_targets(&mut self, target: ExprId, destructures: bool) {
        let hir = &self.b.program.file(self.file).hir;
        match hir.expr(target).kind {
            ExprKind::Paren(inner) => self.gather_targets(inner, destructures),
            ExprKind::Underscore if destructures => {}
            ExprKind::Tuple(items) if destructures => {
                for &item in hir.list(items) {
                    self.gather_targets(item, destructures);
                }
            }
            _ => self.targets.push(target),
        }
    }

    /// Reports each target from `mark` on that can't be written to, once
    /// the left side is typed, and takes them off `self.targets`.
    pub(super) fn check_targets(&mut self, mark: usize) {
        for i in mark..self.targets.len() {
            let target = self.targets[i];
            match self.unassignable(target) {
                Some(why) => self.b.errors.push(AirError::Unassignable {
                    file: self.file,
                    span: self.span(target),
                    why,
                }),
                None => self.check_frozen_write(target),
            }
        }
        self.targets.truncate(mark);
    }

    /// Why `target` can't be written to, if it can't.
    fn unassignable(&mut self, target: ExprId) -> Option<Unassignable> {
        let hir = &self.b.program.file(self.file).hir;
        match hir.expr(target).kind {
            // Already reported.
            ExprKind::Error => None,
            ExprKind::Paren(inner) => self.unassignable(inner),
            ExprKind::Generated(_)
            | ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => None,
            ExprKind::Path(_) => match self.b.resolution.exprs.get(&(self.file, target)) {
                // A name that resolves to nothing is already reported.
                None | Some(Res::Local(Local::Binding { .. }) | Res::SelfValue) => None,
                Some(_) => Some(Unassignable::NotAPlace),
            },
            ExprKind::Field { base, .. }
            | ExprKind::TupleIndex { base, .. }
            | ExprKind::Index { base, .. } => (self.unassignable(base).is_some()
                && !self.refers_elsewhere(base))
            .then_some(Unassignable::Temporary),
            _ => Some(Unassignable::NotAPlace),
        }
    }

    /// True if writing into `base` writes to what it refers to, so the
    /// write is kept however short-lived `base` is.
    fn refers_elsewhere(&mut self, base: ExprId) -> bool {
        let Some(ty) = self.recorded_type(base) else {
            return true;
        };
        let ty = self.shallow(ty);
        matches!(
            self.kind(ty),
            TyKind::Ref { .. }
                | TyKind::Pointer { .. }
                // Not known, so nothing to report.
                | TyKind::Var(_)
                | TyKind::Unknown
                | TyKind::Error
        )
    }
}
