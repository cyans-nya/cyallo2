//! `T` in `frozen gc T` must be `Sync` (Q34.2): tasks share the object, so
//! nothing reachable from it may change without synchronization. A mutable
//! `gc` pointer, an `rc` pointer, an `object` or a `dynamic` can't be
//! inside, and a generic parameter needs the bound `T: Sync`.
//!
//! A value of such a type comes only from `frozen gc value`, which each
//! body checks. Written types are checked too, so a signature or a field
//! is an error where it is written. A `Self` in one is what its `impl` is
//! for. In a trait there is no such type yet: each `impl` writes its own
//! signature, which is checked there.

use cyallo_hir::ExprId;
use cyallo_hir::hir::ExprKind;
use cyallo_lexer::Span;

use super::{Checker, Context, Marker};
use crate::error::AirError;
use crate::program::FileId;
use crate::types::{Builder, PointerKind, TyId, TyKind};

impl Checker<'_, '_, '_> {
    /// Reports `expr`, of the resolved type `ty`, if it allocates a
    /// `frozen gc` object whose type isn't `Sync`.
    pub(super) fn check_frozen_alloc(&mut self, expr: ExprId, ty: TyId) {
        let &TyKind::Pointer {
            kind: PointerKind::FrozenGc,
            inner,
        } = self.b.table.kind(ty)
        else {
            return;
        };
        let hir = &self.b.program.file(self.file).hir;
        if matches!(hir.expr(expr).kind, ExprKind::Alloc { .. }) {
            self.require_frozen_sync(self.file, self.span(expr), inner);
        }
    }

    /// Reports at `span` that a `frozen gc` object can't hold `inner`,
    /// unless it is `Sync`.
    fn require_frozen_sync(&mut self, file: FileId, span: Span, inner: TyId) {
        if !self.has_marker(inner, Marker::Sync) {
            self.b.errors.push(AirError::FrozenNotSync {
                file,
                span,
                ty: inner,
            });
        }
    }
}

impl Builder<'_> {
    /// Checks every written type that names a `frozen gc` pointer.
    pub(in crate::types) fn check_frozen_types(&mut self, cx: &Context<'_>) {
        let Some(entry) = cx.lang.decl(cyallo_hir::LangDecl::Sized) else {
            return;
        };
        let program = self.program;
        let mut checker = Checker::new(self, cx, entry, None);
        for (index, source) in program.files.iter().enumerate() {
            let file = FileId(crate::program::to_index(index));
            for t in source.hir.type_ids() {
                let Some(&ty) = checker.b.table.written.get(&(file, t)) else {
                    continue;
                };
                let &TyKind::Pointer {
                    kind: PointerKind::FrozenGc,
                    mut inner,
                } = checker.b.table.kind(ty)
                else {
                    continue;
                };
                let span = source.hir.ty(t).span;
                let unknown = checker.intern(TyKind::Error);
                if checker.replace_self(inner, unknown, 0) != inner {
                    // The `impl` it is written in, if not a trait.
                    let self_ty = checker.b.impls.all.iter().find_map(|i| {
                        let item = source.hir.item(i.def.item).span;
                        (i.def.file == file && item.start <= span.start && span.end <= item.end)
                            .then_some(i.self_ty)
                    });
                    inner = checker.replace_self(inner, self_ty.unwrap_or(unknown), 0);
                }
                checker.require_frozen_sync(file, span, inner);
            }
        }
    }
}
