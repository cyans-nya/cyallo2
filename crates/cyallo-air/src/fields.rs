//! Field visibility: a field takes its record's visibility, and only
//! `priv` narrows it (S18). A record written inline, such as the type of a
//! parameter, is structural and belongs to no module, so its fields take
//! no marker at all.
//!
//! Not checked yet, since each needs the type of an expression (Q30): a
//! hidden field (`priv` outside its module, or any field of a non-`pub`
//! record in another component) can't be read, written, or named in a
//! literal or a pattern; a record with one is built only by its own
//! routines, `FromList` or `FromFields`, not by a literal, `.{ .. }` or
//! `..base`; converting between nominal and structural records needs
//! every field involved to be visible; and a `dynamic { .. }` view or
//! reflection sees a hidden field as absent. In another component, a
//! record marked `_` can't be built by a literal and its patterns need
//! `..`, and a `match` on an enum marked `_` needs a catch-all (Q30.8).

use std::collections::HashSet;

use cyallo_hir::Hir;
use cyallo_hir::hir::{ExprKind, ItemKind, TypeKind, Visibility};

use crate::error::AirError;
use crate::program::{FileId, Program, to_index};

/// Reports `priv` on a field of a record that no item names, and `_` on
/// such a record: only a named record can grow without breaking other
/// components (Q30.8), since a structural one is its fields.
pub fn check(program: &Program, errors: &mut Vec<AirError>) {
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
                errors.push(AirError::InlineNonExhaustive {
                    file,
                    span: ty.span,
                });
            }
            for field in hir.list(fields) {
                if field.visibility == Visibility::Priv {
                    errors.push(AirError::InlineFieldVisibility {
                        file,
                        span: field.span,
                    });
                }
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
