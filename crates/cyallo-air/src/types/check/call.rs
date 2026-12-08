//! Calls and method calls: choosing the callee, its arguments and bounds.

use super::{
    AirError, Arc, BoundCheck, Checker, DefId, ExprId, ItemKind, ParamSig, PointerKind, Prim, Res,
    RoutineKind, Symbol, TyId, TyKind, VarKind, Wanted, marker, traits,
};

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    pub(super) fn call(
        &mut self,
        expr: ExprId,
        callee: ExprId,
        args: cyallo_hir::hir::List<ExprId>,
        expected: Option<TyId>,
    ) -> TyId {
        let args = self.list(args);
        // A call of a type-building `fn` is a type.
        if let Some(&Res::Def(def)) = self.b.resolution.exprs.get(&(self.file, callee))
            && self
                .b
                .table
                .routines
                .get(&def)
                .is_some_and(|s| s.builds_type)
        {
            let ret = self.b.table.routines[&def].ret;
            self.exprs
                .push((callee, self.b.table.intern(TyKind::Prim(Prim::Type))));
            return ret;
        }
        // A trait member: its `impl` comes from the arguments' types.
        if let Some((trait_def, member)) = self.trait_member_callee(callee) {
            let unknown = self.intern(TyKind::Unknown);
            self.exprs.push((callee, unknown));
            return self.trait_member_call(expr, trait_def, member, args, expected);
        }
        let callee_ty = self.expr(callee, expected);
        let t = self.shallow(callee_ty);
        match self.kind(t) {
            TyKind::Routine { kind, params, ret } => {
                if params.len() != args.len() {
                    self.b.errors.push(AirError::ArgumentCount {
                        file: self.file,
                        span: self.span(expr),
                        expected: crate::program::to_index(params.len()),
                        found: crate::program::to_index(args.len()),
                    });
                }
                if let Some(e) = expected {
                    // The expected result helps infer the arguments.
                    self.coerces(ret, e);
                }
                let mut typed = Vec::with_capacity(args.len());
                for (i, &arg) in args.iter().enumerate() {
                    match params.get(i) {
                        Some(&p) => {
                            let ty = self.expect(arg, p);
                            typed.push((arg, ty, p));
                        }
                        None => {
                            self.expr(arg, None);
                        }
                    }
                }
                self.note_const_args(callee, &typed);
                self.check_unsafe_call(expr, kind);
                if self.pure.is_some() {
                    let def = match self.b.resolution.exprs.get(&(self.file, callee)) {
                        Some(&Res::Def(d))
                            if matches!(
                                self.b.program.file(d.file).hir.item(d.item).kind,
                                ItemKind::Routine(_)
                            ) =>
                        {
                            Some(d)
                        }
                        _ => None,
                    };
                    self.note_call(expr, Some(callee), kind, def, &typed);
                }
                ret
            }
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error => {
                for &arg in args {
                    self.expr(arg, None);
                }
                self.unknown()
            }
            _ => {
                for &arg in args {
                    self.expr(arg, None);
                }
                let resolved = self.resolve(t);
                self.b.errors.push(AirError::NotCallable {
                    file: self.file,
                    span: self.span(callee),
                    ty: self.b.table.display(self.b.program, resolved),
                });
                self.intern(TyKind::Error)
            }
        }
    }

    // ---- Traits ----

    /// `x.m(args)`: the method found for the receiver's type or what it
    /// points to (Q35.5, Q35.6).
    /// `ty`, shallow, with a text literal nothing has fixed yet taken as
    /// `&utf8` (Q23.8): calling a method on it or indexing it is not a use
    /// that says otherwise.
    pub(super) fn fix_text(&mut self, ty: TyId) -> TyId {
        let ty = self.shallow(ty);
        if let TyKind::Var(id) = self.kind(ty)
            && self
                .var(id)
                .is_some_and(|i| self.vars[i].kind == VarKind::Str)
        {
            let text = self.text_ref(Prim::Utf8);
            self.unify(ty, text);
            return self.shallow(ty);
        }
        ty
    }

    /// Notes the arguments of the `const` parameters, other than types, of
    /// the routine `callee` names, to be evaluated.
    pub(super) fn note_const_args(&mut self, callee: ExprId, typed: &[(ExprId, TyId, TyId)]) {
        let Some(&Res::Def(def)) = self.b.resolution.exprs.get(&(self.file, callee)) else {
            return;
        };
        let Some(sig) = self.b.table.routines.get(&def) else {
            return;
        };
        // The parameters an argument is written for.
        let params = sig.params.iter().filter(|p| {
            !matches!(
                p,
                ParamSig::SelfShort(_) | ParamSig::SelfTyped(_) | ParamSig::Lifetime(_)
            )
        });
        for (param, &(arg, ..)) in params.zip(typed) {
            if let &ParamSig::Const {
                ty, is_type: false, ..
            } = param
            {
                self.b.const_args.push((self.file, arg, self.def, ty));
            }
        }
    }

    pub(super) fn method_call(
        &mut self,
        expr: ExprId,
        receiver: ExprId,
        recv: TyId,
        name: Symbol,
        args: &[ExprId],
        expected: Option<TyId>,
    ) -> TyId {
        let mut step = self.fix_text(recv);
        let mut found = None;
        let mut derefs = 0;
        self.scope = self.member_scope(expr);
        for _ in 0..crate::types::MAX_NESTING {
            if let Some(f) = self.lookup(step, name) {
                found = Some(f);
                break;
            }
            derefs += 1;
            match self.deref_step(step) {
                Some(next) => step = self.shallow(next),
                None => break,
            }
        }
        self.scope = None;
        self.report_ambiguous(expr, name);
        let Some(found) = found else {
            for &arg in args {
                self.expr(arg, None);
            }
            return self.no_method(expr, step, name);
        };
        self.check_dyn_method(expr, step, found.def);
        self.b.table.resolved.insert(
            (self.file, expr),
            crate::types::Resolved {
                def: found.def,
                derefs,
            },
        );
        let Some((self_param, params, ret)) = self.found_signature(&found, Some(expr)) else {
            return self.unknown();
        };
        let ret = self.check_args(expr, &params, args, ret, expected);
        let kind = self
            .b
            .table
            .routines
            .get(&found.def)
            .map_or(RoutineKind::Fn, |s| s.kind);
        self.check_unsafe_call(expr, kind);
        if self.pure.is_some() {
            // Reaching the receiver goes through what `step` was reached by.
            self.note_through(expr, recv, Some(step));
            let kind = self
                .b
                .table
                .routines
                .get(&found.def)
                .map_or(RoutineKind::Fn, |s| s.kind);
            let mut typed = Vec::with_capacity(args.len() + 1);
            if let Some(p) = self_param {
                typed.push((receiver, recv, p));
            }
            let found_args = std::mem::take(&mut self.arg_types);
            for ((&arg, &ty), &p) in args.iter().zip(&found_args).zip(&params) {
                typed.push((arg, ty, p));
            }
            self.note_call(expr, None, kind, Some(found.def), &typed);
        }
        ret
    }

    /// Reports a call of an `unsafe proc` outside an `unsafe { .. }` block
    /// (S25, Q17.7), as Rust 2024 does in an unsafe routine's body too.
    pub(super) fn check_unsafe_call(&mut self, expr: ExprId, kind: RoutineKind) {
        if kind == RoutineKind::UnsafeProc && self.unsafe_depth == 0 {
            self.b.errors.push(AirError::UnsafeCall {
                file: self.file,
                span: self.span(expr),
            });
        }
    }

    /// Reports each bound of a generic routine used here that the type
    /// inferred for it doesn't meet. A type not inferred meets any.
    pub(super) fn check_bounds(&mut self) {
        for check in std::mem::take(&mut self.bound_checks) {
            let (bound, param) = match check.wanted {
                Wanted::Bound { bound, param } => (bound, param),
                Wanted::Known { index, inst } => {
                    let def = self.b.impls.all[index].def;
                    let nested = self.chosen_for(def, &inst, 0);
                    self.record_chosen(check.expr, check.of, def, nested);
                    continue;
                }
                Wanted::Dyn { target, object } => {
                    self.check_dyn(check.expr, check.ty, target, object);
                    continue;
                }
                Wanted::Impl { trait_def, asked } => {
                    let ty = self.shallow(check.ty);
                    if let Some((index, inst)) = self.impl_for(ty, trait_def, &asked) {
                        let def = self.b.impls.all[index].def;
                        let nested = self.chosen_for(def, &inst, 0);
                        self.record_chosen(check.expr, check.of, def, nested);
                    }
                    continue;
                }
            };
            let ty = self.shallow(check.ty);
            if matches!(
                self.kind(ty),
                TyKind::Var(_) | TyKind::Unknown | TyKind::Error
            ) {
                continue;
            }
            let bound = bound.map(|b| self.resolve(b));
            let lifted = bound.is_some_and(|b| self.lifts_sized(b));
            if !lifted && !self.has_marker(ty, marker::Marker::Sized) {
                let shown = self.resolve(ty);
                if !self.has_error(shown) {
                    self.b.errors.push(AirError::NotSized {
                        file: self.file,
                        span: self.span(check.expr),
                        ty: self.b.table.display(self.b.program, shown),
                        param: self.b.program.name(param),
                    });
                }
            }
            let Some(bound) = bound else { continue };
            for trait_ty in self.bound_traits(bound).iter().copied() {
                if let Some(found) = self.implementing(ty, trait_ty, 0) {
                    if let Some((impl_def, nested)) = found {
                        self.record_chosen(check.expr, check.of, impl_def, nested);
                    }
                    // Code generic over the bound may use its supertraits
                    // too: their `impl`s are chosen here as well.
                    for s in self.supertraits(trait_ty).iter().copied() {
                        if let Some(Some((impl_def, nested))) = self.implementing(ty, s, 0) {
                            self.record_chosen(check.expr, check.of, impl_def, nested);
                        }
                    }
                    continue;
                }
                let shown = self.resolve(ty);
                if self.has_error(shown) {
                    continue;
                }
                self.b.errors.push(AirError::BoundNotMet {
                    file: self.file,
                    span: self.span(check.expr),
                    ty: self.b.table.display(self.b.program, shown),
                    bound: self.b.table.display(self.b.program, trait_ty),
                    param: self.b.program.name(param),
                });
            }
        }
    }

    /// Asks, once inference is done, for the `impl` of the operator trait
    /// `trait_name` chosen for `ty` at `at`, to record it; `rhs` is the
    /// trait's parameter, for one built by a `fn` (`Add(Rhs)`). A
    /// primitive type has none to record.
    pub(super) fn want_operator(
        &mut self,
        at: ExprId,
        trait_name: &str,
        ty: TyId,
        rhs: Option<TyId>,
    ) {
        let ty = self.shallow(ty);
        if matches!(self.kind(ty), TyKind::Prim(_)) {
            return;
        }
        let Some(trait_def) = self.operator_trait(trait_name) else {
            return;
        };
        let mut asked = traits::Inst::default();
        let built = matches!(
            self.b
                .program
                .file(trait_def.file)
                .hir
                .item(trait_def.item)
                .kind,
            ItemKind::Routine(_)
        );
        if built && let Some(rhs) = rhs {
            asked.const_params.insert((trait_def, 0), rhs);
        }
        self.bound_checks.push(BoundCheck {
            expr: at,
            of: crate::types::ChosenFor::SelfType,
            ty,
            wanted: Wanted::Impl { trait_def, asked },
        });
    }

    /// `ty` with the references around it taken off.
    pub(super) fn peel_refs(&mut self, ty: TyId) -> TyId {
        let mut t = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(t) {
                TyKind::Ref { inner, .. } => t = self.shallow(inner),
                _ => break,
            }
        }
        t
    }

    /// Records that the `impl` `def` was chosen at `expr` for `of`.
    pub(super) fn record_chosen(
        &mut self,
        expr: ExprId,
        of: crate::types::ChosenFor,
        impl_def: DefId,
        nested: Vec<crate::types::Chosen>,
    ) {
        self.b
            .table
            .chosen
            .entry((self.file, expr))
            .or_default()
            .push(crate::types::Chosen {
                of,
                impl_def,
                nested,
            });
    }

    /// The traits in scope for the member `expr` names, as resolution saw
    /// them.
    pub(super) fn member_scope(&self, expr: ExprId) -> Option<Vec<DefId>> {
        self.b
            .resolution
            .member_traits
            .get(&(self.file, expr))
            .cloned()
    }

    /// Reports that the last lookup found the method in several traits.
    pub(super) fn report_ambiguous(&mut self, expr: ExprId, name: Symbol) {
        let traits = std::mem::take(&mut self.ambiguous);
        if traits.len() < 2 {
            return;
        }
        let names: Vec<String> = traits
            .iter()
            .map(|t| {
                let n = crate::resolve::item_name(&self.b.program.file(t.file).hir, t.item)
                    .map(|(n, _)| self.b.program.name(n))
                    .unwrap_or_default();
                format!("`{n}`")
            })
            .collect();
        self.b.errors.push(AirError::AmbiguousMethod {
            file: self.file,
            span: self.span(expr),
            name: self.b.program.name(name),
            traits: names.join(" and "),
        });
    }

    /// What `ty` points to, for a method call that looks through it:
    /// `&`, `gc`, `frozen gc` and `rc`, then a `Deref` `impl`'s `Target`;
    /// an array, as a slice.
    pub(super) fn deref_step(&mut self, ty: TyId) -> Option<TyId> {
        match self.kind(ty) {
            TyKind::Ref { inner, .. }
            | TyKind::Pointer {
                kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::Rc,
                inner,
            } => Some(inner),
            // Last, an array as a slice, so `[N]T` gets `[]T`'s methods.
            TyKind::Array { elem, .. } => Some(self.intern(TyKind::Slice(elem))),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error | TyKind::Prim(_) => None,
            _ => {
                let deref = self.operator_trait("Deref")?;
                let target = self.b.program.intern("Target")?;
                self.project(ty, target, Some(deref))
            }
        }
    }

    /// Reports that `ty` has no method `name`, unless its type isn't known.
    pub(super) fn no_method(&mut self, expr: ExprId, ty: TyId, name: Symbol) -> TyId {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Var(_)
            | TyKind::Unknown
            | TyKind::Error
            | TyKind::Deferred(..)
            | TyKind::Const(_)
            | TyKind::Inline(..) => return self.unknown(),
            _ => {}
        }
        // On an object or view, `o.f()` calls the property `f` (Q35.8).
        if self.is_dynamic(ty) {
            return self.unknown();
        }
        let resolved = self.resolve(ty);
        self.b.errors.push(AirError::NoMethod {
            file: self.file,
            span: self.span(expr),
            ty: self.b.table.display(self.b.program, resolved),
            name: self.b.program.name(name),
        });
        self.intern(TyKind::Error)
    }

    /// Checks call arguments against `params`, and gives `ret`.
    pub(super) fn check_args(
        &mut self,
        expr: ExprId,
        params: &[TyId],
        args: &[ExprId],
        ret: TyId,
        expected: Option<TyId>,
    ) -> TyId {
        if params.len() != args.len() {
            self.b.errors.push(AirError::ArgumentCount {
                file: self.file,
                span: self.span(expr),
                expected: crate::program::to_index(params.len()),
                found: crate::program::to_index(args.len()),
            });
        }
        if let Some(e) = expected {
            self.coerces(ret, e);
        }
        let mut found = Vec::with_capacity(args.len());
        for (i, &arg) in args.iter().enumerate() {
            found.push(match params.get(i) {
                Some(&p) => self.expect(arg, p),
                None => self.expr(arg, None),
            });
        }
        self.arg_types = found;
        ret
    }

    /// `Point::new` or `Self::None`: an associated routine as a value, with
    /// its receiver as the first parameter, or a variant.
    pub(super) fn associated(&mut self, expr: ExprId, expected: Option<TyId>) -> TyId {
        let Some((base, name)) = self.path_base(expr) else {
            return self.unknown();
        };
        self.scope = self.member_scope(expr);
        let found = self.lookup(base, name);
        self.scope = None;
        self.report_ambiguous(expr, name);
        if let Some(found) = found {
            self.b.table.resolved.insert(
                (self.file, expr),
                crate::types::Resolved {
                    def: found.def,
                    derefs: 0,
                },
            );
            let Some((receiver, params, ret)) = self.found_signature(&found, Some(expr)) else {
                return self.unknown();
            };
            let kind = self
                .b
                .table
                .routines
                .get(&found.def)
                .map_or(RoutineKind::Fn, |s| s.kind);
            let params = receiver.into_iter().chain(params).collect();
            return self.intern(TyKind::Routine { kind, params, ret });
        }
        // A variant through the type: `Self::Some`.
        if let Some(variants) = self.variants_of(base)
            && let Some((_, payload)) = variants.iter().find(|(n, _)| *n == name).cloned()
        {
            let base = self.shallow(base);
            return match payload {
                None => base,
                Some(p) => self.intern(TyKind::Routine {
                    kind: RoutineKind::Fn,
                    params: Arc::from([p]),
                    ret: base,
                }),
            };
        }
        let _ = expected;
        self.no_method(expr, base, name)
    }
}
