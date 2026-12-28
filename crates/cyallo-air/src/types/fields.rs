//! Lifetimes in fields (Q33.3, `docs/borrow_check.md` B4.2): elision
//! applies only to signatures, so a reference in a field of a record,
//! object or enum names its lifetime. A type that holds a reference takes
//! a lifetime parameter (Q33.2): `fn S('a) -> type { record { r: &'a T } }`.
//!
//! A `fn` or `proc` type in a field is the exception: its own elided
//! lifetimes are bound in it, and its capture bound, when elided, means
//! the closure borrows nothing (Q45.5).

use cyallo_hir::TypeId;
use cyallo_hir::hir::{ConstArg, TypeKind};
use cyallo_lexer::Span;

use crate::error::AirError;
use crate::program::{FileId, Program};

/// The text of an anonymous lifetime.
const ANONYMOUS: &[u8] = b"'_";

/// Reports each reference in a field of a type written in `file` whose
/// lifetime is elided or `'_`.
pub(super) fn unnamed_lifetimes(program: &Program, file: FileId, out: &mut impl Extend<AirError>) {
    let hir = &program.file(file).hir;
    for ty in hir.type_ids() {
        let fields: Vec<TypeId> = match hir.ty(ty).kind {
            TypeKind::Shape { fields, .. } => hir.list(fields).iter().map(|f| f.ty).collect(),
            TypeKind::Enum { variants, .. } => hir
                .list(variants)
                .iter()
                .filter_map(|v| v.payload)
                .collect(),
            _ => continue,
        };
        for field in fields {
            in_field(program, file, field, out);
        }
    }
}

/// Reports the unnamed lifetimes in `ty`, a field's type or part of one.
fn in_field(program: &Program, file: FileId, ty: TypeId, out: &mut impl Extend<AirError>) {
    let hir = &program.file(file).hir;
    let node = hir.ty(ty);
    let anonymous = |span: Span| {
        program
            .file(file)
            .source
            .bytes()
            .get(span.start as usize..span.end as usize)
            == Some(ANONYMOUS)
    };
    let unnamed = |span| AirError::UnnamedFieldLifetime { file, span };
    match node.kind {
        TypeKind::Ref {
            lifetime, inner, ..
        } => {
            if lifetime.is_none_or(|l| anonymous(l.span)) {
                out.extend([unnamed(node.span)]);
            }
            in_field(program, file, inner, out);
        }
        TypeKind::Qualified {
            self_ty, trait_ref, ..
        } => {
            in_field(program, file, self_ty, out);
            in_field(program, file, trait_ref, out);
        }
        TypeKind::Path { args, .. } => {
            for arg in args.map(|a| hir.list(a)).unwrap_or_default() {
                match *arg {
                    ConstArg::Type(t) => in_field(program, file, t, out),
                    ConstArg::Lifetime(l) if anonymous(l.span) => out.extend([unnamed(l.span)]),
                    ConstArg::Lifetime(_) | ConstArg::Expr(_) => {}
                }
            }
        }
        TypeKind::Slice(inner)
        | TypeKind::Array { elem: inner, .. }
        | TypeKind::Ranged { base: inner, .. }
        | TypeKind::Pointer { inner, .. } => in_field(program, file, inner, out),
        TypeKind::Tuple(items) => {
            for &t in hir.list(items) {
                in_field(program, file, t, out);
            }
        }
        // A shape or enum inside is visited on its own; a routine type's
        // elided lifetimes are its own (Q45.5).
        TypeKind::Error
        | TypeKind::Shape { .. }
        | TypeKind::Enum { .. }
        | TypeKind::Routine { .. }
        | TypeKind::Dyn { .. }
        | TypeKind::Bounds(_)
        | TypeKind::Maybe(_)
        | TypeKind::World(_)
        | TypeKind::Trait { .. } => {}
    }
}
