//! Paths in expressions: what a name refers to, and the type it has there.

use super::known::Known;
use super::{
    AirError, Arc, BoundCheck, Checker, ConstClass, DefId, ExprId, HashMap, ItemKind, LangTarget,
    LitTy, Local, ParamSig, PathRef, Prim, Res, RoutineKind, Span, TyId, TyKind, Value,
    VarKind, Wanted,
};
use cyallo_hir::hir::ConstArg;

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    /// A path in expression position.
    pub(super) fn path(&mut self, expr: ExprId, path: PathRef, expected: Option<TyId>) -> TyId {
        if let PathRef::Lang(item) = path {
            return match self.cx.lang.get(item) {
                Some(LangTarget::Variant { def, index }) => self.variant(def, index, expected),
                Some(LangTarget::Item(def)) => self.def_value(Some(expr), def),
                // Desugaring names a trait member only as a callee, which
                // `call` checks; a missing lang item is reported where lang
                // items are read.
                Some(LangTarget::Member { .. }) | None => self.reported(),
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
                    // A binding is typed before any use resolution allows;
                    // one it couldn't place was reported there.
                    None => self.reported(),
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
                    // Resolution names a `const` parameter only for one.
                    _ => self.reported(),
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
                        // A value parameter always has its type written.
                        _ => self.reported(),
                    }
                }
            }
            Res::SelfValue => self.self_value(),
            Res::Primitive(_) | Res::SelfType => self.prim(Prim::Type),
            Res::Def(def) => self.def_value(at, def),
            Res::Variant { def, index } => self.variant(def, index, expected),
            Res::Module(_) | Res::Component(_) => {
                if let Some(at) = at {
                    let span = self.span(at);
                    self.b.errors.push(AirError::NotAValue {
                        file: self.file,
                        span,
                    });
                }
                self.reported()
            }
            // Through a type, as `T::Item`: checked as an associated item
            // by `path`; anywhere else, not known while checking.
            Res::Deferred { .. } => self.pending(),
            // Another routine's local or `const` parameter, or a lang item
            // resolution kept: resolution reported the name.
            Res::Local(_) | Res::Lang(_) => self.reported(),
        }
    }

    /// The type of `self` in a method.
    pub(super) fn self_value(&mut self) -> TyId {
        let Some(self_ty) = self.self_ty else {
            // `self` outside a method is reported by resolution.
            return self.reported();
        };
        let sig = self.b.table.routines.get(&self.def).cloned();
        match sig.and_then(|s| s.params.first().cloned()) {
            Some(ParamSig::SelfShort(mode)) => self.receiver_type(mode, self_ty),
            Some(ParamSig::SelfTyped(ty)) => self.self_in(ty),
            // A routine without a `self` parameter: reported by resolution.
            _ => self.reported(),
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
        // A pattern looks through references, as the other patterns do.
        let ty = self.deref_pattern(ty);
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
                    // Every routine has a signature from stage 1.
                    return self.reported();
                };
                if sig.builds_type {
                    return sig.ret;
                }
                let (params, ret) = self.instantiate(at, def, &sig, &[]);
                self.intern(TyKind::Routine {
                    kind: sig.kind,
                    params: params.into(),
                    ret,
                })
            }
            ItemKind::Const { ty, .. } => match self.b.const_class(def) {
                ConstClass::Value => match ty {
                    Some(t) => self.b.ty(def.file, t),
                    None => match self.const_type(def) {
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
                        // A `const` whose value needs itself: reported at
                        // the `const`.
                        None => self.reported(),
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
            // Resolution gives `Res::Def` in value position only for a
            // routine or a `const`; anything else names no value.
            _ => {
                if let Some(at) = at {
                    let span = self.span(at);
                    self.b.errors.push(AirError::NotAValue {
                        file: self.file,
                        span,
                    });
                }
                self.reported()
            }
        }
    }

    /// The type of the `const` `def` with no type written: what checking
    /// its value found, checking it now if it comes later (Q44.2).
    fn const_type(&mut self, def: DefId) -> Option<TyId> {
        if let Some(&ty) = self.b.table.const_types.get(&def) {
            return Some(ty);
        }
        self.b.check_item(def);
        self.b.table.const_types.get(&def).copied()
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
        explicit: &[ConstArg],
    ) -> (Vec<TyId>, TyId) {
        let mut fresh: HashMap<u32, TyId> = HashMap::default();
        for (i, g) in sig.generics.iter().enumerate() {
            if let crate::types::GenericSig::Type { is_type: true, .. } = g {
                let var = self.fresh(VarKind::Any);
                fresh.insert(crate::program::to_index(i), var);
            }
        }
        self.explicit_args(sig, explicit, &fresh, def);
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
        if let Some(expr) = at {
            self.note_generic_args(expr, sig.generics.len(), |i| fresh.get(&i).copied());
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
            let ty = self.without_names(ty);
            params.push(self.generic_in(ty, def, &fresh, 0));
        }
        let ret = self.without_names(sig.ret);
        let ret = self.generic_in(ret, def, &fresh, 0);
        // As the bounds above, asked where there is an expression to
        // report at.
        let awaited = std::mem::take(&mut self.awaited);
        if let Some(expr) = at {
            let span = self.span(expr);
            for (result, base, name, via) in awaited {
                self.wait_as(
                    span,
                    base,
                    result,
                    super::obligation::Wait::Projection { base, name, via },
                );
            }
        }
        (params, ret)
    }

    /// Notes that `expr` runs a routine of `count` generic parameters, `of`
    /// giving what checking takes each to be, for lowering to fill in.
    pub(super) fn note_generic_args(
        &mut self,
        expr: ExprId,
        count: usize,
        of: impl Fn(u32) -> Option<TyId>,
    ) {
        if count > 0 {
            let args = (0..count)
                .map(|i| of(crate::program::to_index(i)).unwrap_or(TyId::NONE))
                .collect();
            self.generic_args.push((expr, args));
        }
    }

    /// `f::[args]`: an explicit argument for each of `f`'s bracket
    /// parameters, in order. A type argument fixes its parameter's
    /// variable in `fresh`; a value argument is checked against its
    /// parameter's type.
    pub(super) fn explicit_args(
        &mut self,
        sig: &crate::types::RoutineSig,
        explicit: &[ConstArg],
        fresh: &HashMap<u32, TyId>,
        def: DefId,
    ) {
        use crate::error::ArgKind;
        use crate::types::GenericSig;
        for (i, (g, &arg)) in sig.generics.iter().zip(explicit).enumerate() {
            let index = crate::program::to_index(i);
            let hir = &self.b.program.file(self.file).hir;
            let span = match arg {
                ConstArg::Type(t) => hir.ty(t).span,
                ConstArg::Expr(e) => hir.expr(e).span,
                ConstArg::Lifetime(l) => l.span,
            };
            let wrong = match (g, arg) {
                (GenericSig::Type { is_type: true, .. }, ConstArg::Type(t)) => {
                    let ty = self.annotation(t);
                    if let Some(&var) = fresh.get(&index) {
                        self.coerce(ty, var, span);
                    }
                    None
                }
                (GenericSig::Type { is_type: true, .. }, ConstArg::Expr(e)) => {
                    match self.b.expr_type(self.file, e) {
                        Some(ty) => {
                            if let Some(&var) = fresh.get(&index) {
                                self.coerce(ty, var, span);
                            }
                            None
                        }
                        None => Some(ArgKind::Type),
                    }
                }
                (
                    GenericSig::Type {
                        is_type: false,
                        bound: Some(bound),
                        ..
                    },
                    ConstArg::Expr(e),
                ) => {
                    let ty = self.generic_in(*bound, def, fresh, 0);
                    self.expect(e, ty);
                    None
                }
                (GenericSig::Type { is_type: false, .. }, _) => Some(ArgKind::Value),
                (GenericSig::Type { is_type: true, .. }, ConstArg::Lifetime(_)) => {
                    Some(ArgKind::Type)
                }
                (GenericSig::Lifetime { .. }, ConstArg::Lifetime(_)) => None,
                (GenericSig::Lifetime { .. }, _) => Some(ArgKind::Lifetime),
            };
            if let Some(expected) = wrong {
                self.b.errors.push(AirError::TypeArgumentKind {
                    file: self.file,
                    span,
                    expected,
                });
            }
        }
    }

    /// `target::[args]`, the callee of a call: a generic routine with its
    /// bracket arguments written out.
    pub(super) fn instantiation(
        &mut self,
        expr: ExprId,
        target: ExprId,
        args: cyallo_hir::hir::List<ConstArg>,
    ) -> TyId {
        let explicit = self.b.program.file(self.file).hir.list(args);
        let def = match self.b.resolution.exprs.get(&(self.file, target)) {
            Some(&Res::Def(def)) => def,
            // Reported by resolution.
            None => return self.reported(),
            // `Point::new::[T]`: a routine found through its type.
            Some(Res::Primitive(_) | Res::SelfType | Res::Deferred { .. }) => {
                let ty = self.associated_with(target, None, explicit);
                self.exprs.push((target, ty));
                return ty;
            }
            Some(_) => {
                let ty = self.expr(target, None);
                if !matches!(self.known(ty), Known::Reported) {
                    let span = self.span(expr);
                    self.b.errors.push(AirError::GenericArgumentCount {
                        file: self.file,
                        span,
                        expected: 0,
                        found: crate::program::to_index(explicit.len()),
                    });
                }
                return self.reported();
            }
        };
        let sig = match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Routine(_) => self.b.table.routines.get(&def).cloned(),
            _ => None,
        };
        let Some(sig) = sig.filter(|s| !s.builds_type) else {
            let ty = self.expr(target, None);
            if !matches!(self.known(ty), Known::Reported) {
                let span = self.span(expr);
                self.b.errors.push(AirError::GenericArgumentCount {
                    file: self.file,
                    span,
                    expected: 0,
                    found: crate::program::to_index(explicit.len()),
                });
            }
            return self.reported();
        };
        if explicit.len() != sig.generics.len() {
            let span = self.span(expr);
            self.b.errors.push(AirError::GenericArgumentCount {
                file: self.file,
                span,
                expected: crate::program::to_index(sig.generics.len()),
                found: crate::program::to_index(explicit.len()),
            });
        }
        let (params, ret) = self.instantiate(Some(target), def, &sig, explicit);
        let ty = self.intern(TyKind::Routine {
            kind: sig.kind,
            params: params.into(),
            ret,
        });
        self.exprs.push((target, ty));
        ty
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
        // `I::Item` follows its `I`, as in any other instantiation.
        if let TyKind::Deferred(file, written) = self.kind(ty) {
            let mut inst = super::traits::Inst {
                params: fresh.iter().map(|(&i, &var)| ((def, i), var)).collect(),
                ..super::traits::Inst::default()
            };
            // A call doesn't put its types in `const` parameters, so a path
            // through one is the callee's own, opaque where it is used.
            // Left as written, it would be read as the caller's.
            self.own_const_params(def, &mut inst);
            // One that isn't of these parameters stays as written.
            return self.projection(file, written, &inst).unwrap_or(ty);
        }
        self.map(ty, &mut |c, t| Some(c.generic_in(t, def, fresh, depth + 1)))
    }

    /// The enum a variant belongs to, and the variant's constructor: the
    /// enum itself for a variant with no payload, or a routine from the
    /// payload to the enum.
    pub(super) fn variant(&mut self, def: DefId, index: u32, expected: Option<TyId>) -> TyId {
        let Some(enum_ty) = self.enum_type(def, expected) else {
            // Resolution finds variants only in enums.
            return self.reported();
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
            // A variant resolution found is in its enum.
            None => self.reported(),
        }
    }

    /// The type of the enum `def` defines: itself, or a call of it with a
    /// fresh variable for each argument, unless `expected` already is one.
    pub(super) fn enum_type(&mut self, def: DefId, expected: Option<TyId>) -> Option<TyId> {
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Const { .. } => Some(self.intern(TyKind::Named(def))),
            ItemKind::Routine(_) => {
                if let Some(e) = expected {
                    let e = self.shallow(e);
                    if matches!(self.kind(e), TyKind::Apply { def: d, .. } if d == def) {
                        return Some(e);
                    }
                }
                let args = self.open_args(def);
                Some(self.intern(TyKind::Apply { def, args }))
            }
            _ => None,
        }
    }
}
