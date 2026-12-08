//! Field visibility: a field takes its record's visibility, and only
//! `priv` narrows it (S18). A record written inline, such as the type of a
//! parameter, has no routines of its own to build it, so its fields take
//! no marker at all.
//!
//! What a hidden field forbids needs the type of an expression, so type
//! checking checks it (`types/check/hidden.rs`, Q30).

use std::collections::HashSet;

use cyallo_hir::Hir;
use cyallo_hir::hir::{ExprKind, ItemKind, ShapeKind, TypeKind, Visibility};

use crate::error::AirError;
use crate::program::{FileId, Program, to_index};

/// Reports `priv` on a field of a record that no item names, and `_` on
/// such a record: only a named record can grow without breaking other
/// components (Q30.8), since no other component can name an inline one.
pub fn check(program: &Program, errors: &mut impl Extend<AirError>) {
    for (index, source) in program.files.iter().enumerate() {
        let file = FileId(to_index(index));
        let hir = &source.hir;
        let named = named_records(hir);
        for (ty_index, ty) in hir.types().iter().enumerate() {
            let TypeKind::Shape {
                fields,
                non_exhaustive,
                ..
            } = ty.kind
            else {
                continue;
            };
            if named.contains(&to_index(ty_index)) {
                continue;
            }
            if non_exhaustive {
                errors.extend([AirError::InlineNonExhaustive {
                    file,
                    span: ty.span,
                }]);
            }
            for field in hir.list(fields) {
                if field.visibility == Visibility::Priv {
                    errors.extend([AirError::InlineFieldVisibility {
                        file,
                        span: field.span,
                    }]);
                }
            }
        }
        for item in hir.items() {
            let ItemKind::Impl { self_ty, .. } = item.kind else {
                continue;
            };
            let ty = hir.ty(self_ty);
            if matches!(
                ty.kind,
                TypeKind::Shape {
                    kind: ShapeKind::Record,
                    ..
                } | TypeKind::Enum { .. }
            ) {
                errors.extend([AirError::InlineImpl {
                    file,
                    span: ty.span,
                }]);
            }
        }
    }
}

/// The types that are a named record: the value of a `const` item, or what
/// a type-building `fn` gives, by their index in `hir`.
fn named_records(hir: &Hir) -> HashSet<u32> {
    let mut named = HashSet::new();
    for item in hir.items() {
        let value = match item.kind {
            ItemKind::Const { value, .. } => value,
            ItemKind::Routine(routine) => routine.body.and_then(|body| match hir.expr(body).kind {
                ExprKind::Block { tail, .. } => tail,
                _ => None,
            }),
            _ => None,
        };
        if let Some(value) = value
            && let ExprKind::Type(ty) = hir.expr(value).kind
        {
            named.insert(ty.index());
        }
    }
    named
}
