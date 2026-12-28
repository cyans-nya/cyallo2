//! Places a body changes: what an assignment, `&mut`, a `&mut self`
//! receiver, a `ref mut` binding or a reborrowed `&mut` argument writes
//! to or lends out to be written.
//!
//! Each such expression comes through [`Checker::changes`], which decides
//! what follows from it:
//!
//! - it may not go through a `frozen gc` pointer, whose object never
//!   changes once it is made (Q34.2);
//! - each `a[i]` in it that goes through `Index` goes through `IndexMut`
//!   instead (Q35.9), once the body's types are known.

use cyallo_hir::hir::{BindingMode, ExprKind, PatKind, PointerKind, UnaryOp};
use cyallo_hir::{ExprId, LangDecl, PatId};

use super::{Checker, Wanted, traits};
use crate::error::AirError;
use crate::types::{TyId, TyKind};

/// How a value reached through a type is held.
enum Behind {
    /// In the place itself, or behind a `&mut`: changing it changes the
    /// place.
    Place,
    /// Behind a `&` or a pointer: the place is only read to reach it.
    Elsewhere,
}

impl Checker<'_, '_, '_> {
    /// Notes that the place `expr` is changed, or lent to be changed.
    pub(super) fn changes(&mut self, expr: ExprId) {
        self.check_frozen_write(expr);
        self.changed.push(expr);
    }

    /// Notes that the receiver `expr`, of type `ty`, is lent as `&mut
    /// self` after `derefs` steps through references and pointers.
    pub(super) fn changes_receiver(&mut self, expr: ExprId, ty: TyId, derefs: u32) {
        let mut step = self.shallow(ty);
        for _ in 0..derefs {
            match self.kind(step) {
                TyKind::Pointer {
                    kind: PointerKind::FrozenGc,
                    ..
                } => {
                    self.frozen_write(expr, ty);
                    return;
                }
                // What a `&` or pointer leads to isn't in the place.
                TyKind::Pointer { .. } | TyKind::Ref { mutable: false, .. } => return,
                TyKind::Ref { inner, .. } => step = self.shallow(inner),
                _ => break,
            }
        }
        self.changes(expr);
    }

    /// Notes that the place `scrutinee` is changed if `pat` borrows any
    /// part of it as `ref mut`.
    pub(super) fn changes_matched(&mut self, scrutinee: ExprId, pat: PatId) {
        if self.binds_ref_mut(pat) {
            self.changes(scrutinee);
        }
    }

    fn binds_ref_mut(&self, pat: PatId) -> bool {
        let hir = &self.b.program.file(self.file).hir;
        match hir.pat(pat).kind {
            PatKind::Binding { mode, sub, .. } => {
                mode == BindingMode::RefMut || sub.is_some_and(|sub| self.binds_ref_mut(sub))
            }
            PatKind::Tuple(pats) | PatKind::TupleStruct { elems: pats, .. } | PatKind::Or(pats) => {
                hir.list(pats).iter().any(|&p| self.binds_ref_mut(p))
            }
            PatKind::Struct { fields, .. } | PatKind::AnonStruct { fields, .. } => {
                (hir.list(fields).iter()).any(|f| self.binds_ref_mut(f.pat))
            }
            PatKind::Error
            | PatKind::Wild
            | PatKind::Rest
            | PatKind::Lit { .. }
            | PatKind::Range { .. }
            | PatKind::Path(_) => false,
        }
    }

    /// Reports a write into a `frozen gc` object: `place` is what is
    /// written, and any pointer it goes through may be frozen.
    fn check_frozen_write(&mut self, place: ExprId) {
        let mut at = place;
        while let Some(base) = self.place_base(at) {
            if let Some(ty) = self.recorded_type(base)
                && self.goes_through_frozen(ty)
            {
                self.frozen_write(place, ty);
                return;
            }
            at = base;
        }
    }

    fn frozen_write(&mut self, place: ExprId, ty: TyId) {
        let ty = self.resolve(ty);
        self.b.errors.push(AirError::FrozenWrite {
            file: self.file,
            span: self.span(place),
            ty,
        });
    }

    /// The place `expr` is a part of or is reached through.
    fn place_base(&self, expr: ExprId) -> Option<ExprId> {
        match self.b.program.file(self.file).hir.expr(expr).kind {
            ExprKind::Field { base, .. }
            | ExprKind::TupleIndex { base, .. }
            | ExprKind::Index { base, .. } => Some(base),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => Some(operand),
            _ => None,
        }
    }

    /// Makes each `a[i]` whose element is changed go through `IndexMut`.
    /// Called once the types are known, before the `impl`s are chosen.
    pub(super) fn index_changed(&mut self) {
        for i in 0..self.changed.len() {
            let mut at = self.changed[i];
            loop {
                self.want_index_mut(at);
                let Some(base) = self.place_base(at) else {
                    break;
                };
                let Some(ty) = self.recorded_type(base) else {
                    break;
                };
                match self.behind(ty) {
                    Behind::Place => at = base,
                    Behind::Elsewhere => break,
                }
            }
        }
        self.changed.clear();
    }

    /// How a place holds what is reached through its type, `ty`.
    fn behind(&mut self, ty: TyId) -> Behind {
        let mut ty = self.shallow(ty);
        loop {
            match self.kind(ty) {
                TyKind::Ref {
                    mutable: true,
                    inner,
                    ..
                } => ty = self.shallow(inner),
                TyKind::Ref { .. } | TyKind::Pointer { .. } => return Behind::Elsewhere,
                _ => return Behind::Place,
            }
        }
    }

    /// Turns what `expr` wants of `Index`, if it does, into the same of
    /// `IndexMut`; reported if the type doesn't have it.
    fn want_index_mut(&mut self, expr: ExprId) {
        let (Some(index), Some(index_mut)) = (
            self.operator_trait(LangDecl::Index),
            self.operator_trait(LangDecl::IndexMut),
        ) else {
            return;
        };
        let wanted = self.bound_checks.iter().enumerate().find_map(|(at, c)| {
            let Wanted::Impl { trait_def, asked } = &c.wanted else {
                return None;
            };
            let rhs = asked.const_params.get(&(index, 0)).copied();
            (c.expr == expr && *trait_def == index).then_some((at, c.ty, rhs))
        });
        // Not one, or one already turned.
        let Some((at, ty, rhs)) = wanted else {
            return;
        };
        // Reported already if it isn't indexed at all.
        if !matches!(self.operator_output(LangDecl::Index, ty, rhs), Ok(Some(_))) {
            return;
        }
        let shown = self.resolve(ty);
        if !matches!(
            self.operator_output(LangDecl::IndexMut, ty, rhs),
            Ok(Some(_))
        ) {
            self.b.errors.push(AirError::NoIndexMut {
                file: self.file,
                span: self.span(expr),
                ty: shown,
            });
            return;
        }
        let span = self.span(expr);
        self.note_operator(span, "[]", shown);
        let mut asked = traits::Inst::default();
        if let Some(rhs) = rhs {
            asked.const_params.insert((index_mut, 0), rhs);
        }
        self.bound_checks[at].wanted = Wanted::Impl {
            trait_def: index_mut,
            asked,
        };
        self.b.table.index_muts.insert((self.file, expr));
    }
}
