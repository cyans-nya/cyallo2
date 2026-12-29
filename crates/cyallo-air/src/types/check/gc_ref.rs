//! `gc ref place` and `frozen gc ref place` (Q34.5): which places one can
//! be made of, and the methods that take one as `self`.
//!
//! The place lies inline in a `gc` object: the whole object, `g.*`, or a
//! field, tuple item or array item of such a place. Neither its offset nor
//! its type changes while the object lives, whatever is written to the
//! object. A `Vec`'s buffer and an enum's payload don't stay put like
//! that, so neither can be referred to.

use cyallo_hir::ExprId;
use cyallo_hir::hir::{ExprKind, PointerKind, ShapeKind, TypeKind, UnaryOp};
use cyallo_lexer::{Span, Symbol};

use super::marker::Marker;
use super::{Checker, Context};
use crate::error::{AirError, GcRefWhy};
use crate::program::FileId;
use crate::types::{Builder, TyId, TyKind};

/// A `gc ref` a body makes, to check once its types are known.
#[derive(Clone, Copy)]
pub(super) struct Made {
    expr: ExprId,
    place: ExprId,
    /// Written `frozen gc ref`.
    frozen: bool,
}

/// What a step of a place is reached through, behind its `&`s and
/// pointers.
struct Reached {
    /// The value there.
    ty: TyId,
    /// The pointer nearest to it, if any was gone through.
    pointer: Option<PointerKind>,
}

