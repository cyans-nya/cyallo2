//! Calls and method calls: choosing the callee, its arguments and bounds.

use super::known::Known;
use super::obligation::Wait;
use super::{
    AirError, Arc, BoundCheck, Checker, DefId, ExprId, ItemKind, ParamSig, PointerKind, Prim, Res,
    RoutineKind, SelfMode, Symbol, TyId, TyKind, VarKind, Wanted, marker, traits,
};
use cyallo_hir::LangDecl;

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
        let choosing = self.choose_callee(callee, args, expected);
        let callee_ty = self.expr(callee, expected);
        match self.known(callee_ty) {
            Known::Is(_) => {
                let args = match &choosing {
                    Some(typed) => Args::Mixed(typed),
                    None => Args::Written(args),
                };
                self.call_with(expr, callee, callee_ty, args, expected)
            }
            Known::Unbound(var) => {
                let typed = self.typed_args(args);
                let span = self.span(expr);
                self.wait(
                    span,
                    var,
                    Wait::Call {
                        expr,
                        callee,
                        callee_ty,
                        args: typed,
                    },
                )
            }
            Known::Pending => {
                self.typed_args(args);
                self.pending()
            }
            Known::Reported => {
                self.typed_args(args);
                self.reported()
            }
        }
    }

    /// Chooses among several for a routine named as a value, which only
    /// the type expected of it can tell apart.
    fn choose_value(
        &mut self,
        expr: ExprId,
        candidates: &[traits::Candidate],
        base: TyId,
        expected: Option<TyId>,
    ) -> Option<traits::Found> {
        let (args, ret) = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
            Some(TyKind::Routine { params, ret, .. }) => {
                (params.iter().map(|&p| (expr, Some(p))).collect(), Some(ret))
            }
            _ => (Vec::new(), None),
        };
        self.choose(expr, candidates, base, Args::Mixed(&args), ret)
            .0
    }

    /// For a callee such as `W::from` that several `impl`s give, chooses
    /// by the arguments, for the path to name; gives the arguments as that
    /// left them.
    fn choose_callee(
        &mut self,
        callee: ExprId,
        args: &[ExprId],
        expected: Option<TyId>,
    ) -> Option<Vec<(ExprId, Option<TyId>)>> {
        let (base, name) = self.path_base(callee)?;
        self.scope = self.member_scope(callee);
        let found = self.lookup(base, name);
        self.scope = None;
        // Anything else the path's own checking finds again, and reports.
        self.ambiguous.clear();
        let Some(traits::Lookup::Several(candidates)) = found else {
            return None;
        };
        let (found, typed) = self.choose(callee, &candidates, base, Args::Written(args), expected);
        self.chosen_member = found.map(|found| (callee, found));
        Some(typed)
    }

    /// Each argument with its type, checked with nothing expected, for a
    /// call that waits for its callee's or receiver's type. Kept with the
    /// waiting question, so allocated only then.
    pub(super) fn typed_args(&mut self, args: &[ExprId]) -> Box<[(ExprId, TyId)]> {
        args.iter().map(|&a| (a, self.expr(a, None))).collect()
    }

    /// The argument at `i`, checked against `param` if there is one.
    pub(super) fn arg(&mut self, args: Args<'_>, i: usize, param: Option<TyId>) -> TyId {
        match args {
            Args::Mixed(typed) => match (typed[i], param) {
                ((arg, Some(ty)), Some(p)) => {
                    let span = self.span(arg);
                    self.coercing = Some(arg);
                    self.coerce(ty, p, span);
                    ty
                }
                ((_, Some(ty)), None) => ty,
                ((arg, None), Some(p)) => self.expect(arg, p),
                ((arg, None), None) => self.expr(arg, None),
            },
            Args::Written(written) => match param {
                Some(p) => self.expect(written[i], p),
                None => self.expr(written[i], None),
            },
            Args::Typed(typed) => {
                let (arg, ty) = typed[i];
                if let Some(p) = param {
                    let span = self.span(arg);
                    self.coercing = Some(arg);
                    self.coerce(ty, p, span);
                }
                ty
            }
        }
    }

    /// `callee(args)` once the callee's type is known, as `call` asks it,
    /// or again with the arguments' types found while it waited.
    pub(super) fn call_typed(
        &mut self,
        expr: ExprId,
        callee: ExprId,
        callee_ty: TyId,
        args: &[(ExprId, TyId)],
        expected: Option<TyId>,
    ) -> TyId {
        self.call_with(expr, callee, callee_ty, Args::Typed(args), expected)
    }

    fn call_with(
        &mut self,
        expr: ExprId,
        callee: ExprId,
        callee_ty: TyId,
        args: Args<'_>,
        expected: Option<TyId>,
    ) -> TyId {
        let t = match self.known(callee_ty) {
            Known::Is(t) => t,
            Known::Unbound(_) | Known::Pending => {
                for i in 0..args.len() {
                    self.arg(args, i, None);
                }
                return self.pending();
            }
            Known::Reported => {
                for i in 0..args.len() {
                    self.arg(args, i, None);
                }
                return self.reported();
            }
        };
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
                for i in 0..args.len() {
                    let param = params.get(i).copied();
                    let ty = self.arg(args, i, param);
                    if let Some(p) = param {
                        typed.push((args.expr(i), ty, p));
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
            _ => {
                for i in 0..args.len() {
                    self.arg(args, i, None);
                }
                let resolved = self.resolve(t);
                self.b.errors.push(AirError::NotCallable {
                    file: self.file,
                    span: self.span(callee),
                    ty: resolved,
                });
                self.reported()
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

    /// `receiver.name(args)` again, with the arguments' types found while
    /// it waited for the receiver's type.
    pub(super) fn method_typed(
        &mut self,
        expr: ExprId,
        receiver: ExprId,
        recv: TyId,
        name: Symbol,
        args: &[(ExprId, TyId)],
        expected: Option<TyId>,
    ) -> TyId {
        self.method_call(expr, receiver, recv, name, Args::Typed(args), expected)
    }

    pub(super) fn method_call(
        &mut self,
        expr: ExprId,
        receiver: ExprId,
        recv: TyId,
        name: Symbol,
        args: Args<'_>,
        expected: Option<TyId>,
    ) -> TyId {
        let mut step = self.fix_text(recv);
        let mut found = None;
        let mut derefs = 0;
        self.scope = self.member_scope(expr);
        for _ in 0..crate::types::MAX_NESTING {
            if let Some((inner, f)) = self.lookup_through_ref(step, name) {
                (step, found) = (inner, Some(f));
                derefs += 1;
                break;
            }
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
        let choosing;
        let (found, args) = match found {
            None => (None, args),
            Some(traits::Lookup::One(found)) => (Some(found), args),
            Some(traits::Lookup::Several(candidates)) => {
                let (found, typed) = self.choose(expr, &candidates, step, args, expected);
                choosing = typed;
                (found, Args::Mixed(&choosing))
            }
        };
        let Some(found) = found else {
            return self.not_found(expr, (receiver, recv), step, name, args, expected);
        };
        self.check_dyn_method(expr, step, found.def);
        self.record_bound_call(expr, step);
        self.b.table.resolved.insert(
            (self.file, expr),
            crate::types::Resolved {
                def: found.def,
                derefs,
            },
        );
        let hir = &self.b.program.file(self.file).hir;
        let explicit = match hir.expr(expr).kind {
            cyallo_hir::hir::ExprKind::MethodCall {
                generics: Some(generics),
                ..
            } => hir.list(generics),
            _ => &[],
        };
        let Some((self_param, params, ret)) = self.found_signature(&found, Some(expr), explicit)
        else {
            // A method with no signature is reported where it is declared.
            for i in 0..args.len() {
                self.arg(args, i, None);
            }
            return self.reported();
        };
        if self.takes_self_by_ref(found.def, true) {
            self.changes_receiver(receiver, recv, derefs);
        }
        if let Some(self_param) = self_param {
            self.check_ref_receiver(receiver, recv, derefs, self_param);
        }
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
            for (i, (&ty, &p)) in found_args.iter().zip(&params).enumerate() {
                typed.push((args.expr(i), ty, p));
            }
            self.note_call(expr, None, kind, Some(found.def), &typed);
        }
        ret
    }

    /// Rust's first choice for a receiver of type `&T` (Q35.6): a method of
    /// `T` taking `&self` has exactly that receiver type, so it comes before
    /// any `impl` for the reference itself. The same for `&mut T` and `&mut
    /// self`. Gives `T` with the method.
    fn lookup_through_ref(&mut self, step: TyId, name: Symbol) -> Option<(TyId, traits::Lookup)> {
        let TyKind::Ref { mutable, inner, .. } = self.kind(step) else {
            return None;
        };
        let inner = self.shallow(inner);
        if let Some(found) = self.lookup(inner, name)
            && found
                .member()
                .is_some_and(|def| self.takes_self_by_ref(def, mutable))
        {
            return Some((inner, found));
        }
        // What that lookup saw is not what the call names.
        self.ambiguous.clear();
        None
    }

    /// True if the method `def` takes `&self`, or `&mut self` when `mutable`.
    fn takes_self_by_ref(&mut self, def: DefId, mutable: bool) -> bool {
        let wanted = if mutable {
            SelfMode::RefMut
        } else {
            SelfMode::Ref
        };
        let first = self
            .b
            .table
            .routines
            .get(&def)
            .and_then(|s| s.params.first());
        match first {
            Some(&ParamSig::SelfShort(mode)) => mode == wanted,
            Some(&ParamSig::SelfTyped(ty)) => {
                matches!(self.kind(ty), TyKind::Ref { mutable: m, .. } if m == mutable)
            }
            _ => false,
        }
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
    /// `needed` are the variables already reported as needing their type.
    pub(super) fn check_bounds(&mut self, mut needed: Vec<TyId>) {
        self.closed = true;
        for check in std::mem::take(&mut self.bound_checks) {
            let (bound, param) = match check.wanted {
                Wanted::Bound { bound, param } => (bound, param),
                Wanted::Known { index, inst } => {
                    let def = self.b.impls.all[index].def;
                    self.report_unmet_impl_bounds(check.expr, def, &inst);
                    let nested = self.chosen_for(def, &inst, 0);
                    self.record_chosen(check.expr, check.of, def, nested);
                    continue;
                }
                Wanted::Dyn { target, object } => {
                    self.check_dyn(check.expr, check.ty, target, object);
                    continue;
                }
                Wanted::Impl { trait_def, asked } => {
                    // An operator: where several fit, checking it said so.
                    let _ = self.record_impl(check.expr, check.of, check.ty, trait_def, &asked);
                    continue;
                }
                Wanted::Called { trait_def, asked } => {
                    match self.record_impl(check.expr, check.of, check.ty, trait_def, &asked) {
                        Ok(true) => {}
                        Ok(false) => {
                            self.record_bound_call(check.expr, check.ty);
                            let ty = self.defaulted(check.ty);
                            self.check_implemented(check.expr, ty, trait_def, &asked, &mut needed);
                        }
                        Err(indices) => {
                            let span = self.span(check.expr);
                            self.report_ambiguous_impls(span, &indices);
                        }
                    }
                    continue;
                }
            };
            let ty = self.defaulted(check.ty);
            if !self.is_fixed(check.expr, ty, &mut needed) {
                continue;
            }
            if matches!(self.kind(ty), TyKind::Var(_)) {
                continue;
            }
            // Before the bound is resolved, so a constraint can still fix
            // a variable it names.
            let unmet = bound.and_then(|b| self.unmet_constraint(ty, b));
            let bound = bound.map(|b| self.resolve(b));
            let lifted = bound.is_some_and(|b| self.lifts_sized(b));
            if !lifted && !self.has_marker(ty, marker::Marker::Sized) {
                let shown = self.resolve(ty);
                if !self.has_error(shown) {
                    self.b.errors.push(AirError::NotSized {
                        file: self.file,
                        span: self.span(check.expr),
                        ty: shown,
                        param,
                    });
                }
            }
            let Some(bound) = bound else { continue };
            if let Some(unmet) = unmet {
                let shown = self.resolve(ty);
                if !self.has_error(shown) && !self.has_error(unmet) {
                    self.b.errors.push(AirError::BoundNotMet {
                        file: self.file,
                        span: self.span(check.expr),
                        ty: shown,
                        bound: unmet,
                        param,
                    });
                }
            }
            for trait_ty in self.bound_traits(bound).iter().copied() {
                if let Some(found) = self.implementing(ty, trait_ty, 0) {
                    if let Some((impl_def, nested)) = found {
                        self.record_chosen(check.expr, check.of, impl_def, nested);
                    }
                    // Code generic over the bound may use its supertraits
                    // too: their `impl`s are chosen here as well.
                    for s in self.b.supertraits(trait_ty).iter().copied() {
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
                    ty: shown,
                    bound: trait_ty,
                    param,
                });
            }
        }
    }

    /// `ty`, a literal nothing fixed taken for its default type once
    /// inference is over: what bounds are judged on then.
    pub(super) fn defaulted(&mut self, ty: TyId) -> TyId {
        let ty = self.shallow(ty);
        let TyKind::Var(id) = self.kind(ty) else {
            return ty;
        };
        match self.var(id).map(|i| self.vars[i].kind) {
            Some(VarKind::Int) if self.closed => self.prim(Prim::I64),
            Some(VarKind::Float) if self.closed => self.prim(Prim::F64),
            Some(VarKind::Str) if self.closed => self.text_ref(Prim::Utf8),
            _ => ty,
        }
    }

    /// Records the `impl` of `trait_def` chosen for `ty` at `at`, if one
    /// covers it.
    /// Notes that the member used at `at` of the type `of` comes from a
    /// bound, if `of` is a generic parameter.
    fn record_bound_call(&mut self, at: ExprId, of: TyId) {
        let of = self.shallow(of);
        if let TyKind::Param { def, index } = self.kind(of) {
            self.b
                .table
                .bound_calls
                .insert((self.file, at), (def, index));
        }
    }

    fn record_impl(
        &mut self,
        at: ExprId,
        of: crate::types::ChosenFor,
        ty: TyId,
        trait_def: DefId,
        asked: &traits::Inst,
    ) -> Result<bool, Vec<usize>> {
        let ty = self.shallow(ty);
        let (index, inst) = match self.impl_for(ty, trait_def, asked) {
            traits::ImplFor::One(index, inst) => (index, inst),
            traits::ImplFor::Several(indices) => return Err(indices),
            traits::ImplFor::None => return Ok(false),
        };
        let def = self.b.impls.all[index].def;
        let nested = self.chosen_for(def, &inst, 0);
        self.record_chosen(at, of, def, nested);
        Ok(true)
    }

    /// True if `ty`, which bounds are about to be checked on, is known.
    /// Nothing fixing it is reported at `at`, once per variable in
    /// `needed`, since its type must then be written.
    fn is_fixed(&mut self, at: ExprId, ty: TyId, needed: &mut Vec<TyId>) -> bool {
        match self.known(ty) {
            Known::Is(_) => true,
            Known::Unbound(var) => {
                if !needed.contains(&var) {
                    needed.push(var);
                    self.b.errors.push(AirError::TypeNeeded {
                        file: self.file,
                        span: self.span(at),
                    });
                }
                false
            }
            Known::Pending | Known::Reported => false,
        }
    }

    /// Reports a trait member used on a type that no `impl` covers, when
    /// nothing else (a bound, a `dyn` type, a built-in rule) gives it the
    /// trait either.
    fn check_implemented(
        &mut self,
        at: ExprId,
        ty: TyId,
        trait_def: DefId,
        asked: &traits::Inst,
        needed: &mut Vec<TyId>,
    ) {
        if !self.is_fixed(at, ty, needed) || matches!(self.kind(ty), TyKind::Var(_)) {
            return;
        }
        let Some(wanted) = self.trait_as_asked(trait_def, asked) else {
            return;
        };
        if self.implementing(ty, wanted, 0).is_some() {
            return;
        }
        let shown = self.resolve(ty);
        if !self.has_error(shown) {
            let bound = self.resolve(wanted);
            self.b.errors.push(AirError::NotImplemented {
                file: self.file,
                span: self.span(at),
                ty: shown,
                bound,
            });
        }
    }

    /// Asks, once inference is done, for the `impl` of the operator trait
    /// `lang_trait` chosen for `ty` at `at`, to record it; `rhs` is the
    /// trait's parameter, for one built by a `fn` (`Add(Rhs)`). A
    /// primitive type has none to record.
    pub(super) fn want_operator(
        &mut self,
        at: ExprId,
        lang_trait: LangDecl,
        ty: TyId,
        rhs: Option<TyId>,
    ) {
        let ty = self.shallow(ty);
        if matches!(self.kind(ty), TyKind::Prim(_)) {
            return;
        }
        let Some(trait_def) = self.operator_trait(lang_trait) else {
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
        self.b.errors.push(AirError::AmbiguousMethod {
            file: self.file,
            span: self.span(expr),
            name,
            traits,
        });
    }

    /// What `ty` points to, for a method call that looks through it:
    /// `&`, `gc`, `frozen gc` and `rc`, then a `Deref` `impl`'s `Target`;
    /// an array, as a slice.
    pub(super) fn deref_step(&mut self, ty: TyId) -> Option<TyId> {
        match self.kind(ty) {
            TyKind::Ref { inner, .. }
            | TyKind::Pointer {
                kind:
                    PointerKind::Gc
                    | PointerKind::FrozenGc
                    | PointerKind::Rc
                    | PointerKind::GcRef
                    | PointerKind::FrozenGcRef,
                inner,
            } => Some(inner),
            // Last, an array as a slice, so `[N]T` gets `[]T`'s methods.
            TyKind::Array { elem, .. } => Some(self.intern(TyKind::Slice(elem))),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error | TyKind::Prim(_) => None,
            _ => {
                let deref = self.operator_trait(LangDecl::Deref)?;
                let target = self.b.program.intern("Target")?;
                self.project(ty, target, Some(deref))
            }
        }
    }

    /// `receiver.name(args)` where no `impl` gives `name` for `step`, the
    /// receiver's type or what it was reached through: a property call on
    /// an object or view (Q35.8), a wait for a type not bound yet, or a
    /// report.
    fn not_found(
        &mut self,
        expr: ExprId,
        (receiver, recv): (ExprId, TyId),
        step: TyId,
        name: Symbol,
        args: Args<'_>,
        expected: Option<TyId>,
    ) -> TyId {
        match self.known(step) {
            Known::Is(_) => {}
            Known::Unbound(var) => {
                let typed = match args {
                    Args::Written(written) => self.typed_args(written),
                    Args::Typed(typed) => typed.into(),
                    Args::Mixed(typed) => typed
                        .iter()
                        .map(|&(a, t)| (a, t.unwrap_or_else(|| self.expr(a, None))))
                        .collect(),
                };
                let span = self.span(expr);
                return self.wait(
                    span,
                    var,
                    Wait::Method {
                        expr,
                        receiver,
                        recv,
                        name,
                        args: typed,
                    },
                );
            }
            Known::Pending | Known::Reported => {
                for i in 0..args.len() {
                    self.arg(args, i, None);
                }
                return if matches!(self.known(step), Known::Pending) {
                    self.pending()
                } else {
                    self.reported()
                };
            }
        }
        // On an object or view, `o.f()` calls the property `f`, which it
        // must declare (Q35.8).
        if self.is_dynamic(step)
            && let Some(field) = self
                .fields_of(step)
                .and_then(|fields| fields.iter().find(|f| f.name == name).cloned())
        {
            let property = if field.optional {
                self.option_of(field.ty)
            } else {
                field.ty
            };
            let callee = self.shallow(property);
            return match self.kind(callee) {
                TyKind::Routine { params, ret, .. } => {
                    self.check_args(expr, &params, args, ret, expected)
                }
                _ => {
                    for i in 0..args.len() {
                        self.arg(args, i, None);
                    }
                    let resolved = self.resolve(property);
                    self.b.errors.push(AirError::NotCallable {
                        file: self.file,
                        span: self.span(expr),
                        ty: resolved,
                    });
                    self.reported()
                }
            };
        }
        for i in 0..args.len() {
            self.arg(args, i, None);
        }
        self.no_method(expr, step, name)
    }

    /// Reports that `ty` has no method `name`, unless its type isn't known.
    pub(super) fn no_method(&mut self, expr: ExprId, ty: TyId, name: Symbol) -> TyId {
        match self.known(ty) {
            Known::Is(_) => {}
            Known::Unbound(_) | Known::Pending => return self.pending(),
            Known::Reported => return self.reported(),
        }
        let resolved = self.resolve(ty);
        self.b.errors.push(AirError::NoMethod {
            file: self.file,
            span: self.span(expr),
            ty: resolved,
            name,
        });
        self.reported()
    }

    /// Checks call arguments against `params`, and gives `ret`.
    pub(super) fn check_args(
        &mut self,
        expr: ExprId,
        params: &[TyId],
        args: Args<'_>,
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
        for i in 0..args.len() {
            let param = params.get(i).copied();
            let ty = self.arg(args, i, param);
            // A field that is a `&mut` is reborrowed, not moved.
            let arg = args.expr(i);
            let shallow = self.shallow(ty);
            if matches!(self.kind(shallow), TyKind::Ref { mutable: true, .. })
                && matches!(
                    self.b.program.file(self.file).hir.expr(arg).kind,
                    cyallo_hir::hir::ExprKind::Field { .. }
                )
            {
                self.changes(arg);
            }
            found.push(ty);
        }
        self.arg_types = found;
        ret
    }

    /// `Point::new` or `Self::None`: an associated routine as a value, with
    /// its receiver as the first parameter, or a variant.
    pub(super) fn associated(&mut self, expr: ExprId, expected: Option<TyId>) -> TyId {
        self.associated_with(expr, expected, &[])
    }

    /// [`Self::associated`], with the arguments written in brackets after
    /// it, as `i32` in `Point::new::[i32]`.
    pub(super) fn associated_with(
        &mut self,
        expr: ExprId,
        expected: Option<TyId>,
        explicit: &[cyallo_hir::hir::ConstArg],
    ) -> TyId {
        let Some((base, name)) = self.path_base(expr) else {
            // Resolution found the path and its base; only a path through
            // something that isn't a type is left, which it reported.
            return self.reported();
        };
        let found = match self.chosen_member.take() {
            // The call of this path chose it by its arguments.
            Some((at, found)) if at == expr => Some(found),
            _ => {
                self.scope = self.member_scope(expr);
                let found = self.lookup(base, name);
                self.scope = None;
                self.report_ambiguous(expr, name);
                match found {
                    None => None,
                    Some(traits::Lookup::One(found)) => Some(found),
                    Some(traits::Lookup::Several(candidates)) => {
                        self.choose_value(expr, &candidates, base, expected)
                    }
                }
            }
        };
        if let Some(found) = found {
            self.record_bound_call(expr, base);
            self.b.table.resolved.insert(
                (self.file, expr),
                crate::types::Resolved {
                    def: found.def,
                    derefs: 0,
                },
            );
            let Some((receiver, params, ret)) = self.found_signature(&found, Some(expr), explicit)
            else {
                // A member with no signature is reported where it is
                // declared.
                return self.reported();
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
            && let Some((_, payload)) = variants.iter().find(|(n, _)| *n == name).copied()
        {
            if !explicit.is_empty() {
                let span = self.span(expr);
                self.b.errors.push(AirError::GenericArgumentCount {
                    file: self.file,
                    span,
                    expected: 0,
                    found: crate::program::to_index(explicit.len()),
                });
            }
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
        match self.known(base) {
            Known::Is(_) => {
                let span = self.span(expr);
                self.missing_associated(span, base, name, false);
                self.reported()
            }
            Known::Unbound(_) | Known::Pending => self.pending(),
            Known::Reported => self.reported(),
        }
    }
}

/// A call's arguments: as written, or with the types found for them while
/// the call waited for its callee's or receiver's type.
#[derive(Clone, Copy)]
pub(super) enum Args<'x> {
    /// Not checked yet.
    Written(&'x [ExprId]),
    /// Checked with nothing expected, each with its type.
    Typed(&'x [(ExprId, TyId)]),
    /// Those with a type were checked, with nothing expected, to choose
    /// the callee by.
    Mixed(&'x [(ExprId, Option<TyId>)]),
}

impl Args<'_> {
    pub(super) fn len(self) -> usize {
        match self {
            Self::Written(args) => args.len(),
            Self::Typed(args) => args.len(),
            Self::Mixed(args) => args.len(),
        }
    }

    pub(super) fn expr(self, i: usize) -> ExprId {
        match self {
            Self::Written(args) => args[i],
            Self::Typed(args) => args[i].0,
            Self::Mixed(args) => args[i].0,
        }
    }
}
