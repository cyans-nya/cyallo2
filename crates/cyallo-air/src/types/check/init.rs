//! Initializers and `delete` (Q27, "Deleting" in the design note).
//!
//! `T::[a, b]` is `FromList::from_list([a, b])` and `T::{ a: 1 }` is
//! `FromFields::from_fields(..)` with the braces read as a literal of the
//! type's `Fields`. `delete o.f` gives `Result(Option(F), Fixed)`.

use cyallo_hir::ExprId;
use cyallo_hir::LangDecl;
use cyallo_hir::hir::{ExprKind, FieldInit, ItemKind, List, LiteralRest, ShapeKind};

use super::Checker;
use super::known::Known;
use crate::error::{AirError, FieldKey};
use crate::prim::Prim;
use crate::res::Res;
use crate::types::{PointerKind, TyArg, TyId, TyKind, Written};
use std::sync::Arc;

impl Checker<'_, '_, '_> {
    /// `target::[elements]` or `target::[value; count]`.
    pub(super) fn list_init(
        &mut self,
        expr: ExprId,
        target: ExprId,
        elements: List<ExprId>,
        count: Option<ExprId>,
        expected: Option<TyId>,
    ) -> TyId {
        let elements = self.list(elements);
        let ty = self.init_target(target, expected);
        let item = match ty {
            Some(ty) => self.init_member(expr, ty, LangDecl::FromList, "Item", true),
            None => None,
        };
        for &element in elements {
            match item {
                Some(item) => {
                    self.expect(element, item);
                }
                None => {
                    self.expr(element, None);
                }
            }
        }
        if let Some(count) = count {
            let usize_ty = self.prim(Prim::Usize);
            self.expect(count, usize_ty);
        }
        if let Some(elem) = item {
            // `[a, b]` has two items; `[x; n]`, as many as `n` says.
            let len = match count {
                Some(n) => Written::Expr(self.file, n),
                None => Written::Count(crate::program::to_index(elements.len())),
            };
            let array = self.intern(TyKind::Array { elem, len });
            self.inits.push((expr, array));
        }
        ty.unwrap_or_else(|| self.reported())
    }

    /// `target::{ fields }`: the braces are a literal of the type's
    /// `Fields` (Q27.2).
    pub(super) fn fields_init(
        &mut self,
        expr: ExprId,
        target: ExprId,
        fields: List<FieldInit>,
        rest: Option<LiteralRest>,
        expected: Option<TyId>,
    ) -> TyId {
        let ty = self.init_target(target, expected);
        let record = match ty {
            Some(ty) => self.init_member(expr, ty, LangDecl::FromFields, "Fields", false),
            None => None,
        };
        if let Some(record) = record {
            self.inits.push((expr, record));
        }
        // Checked as a literal of `Fields`; without it, as one of nothing.
        self.literal_fields(expr, record, fields, rest, None);
        ty.unwrap_or_else(|| self.reported())
    }

    /// The type before `::`: a type, a call that builds one, or a
    /// type-building `fn` whose arguments are inferred, as `Vec` in
    /// `Vec::[1, 2]` (Q27.3). `None` if it is none of them, which is
    /// reported here, or by resolution for a name it couldn't find.
    fn init_target(&mut self, target: ExprId, expected: Option<TyId>) -> Option<TyId> {
        let found = self.b.expr_type(self.file, target);
        let ty = match found {
            Some(ty) => Some(ty),
            None => match self.b.resolution.exprs.get(&(self.file, target)).copied() {
                Some(Res::Def(def))
                    if self
                        .b
                        .table
                        .routines
                        .get(&def)
                        .is_some_and(|s| s.builds_type) =>
                {
                    self.inferred_call(def, expected)
                }
                // Reported by resolution.
                None => None,
                Some(_) => {
                    self.b.errors.push(AirError::NotAType {
                        file: self.file,
                        span: self.span(target),
                    });
                    None
                }
            },
        };
        let type_ty = self.prim(Prim::Type);
        self.exprs.push((target, type_ty));
        ty
    }

    /// `def(..)` with each argument a fresh variable, or the type expected
    /// when it is a call of `def`. `None` if a parameter isn't a type.
    fn inferred_call(&mut self, def: crate::res::DefId, expected: Option<TyId>) -> Option<TyId> {
        if let Some(e) = expected {
            let e = self.shallow(e);
            if let TyKind::Apply { def: d, .. } = self.kind(e)
                && d == def
            {
                return Some(e);
            }
        }
        let ItemKind::Routine(r) = self.b.program.file(def.file).hir.item(def.item).kind else {
            return None;
        };
        let count = self.b.program.file(def.file).hir.list(r.params).len();
        let mut args = Vec::with_capacity(count);
        for index in 0..count {
            if !self
                .b
                .const_param_is_type(def, crate::program::to_index(index))
            {
                return None;
            }
            args.push(TyArg::Ty(self.fresh(super::VarKind::Any)));
        }
        Some(self.intern(TyKind::Apply {
            def,
            args: args.into(),
        }))
    }

    /// The associated `const` `member` of `ty`'s `impl` of the lang trait
    /// `lang_trait`, or a report that it has none.
    fn init_member(
        &mut self,
        expr: ExprId,
        ty: TyId,
        lang_trait: LangDecl,
        member: &str,
        list: bool,
    ) -> Option<TyId> {
        let trait_def = self.operator_trait(lang_trait)?;
        let name = self.b.program.intern(member)?;
        let shallow = self.shallow(ty);
        if matches!(
            self.kind(shallow),
            TyKind::Var(_)
                | TyKind::Unknown
                | TyKind::Error
                | TyKind::Deferred(..)
                | TyKind::Projection { .. }
                | TyKind::Const(_)
        ) {
            return None;
        }
        if let Some(found) = self.project(ty, name, Some(trait_def)) {
            return Some(found);
        }
        let trait_ty = self.intern(TyKind::Named(trait_def));
        if self.implements(ty, trait_ty, 0) {
            // It has the `impl`, but its `const` couldn't be read.
            return None;
        }
        let resolved = self.resolve(ty);
        self.b.errors.push(AirError::NoInitializer {
            file: self.file,
            span: self.span(expr),
            ty: resolved,
            list,
        });
        None
    }

    /// `delete place`: `Result(Option(F), Fixed)` for the field's type `F`.
    pub(super) fn delete(&mut self, expr: ExprId, place: ExprId) -> TyId {
        let node = *self.b.program.file(self.file).hir.expr(place);
        let ExprKind::Field { base, name } = node.kind else {
            // The parser reported it.
            self.expr(place, None);
            return self.reported();
        };
        let base_ty = self.expr(base, None);
        let removed = self.deleted_field(expr, base_ty, name.name);
        self.exprs.push((place, removed));
        let removed_or_none = self.option_of(removed);
        let (Some(result), Some(fixed)) = (
            self.cx.lang.decl(LangDecl::Result),
            self.cx.lang.decl(LangDecl::Fixed),
        ) else {
            // A missing lang item is reported where lang items are read.
            return self.reported();
        };
        let fixed = self.intern(TyKind::Named(fixed));
        self.intern(TyKind::Apply {
            def: result,
            args: Arc::from([TyArg::Ty(removed_or_none), TyArg::Ty(fixed)]),
        })
    }

    /// The type of the field `name` that `delete` removes from a value of
    /// type `base`, reporting a field that can't be deleted.
    fn deleted_field(&mut self, expr: ExprId, base: TyId, name: cyallo_lexer::Symbol) -> TyId {
        // Through references and pointers, to the object or view. The last
        // of them decides whether it may be changed: `&mut` and the `gc` and
        // `rc` pointers may, `&` and `frozen gc` may not (Q36.7).
        let mut ty = self.shallow(base);
        let mut mutable = None;
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(ty) {
                TyKind::Ref {
                    inner, mutable: m, ..
                } => {
                    mutable = Some(m);
                    ty = self.shallow(inner);
                }
                TyKind::Pointer {
                    kind:
                        kind @ (PointerKind::Gc
                        | PointerKind::Rc
                        | PointerKind::PinnedGc
                        | PointerKind::IndirectGc
                        | PointerKind::FrozenGc
                        | PointerKind::GcRef
                        | PointerKind::FrozenGcRef),
                    inner,
                } => {
                    mutable = Some(!kind.is_frozen());
                    ty = self.shallow(inner);
                }
                _ => break,
            }
        }
        let Some((kind, fields, open)) = self.shape_of(ty) else {
            return match self.known(ty) {
                Known::Is(_) => self.no_field(expr, ty, FieldKey::Name(name)),
                // Deleting needs the type: it says whether the field may go.
                Known::Unbound(_) => {
                    let span = self.span(expr);
                    self.b.errors.push(AirError::TypeNeeded {
                        file: self.file,
                        span,
                    });
                    self.reported()
                }
                Known::Pending => self.pending(),
                Known::Reported => self.reported(),
            };
        };
        let field = fields.iter().find(|f| f.name == name).cloned();
        let fixed = match (kind, &field) {
            // A record's layout never changes.
            (ShapeKind::Record, Some(_)) => true,
            // An object's declared fields are fixed.
            (ShapeKind::Object, Some(_)) => true,
            // A view's field without `?` is guaranteed.
            (ShapeKind::Dynamic, Some(f)) => !f.optional,
            // An open object or view may have properties it doesn't list,
            // added at run time.
            (ShapeKind::Object | ShapeKind::Dynamic, None) if open => false,
            (_, None) => {
                return self.no_field(expr, ty, FieldKey::Name(name));
            }
        };
        let field = match field {
            Some(f) => f.ty,
            // A property it doesn't list, of a type not known.
            None => self.pending(),
        };
        if fixed {
            let resolved = self.resolve(ty);
            self.b.errors.push(AirError::DeleteFixed {
                file: self.file,
                span: self.span(expr),
                ty: resolved,
                name,
            });
        } else if mutable == Some(false) {
            // A record under a view is only known at runtime, where it
            // gives `Err(Fixed)`; what the compiler sees is the access.
            let resolved = self.resolve(base);
            self.b.errors.push(AirError::DeleteNeedsMut {
                file: self.file,
                span: self.span(expr),
                ty: resolved,
            });
        }
        field
    }

    /// The record, object or view `ty` is: its kind, fields and whether it
    /// is open.
    pub(super) fn shape_of(
        &mut self,
        ty: TyId,
    ) -> Option<(ShapeKind, Arc<[crate::types::FieldTy]>, bool)> {
        let ty = self.shallow(ty);
        let body = match self.kind(ty) {
            TyKind::Named(def) => self.named_body(def)?,
            TyKind::Apply { .. } => match self.expansion(ty)? {
                crate::types::Expansion::Nominal { body, .. } => body,
                _ => return None,
            },
            _ => ty,
        };
        match self.kind(body) {
            TyKind::Shape {
                kind, fields, open, ..
            } => Some((kind, fields, open)),
            _ => None,
        }
    }
}
