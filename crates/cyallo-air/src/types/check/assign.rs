//! What the left side of an assignment may be: a place, or for `=`, a
//! tuple, array or record of places to take the value apart into.
//!
//! A place is a variable or parameter, `p.*`, or a field, tuple field or
//! element of a place or of what a reference or pointer refers to. Anything
//! else would take the write into a temporary and lose it.

use cyallo_hir::ExprId;
use cyallo_hir::hir::{ExprKind, FieldInit, List, LiteralRest, PathRef, UnaryOp};
use cyallo_lexer::Span;

use super::Checker;
use crate::error::{AirError, Unassignable};
use crate::prim::Prim;
use crate::program::to_index;
use crate::res::{Local, Res};
use crate::types::TyKind;

/// Something the left side of an assignment writes to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    /// An expression written as a whole.
    Place(ExprId),
    /// A record literal taken apart, whose type must turn out to be a
    /// record.
    Record(ExprId),
}

/// True if a target literal with `rest` only takes fields: `..` leaves the
/// others, while `..base` gives a value, which a target has no use for.
fn takes_apart(rest: Option<LiteralRest>) -> bool {
    rest.is_none_or(|rest| rest.base.is_none())
}

impl Checker<'_, '_, '_> {
    /// Adds to `self.targets` what the left side `target` writes to:
    /// `target` itself, or where `destructures`, as it does for `=`, the
    /// parts of a tuple, array or record. `_` takes nothing.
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
            ExprKind::Array(items) if destructures => {
                // MIR indexes the value by a `usize`.
                self.prim(Prim::Usize);
                for &item in hir.list(items) {
                    self.gather_targets(item, destructures);
                }
            }
            ExprKind::AnonLiteral { fields, rest } if destructures && takes_apart(rest) => {
                self.gather_fields(target, fields);
            }
            // A literal the user wrote, not one a desugaring made, as a
            // range is, and of a type: a variant, `Shape::Rect{ w }`, may
            // not match the value.
            ExprKind::TypedLiteral {
                path: PathRef::Written(_),
                fields,
                rest,
            } if destructures && takes_apart(rest) && self.names_type(target) => {
                self.gather_fields(target, fields);
            }
            _ => self.targets.push(Target::Place(target)),
        }
    }

    /// True if the path of the literal `literal` names a type.
    fn names_type(&self, literal: ExprId) -> bool {
        matches!(
            self.b.resolution.exprs.get(&(self.file, literal)),
            Some(Res::Def(_) | Res::SelfType)
        )
    }

    /// [`Self::gather_targets`] for the record literal `literal`.
    fn gather_fields(&mut self, literal: ExprId, fields: List<FieldInit>) {
        self.targets.push(Target::Record(literal));
        let hir = &self.b.program.file(self.file).hir;
        for (index, field) in hir.list(fields).iter().enumerate() {
            let Some(value) = field.value else {
                self.check_shorthand_target(literal, to_index(index), field);
                continue;
            };
            self.gather_targets(value, true);
        }
    }

    /// Reports a shorthand field `x` of the target `literal` where `x`
    /// isn't a variable to write.
    fn check_shorthand_target(&mut self, literal: ExprId, index: u32, field: &FieldInit) {
        let key = (self.file, literal, index);
        let res = self.b.resolution.shorthands.get(&key);
        if !matches!(res, None | Some(Res::Local(Local::Binding { .. }))) {
            self.unassigned(field.span, Unassignable::NotAPlace);
        }
    }

    /// Reports each target from `mark` on that can't be written to, once
    /// the left side is typed, and takes them off `self.targets`.
    pub(super) fn check_targets(&mut self, mark: usize) {
        for i in mark..self.targets.len() {
            match self.targets[i] {
                Target::Place(target) => match self.unassignable(target) {
                    Some(why) => self.unassigned(self.span(target), why),
                    None => self.check_frozen_write(target),
                },
                // An enum's name takes no braces.
                Target::Record(literal) => {
                    if !self.is_record(literal) {
                        self.unassigned(self.span(literal), Unassignable::NotAPlace);
                    }
                }
            }
        }
        self.targets.truncate(mark);
    }

    fn unassigned(&mut self, span: Span, why: Unassignable) {
        self.b.errors.push(AirError::Unassignable {
            file: self.file,
            span,
            why,
        });
    }

    /// False if the typed `literal` is known to be something other than a
    /// record.
    fn is_record(&mut self, literal: ExprId) -> bool {
        let Some(ty) = self.recorded_type(literal) else {
            return true;
        };
        let ty = self.shallow(ty);
        matches!(
            self.kind(ty),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error
        ) || self.fields_of(ty).is_some()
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
