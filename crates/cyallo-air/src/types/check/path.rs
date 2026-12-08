//! Paths in expressions: what a name refers to, and the type it has there.

use super::{
    Arc, BoundCheck, Checker, ConstClass, DefId, ExprId, HashMap, ItemKind, LangTarget, LitTy,
    Local, ParamSig, PathRef, Prim, Region, Res, RoutineKind, SelfMode, Span, TyArg, TyId, TyKind,
    Value, VarKind, Wanted,
};

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    /// A path in expression position.
    pub(super) fn path(&mut self, expr: ExprId, path: PathRef, expected: Option<TyId>) -> TyId {
        if let PathRef::Lang(item) = path {
            return match self.cx.lang.get(item) {
                Some(LangTarget::Variant { def, index }) => self.variant(def, index, expected),
                _ => self.unknown(),
            };
        }
        let Some(&res) = self.b.resolution.exprs.get(&(self.file, expr)) else {
            return self.intern(TyKind::Error);
        };
        // `Point::new`, `i32::make` or `Self::new`: an associated item,
        // found through `impl`s and traits.
        if let PathRef::Written(path) = path
            && self.b.program.file(self.file).hir.list(path.segments).len() > 1
            && matches!(
                res,
                Res::Primitive(_) | Res::SelfType | Res::Deferred { .. }
            )
        {
            return self.associated(expr, expected);
        }
        self.res(Some(expr), res, expected)
    }

    pub(super) fn res(&mut self, at: Option<ExprId>, res: Res, expected: Option<TyId>) -> TyId {
        match res {
            Res::Local(Local::Binding { file, pat }) if file == self.file => {
                match self.locals.get(&pat) {
                    Some(&ty) => ty,
                    None => self.unknown(),
                }
            }
            Res::Local(Local::ConstParam { def, index }) if def == self.def => {
                match self.b.table.routines[&def].params.get(index as usize) {
                    Some(ParamSig::Const { ty, is_type, .. }) => {
                        if *is_type {
                            self.prim(Prim::Type)
                        } else {
                            *ty
                        }
                    }
                    _ => self.unknown(),
                }
            }
            Res::Local(Local::GenericParam { def, index }) => {
                if self.b.generic_is_type(def, index) {
                    self.prim(Prim::Type)
                } else {
                    match self
                        .b
                        .table
                        .routines
                        .get(&def)
                        .and_then(|s| s.generics.get(index as usize))
                    {
                        Some(crate::types::GenericSig::Type { bound: Some(b), .. }) => *b,
                        _ => self.unknown(),
                    }
                }
            }
            Res::SelfValue => self.self_value(),
            Res::Primitive(_) | Res::SelfType => self.prim(Prim::Type),
            Res::Def(def) => self.def_value(at, def),
            Res::Variant { def, index } => self.variant(def, index, expected),
            _ => self.unknown(),
        }
    }

    /// The type of `self` in a method.
    pub(super) fn self_value(&mut self) -> TyId {
        let Some(self_ty) = self.self_ty else {
            return self.unknown();
        };
        let sig = self.b.table.routines.get(&self.def).cloned();
        match sig.and_then(|s| s.params.first().cloned()) {
            Some(ParamSig::SelfShort(SelfMode::Value)) => self_ty,
            Some(ParamSig::SelfShort(mode)) => self.intern(TyKind::Ref {
                region: Region::Elided,
                mutable: mode == SelfMode::RefMut,
                inner: self_ty,
            }),
            Some(ParamSig::SelfTyped(ty)) => self.self_in(ty),
            _ => self.unknown(),
        }
    }

    /// Notes that the use at `span` gives the untyped integer `const` `def`
    /// the type `ty`, to check its value fits once the type is known.
    pub(super) fn check_const_use(&mut self, span: Span, ty: TyId, def: DefId) {
        // Evaluated now, if it isn't yet, with this body paused (Q44.2).
        if let Some(Value::Int { value, .. }) = self.b.const_value(def) {
            self.const_uses.push((span, ty, value));
        }
    }

    /// A pattern that names a value, such as a `const`, matched against `ty`.
    pub(super) fn value_pattern(&mut self, span: Span, res: Res, ty: TyId) {
        let found = self.res(None, res, Some(ty));
        // Only an untyped `const` is still a variable here; a typed one has
        // its type already, and `coerce` reports a mismatch.
        if let Res::Def(def) = res
            && matches!(self.kind(found), TyKind::Var(_))
        {
            self.check_const_use(span, found, def);
        }
        self.coerce(found, ty, span);
    }

    /// The value an item names: a routine, or a `const`.
    pub(super) fn def_value(&mut self, at: Option<ExprId>, def: DefId) -> TyId {
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Routine(_) => {
                let Some(sig) = self.b.table.routines.get(&def).cloned() else {
                    return self.unknown();
                };
                if sig.builds_type {
                    return sig.ret;
                }
                let (params, ret) = self.instantiate(at, def, &sig);
                self.intern(TyKind::Routine {
                    kind: sig.kind,
                    params: params.into(),
                    ret,
                })
            }
            ItemKind::Const { ty, .. } => match self.b.const_class(def) {
                ConstClass::Value => match ty {
                    Some(t) => self.b.ty(def.file, t),
                    None => match self.b.table.const_types.get(&def).copied() {
                        // A literal nothing fixed stays a literal at each
                        // use (Q26.3): `const N = 1;` fits any integer type.
                        Some(t) => match self.kind(t) {
                            TyKind::Literal(LitTy::Int) => {
                                let var = self.fresh(VarKind::Int);
                                if let Some(at) = at {
                                    let span = self.span(at);
                                    self.check_const_use(span, var, def);
                                }
                                var
                            }
                            TyKind::Literal(LitTy::Float) => self.fresh(VarKind::Float),
                            _ => t,
                        },
                        None => self.unknown(),
                    },
                },
                ConstClass::Nominal(_) => {
                    let named = self.intern(TyKind::Named(def));
                    let prim = self.type_or_constraint(named);
                    self.prim(prim)
                }
                ConstClass::Alias(ty) => {
                    let prim = self.type_or_constraint(ty);
                    self.prim(prim)
                }
                ConstClass::Computed => self.prim(Prim::Type),
            },
            _ => self.unknown(),
        }
    }

    /// `constraint` if the type value `ty` is a bound: a trait, a sum of
    /// them, `?Sized`, or what a `fn` returning `constraint` builds
    /// (Q42.2); `type` otherwise.
    pub(super) fn type_or_constraint(&mut self, ty: TyId) -> Prim {
        let constraint = match self.kind(ty) {
            TyKind::Bounds(_) | TyKind::Maybe(_) => true,
            TyKind::Named(def) => {
                self.b.const_class(def) == ConstClass::Nominal(crate::types::NominalKind::Trait)
            }
            TyKind::Inline(file, t) => matches!(
                self.b.program.file(file).hir.ty(t).kind,
                cyallo_hir::hir::TypeKind::Trait { .. }
            ),
            TyKind::Apply { def, .. } => self
                .b
                .table
                .routines
                .get(&def)
                .is_some_and(|s| self.b.table.kind(s.ret) == &TyKind::Prim(Prim::Constraint)),
            TyKind::Constrained { base, .. } => self.type_or_constraint(base) == Prim::Constraint,
            _ => false,
        };
        if constraint {
            Prim::Constraint
        } else {
            Prim::Type
        }
    }

    /// A routine's parameter and return types, with each generic type
    /// parameter replaced by a fresh variable: a new instance per use. Its
    /// bounds are checked at the end of the body, once inference is done.
    pub(super) fn instantiate(
        &mut self,
        at: Option<ExprId>,
        def: DefId,
        sig: &crate::types::RoutineSig,
    ) -> (Vec<TyId>, TyId) {
        let mut fresh: HashMap<u32, TyId> = HashMap::default();
        for (i, g) in sig.generics.iter().enumerate() {
            if let crate::types::GenericSig::Type { is_type: true, .. } = g {
                let var = self.fresh(VarKind::Any);
                fresh.insert(crate::program::to_index(i), var);
            }
        }
        for (i, g) in sig.generics.iter().enumerate() {
            if let crate::types::GenericSig::Type {
                is_type: true,
                bound,
                name,
            } = g
                && let Some(&var) = fresh.get(&crate::program::to_index(i))
                && let Some(expr) = at
            {
                let bound = bound.map(|b| self.generic_in(b, def, &fresh, 0));
                self.bound_checks.push(BoundCheck {
                    expr,
                    of: crate::types::ChosenFor::Param(crate::program::to_index(i)),
                    ty: var,
                    wanted: Wanted::Bound {
                        bound,
                        param: *name,
                    },
                });
            }
        }
        let mut params = Vec::new();
        for p in &sig.params {
            let ty = match p {
                ParamSig::Value(t) => *t,
                ParamSig::Const { ty, is_type, .. } => {
                    if *is_type {
                        self.prim(Prim::Type)
                    } else {
                        *ty
                    }
                }
                // A method called by path takes its receiver first.
                ParamSig::SelfShort(_) | ParamSig::SelfTyped(_) | ParamSig::Lifetime(_) => {
                    continue;
                }
            };
            params.push(self.generic_in(ty, def, &fresh, 0));
        }
        let ret = self.generic_in(sig.ret, def, &fresh, 0);
        (params, ret)
    }

    pub(super) fn generic_in(
        &mut self,
        ty: TyId,
        def: DefId,
        fresh: &HashMap<u32, TyId>,
        depth: u32,
    ) -> TyId {
        if depth > crate::types::MAX_NESTING {
            return ty;
        }
        if let TyKind::Param { def: d, index } = self.kind(ty)
            && d == def
            && let Some(&var) = fresh.get(&index)
        {
            return var;
        }
        self.map(ty, &mut |c, t| Some(c.generic_in(t, def, fresh, depth + 1)))
    }

    /// The enum a variant belongs to, and the variant's constructor: the
    /// enum itself for a variant with no payload, or a routine from the
    /// payload to the enum.
    pub(super) fn variant(&mut self, def: DefId, index: u32, expected: Option<TyId>) -> TyId {
        let Some(enum_ty) = self.enum_type(def, expected) else {
            return self.unknown();
        };
        match self
            .variants_of(enum_ty)
            .and_then(|v| v.get(index as usize).cloned())
        {
            Some((_, None)) => enum_ty,
            Some((_, Some(payload))) => self.intern(TyKind::Routine {
                kind: RoutineKind::Fn,
                params: Arc::from([payload]),
                ret: enum_ty,
            }),
            None => self.unknown(),
        }
    }

    /// The type of the enum `def` defines: itself, or a call of it with a
    /// fresh variable for each argument, unless `expected` already is one.
    pub(super) fn enum_type(&mut self, def: DefId, expected: Option<TyId>) -> Option<TyId> {
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Const { .. } => Some(self.intern(TyKind::Named(def))),
            ItemKind::Routine(routine) => {
                if let Some(e) = expected {
                    let e = self.shallow(e);
                    if matches!(self.kind(e), TyKind::Apply { def: d, .. } if d == def) {
                        return Some(e);
                    }
                }
                let count = self.b.program.file(def.file).hir.list(routine.params).len();
                let args = (0..count)
                    .map(|_| TyArg::Ty(self.fresh(VarKind::Any)))
                    .collect();
                Some(self.intern(TyKind::Apply { def, args }))
            }
            _ => None,
        }
    }
}
