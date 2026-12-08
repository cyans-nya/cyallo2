//! Conversions to `dynamic` views ("Conversions" in the design note).
//!
//! A pointer or reference to a value converts implicitly to the same
//! pointer to a view of it when every field the view lists without `?` is
//! guaranteed: a record's field, an object's declared field, or a field
//! another view lists without `?`, each of exactly the view's type. Extra
//! fields in the source are hidden. A field listed with `?` may be missing,
//! so it always converts; one a record can never have is a warning.

use cyallo_hir::hir::ShapeKind;
use cyallo_lexer::Symbol;

use super::Checker;
use crate::types::{TyId, TyKind};

/// Why a conversion to a view fails, or what it warns about.
#[derive(Clone, Debug)]
pub(super) enum ViewNote {
    /// The source has no such field.
    Missing { field: Symbol, source: TyId },
    /// The source has the field with another type.
    WrongType {
        field: Symbol,
        view: TyId,
        source_field: TyId,
        source: TyId,
    },
    /// The source has the field, but doesn't guarantee it.
    MayBeMissing { field: Symbol, source: TyId },
    /// An optional field a record can never have as written.
    Never { field: Symbol, source: TyId },
    /// The source holds a borrowed lifetime, which a `dynamic` value
    /// can't (Q45.6): a view may be cast back with `as?`, where no
    /// lifetime can be checked.
    Borrows { source: TyId },
    /// An anonymous record as a named one, where a field of the named
    /// one is hidden (Q30.3).
    Hidden { field: Symbol, named: TyId },
}

impl ViewNote {
    /// True if it only warns.
    fn warns(&self) -> bool {
        matches!(self, Self::Never { .. })
    }
}