impl Checker<'_, '_, '_> {
    /// `gc ref place` or `frozen gc ref place`.
    pub(super) fn gc_ref(
        &mut self,
        expr: ExprId,
        frozen: bool,
        place: ExprId,
        expected: Option<TyId>,
    ) -> TyId {
        let hint = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
            Some(TyKind::Pointer { inner, .. }) => Some(inner),
            _ => None,
        };
        let inner = self.expr(place, hint);
        // `gc ref T` of a type is a type, as `&T` is (S38).
        let shown = self.shallow(inner);
        if self.b.table.kind(shown) == &TyKind::Prim(crate::prim::Prim::Type) {
            return inner;
        }
        self.gc_refs.push(Made {
            expr,
            place,
            frozen,
        });
        let kind = PointerKind::gc_ref(frozen);
        self.intern(TyKind::Pointer { kind, inner })
    }

    /// Reports each `gc ref` of a place that none can be made of. Called
    /// once the types are known.
    pub(super) fn check_gc_refs(&mut self) {
        for i in 0..self.gc_refs.len() {
            let made = self.gc_refs[i];
            if let Some(why) = self.bad_gc_ref(made) {
                self.b.errors.push(AirError::BadGcRef {
                    file: self.file,
                    span: self.span(made.expr),
                    why,
                });
            }
        }
        self.gc_refs.clear();
    }

    /// Why `made` can't be made, if it can't. A place of a type not known
    /// is reported already.
    fn bad_gc_ref(&mut self, made: Made) -> Option<GcRefWhy> {
        // Outward from the place to the pointer it is reached through.
        let mut at = made.place;
        let (pointer, base) = loop {
            let hir = &self.b.program.file(self.file).hir;
            match hir.expr(at).kind {
                ExprKind::Unary {
                    op: UnaryOp::Deref,
                    operand,
                } => {
                    let reached = self.reached(operand, 1)?;
                    match reached.pointer {
                        Some(pointer) => break (pointer, operand),
                        None => return Some(GcRefWhy::NotInGc),
                    }
                }
                ExprKind::Field { base, name } => {
                    let reached = self.reached(base, u32::MAX)?;
                    if !self.is_inline_field(reached.ty, name.name)? {
                        return Some(GcRefWhy::NotInGc);
                    }
                    match reached.pointer {
                        Some(pointer) => break (pointer, base),
                        None => at = base,
                    }
                }
                ExprKind::TupleIndex { base, .. } => {
                    let reached = self.reached(base, u32::MAX)?;
                    match reached.pointer {
                        Some(pointer) => break (pointer, base),
                        None => at = base,
                    }
                }
                ExprKind::Index { base, index } => {
                    let reached = self.reached(base, u32::MAX)?;
                    let index = self.recorded_type(index)?;
                    let index = self.shallow(index);
                    // An array indexed by a range gives a slice.
                    let element = matches!(self.kind(reached.ty), TyKind::Array { .. })
                        && matches!(
                            self.kind(index),
                            TyKind::Prim(_) | TyKind::Ranged(_) | TyKind::Literal(_)
                        );
                    if !element {
                        return Some(GcRefWhy::NotInGc);
                    }
                    match reached.pointer {
                        Some(pointer) => break (pointer, base),
                        None => at = base,
                    }
                }
                _ => return Some(GcRefWhy::NotInGc),
            }
        };
        match pointer {
            PointerKind::Gc | PointerKind::GcRef | PointerKind::FrozenGc => {}
            PointerKind::FrozenGcRef => {}
            PointerKind::Rc
            | PointerKind::WeakGc
            | PointerKind::WeakRc
            | PointerKind::PinnedGc
            | PointerKind::IndirectGc => return Some(GcRefWhy::NotInGc),
        }
        let ty = self.recorded_type(made.place)?;
        let ty = self.shallow(ty);
        if !self.has_marker(ty, Marker::Sized) {
            return Some(GcRefWhy::Unsized);
        }
        if made.frozen {
            return (!pointer.is_frozen()).then_some(GcRefWhy::NotFrozen);
        }
        // A write through a `frozen gc` pointer on the way is refused, so
        // a mutable reference past one is too.
        let mut at = Some(base);
        while let Some(expr) = at {
            if let Some(ty) = self.recorded_type(expr)
                && self.goes_through_frozen(ty)
            {
                return Some(GcRefWhy::Frozen);
            }
            at = self.place_base(expr);
        }
        pointer.is_frozen().then_some(GcRefWhy::Frozen)
    }

    /// The type of `expr` behind at most `most` `&`s and pointers, and
    /// the last pointer among them. `None` if it has no known type.
    fn reached(&mut self, expr: ExprId, most: u32) -> Option<Reached> {
        let ty = self.recorded_type(expr)?;
        let mut reached = Reached {
            ty: self.shallow(ty),
            pointer: None,
        };
        for _ in 0..most.min(crate::types::MAX_NESTING) {
            match self.kind(reached.ty) {
                TyKind::Ref { inner, .. } => reached.ty = self.shallow(inner),
                TyKind::Pointer { kind, inner } => {
                    reached.pointer = Some(kind);
                    reached.ty = self.shallow(inner);
                }
                TyKind::Var(_) | TyKind::Unknown | TyKind::Error => return None,
                _ => break,
            }
        }
        Some(reached)
    }

    /// True if `name` is a field of `ty` that lies in the value itself: a
    /// declared field of a record or object, not a view's or a property.
    fn is_inline_field(&mut self, ty: TyId, name: Symbol) -> Option<bool> {
        let (kind, fields, _) = self.shape_of(ty)?;
        Some(match kind {
            ShapeKind::Record | ShapeKind::Object => fields.iter().any(|f| f.name == name),
            ShapeKind::Dynamic => false,
        })
    }

    /// A method whose `self` is a `gc ref` takes the reference itself,
    /// which the receiver, of type `recv`, leads to after all but the last
    /// of `derefs` steps: none is made implicitly.
    pub(super) fn check_ref_receiver(
        &mut self,
        receiver: ExprId,
        recv: TyId,
        derefs: u32,
        self_param: TyId,
    ) {
        let self_param = self.shallow(self_param);
        let wants_ref = matches!(
            self.kind(self_param),
            TyKind::Pointer { kind, .. } if kind.is_gc_ref()
        );
        if !wants_ref {
            return;
        }
        let mut step = self.shallow(recv);
        for _ in 1..derefs {
            match self.deref_step(step) {
                Some(next) => step = self.shallow(next),
                None => break,
            }
        }
        let span = self.span(receiver);
        self.coerce(step, self_param, span);
    }
}

impl Builder<'_> {
    /// Reports each written `gc ref T` or `frozen gc ref T` whose `T` has
    /// no fixed size.
    pub(in crate::types) fn check_written_gc_refs(&mut self, cx: &Context<'_>) {
        let Some(entry) = cx.lang.decl(cyallo_hir::LangDecl::Sized) else {
            return;
        };
        let program = self.program;
        let mut checker = Checker::new(self, cx, entry, None);
        for (index, source) in program.files.iter().enumerate() {
            let file = FileId(crate::program::to_index(index));
            for t in source.hir.type_ids() {
                let TypeKind::Pointer { kind, inner } = source.hir.ty(t).kind else {
                    continue;
                };
                if !kind.is_gc_ref() {
                    continue;
                }
                let Some(&ty) = checker.b.table.written.get(&(file, inner)) else {
                    continue;
                };
                if !checker.has_marker(ty, Marker::Sized) {
                    let span: Span = source.hir.ty(t).span;
                    checker.b.errors.push(AirError::BadGcRef {
                        file,
                        span,
                        why: GcRefWhy::Unsized,
                    });
                }
            }
        }
    }
}
