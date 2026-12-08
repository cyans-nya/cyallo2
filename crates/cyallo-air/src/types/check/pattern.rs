//! Patterns, and the closures that bind them.

use super::{
    AirError, Arc, BindingName, Checker, LangTarget, LitKind, PatId, PatKind, PathRef, Prim,
    Region, Res, RoutineKind, Span, Symbol, TyId, TyKind, VarKind, has_rest, is_rest,
};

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
                let t = self.deref_pattern(ty);
                match self.kind(t) {
                    TyKind::Tuple(tys) if !has_rest(self, items) && tys.len() != items.len() => {
                        self.pattern_mismatch(node.span, t, &format!("a tuple of {}", items.len()));
                    }
                    TyKind::Tuple(tys) => {
                        let rest_at = items.iter().position(|&p| is_rest(self, p));
                        for (i, &p) in items.iter().enumerate() {
                            let ty = match rest_at {
                                Some(r) if i > r => tys.get(tys.len() - (items.len() - i)).copied(),
                                _ => tys.get(i).copied(),
                            };
                            match ty {
                                Some(ty) => self.pattern(p, ty),
                                None => {
                                    let u = self.unknown();
                                    self.pattern(p, u);
                                }
                            }
                        }
                    }
                    TyKind::Var(_) if !has_rest(self, items) => {
                        let tys: Vec<TyId> =
                            items.iter().map(|_| self.fresh(VarKind::Any)).collect();
                        let tuple = self.intern(TyKind::Tuple(tys.as_slice().into()));
                        self.unify(t, tuple);
                        for (&p, ty) in items.iter().zip(tys) {
                            self.pattern(p, ty);
                        }
                    }
                    _ => {
                        for &p in items {
                            let u = self.unknown();
                            self.pattern(p, u);
                        }
                    }
                }
            }
            PatKind::TupleStruct { path, elems } => {
                let elems = self.b.program.file(self.file).hir.list(elems);
                let payload = self.variant_payload(pat, path, ty, node.span);
                match (payload, elems) {
                    (Some(Some(payload)), [one]) => self.pattern(*one, payload),
                    (Some(Some(payload)), many) => {
                        // A tuple payload, written as several elements.
                        let t = self.shallow(payload);
                        let tys = match self.kind(t) {
                            TyKind::Tuple(tys) if tys.len() == many.len() => tys,
                            _ => Arc::from([]),
                        };
                        for (i, &p) in many.iter().enumerate() {
                            let ty = match tys.get(i) {
                                Some(&t) => t,
                                None => self.unknown(),
                            };
                            self.pattern(p, ty);
                        }
                    }
                    (_, elems) => {
                        for &p in elems {
                            let u = self.unknown();
                            self.pattern(p, u);
                        }
                    }
                }
            }
            PatKind::Path(path) => match self.b.resolution.pats.get(&(self.file, pat)) {
                // A `const` named by a longer path, as `limits::MAX`.
                Some(&res @ Res::Def(_)) => self.value_pattern(node.span, res, ty),
                _ => {
                    self.variant_payload(pat, path, ty, node.span);
                }
            },
            PatKind::Struct { fields, rest, .. } | PatKind::AnonStruct { fields, rest } => {
                let fields = self.b.program.file(self.file).hir.list(fields);
                let t = self.deref_pattern(ty);
                let named: Vec<(Symbol, Span)> =
                    fields.iter().map(|f| (f.name.name, f.name.span)).collect();
                self.check_struct_pattern(pat, t, &named, rest);
                let declared = self.fields_of(t);
                for f in fields {
                    let fty = match declared
                        .as_ref()
                        .and_then(|d| d.iter().find(|d| d.name == f.name.name))
                    {
                        Some(d) => d.ty,
                        None => self.unknown(),
                    };
                    self.pattern(f.pat, fty);
                }
            }
        }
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

    /// For a pattern naming a variant: checks that its enum is `ty`, and
    /// gives the variant's payload type (the outer `Option`), if any (the
    /// inner).
    pub(super) fn variant_payload(
        &mut self,
        pat: PatId,
        path: PathRef,
        ty: TyId,
        span: Span,
    ) -> Option<Option<TyId>> {
        let (def, index) = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item)? {
                LangTarget::Variant { def, index } => (def, index),
                _ => return None,
            },
            PathRef::Written(_) => match self.b.resolution.pats.get(&(self.file, pat))? {
                Res::Variant { def, index } => (*def, *index),
                _ => {
                    self.incomplete = true;
                    return None;
                }
            },
        };
        let target = self.deref_pattern(ty);
        let enum_ty = self.enum_type(def, Some(target))?;
        self.coerce(enum_ty, target, span);
        let variants = self.variants_of(enum_ty)?;
        variants.get(index as usize).map(|(_, p)| *p)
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
