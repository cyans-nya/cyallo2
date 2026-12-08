//! Fields and variants: reading a field, and record literals.

use super::known::{Known, Lookup};
use super::obligation::Wait;
use super::{
    AirError, Arc, Checker, ConstClass, DefId, ExprId, ExprKind, FieldName, FieldTy, HashSet,
    ItemKind, LangTarget, PathRef, PointerKind, Res, Symbol, TyArg, TyId, TyKind, VarKind,
};
use crate::reasons::NoLiteral;
use crate::types::{GivenUp, Region, Variant};
use cyallo_hir::hir::{FieldInit, List, LiteralRest, ShapeKind};

/// What a typed literal's path names.
pub(super) enum LiteralPath {
    /// A variant: its enum's type, and the variant.
    Variant(TyId, Variant),
    /// Not a variant: a type, or something reported.
    Other,
    /// A variant its enum doesn't have, reported.
    Reported,
}

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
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
    /// gives an `Option(T)`; `writing` it takes a `T`. A property an open
    /// object or view (`..`) doesn't list is read as an
    /// `Option(&dynamic { .. })`, and writing one adds it at run time. On
    /// any other type, a field it doesn't declare is reported.
    pub(super) fn field(&mut self, expr: ExprId, base: TyId, name: Symbol, writing: bool) -> TyId {
        let base = self.deref_all(base);
        let span = self.span(expr);
        match self.fields(base) {
            Lookup::Found(fields) => {
                self.check_field_access(span, base, name);
                match fields.iter().find(|f| f.name == name) {
                    Some(f) if f.optional && !writing => self.option_of(f.ty),
                    Some(f) => f.ty,
                    // A property added at run time, of a type not known.
                    None if writing && self.is_open(base) => self.pending(),
                    None if self.is_open(base) => self.undeclared_read(),
                    None => {
                        let name = self.b.program.name(name);
                        self.no_field(expr, base, &name)
                    }
                }
            }
            Lookup::Missing => {
                let name = self.b.program.name(name);
                self.no_field(expr, base, &name)
            }
            Lookup::Unbound(var) => self.wait(
                span,
                var,
                Wait::Field {
                    expr,
                    base,
                    name,
                    writing,
                },
            ),
            Lookup::Pending => self.pending(),
            Lookup::Reported => self.reported(),
        }
    }

    /// `base.index` on a tuple.
    pub(super) fn tuple_index(&mut self, expr: ExprId, base: TyId, index: u32) -> TyId {
        let base = self.deref_all(base);
        match self.known(base) {
            Known::Is(t) => match self.kind(t) {
                TyKind::Tuple(items) if (index as usize) < items.len() => items[index as usize],
                _ => self.no_field(expr, t, &index.to_string()),
            },
            Known::Unbound(var) => {
                let span = self.span(expr);
                self.wait(span, var, Wait::TupleIndex { expr, base, index })
            }
            Known::Pending => self.pending(),
            Known::Reported => self.reported(),
        }
    }

    /// True for an `object` or `dynamic` type, whose other properties are
    /// looked up at runtime.
    pub(super) fn is_dynamic(&mut self, ty: TyId) -> bool {
        matches!(
            self.shape_of(ty),
            Some((ShapeKind::Object | ShapeKind::Dynamic, ..))
        )
    }

    /// True for an object or view open with `..`, which may have
    /// properties it doesn't list, added at run time.
    fn is_open(&mut self, ty: TyId) -> bool {
        matches!(
            self.shape_of(ty),
            Some((ShapeKind::Object | ShapeKind::Dynamic, _, true))
        )
    }

    /// The type of reading a property an open object or view doesn't
    /// list: `Option(&dynamic { .. })`, `None` when it isn't there.
    fn undeclared_read(&mut self) -> TyId {
        let view = self.intern(TyKind::Shape {
            kind: ShapeKind::Dynamic,
            site: None,
            fields: Arc::from([]),
            open: true,
            given_up: GivenUp::NONE,
        });
        let borrowed = self.intern(TyKind::Ref {
            region: Region::Elided,
            mutable: false,
            inner: view,
        });
        self.option_of(borrowed)
    }

    pub(super) fn no_field(&mut self, expr: ExprId, ty: TyId, name: &str) -> TyId {
        let ty = self.resolve(ty);
        self.b.errors.push(AirError::NoField {
            file: self.file,
            span: self.span(expr),
            ty: self.b.table.display(self.b.program, ty),
            name: name.to_owned(),
        });
        self.reported()
    }

    /// The type a typed literal names: `Point{ .. }`, or a generated range.
    /// `None` if it names no type, which is reported here, or by
    /// resolution for a name that resolves to nothing.
    pub(super) fn literal_type(&mut self, expr: ExprId, path: PathRef) -> Option<TyId> {
        let def = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item) {
                Some(LangTarget::Item(def)) => def,
                // A missing lang item is reported where lang items are read.
                _ => return None,
            },
            PathRef::Written(_) => match self.b.resolution.exprs.get(&(self.file, expr)) {
                Some(&Res::Def(def)) => def,
                Some(Res::SelfType) => return self.self_ty,
                Some(Res::Primitive(name)) => {
                    let prim = self.b.primitives.get(name).copied()?;
                    return Some(self.prim(prim));
                }
                // Reported by resolution.
                None => return None,
                Some(_) => return self.not_a_type(expr),
            },
        };
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Const { .. } => match self.b.const_class(def) {
                ConstClass::Nominal(_) => Some(self.intern(TyKind::Named(def))),
                ConstClass::Alias(ty) => Some(ty),
                ConstClass::Computed => Some(self.intern(TyKind::Const(def))),
                ConstClass::Value => self.not_a_type(expr),
            },
            ItemKind::Routine(routine)
                if self
                    .b
                    .table
                    .routines
                    .get(&def)
                    .is_some_and(|s| s.builds_type) =>
            {
                let count = self.b.program.file(def.file).hir.list(routine.params).len();
                let args = (0..count)
                    .map(|_| TyArg::Ty(self.fresh(VarKind::Any)))
                    .collect();
                Some(self.intern(TyKind::Apply { def, args }))
            }
            _ => self.not_a_type(expr),
        }
    }

    /// Reports that the path of the literal `expr` names no type.
    fn not_a_type(&mut self, expr: ExprId) -> Option<TyId> {
        let span = match self.b.program.file(self.file).hir.expr(expr).kind {
            ExprKind::TypedLiteral {
                path: PathRef::Written(path),
                ..
            } => path.span,
            _ => self.span(expr),
        };
        self.b.errors.push(AirError::NotAType {
            file: self.file,
            span,
        });
        None
    }

    /// The enum and variant a typed literal's path names, if it names one:
    /// `Shape::Rect{ .. }` or `Self::Rect{ .. }`.
    pub(super) fn literal_variant(
        &mut self,
        expr: ExprId,
        path: PathRef,
        expected: Option<TyId>,
    ) -> LiteralPath {
        let (def, index) = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item) {
                Some(LangTarget::Variant { def, index }) => (def, index),
                _ => return LiteralPath::Other,
            },
            PathRef::Written(_) => match self.b.resolution.exprs.get(&(self.file, expr)) {
                Some(&Res::Variant { def, index }) => (def, index),
                // Through the type, as `associated` finds one.
                Some(Res::Deferred { .. }) => {
                    let Some((base, name)) = self.path_base(expr) else {
                        return LiteralPath::Other;
                    };
                    let span = self.span(expr);
                    return match self.variant_named(span, base, name) {
                        Some(Some(variant)) => LiteralPath::Variant(base, variant),
                        Some(None) => LiteralPath::Reported,
                        None => LiteralPath::Other,
                    };
                }
                _ => return LiteralPath::Other,
            },
        };
        let Some(enum_ty) = self.enum_type(def, expected) else {
            return LiteralPath::Other;
        };
        match self
            .variants_of(enum_ty)
            .and_then(|v| v.get(index as usize).copied())
        {
            Some(variant) => LiteralPath::Variant(enum_ty, variant),
            None => LiteralPath::Other,
        }
    }

    /// The variant `name` of `base`, reached through the type as in
    /// `Self::Rect`: `Some(Some(_))` if it has it, `Some(None)` if `base` is
    /// an enum without it, which is reported, and `None` if `base` isn't
    /// known to be an enum.
    pub(super) fn variant_named(
        &mut self,
        span: cyallo_lexer::Span,
        base: TyId,
        name: Symbol,
    ) -> Option<Option<Variant>> {
        match self.variants(base) {
            Lookup::Found(variants) => match variants.iter().find(|(n, _)| *n == name) {
                Some(&variant) => Some(Some(variant)),
                None => {
                    let shown = self.resolve(base);
                    self.b.errors.push(AirError::NoVariant {
                        file: self.file,
                        span,
                        ty: self.b.table.display(self.b.program, shown),
                        name: self.b.program.name(name),
                    });
                    Some(None)
                }
            },
            Lookup::Missing | Lookup::Unbound(_) | Lookup::Pending | Lookup::Reported => None,
        }
    }

    /// A literal of a variant: the braces are a literal of its payload, and
    /// the value is the enum's.
    pub(super) fn variant_literal(
        &mut self,
        expr: ExprId,
        enum_ty: TyId,
        (name, payload): Variant,
        fields: List<FieldInit>,
        rest: Option<LiteralRest>,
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
                self.record_of(expr, fields, rest, None);
            }
        }
        enum_ty
    }

    /// `.{ .. }`: a literal of the type expected. Where that can't be a
    /// record, it is a record of what is written, which doesn't match.
    pub(super) fn anon_literal(
        &mut self,
        expr: ExprId,
        fields: List<FieldInit>,
        rest: Option<LiteralRest>,
        expected: Option<TyId>,
    ) -> TyId {
        let expected = expected.filter(|&ty| self.may_have_fields(ty));
        self.literal_fields(expr, None, fields, rest, expected)
    }

    /// False if `ty` is known to be something braces can't build.
    fn may_have_fields(&mut self, ty: TyId) -> bool {
        match self.fields(ty) {
            Lookup::Found(_) | Lookup::Unbound(_) | Lookup::Pending | Lookup::Reported => true,
            Lookup::Missing => false,
        }
    }

    /// The fields of a literal, checked against the type's: `ty` is the
    /// typed literal's type, or none for `.{ .. }`, which takes the expected
    /// type, or is an anonymous record of its fields.
    pub(super) fn literal_fields(
        &mut self,
        expr: ExprId,
        ty: Option<TyId>,
        fields: List<FieldInit>,
        rest: Option<LiteralRest>,
        expected: Option<TyId>,
    ) -> TyId {
        let Some(target) = ty.or(expected) else {
            return self.record_of(expr, fields, rest, None);
        };
        let declared = match self.fields(target) {
            Lookup::Found(declared) => declared,
            Lookup::Missing => {
                let shown = self.resolve(target);
                self.b.errors.push(AirError::CantBuild {
                    file: self.file,
                    span: self.span(expr),
                    ty: self.b.table.display(self.b.program, shown),
                    why: NoLiteral::NotRecord,
                });
                // What is written is still checked.
                self.record_of(expr, fields, rest, None);
                return self.reported();
            }
            Lookup::Unbound(var) => {
                // Checked once something fixes the variable.
                let record = self.record_of(expr, fields, rest, Some(var));
                let span = self.span(expr);
                self.wait_as(span, var, var, Wait::Literal { expr, record });
                return var;
            }
            Lookup::Pending => {
                self.record_of(expr, fields, rest, Some(target));
                self.incomplete = true;
                return target;
            }
            Lookup::Reported => {
                self.record_of(expr, fields, rest, Some(target));
                return target;
            }
        };
        let inits = self.b.program.file(self.file).hir.list(fields);
        let cant_build = self.check_literal(expr, target);
        let mut given = HashSet::default();
        for (index, init) in inits.iter().enumerate() {
            let name = self.field_name(init.name);
            given.insert(name);
            let want = declared.iter().find(|f| f.name == name).map(|f| f.ty);
            match (want, init.value) {
                (Some(want), Some(v)) => {
                    self.expect(v, want);
                }
                (Some(want), None) => {
                    let found = self.shorthand(expr, index, init.name);
                    self.coerce(found, want, init.span);
                }
                (None, value) => {
                    if let Some(v) = value {
                        self.expr(v, None);
                    }
                    self.unknown_field(init.span, target, name);
                }
            }
        }
        match rest {
            Some(rest) => {
                if let Some(base) = rest.base {
                    self.expect(base, target);
                }
            }
            None if !cant_build => self.missing_fields(expr, target, &declared, &given),
            None => {}
        }
        target
    }

    /// The record of what a literal writes, with nothing to check it
    /// against; `..base`, if any, is checked against `target`.
    fn record_of(
        &mut self,
        expr: ExprId,
        fields: List<FieldInit>,
        rest: Option<LiteralRest>,
        target: Option<TyId>,
    ) -> TyId {
        let inits = self.b.program.file(self.file).hir.list(fields);
        let mut tys = Vec::with_capacity(inits.len());
        for (index, init) in inits.iter().enumerate() {
            let name = self.field_name(init.name);
            let value_ty = match init.value {
                Some(v) => self.expr(v, None),
                None => self.shorthand(expr, index, init.name),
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
        self.intern(TyKind::Shape {
            kind: ShapeKind::Record,
            // Anonymous: it may become a record type later.
            site: None,
            fields: tys.into(),
            open: false,
            given_up: crate::types::GivenUp::NONE,
        })
    }

    /// Checks `.{ .. }`, whose fields were typed as `record` while its type
    /// waited for a variable, against `target`, now bound.
    pub(super) fn literal_against(&mut self, expr: ExprId, record: TyId, target: TyId) {
        let span = self.span(expr);
        let declared = match self.fields(target) {
            Lookup::Found(declared) => declared,
            // A record where something else is expected.
            Lookup::Missing => {
                self.coerce(record, target, span);
                return;
            }
            Lookup::Unbound(_) | Lookup::Pending | Lookup::Reported => return,
        };
        let TyKind::Shape {
            fields: written, ..
        } = self.kind(record)
        else {
            return;
        };
        let (fields, rest) = match self.b.program.file(self.file).hir.expr(expr).kind {
            ExprKind::AnonLiteral { fields, rest } => (fields, rest),
            _ => return,
        };
        let inits = self.b.program.file(self.file).hir.list(fields);
        let cant_build = self.check_literal(expr, target);
        let mut given = HashSet::default();
        for (init, field) in inits.iter().zip(written.iter()) {
            given.insert(field.name);
            match declared.iter().find(|f| f.name == field.name) {
                Some(want) => self.coerce(field.ty, want.ty, init.span),
                None => self.unknown_field(init.span, target, field.name),
            }
        }
        if rest.is_none() && !cant_build {
            self.missing_fields(expr, target, &declared, &given);
        }
    }

    /// Reports a literal's field `name` that `target` doesn't have.
    fn unknown_field(&mut self, span: cyallo_lexer::Span, target: TyId, name: Symbol) {
        let resolved = self.resolve(target);
        self.b.errors.push(AirError::NoField {
            file: self.file,
            span,
            ty: self.b.table.display(self.b.program, resolved),
            name: self.b.program.name(name),
        });
    }

    /// Reports the fields of `target` a literal without `..` leaves out.
    fn missing_fields(
        &mut self,
        expr: ExprId,
        target: TyId,
        declared: &[FieldTy],
        given: &HashSet<Symbol>,
    ) {
        if self.is_dynamic(target) {
            return;
        }
        let missing: Vec<String> = declared
            .iter()
            .filter(|f| !given.contains(&f.name) && !f.optional)
            .map(|f| format!("`{}`", self.b.program.name(f.name)))
            .collect();
        if !missing.is_empty() {
            self.b.errors.push(AirError::MissingFields {
                file: self.file,
                span: self.span(expr),
                names: missing.join(", "),
            });
        }
    }

    pub(super) fn field_name(&self, name: FieldName) -> Symbol {
        match name {
            FieldName::Ident(ident) => ident.name,
            FieldName::Lang(field) => self.b.program.intern(field.name()).unwrap_or(Symbol(0)),
        }
    }

    /// The value of the shorthand field at `index` of the literal `expr`:
    /// what its name resolves to.
    pub(super) fn shorthand(&mut self, expr: ExprId, index: usize, name: FieldName) -> TyId {
        let key = (self.file, expr, crate::program::to_index(index));
        match (name, self.b.resolution.shorthands.get(&key).copied()) {
            (FieldName::Ident(_), Some(res)) => self.res(None, res, None),
            // A name that resolves to nothing is reported by resolution;
            // a generated field always has a value.
            (FieldName::Ident(_) | FieldName::Lang(_), None) | (FieldName::Lang(_), Some(_)) => {
                self.reported()
            }
        }
    }
}
