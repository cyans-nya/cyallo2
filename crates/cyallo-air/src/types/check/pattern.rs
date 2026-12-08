//! Patterns, and the closures that bind them.

use super::known::{Known, Lookup};
use super::obligation::Wait;
use super::{
    AirError, Arc, BindingName, Checker, ConstClass, ItemKind, LangTarget, LitKind, PatId, PatKind,
    PathRef, Prim, Region, Res, RoutineKind, Span, Symbol, TyId, TyKind, VarKind, is_rest,
};
use cyallo_hir::hir::FieldPat;

/// What a pattern's path names.
enum PatPath {
    /// A variant of the matched enum, and its payload's type if it has one.
    Variant(Option<TyId>),
    /// A type.
    Type(TyId),
    /// Something not known while checking this body.
    Pending,
    /// Something already reported.
    Reported,
}

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    /// `fn |x| e` or `proc [..] |x| e`: a routine value. Its parameter
    /// types come from what is written or from the routine type expected.
    pub(super) fn closure(
        &mut self,
        closure: cyallo_hir::hir::Closure,
        expected: Option<TyId>,
    ) -> TyId {
        let params = self.b.program.file(self.file).hir.list(closure.params);
        let hint = expected.map(|e| self.shallow(e)).map(|e| self.kind(e));
        let (hint_params, hint_ret) = match hint {
            Some(TyKind::Routine {
                params: hp, ret, ..
            }) if hp.len() == params.len() => (hp, Some(ret)),
            _ => (Arc::from([]), None),
        };
        let mut tys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let ty = match p.ty {
                Some(t) => self.b.ty(self.file, t),
                None => match hint_params.get(i) {
                    Some(&t) => t,
                    None => self.fresh(VarKind::Any),
                },
            };
            self.pattern(p.pat, ty);
            tys.push(ty);
        }
        let ret = match closure.ret {
            Some(t) => self.b.ty(self.file, t),
            None => hint_ret.unwrap_or_else(|| self.fresh(VarKind::Any)),
        };
        // `return` inside returns from the closure.
        let outer = std::mem::replace(&mut self.ret, ret);
        // A `fn` closure's body is pure, a `proc` closure's isn't; its
        // parameters are given to it.
        let outer_pure = self.pure;
        self.pure = match closure.kind {
            cyallo_hir::hir::ClosureKind::Fn => Some("fn"),
            _ => None,
        };
        for p in params {
            self.closure_pats.insert(p.pat);
        }
        let found = self.expr(closure.body, Some(ret));
        self.pure = outer_pure;
        let span = self.span(closure.body);
        self.coercing = Some(closure.body);
        self.coerce(found, ret, span);
        self.ret = outer;
        let kind = match closure.kind {
            cyallo_hir::hir::ClosureKind::Fn => RoutineKind::Fn,
            cyallo_hir::hir::ClosureKind::Proc => RoutineKind::Proc,
            cyallo_hir::hir::ClosureKind::UnsafeProc => RoutineKind::UnsafeProc,
        };
        self.intern(TyKind::Routine {
            kind,
            params: tys.into(),
            ret,
        })
    }

    // ---- Patterns ----

    /// Checks that `pat` matches values of type `ty`, typing its bindings.
    pub(super) fn pattern(&mut self, pat: PatId, ty: TyId) {
        let node = *self.b.program.file(self.file).hir.pat(pat);
        match node.kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest => {}
            PatKind::Binding { mode, name, sub } => {
                // A capitalised name may be a `const`, which resolution
                // recorded as a path pattern.
                if let Some(&res) = self.b.resolution.pats.get(&(self.file, pat)) {
                    self.value_pattern(node.span, res, ty);
                    return;
                }
                let bound = match mode {
                    cyallo_hir::hir::BindingMode::Ref => self.intern(TyKind::Ref {
                        region: Region::Elided,
                        mutable: false,
                        inner: ty,
                    }),
                    cyallo_hir::hir::BindingMode::RefMut => self.intern(TyKind::Ref {
                        region: Region::Elided,
                        mutable: true,
                        inner: ty,
                    }),
                    _ => ty,
                };
                self.locals.insert(pat, bound);
                if let BindingName::Generated(local) = name {
                    self.generated.insert(local.number(), bound);
                }
                if let Some(sub) = sub {
                    self.pattern(sub, ty);
                }
            }
            PatKind::Lit { negative, kind } => {
                let span = node.span;
                let lit_ty = match kind {
                    LitKind::Int => self.fresh(VarKind::Int),
                    LitKind::Float => self.fresh(VarKind::Float),
                    LitKind::Bool(_) => self.prim(Prim::Bool),
                    LitKind::Char => self.prim(Prim::Char),
                    LitKind::Byte => self.prim(Prim::U8),
                    LitKind::Str => self.fresh(VarKind::Str),
                    LitKind::ByteStr => return,
                };
                if kind == LitKind::Int {
                    self.literals.push((span, lit_ty, negative));
                }
                self.coerce(lit_ty, ty, span);
            }
            PatKind::Range { start, end, .. } => {
                for p in [start, end].into_iter().flatten() {
                    self.pattern(p, ty);
                }
            }
            PatKind::Paren(inner) => self.pattern(inner, ty),
            PatKind::Or(alts) => {
                for alt in self
                    .b
                    .program
                    .file(self.file)
                    .hir
                    .list(alts)
                    .iter()
                    .copied()
                {
                    self.pattern(alt, ty);
                }
            }
            PatKind::Tuple(items) => {
                let items = self.b.program.file(self.file).hir.list(items);
                self.tuple_pattern(pat, items, ty, None);
            }
            PatKind::TupleStruct { path, elems } => {
                let elems = self.b.program.file(self.file).hir.list(elems);
                match self.pattern_path(pat, path, ty, node.span) {
                    PatPath::Variant(Some(payload)) => match elems {
                        [one] => self.pattern(*one, payload),
                        // A tuple payload, written as several elements.
                        many => self.tuple_pattern(pat, many, payload, None),
                    },
                    PatPath::Variant(None) => {
                        let unit = self.unit();
                        let what = format!("a payload of {}", elems.len());
                        self.pattern_mismatch(node.span, unit, &what);
                        self.reported_patterns(elems);
                    }
                    PatPath::Type(t) => {
                        self.pattern_mismatch(node.span, t, "a variant");
                        self.reported_patterns(elems);
                    }
                    PatPath::Pending => self.pending_patterns(elems),
                    PatPath::Reported => self.reported_patterns(elems),
                }
            }
            PatKind::Path(path) => match self.b.resolution.pats.get(&(self.file, pat)) {
                // A `const` named by a longer path, as `limits::MAX`.
                Some(&res @ Res::Def(_)) => self.value_pattern(node.span, res, ty),
                _ => match self.pattern_path(pat, path, ty, node.span) {
                    PatPath::Variant(None) | PatPath::Pending | PatPath::Reported => {}
                    PatPath::Variant(Some(payload)) => {
                        let written = match self.fields(payload) {
                            Lookup::Found(_) => "`{ .. }`",
                            _ => "`(..)`",
                        };
                        self.b.errors.push(AirError::VariantNeedsPayload {
                            file: self.file,
                            span: node.span,
                            written,
                        });
                    }
                    PatPath::Type(t) => self.pattern_mismatch(node.span, t, "a type"),
                },
            },
            PatKind::Struct { path, fields, rest } => {
                let fields = self.b.program.file(self.file).hir.list(fields);
                match self.pattern_path(pat, path, ty, node.span) {
                    PatPath::Variant(Some(payload)) => {
                        self.record_pattern(pat, fields, rest, payload, None);
                    }
                    PatPath::Variant(None) => {
                        let unit = self.unit();
                        self.pattern_mismatch(node.span, unit, "a record");
                        self.reported_fields(fields);
                    }
                    PatPath::Type(t) => {
                        let target = self.deref_pattern(ty);
                        self.coerce(t, target, node.span);
                        self.record_pattern(pat, fields, rest, t, None);
                    }
                    PatPath::Pending => {
                        for f in fields {
                            let pending = self.pending();
                            self.pattern(f.pat, pending);
                        }
                    }
                    PatPath::Reported => self.reported_fields(fields),
                }
            }
            PatKind::AnonStruct { fields, rest } => {
                let fields = self.b.program.file(self.file).hir.list(fields);
                self.record_pattern(pat, fields, rest, ty, None);
            }
        }
    }

    /// `(a, b)` against `ty`. `parts` are the types the items were given
    /// while `ty` waited for a variable; none when they are checked now.
    fn tuple_pattern(&mut self, pat: PatId, items: &[PatId], ty: TyId, parts: Option<&[TyId]>) {
        let span = self.b.program.file(self.file).hir.pat(pat).span;
        let t = self.deref_pattern(ty);
        let rest_at = items.iter().position(|&p| is_rest(self, p));
        match self.known(t) {
            Known::Is(t) => match self.kind(t) {
                TyKind::Tuple(tys) if rest_at.is_none() && tys.len() != items.len() => {
                    self.pattern_mismatch(span, t, &format!("a tuple of {}", items.len()));
                    self.reported_parts(items, parts);
                }
                TyKind::Tuple(tys) if rest_at.is_some() && tys.len() + 1 < items.len() => {
                    let least = items.len() - 1;
                    self.pattern_mismatch(span, t, &format!("a tuple of at least {least}"));
                    self.reported_parts(items, parts);
                }
                TyKind::Tuple(tys) => {
                    for (i, &p) in items.iter().enumerate() {
                        let item_ty = match rest_at {
                            Some(r) if i == r => continue,
                            Some(r) if i > r => tys[tys.len() - (items.len() - i)],
                            _ => tys[i],
                        };
                        self.sub_pattern(p, parts.map(|parts| parts[i]), item_ty);
                    }
                }
                _ => {
                    self.pattern_mismatch(span, t, &format!("a tuple of {}", items.len()));
                    self.reported_parts(items, parts);
                }
            },
            // Without `..`, the pattern says how many items there are.
            Known::Unbound(var) if rest_at.is_none() && parts.is_none() => {
                let tys: Vec<TyId> = items.iter().map(|_| self.fresh(VarKind::Any)).collect();
                let tuple = self.intern(TyKind::Tuple(tys.as_slice().into()));
                self.unify(var, tuple);
                for (&p, ty) in items.iter().zip(tys) {
                    self.pattern(p, ty);
                }
            }
            Known::Unbound(var) => self.wait_pattern(pat, items.len(), var, |c, i, part| {
                c.pattern(items[i], part);
            }),
            Known::Pending => match parts {
                Some(_) => {}
                None => self.pending_patterns(items),
            },
            Known::Reported => self.reported_parts(items, parts),
        }
    }

    /// `Point { x, y: p }` or `.{ x, .. }` against `ty`, the type it
    /// names or the one it matches. `parts` as for [`Self::tuple_pattern`].
    fn record_pattern(
        &mut self,
        pat: PatId,
        fields: &[FieldPat],
        rest: bool,
        ty: TyId,
        parts: Option<&[TyId]>,
    ) {
        let span = self.b.program.file(self.file).hir.pat(pat).span;
        let t = self.deref_pattern(ty);
        match self.fields(t) {
            Lookup::Found(declared) => {
                let named: Vec<(Symbol, Span)> =
                    fields.iter().map(|f| (f.name.name, f.name.span)).collect();
                let before = self.b.errors.len();
                self.check_struct_pattern(pat, t, &named, rest);
                // Without `..`, every field is named, unless one is hidden,
                // which was just reported.
                if !rest && self.b.errors.len() == before {
                    let missing: Vec<String> = declared
                        .iter()
                        .filter(|d| !d.optional && !named.iter().any(|&(n, _)| n == d.name))
                        .map(|d| format!("`{}`", self.b.program.name(d.name)))
                        .collect();
                    if !missing.is_empty() {
                        self.b.errors.push(AirError::PatternMissingFields {
                            file: self.file,
                            span,
                            names: missing.join(", "),
                        });
                    }
                }
                for (i, f) in fields.iter().enumerate() {
                    let field_ty = match declared.iter().find(|d| d.name == f.name.name) {
                        Some(d) => d.ty,
                        None => {
                            let resolved = self.resolve(t);
                            self.b.errors.push(AirError::NoField {
                                file: self.file,
                                span: f.name.span,
                                ty: self.b.table.display(self.b.program, resolved),
                                name: self.b.program.name(f.name.name),
                            });
                            self.reported()
                        }
                    };
                    self.sub_pattern(f.pat, parts.map(|parts| parts[i]), field_ty);
                }
            }
            Lookup::Missing => {
                self.pattern_mismatch(span, t, "a record");
                let pats: Vec<PatId> = fields.iter().map(|f| f.pat).collect();
                self.reported_parts(&pats, parts);
            }
            Lookup::Unbound(var) => self.wait_pattern(pat, fields.len(), var, |c, i, part| {
                c.pattern(fields[i].pat, part);
            }),
            Lookup::Pending => {
                if parts.is_none() {
                    for f in fields {
                        let pending = self.pending();
                        self.pattern(f.pat, pending);
                    }
                }
            }
            Lookup::Reported => {
                let pats: Vec<PatId> = fields.iter().map(|f| f.pat).collect();
                self.reported_parts(&pats, parts);
            }
        }
    }

    /// Gives each of a pattern's `count` parts a fresh variable, typing it
    /// with `each`, and keeps the pattern to check once `var` is bound.
    fn wait_pattern(
        &mut self,
        pat: PatId,
        count: usize,
        var: TyId,
        mut each: impl FnMut(&mut Self, usize, TyId),
    ) {
        let parts: Box<[TyId]> = (0..count).map(|_| self.fresh(VarKind::Any)).collect();
        for (i, &part) in parts.iter().enumerate() {
            each(self, i, part);
        }
        let span = self.b.program.file(self.file).hir.pat(pat).span;
        self.wait_as(span, var, var, Wait::Pattern { pat, parts });
    }

    /// Checks the pattern `pat`, whose parts were typed as `parts` while
    /// `ty` waited for a variable, now that it is bound.
    pub(super) fn pattern_parts(&mut self, pat: PatId, ty: TyId, parts: &[TyId]) {
        let hir = &self.b.program.file(self.file).hir;
        match hir.pat(pat).kind {
            PatKind::Tuple(items) | PatKind::TupleStruct { elems: items, .. } => {
                let items = hir.list(items);
                self.tuple_pattern(pat, items, ty, Some(parts));
            }
            PatKind::Struct { fields, rest, .. } | PatKind::AnonStruct { fields, rest } => {
                let fields = hir.list(fields);
                self.record_pattern(pat, fields, rest, ty, Some(parts));
            }
            _ => {}
        }
    }

    /// A part of a pattern: checked now against `ty`, or, if it was given
    /// the variable `part` while its pattern waited, that variable is `ty`.
    fn sub_pattern(&mut self, pat: PatId, part: Option<TyId>, ty: TyId) {
        match part {
            Some(part) => {
                let span = self.b.program.file(self.file).hir.pat(pat).span;
                self.coerce(ty, part, span);
            }
            None => self.pattern(pat, ty),
        }
    }

    /// Types patterns whose type holds something already reported.
    fn reported_patterns(&mut self, pats: &[PatId]) {
        for &p in pats {
            let reported = self.reported();
            self.pattern(p, reported);
        }
    }

    fn reported_fields(&mut self, fields: &[FieldPat]) {
        for f in fields {
            let reported = self.reported();
            self.pattern(f.pat, reported);
        }
    }

    /// As [`Self::reported_patterns`], or nothing for parts already typed.
    fn reported_parts(&mut self, pats: &[PatId], parts: Option<&[TyId]>) {
        match parts {
            Some(parts) => {
                for &part in parts {
                    let reported = self.reported();
                    self.unify(part, reported);
                }
            }
            None => self.reported_patterns(pats),
        }
    }

    /// Types patterns whose type isn't known while checking this body.
    fn pending_patterns(&mut self, pats: &[PatId]) {
        for &p in pats {
            let pending = self.pending();
            self.pattern(p, pending);
        }
    }

    /// What a pattern's path names, its enum checked against the matched
    /// type `ty` when it names a variant.
    fn pattern_path(&mut self, pat: PatId, path: PathRef, ty: TyId, span: Span) -> PatPath {
        let (def, index) = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item) {
                Some(LangTarget::Variant { def, index }) => (def, index),
                Some(LangTarget::Item(def)) => return self.pattern_type(Res::Def(def), span),
                // A missing lang item is reported where lang items are read.
                _ => return PatPath::Reported,
            },
            PathRef::Written(written) => {
                let res = self.b.resolution.pats.get(&(self.file, pat)).copied();
                let through_type = self
                    .b
                    .program
                    .file(self.file)
                    .hir
                    .list(written.segments)
                    .len()
                    > 1;
                match res {
                    Some(Res::Variant { def, index }) => (def, index),
                    // `E::A`, `i64::MAX` or `Self::None`: a name looked up
                    // on the type.
                    Some(Res::Deferred { .. }) | Some(Res::Primitive(_) | Res::SelfType)
                        if through_type || matches!(res, Some(Res::Deferred { .. })) =>
                    {
                        let Some((base, name)) = self.path_base_in(written, res) else {
                            // Resolution reported a path it couldn't follow.
                            return PatPath::Reported;
                        };
                        return self.associated_pattern(span, base, name, ty);
                    }
                    // Reported by resolution.
                    None => return PatPath::Reported,
                    Some(res) => return self.pattern_type(res, written.span),
                }
            }
        };
        let target = self.deref_pattern(ty);
        let Some(enum_ty) = self.enum_type(def, Some(target)) else {
            return PatPath::Reported;
        };
        self.coerce(enum_ty, target, span);
        match self
            .variants_of(enum_ty)
            .and_then(|v| v.get(index as usize).copied())
        {
            Some((_, payload)) => PatPath::Variant(payload),
            None => PatPath::Reported,
        }
    }

    /// `base::name` in a pattern, matched against `ty`: a variant of
    /// `base`, looked up on the type.
    fn associated_pattern(&mut self, span: Span, base: TyId, name: Symbol, ty: TyId) -> PatPath {
        match self.variants(base) {
            Lookup::Found(variants) => {
                if let Some(&(_, payload)) = variants.iter().find(|(n, _)| *n == name) {
                    let target = self.deref_pattern(ty);
                    self.coerce(base, target, span);
                    return PatPath::Variant(payload);
                }
            }
            Lookup::Missing => {}
            Lookup::Unbound(_) | Lookup::Pending => {
                self.incomplete = true;
                return PatPath::Pending;
            }
            Lookup::Reported => return PatPath::Reported,
        }
        self.missing_associated(span, base, name, true);
        PatPath::Reported
    }

    /// The type a pattern's path names, as `Point` in `Point { x, y }`.
    fn pattern_type(&mut self, res: Res, span: Span) -> PatPath {
        match res {
            Res::Def(def) => match self.b.program.file(def.file).hir.item(def.item).kind {
                ItemKind::Const { .. } => match self.b.const_class(def) {
                    ConstClass::Nominal(_) => PatPath::Type(self.intern(TyKind::Named(def))),
                    ConstClass::Alias(ty) => PatPath::Type(ty),
                    ConstClass::Computed => PatPath::Type(self.intern(TyKind::Const(def))),
                    ConstClass::Value => self.not_a_type_pattern(span),
                },
                ItemKind::Routine(_) => match self.enum_type(def, None) {
                    Some(ty)
                        if self
                            .b
                            .table
                            .routines
                            .get(&def)
                            .is_some_and(|s| s.builds_type) =>
                    {
                        PatPath::Type(ty)
                    }
                    _ => self.not_a_type_pattern(span),
                },
                _ => self.not_a_type_pattern(span),
            },
            Res::Primitive(name) => match self.b.primitives.get(&name).copied() {
                Some(prim) => PatPath::Type(self.prim(prim)),
                None => PatPath::Reported,
            },
            Res::SelfType => match self.self_ty {
                Some(ty) => PatPath::Type(ty),
                None => PatPath::Reported,
            },
            Res::Module(_)
            | Res::Component(_)
            | Res::Variant { .. }
            | Res::Local(_)
            | Res::Lang(_)
            | Res::SelfValue
            | Res::Deferred { .. } => self.not_a_type_pattern(span),
        }
    }

    /// Reports a pattern's path at `span` that names no type.
    fn not_a_type_pattern(&mut self, span: Span) -> PatPath {
        self.b.errors.push(AirError::NotAType {
            file: self.file,
            span,
        });
        PatPath::Reported
    }

    /// A pattern looks through references to what they point to, as
    /// Rust's default binding modes do.
    pub(in crate::types) fn deref_pattern(&mut self, ty: TyId) -> TyId {
        let mut t = self.shallow(ty);
        while let TyKind::Ref { inner, .. } = self.kind(t) {
            t = self.shallow(inner);
        }
        t
    }

    pub(super) fn pattern_mismatch(&mut self, span: Span, ty: TyId, what: &str) {
        let resolved = self.resolve(ty);
        self.b.errors.push(AirError::TypeMismatch {
            file: self.file,
            span,
            expected: self.b.table.display(self.b.program, resolved),
            found: what.to_owned(),
        });
    }
}
