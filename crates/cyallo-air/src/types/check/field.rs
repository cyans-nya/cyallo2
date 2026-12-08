//! Fields and variants: reading a field, and record literals.

use super::{
    AirError, Arc, BindingName, Checker, ConstClass, DefId, Expansion, ExprId, ExprKind, FieldName,
    FieldTy, HashSet, ItemKind, LangTarget, PatKind, PathRef, PointerKind, Res, Symbol, TyArg,
    TyId, TyKind, VarKind,
};
use crate::reasons::NoLiteral;
use crate::types::Variant;

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    /// The variants of an enum type, with its arguments put in.
    pub(super) fn variants_of(&mut self, ty: TyId) -> Option<Arc<[crate::types::Variant]>> {
        let ty = self.shallow(ty);
        let body = match self.kind(ty) {
            TyKind::Enum(..) => ty,
            TyKind::Named(def) => self.named_body(def)?,
            TyKind::Apply { .. } => match self.expansion(ty)? {
                Expansion::Nominal { body, .. } => body,
                _ => return None,
            },
            _ => return None,
        };
        match self.kind(body) {
            TyKind::Enum(variants, _) => Some(variants),
            _ => None,
        }
    }

    /// The fields of a record, object or view type, with its arguments put
    /// in.
    pub(super) fn fields_of(&mut self, ty: TyId) -> Option<Arc<[FieldTy]>> {
        let ty = self.shallow(ty);
        let body = match self.kind(ty) {
            TyKind::Shape { .. } => ty,
            TyKind::Named(def) => self.named_body(def)?,
            TyKind::Apply { .. } => match self.expansion(ty)? {
                Expansion::Nominal { body, .. } => body,
                _ => return None,
            },
            _ => return None,
        };
        match self.kind(body) {
            TyKind::Shape { fields, .. } => Some(fields),
            _ => None,
        }
    }

    /// The structure a `const` named type is written with.
    pub(super) fn named_body(&mut self, def: DefId) -> Option<TyId> {
        let ItemKind::Const {
            value: Some(value), ..
        } = self.b.program.file(def.file).hir.item(def.item).kind
        else {
            return None;
        };
        match self.b.program.file(def.file).hir.expr(value).kind {
            ExprKind::Type(t) => Some(self.b.ty(def.file, t)),
            _ => None,
        }
    }

    /// `ty` behind any number of `&`, `gc`, `frozen gc` and `rc`, as field
    /// access and indexing look through them.
    pub(super) fn deref_all(&mut self, ty: TyId) -> TyId {
        let mut ty = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(ty) {
                TyKind::Ref { inner, .. }
                | TyKind::Pointer {
                    kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::Rc,
                    inner,
                } => ty = self.shallow(inner),
                _ => return ty,
            }
        }
        ty
    }

    /// The type of `base.name`. Reading an optional field (`name?: T`)
    /// gives an `Option(T)`; `writing` it takes a `T`.
    pub(super) fn field(&mut self, expr: ExprId, base: TyId, name: Symbol, writing: bool) -> TyId {
        let base = self.deref_all(base);
        let span = self.span(expr);
        self.check_field_access(span, base, name);
        match self.kind(base) {
            TyKind::Var(_)
            | TyKind::Unknown
            | TyKind::Error
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::Deferred(..)
            | TyKind::Const(_) => {
                return self.unknown();
            }
            // Properties of objects and views are looked up at runtime.
            TyKind::Shape {
                kind: cyallo_hir::hir::ShapeKind::Object | cyallo_hir::hir::ShapeKind::Dynamic,
                ..
            } => {}
            _ => {}
        }
        match self.fields_of(base) {
            Some(fields) => match fields.iter().find(|f| f.name == name) {
                Some(f) if f.optional && !writing => self.option_of(f.ty),
                Some(f) => f.ty,
                None if self.is_dynamic(base) => self.unknown(),
                None => {
                    let name = self.b.program.name(name);
                    self.no_field(expr, base, &name)
                }
            },
            None => match self.kind(base) {
                TyKind::Apply { .. } => self.unknown(),
                _ => {
                    let name = self.b.program.name(name);
                    self.no_field(expr, base, &name)
                }
            },
        }
    }

    /// True for an `object` or `dynamic` type, whose other properties are
    /// looked up at runtime.
    pub(super) fn is_dynamic(&mut self, ty: TyId) -> bool {
        let ty = self.shallow(ty);
        let body = match self.kind(ty) {
            TyKind::Named(def) => self.named_body(def),
            TyKind::Apply { .. } => match self.expansion(ty) {
                Some(Expansion::Nominal { body, .. }) => Some(body),
                _ => None,
            },
            _ => Some(ty),
        };
        matches!(
            body.map(|b| self.kind(b)),
            Some(TyKind::Shape {
                kind: cyallo_hir::hir::ShapeKind::Object | cyallo_hir::hir::ShapeKind::Dynamic,
                ..
            })
        )
    }

    pub(super) fn no_field(&mut self, expr: ExprId, ty: TyId, name: &str) -> TyId {
        let ty = self.resolve(ty);
        self.b.errors.push(AirError::NoField {
            file: self.file,
            span: self.span(expr),
            ty: self.b.table.display(self.b.program, ty),
            name: name.to_owned(),
        });
        self.intern(TyKind::Error)
    }

    /// The type a typed literal names: `Point{ .. }`, or a generated range.
    pub(super) fn literal_type(&mut self, expr: ExprId, path: PathRef) -> Option<TyId> {
        let def = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item)? {
                LangTarget::Item(def) => def,
                _ => return None,
            },
            PathRef::Written(_) => match self.b.resolution.exprs.get(&(self.file, expr))? {
                Res::Def(def) => *def,
                Res::SelfType => return self.self_ty,
                _ => return None,
            },
        };
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Const { .. } => match self.b.const_class(def) {
                ConstClass::Nominal(_) => Some(self.intern(TyKind::Named(def))),
                ConstClass::Alias(ty) => Some(ty),
                _ => None,
            },
            ItemKind::Routine(routine) => {
                let count = self.b.program.file(def.file).hir.list(routine.params).len();
                let args = (0..count)
                    .map(|_| TyArg::Ty(self.fresh(VarKind::Any)))
                    .collect();
                Some(self.intern(TyKind::Apply { def, args }))
            }
            _ => None,
        }
    }

    /// The enum and variant a typed literal's path names, if it names one:
    /// `Shape::Rect{ .. }` or `Self::Rect{ .. }`.
    pub(super) fn literal_variant(
        &mut self,
        expr: ExprId,
        path: PathRef,
        expected: Option<TyId>,
    ) -> Option<(TyId, Variant)> {
        let (def, index) = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item)? {
                LangTarget::Variant { def, index } => (def, index),
                _ => return None,
            },
            PathRef::Written(_) => match *self.b.resolution.exprs.get(&(self.file, expr))? {
                Res::Variant { def, index } => (def, index),
                // Through the type, as `associated` finds one.
                Res::Deferred { .. } => {
                    let (base, name) = self.path_base(expr)?;
                    let variants = self.variants_of(base)?;
                    let variant = variants.iter().find(|(n, _)| *n == name)?;
                    return Some((base, *variant));
                }
                _ => return None,
            },
        };
        let enum_ty = self.enum_type(def, expected)?;
        let variant = *self.variants_of(enum_ty)?.get(index as usize)?;
        Some((enum_ty, variant))
    }

    /// A literal of a variant: the braces are a literal of its payload, and
    /// the value is the enum's.
    pub(super) fn variant_literal(
        &mut self,
        expr: ExprId,
        enum_ty: TyId,
        (name, payload): Variant,
        fields: cyallo_hir::hir::List<cyallo_hir::hir::FieldInit>,
        rest: Option<cyallo_hir::hir::LiteralRest>,
    ) -> TyId {
        match payload.map(|p| self.shallow(p)) {
            // Nothing fixes the payload yet, so it is a record of what is
            // written.
            Some(payload) if rest.is_none() && matches!(self.kind(payload), TyKind::Var(_)) => {
                let record = self.literal_fields(expr, None, fields, None, None);
                self.coerce(record, payload, self.span(expr));
            }
            Some(payload) if self.may_have_fields(payload) => {
                self.literal_fields(expr, Some(payload), fields, rest, None);
            }
            _ => {
                let shown = self.resolve(enum_ty);
                self.b.errors.push(AirError::CantBuild {
                    file: self.file,
                    span: self.span(expr),
                    ty: self.b.table.display(self.b.program, shown),
                    why: NoLiteral::NoRecord {
                        variant: self.b.program.name(name),
                    },
                });
                // What is written is still checked.
                self.literal_fields(expr, None, fields, rest, None);
            }
        }
        enum_ty
    }

    /// `.{ .. }`: a literal of the type expected. Where that can't be a
    /// record, it is a record of what is written, which doesn't match.
    pub(super) fn anon_literal(
        &mut self,
        expr: ExprId,
        fields: cyallo_hir::hir::List<cyallo_hir::hir::FieldInit>,
        rest: Option<cyallo_hir::hir::LiteralRest>,
        expected: Option<TyId>,
    ) -> TyId {
        let expected = expected.filter(|&ty| self.may_have_fields(ty));
        self.literal_fields(expr, None, fields, rest, expected)
    }

    /// False if `ty` is known to be something braces can't build.
    fn may_have_fields(&mut self, ty: TyId) -> bool {
        let ty = self.shallow(ty);
        self.fields_of(ty).is_some()
            || match self.kind(ty) {
                // A literal's variable becomes a number or a string.
                TyKind::Var(id) => self
                    .var(id)
                    .is_none_or(|i| self.vars[i].kind == VarKind::Any),
                TyKind::Apply { .. } => {
                    matches!(self.expansion(ty), None | Some(Expansion::Stuck))
                }
                TyKind::Unknown
                | TyKind::Error
                | TyKind::SelfTy
                | TyKind::Deferred(..)
                | TyKind::Const(_) => true,
                _ => false,
            }
    }

    /// The fields of a literal, checked against the type's: `ty` is the
    /// typed literal's type, or none for `.{ .. }`, which takes the expected
    /// type, or is a structural record of its fields.
    pub(super) fn literal_fields(
        &mut self,
        expr: ExprId,
        ty: Option<TyId>,
        fields: cyallo_hir::hir::List<cyallo_hir::hir::FieldInit>,
        rest: Option<cyallo_hir::hir::LiteralRest>,
        expected: Option<TyId>,
    ) -> TyId {
        let inits = self.b.program.file(self.file).hir.list(fields);
        let target = ty.or(expected);
        let declared = target.and_then(|t| self.fields_of(t));
        let Some(declared) = declared else {
            // No type to check against.
            let mut tys = Vec::new();
            for init in inits {
                let name = self.field_name(init.name);
                let value_ty = match init.value {
                    Some(v) => self.expr(v, None),
                    None => self.shorthand(init.name),
                };
                tys.push(FieldTy {
                    name,
                    ty: value_ty,
                    optional: false,
                });
            }
            if let Some(base) = rest.and_then(|r| r.base) {
                self.expr(base, target);
            }
            return match target {
                Some(t) => {
                    self.incomplete = true;
                    t
                }
                None => self.intern(TyKind::Shape {
                    kind: cyallo_hir::hir::ShapeKind::Record,
                    fields: tys.into(),
                    open: false,
                    given_up: crate::types::GivenUp::NONE,
                }),
            };
        };
        let target = target.expect("fields came from a target");
        let cant_build = self.check_literal(expr, target);
        let mut given = HashSet::default();
        for init in inits {
            let name = self.field_name(init.name);
            given.insert(name);
            let want = declared.iter().find(|f| f.name == name).map(|f| f.ty);
            match (want, init.value) {
                (Some(want), Some(v)) => {
                    self.expect(v, want);
                }
                (Some(want), None) => {
                    let found = self.shorthand(init.name);
                    self.coerce(found, want, init.span);
                }
                (None, value) => {
                    if let Some(v) = value {
                        self.expr(v, None);
                    }
                    let resolved = self.resolve(target);
                    self.b.errors.push(AirError::NoField {
                        file: self.file,
                        span: init.span,
                        ty: self.b.table.display(self.b.program, resolved),
                        name: self.b.program.name(name),
                    });
                }
            }
        }
        match rest {
            Some(rest) => {
                if let Some(base) = rest.base {
                    self.expect(base, target);
                }
            }
            None => {
                let missing: Vec<String> = declared
                    .iter()
                    .filter(|f| !given.contains(&f.name) && !f.optional)
                    .map(|f| format!("`{}`", self.b.program.name(f.name)))
                    .collect();
                if !missing.is_empty() && !cant_build && !self.is_dynamic(target) {
                    self.b.errors.push(AirError::MissingFields {
                        file: self.file,
                        span: self.span(expr),
                        names: missing.join(", "),
                    });
                }
            }
        }
        target
    }

    pub(super) fn field_name(&self, name: FieldName) -> Symbol {
        match name {
            FieldName::Ident(ident) => ident.name,
            FieldName::Lang(field) => self.b.program.intern(field.name()).unwrap_or(Symbol(0)),
        }
    }

    /// The value of a shorthand field `x`, the variable of that name.
    pub(super) fn shorthand(&mut self, name: FieldName) -> TyId {
        let FieldName::Ident(ident) = name else {
            return self.unknown();
        };
        // The resolver records a shorthand by the literal and its position;
        // the variable's binding is found by name among the locals here.
        let hir = &self.b.program.file(self.file).hir;
        let found = self
            .locals
            .iter()
            .find(|(pat, _)| {
                matches!(hir.pat(**pat).kind, PatKind::Binding { name: BindingName::Ident(n), .. }
                    if n.name == ident.name)
            })
            .map(|(_, &ty)| ty);
        match found {
            Some(ty) => ty,
            None => self.unknown(),
        }
    }
}
