//! Coercions to trait objects: `&p` given where `&dyn Show` is wanted.
//!
//! A reference to a sized value coerces to a reference to `dyn Trait`
//! when the value's type implements each trait of the object, as in
//! Rust. A trait with an associated `const` can't be one. A method is in
//! the object's vtable when it takes `&self` or `&mut self`, has no
//! parameters in brackets and no other `Self` in its signature, so a call
//! through the vtable knows the types of everything it passes; calling
//! any other method through the object is reported. The `impl`s
//! chosen are recorded on the coerced expression, for the borrow checker
//! to prove their headers there (`docs/borrow_check.md`, B4.6) and for
//! lowering to build the vtable.

use cyallo_hir::ExprId;
use cyallo_hir::hir::ItemKind;
use cyallo_lexer::Span;

use super::{BoundCheck, Checker, Wanted};
use crate::error::AirError;
use crate::res::DefId;
use crate::types::{Chosen, ChosenFor, DynCoercion, TyId, TyKind};

impl Checker<'_, '_, '_> {
    /// Notes a coercion of the value of `at` to `target`, whose `dyn` type
    /// is `object`, to check once inference is done.
    pub(super) fn want_dyn(
        &mut self,
        at: Option<ExprId>,
        source: TyId,
        (target, object): (TyId, TyId),
        span: Span,
    ) {
        let Some(expr) = at else {
            self.b.errors.push(AirError::DynCoercionHere {
                file: self.file,
                span,
            });
            return;
        };
        self.bound_checks.push(BoundCheck {
            expr,
            of: ChosenFor::SelfType,
            ty: source,
            wanted: Wanted::Dyn { target, object },
        });
    }

    /// Checks the coercion of the value of `expr`, a reference to
    /// `source`, to `target`, a reference to the trait object `object`,
    /// and records the `impl`s it chooses.
    pub(super) fn check_dyn(&mut self, expr: ExprId, source: TyId, target: TyId, object: TyId) {
        let source = self.resolve(source);
        // A type whose lifetimes inference left open, as `Pair(_, _)`,
        // still chooses its `impl`s: they match without lifetimes.
        if matches!(
            self.kind(source),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error
        ) {
            return;
        }
        let span = self.span(expr);
        let shown = self.b.table.display(self.b.program, source);
        if !self.has_marker(source, super::Marker::Sized) {
            self.b.errors.push(AirError::DynUnsized {
                file: self.file,
                span,
                ty: shown,
            });
            return;
        }
        let TyKind::Dyn(bounds) = self.kind(object) else {
            return;
        };
        let mut chosen = Vec::new();
        let mut ok = true;
        let mut traits = Vec::new();
        for &b in bounds.iter() {
            for t in self.bound_traits(b) {
                if !traits.contains(&t) {
                    traits.push(t);
                }
                for s in self.supertraits(t) {
                    if !traits.contains(&s) {
                        traits.push(s);
                    }
                }
            }
        }
        for trait_ty in traits {
            let Some(trait_def) = self.trait_def_of(trait_ty) else {
                continue;
            };
            let marker = self.marker_of(trait_def).is_some();
            if !marker && let Some(why) = self.dyn_problem(trait_def) {
                self.b.errors.push(AirError::DynIncompatible {
                    file: self.file,
                    span,
                    name: self.b.table.display(self.b.program, trait_ty),
                    why,
                });
                ok = false;
                continue;
            }
            match self.implementing(source, trait_ty, 0) {
                Some(Some((impl_def, nested))) => chosen.push(Chosen {
                    of: ChosenFor::SelfType,
                    impl_def,
                    nested,
                }),
                Some(None) => {}
                None => {
                    self.b.errors.push(AirError::DynNotImplemented {
                        file: self.file,
                        span,
                        ty: shown.clone(),
                        name: self.b.table.display(self.b.program, trait_ty),
                    });
                    ok = false;
                }
            }
        }
        if ok {
            let target = self.resolve(target);
            self.b.table.dyn_coercions.insert(
                (self.file, expr),
                DynCoercion {
                    target,
                    source,
                    chosen,
                },
            );
        }
    }

    /// `d as? &P` where `d` is a reference to a trait object: `P` must be
    /// a sized type that implements the object's traits and holds no
    /// borrow, behind a reference no more mutable than `d`. The object
    /// erased `P`'s lifetimes, so finding `P` again must not invent them:
    /// `P: Owned` stands where Rust's `Any` asks for `'static`.
    pub(super) fn downcast(&mut self, expr: ExprId, from: TyId, target: TyId) {
        let from = self.resolve(from);
        let TyKind::Ref {
            mutable: from_mut,
            inner: object,
            ..
        } = self.kind(from)
        else {
            return;
        };
        let TyKind::Dyn(bounds) = self.kind(object) else {
            return;
        };
        let span = self.span(expr);
        let shown_object = self.b.table.display(self.b.program, object);
        let target = self.resolve(target);
        let inner = match self.kind(target) {
            TyKind::Ref { mutable, inner, .. } if (!mutable || from_mut) => inner,
            _ => {
                self.b.errors.push(AirError::DowncastTarget {
                    file: self.file,
                    span,
                    object: shown_object,
                    target: self.b.table.display(self.b.program, target),
                });
                return;
            }
        };
        if matches!(self.kind(inner), TyKind::Dyn(_))
            || !self.has_marker(inner, super::Marker::Sized)
        {
            self.b.errors.push(AirError::DowncastTarget {
                file: self.file,
                span,
                object: shown_object,
                target: self.b.table.display(self.b.program, target),
            });
            return;
        }
        let shown = self.b.table.display(self.b.program, inner);
        for &b in bounds.iter() {
            for trait_ty in self.bound_traits(b) {
                if !self.implements(inner, trait_ty, 0) {
                    self.b.errors.push(AirError::DowncastNever {
                        file: self.file,
                        span,
                        ty: shown.clone(),
                        object: shown_object.clone(),
                    });
                    return;
                }
            }
        }
        if !self.has_marker(inner, super::Marker::Owned) {
            self.b.errors.push(AirError::DowncastBorrowed {
                file: self.file,
                span,
                ty: shown,
                object: shown_object,
            });
        }
    }

    /// Why a trait object can't stand for the trait `def`, if it can't:
    /// an associated `const`, which an object has no value for. A method
    /// that can't be in its vtable is left out, and calling it through
    /// the object is reported (`check_dyn_method`).
    fn dyn_problem(&mut self, def: DefId) -> Option<String> {
        let (members, _) = self.b.trait_parts(def);
        let hir = &self.b.program.file(def.file).hir;
        members
            .into_iter()
            .find_map(|item| match hir.item(item).kind {
                ItemKind::Const { name, .. } => Some(format!(
                    "its member `{}` is a `const`, which a trait object has no value for",
                    self.b.program.name(name.name)
                )),
                _ => None,
            })
    }

    /// Reports a call of `member` through the trait object `receiver`
    /// when the method isn't in its vtable.
    pub(super) fn check_dyn_method(&mut self, expr: ExprId, receiver: TyId, member: DefId) {
        if !matches!(self.kind(receiver), TyKind::Dyn(_)) || self.b.table.is_dyn_method(member) {
            return;
        }
        let ItemKind::Routine(r) = self.b.program.file(member.file).hir.item(member.item).kind
        else {
            return;
        };
        self.b.errors.push(AirError::DynMethod {
            file: self.file,
            span: self.span(expr),
            name: self.b.program.name(r.name.name),
            object: self.b.table.display(self.b.program, receiver),
        });
    }
}