impl Checker<'_, '_, '_> {
    /// An anonymous record, the type of a `.{ .. }` nothing gave a type,
    /// as a record type with the same fields ("Type identity" in the design
    /// note): `None` if `found` isn't an anonymous record or `expected` is
    /// one too; otherwise whether it converts. Every field must be visible
    /// here (Q30.3). Two record types never convert, whether named or
    /// written inline.
    pub(super) fn record_conversion(&mut self, found: TyId, expected: TyId) -> Option<bool> {
        let f = self.shallow(found);
        let e = self.shallow(expected);
        let anonymous = |c: &Self, t: TyId| {
            matches!(
                c.b.table.kind(t),
                TyKind::Shape {
                    kind: ShapeKind::Record,
                    site: None,
                    ..
                }
            )
        };
        if !anonymous(self, f) || anonymous(self, e) {
            return None;
        }
        let (ShapeKind::Record, want, _) = self.shape_of(e)? else {
            return None;
        };
        let (_, have, _) = self.shape_of(f)?;
        if want.len() != have.len() {
            return Some(false);
        }
        for field in want.iter() {
            let Some(found_field) = have.iter().find(|t| t.name == field.name) else {
                return Some(false);
            };
            if !self.probe(|c| c.unify(field.ty, found_field.ty)) {
                return Some(false);
            }
        }
        // Only a named record hides a field.
        if let Some(origin) = self.origin(e) {
            for field in want.iter() {
                if self.hidden(&origin, field.name) {
                    self.view_notes = vec![ViewNote::Hidden {
                        field: field.name,
                        named: e,
                    }];
                    return Some(false);
                }
            }
        }
        // The literal's fields take the record's types, as a literal
        // written there would: `.{ x: 1 }` as a `record { x: i32 }`.
        for field in want.iter() {
            if let Some(found_field) = have.iter().find(|t| t.name == field.name) {
                self.unify(field.ty, found_field.ty);
            }
        }
        self.pending_record = Some(e);
        Some(true)
    }

    /// `found` (what a pointer points to) as the view `expected`: `None`
    /// if `expected` is no view or the two are the same type; otherwise
    /// whether it converts, with what to report in `self.view_notes`.
    pub(super) fn view_conversion(&mut self, found: TyId, expected: TyId) -> Option<bool> {
        let f = self.shallow(found);
        let e = self.shallow(expected);
        if f == e {
            return None;
        }
        let (ShapeKind::Dynamic, view_fields, _) = self.shape_of(e)? else {
            return None;
        };
        // Not known yet, or not a record, object or view: as any other
        // mismatch.
        let (kind, fields, _) = self.shape_of(f)?;
        // A field hidden here is absent (Q30.4).
        let fields = self.visible_fields(f, fields);
        let mut notes = Vec::new();
        // A view's source is a view already, which holds no borrow.
        if kind != ShapeKind::Dynamic && !self.has_marker(f, super::marker::Marker::Owned) {
            notes.push(ViewNote::Borrows { source: f });
        }
        for want in view_fields.iter() {
            let have = fields.iter().find(|f| f.name == want.name).cloned();
            match have {
                None if want.optional => {
                    if kind == ShapeKind::Record {
                        notes.push(ViewNote::Never {
                            field: want.name,
                            source: f,
                        });
                    }
                }
                None => notes.push(match kind {
                    ShapeKind::Record => ViewNote::Missing {
                        field: want.name,
                        source: f,
                    },
                    _ => ViewNote::MayBeMissing {
                        field: want.name,
                        source: f,
                    },
                }),
                Some(have) => {
                    // A record's field is guaranteed, as is an object's
                    // declared field, and a view's field without `?`.
                    let guaranteed = kind != ShapeKind::Dynamic || !have.optional;
                    let same = self.probe(|c| c.unify(have.ty, want.ty));
                    if want.optional {
                        if !same && kind == ShapeKind::Record {
                            notes.push(ViewNote::Never {
                                field: want.name,
                                source: f,
                            });
                        }
                    } else if !guaranteed {
                        notes.push(ViewNote::MayBeMissing {
                            field: want.name,
                            source: f,
                        });
                    } else if !same {
                        notes.push(ViewNote::WrongType {
                            field: want.name,
                            view: want.ty,
                            source_field: have.ty,
                            source: f,
                        });
                    }
                }
            }
        }
        let ok = notes.iter().all(ViewNote::warns);
        self.view_notes = notes;
        Some(ok)
    }

    /// Reports what the last view conversion found, at `span`. True if
    /// something was reported in place of a mismatch.
    pub(super) fn report_view_notes(&mut self, span: cyallo_lexer::Span) -> bool {
        let notes = std::mem::take(&mut self.view_notes);
        let mut reported_error = false;
        for note in notes {
            let error = match note {
                ViewNote::Missing { field, source } => {
                    reported_error = true;
                    crate::error::AirError::ViewMissingField {
                        file: self.file,
                        span,
                        field: self.b.program.name(field),
                        source: self.shown(source),
                    }
                }
                ViewNote::WrongType {
                    field,
                    view,
                    source_field,
                    source,
                } => {
                    reported_error = true;
                    crate::error::AirError::ViewFieldType {
                        file: self.file,
                        span,
                        field: self.b.program.name(field),
                        view: self.shown(view),
                        found: self.shown(source_field),
                        source: self.shown(source),
                    }
                }
                ViewNote::MayBeMissing { field, source } => {
                    reported_error = true;
                    crate::error::AirError::ViewFieldMayBeMissing {
                        file: self.file,
                        span,
                        field: self.b.program.name(field),
                        source: self.shown(source),
                    }
                }
                ViewNote::Hidden { field, named } => {
                    reported_error = true;
                    crate::error::AirError::HiddenConversion {
                        file: self.file,
                        span,
                        field: self.b.program.name(field),
                        ty: self.shown(named),
                    }
                }
                ViewNote::Borrows { source } => {
                    reported_error = true;
                    crate::error::AirError::ViewOfBorrowed {
                        file: self.file,
                        span,
                        source: self.shown(source),
                    }
                }
                ViewNote::Never { field, source } => crate::error::AirError::ViewFieldNever {
                    file: self.file,
                    span,
                    field: self.b.program.name(field),
                    source: self.shown(source),
                },
            };
            self.b.errors.push(error);
        }
        reported_error
    }

    fn shown(&mut self, ty: TyId) -> String {
        let ty = self.resolve(ty);
        self.b.table.display(self.b.program, ty)
    }
}

/// True if `kind` is a pointer or reference a view can sit behind, with
/// the same kind on both sides.
pub(super) fn same_pointer(found: &TyKind, expected: &TyKind) -> Option<(TyId, TyId)> {
    match (found, expected) {
        (
            TyKind::Ref {
                mutable: m1,
                inner: x,
                ..
            },
            TyKind::Ref {
                mutable: m2,
                inner: y,
                ..
            },
        ) if *m1 || !*m2 => Some((*x, *y)),
        (TyKind::Pointer { kind: k1, inner: x }, TyKind::Pointer { kind: k2, inner: y })
            if k1 == k2 =>
        {
            Some((*x, *y))
        }
        _ => None,
    }
}
