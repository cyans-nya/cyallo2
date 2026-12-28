//! Finding a trait member for a call, and settling which `impl` answers it.

use super::{
    Candidate, Candidates, Checker, DefId, ExprId, Found, ImplEntry, ImplFor, Inst, ItemId,
    ItemKind, Lookup, ParamSig, Symbol, TraitCall, TyArg, TyId, TyKind, VarKind,
};
use crate::AirError;
use crate::types::Span;
use cyallo_hir::LangDecl;
use cyallo_hir::hir::ConstArg;

impl Checker<'_, '_, '_> {
    /// The method or associated routine `name` for a value of type `ty`:
    /// its own first, then from traits it implements, then from a generic
    /// parameter's bounds.
    pub(in crate::types::check) fn lookup(&mut self, ty: TyId, name: Symbol) -> Option<Lookup> {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Param { def, index } => {
                let bounds = self.bounds_of(def, index);
                return self.lookup_in_bounds(bounds.as_slice(), ty, name);
            }
            TyKind::SelfTy(_) => {
                // Inside a trait's default method: the trait's members.
                let trait_def = self.trait_def?;
                let bound = self.intern(TyKind::Named(trait_def));
                return self.lookup_in_bounds(&[bound], ty, name);
            }
            TyKind::Dyn(bounds, _) => return self.lookup_in_bounds(&bounds, ty, name),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error => return None,
            _ => {}
        }
        let candidates = self.candidates(ty);
        // Inherent `impl`s first (Q35.5); then those of traits in scope,
        // where two traits giving the name is ambiguous.
        let scope = self.scope.clone();
        let traits = self.traits_giving(ty, name, &candidates, scope.as_deref());
        if traits.len() > 1 {
            self.ambiguous = traits;
        }
        for pass in [true, false] {
            // Those of one trait that declare the member, or leave it to
            // the trait's default. Inherent ones are taken one at a time.
            let mut found: Vec<(usize, DefId)> = Vec::new();
            let mut of: Option<DefId> = None;
            for index in candidates.iter() {
                let entry = self.b.impls.all[index].clone();
                if entry.trait_def.is_none() != pass
                    || of.is_some_and(|t| entry.trait_def != Some(t))
                {
                    continue;
                }
                if let (Some(t), Some(scope)) = (entry.trait_def, scope.as_deref())
                    && !scope.contains(&t)
                {
                    continue;
                }
                let member = match (self.member_named(&entry, name), entry.trait_def) {
                    (Some(item), _) => DefId {
                        file: entry.def.file,
                        item,
                    },
                    (None, Some(t)) => match self.trait_member(t, name) {
                        Some(default) => default,
                        None => continue,
                    },
                    (None, None) => continue,
                };
                let mut matched = false;
                self.probe(|c| {
                    matched = c.match_impl(&entry, ty, None, &mut Inst::default(), 0);
                    false
                });
                if !matched {
                    continue;
                }
                of = entry.trait_def;
                found.push((index, member));
                if pass {
                    break;
                }
            }
            let mut found = found
                .into_iter()
                .map(|(index, member)| Candidate::Impl { index, member })
                .chain(self.widening(ty, of, name));
            let Some(first) = found.next() else { continue };
            return match found.next() {
                None => self.found(first, ty).map(Lookup::One),
                Some(second) => Some(Lookup::Several(
                    [first, second].into_iter().chain(found).collect(),
                )),
            };
        }
        // A primitive's built-in traits give no routines here.
        None
    }

    /// The built-in `From` for a number type `ty`, if `trait_def` is `From`
    /// and `name` its member.
    fn widening(&mut self, ty: TyId, trait_def: Option<DefId>, name: Symbol) -> Option<Candidate> {
        let trait_def = trait_def.filter(|&t| self.cx.lang.decl(LangDecl::From) == Some(t))?;
        if !matches!(self.kind(ty), TyKind::Prim(_) | TyKind::Ranged(_)) {
            return None;
        }
        let member = self.trait_member(trait_def, name)?;
        Some(Candidate::Widens { trait_def, member })
    }

    /// The traits in `scope` (all, if `None`) whose `impl` for `ty` gives
    /// `name`, when no inherent `impl` does. Nothing stays bound.
    pub(super) fn traits_giving(
        &mut self,
        ty: TyId,
        name: Symbol,
        candidates: &Candidates,
        scope: Option<&[DefId]>,
    ) -> Vec<DefId> {
        let mut found: Vec<DefId> = Vec::new();
        let mut inherent = false;
        for index in candidates.iter() {
            let entry = self.b.impls.all[index].clone();
            let gives = self.member_named(&entry, name).is_some()
                || entry
                    .trait_def
                    .is_some_and(|t| self.trait_member(t, name).is_some());
            if !gives {
                continue;
            }
            if let (Some(t), Some(scope)) = (entry.trait_def, scope)
                && !scope.contains(&t)
            {
                continue;
            }
            let mut matched = false;
            self.probe(|c| {
                let mut inst = Inst::default();
                matched = c.match_impl(&entry, ty, None, &mut inst, 0);
                false
            });
            if !matched {
                continue;
            }
            match entry.trait_def {
                None => inherent = true,
                Some(t) if !found.contains(&t) => found.push(t),
                Some(_) => {}
            }
        }
        if inherent { Vec::new() } else { found }
    }

    /// For a trait built by a `fn`, `From(T)` in `impl From(T) for ..`:
    /// binds the `fn`'s parameters to the arguments written, for the
    /// trait's own members.
    pub(super) fn bind_trait_args(&mut self, written: TyId, trait_def: DefId, inst: &mut Inst) {
        let written = self.inst(written, inst);
        if let TyKind::Apply { args, .. } = self.kind(written) {
            for (i, arg) in args.iter().enumerate() {
                if let TyArg::Ty(t) = *arg {
                    inst.const_params
                        .insert((trait_def, crate::program::to_index(i)), t);
                }
            }
        }
    }

    /// A member of a generic parameter's bound, or of a `dyn` type's
    /// traits, with `Self` the type at hand. A bound's supertraits count,
    /// and two traits declaring the name is ambiguous, as for a concrete
    /// type (Q35.5): the traits are left in `ambiguous` to be reported.
    pub(super) fn lookup_in_bounds(
        &mut self,
        bounds: &[TyId],
        ty: TyId,
        name: Symbol,
    ) -> Option<Lookup> {
        // Every way the first trait that has the member is named.
        let mut found: Vec<Candidate> = Vec::new();
        let mut named: Vec<TyId> = Vec::new();
        for &bound in bounds {
            for &written in self.bound_traits(bound).iter() {
                let supers = self.b.supertraits(written);
                for at in std::iter::once(written).chain(supers.iter().copied()) {
                    let Some(trait_def) = self.trait_def_of(at) else {
                        continue;
                    };
                    let Some(member) = self.trait_member(trait_def, name) else {
                        continue;
                    };
                    if !self.ambiguous.contains(&trait_def) {
                        self.ambiguous.push(trait_def);
                    }
                    if self.ambiguous.first() == Some(&trait_def) && !named.contains(&at) {
                        named.push(at);
                        found.push(Candidate::Bound {
                            written: at,
                            trait_def,
                            member,
                        });
                    }
                }
            }
        }
        if self.ambiguous.len() < 2 {
            self.ambiguous.clear();
        }
        match found[..] {
            [] => None,
            [one] => self.found(one, ty).map(Lookup::One),
            _ => Some(Lookup::Several(found)),
        }
    }

    /// The routine member `name` of the trait `def`.
    pub(in crate::types::check) fn trait_member(
        &mut self,
        def: DefId,
        name: Symbol,
    ) -> Option<DefId> {
        let (members, _) = self.b.trait_parts(def);
        let hir = &self.b.program.file(def.file).hir;
        members
            .iter()
            .copied()
            .find(|&m| matches!(hir.item(m).kind, ItemKind::Routine(r) if r.name.name == name))
            .map(|item| DefId {
                file: def.file,
                item,
            })
    }

    pub(super) fn member_named(&self, entry: &ImplEntry, name: Symbol) -> Option<ItemId> {
        let hir = &self.b.program.file(entry.def.file).hir;
        entry
            .members
            .iter()
            .copied()
            .find(|&m| matches!(hir.item(m).kind, ItemKind::Routine(r) if r.name.name == name))
    }

    /// True if an `impl` for `ty` has a `const` named `name`, whether or not
    /// it matches `ty` exactly: only to say what a missing name is.
    pub(in crate::types::check) fn has_const_member(&mut self, ty: TyId, name: Symbol) -> bool {
        let candidates = self.candidates(ty);
        candidates.iter().any(|index| {
            let entry = &self.b.impls.all[index];
            let hir = &self.b.program.file(entry.def.file).hir;
            entry.members.iter().any(
                |&m| matches!(hir.item(m).kind, ItemKind::Const { name: n, .. } if n.name == name),
            )
        })
    }

    /// Reports `base::name` at `span`, which names no variant or routine of
    /// `base`: a `const` of its `impl`s can't be a value yet, an enum lacks
    /// the variant, and anything else lacks the name. `pattern` says no
    /// routine could have been meant.
    pub(in crate::types::check) fn missing_associated(
        &mut self,
        span: Span,
        base: TyId,
        name: Symbol,
        pattern: bool,
    ) {
        let ty = self.resolve(base);
        let error = if self.has_const_member(base, name) {
            AirError::AssociatedConstValue {
                file: self.file,
                span,
            }
        } else if self.variants_of(base).is_some() {
            AirError::NoVariant {
                file: self.file,
                span,
                ty,
                name,
            }
        } else if pattern {
            AirError::NoAssociated {
                file: self.file,
                span,
                ty,
                name,
            }
        } else {
            AirError::NoMethod {
                file: self.file,
                span,
                ty,
                name,
            }
        };
        self.b.errors.push(error);
    }

    /// The parameter types, the receiver's (if the routine takes `self`),
    /// and the return type of the routine `found` names, with its
    /// substitution and fresh variables for its own generic parameters.
    /// `found`'s receiver, parameters and result. Used at `at`, the `impl`
    /// it was found in and the bounds of its own generic parameters are
    /// checked and recorded there once inference is done (B4.6).
    /// `explicit` are the arguments written in its brackets, as `i32` in
    /// `p.parse::[i32]()`, checked against its generic parameters.
    pub(in crate::types::check) fn found_signature(
        &mut self,
        found: &Found,
        at: Option<ExprId>,
        explicit: &[ConstArg],
    ) -> Option<(Option<TyId>, Vec<TyId>, TyId)> {
        let sig = self.b.table.routines.get(&found.def)?.clone();
        let mut inst = found.inst.clone();
        self.fresh_generics(found.def, &mut inst);
        if let Some(at) = at {
            self.want_found(at, found, &inst, &sig);
            self.note_generic_args(at, sig.generics.len(), |i| {
                inst.params.get(&(found.def, i)).copied()
            });
        }
        if !explicit.is_empty() {
            if explicit.len() != sig.generics.len()
                && let Some(at) = at
            {
                let span = self.span(at);
                self.b.errors.push(AirError::GenericArgumentCount {
                    file: self.file,
                    span,
                    expected: crate::program::to_index(sig.generics.len()),
                    found: crate::program::to_index(explicit.len()),
                });
            }
            let fresh = (0..sig.generics.len())
                .filter_map(|i| {
                    let i = crate::program::to_index(i);
                    inst.params.get(&(found.def, i)).map(|&var| (i, var))
                })
                .collect();
            self.explicit_args(&sig, explicit, &fresh, found.def);
        }
        let self_ty = inst.self_ty;
        let mut receiver = None;
        let mut params = Vec::new();
        for p in &sig.params {
            match p {
                ParamSig::SelfShort(mode) => {
                    let s = self_ty.unwrap_or_else(|| self.fresh(VarKind::Any));
                    receiver = Some(self.receiver_type(*mode, s));
                }
                ParamSig::SelfTyped(t) => receiver = Some(self.inst(*t, &inst)),
                ParamSig::Value(t) => params.push(self.inst(*t, &inst)),
                ParamSig::Const { ty, .. } => params.push(self.inst(*ty, &inst)),
                ParamSig::Lifetime(_) => {}
            }
        }
        let ret = self.inst(sig.ret, &inst);
        Some((receiver, params, ret))
    }

    /// What a member found by lookup and used at `at` wants: the `impl` it
    /// was found in, and its own generic parameters' bounds.
    pub(super) fn want_found(
        &mut self,
        at: ExprId,
        found: &Found,
        inst: &Inst,
        sig: &crate::types::RoutineSig,
    ) {
        if let Some(index) = found.inst.impl_index {
            self.bound_checks.push(crate::types::check::BoundCheck {
                expr: at,
                of: crate::types::ChosenFor::SelfType,
                ty: inst.self_ty.unwrap_or(TyId::NONE),
                wanted: crate::types::check::Wanted::Known {
                    index,
                    inst: inst.clone(),
                },
            });
        }
        for (i, g) in sig.generics.iter().enumerate() {
            let &crate::types::GenericSig::Type {
                is_type: true,
                bound,
                name,
            } = g
            else {
                continue;
            };
            let index = crate::program::to_index(i);
            let Some(&var) = inst.params.get(&(found.def, index)) else {
                continue;
            };
            let bound = bound.map(|b| self.inst(b, inst));
            self.bound_checks.push(crate::types::check::BoundCheck {
                expr: at,
                of: crate::types::ChosenFor::Param(index),
                ty: var,
                wanted: crate::types::check::Wanted::Bound { bound, param: name },
            });
        }
    }

    /// A call of a trait member, as `Try::branch(x)`: `Self` and the trait's
    /// parameters come from the arguments, then the `impl` found refines the
    /// result. The arguments are checked in this small frame, since `?`
    /// nests through here once per level.
    pub(in crate::types::check) fn trait_member_call(
        &mut self,
        expr: ExprId,
        trait_def: DefId,
        member: DefId,
        args: &[ExprId],
        expected: Option<TyId>,
    ) -> TyId {
        let Some(call) = self.trait_call_start(trait_def, member) else {
            // A member with no signature: its item reported why.
            return self.reported();
        };
        self.want_self_impl(expr, trait_def, &call);
        if let Some(e) = expected {
            self.coerces(call.ret, e);
        }
        if call.params.len() != args.len() {
            self.b.errors.push(crate::error::AirError::ArgumentCount {
                file: self.file,
                span: self.span(expr),
                expected: crate::program::to_index(call.params.len()),
                found: crate::program::to_index(args.len()),
            });
        }
        let mut typed = Vec::with_capacity(args.len());
        for (i, &arg) in args.iter().enumerate() {
            match call.params.get(i) {
                Some(&p) => {
                    // The receiver may be a value where `&self` is taken.
                    let found = self.expr(arg, Some(p));
                    let span = self.span(arg);
                    self.coercing = Some(arg);
                    self.coerce(found, p, span);
                    // A reported argument says nothing about its type, so
                    // nothing waiting on it is reported again.
                    if self.holds_problem(found) {
                        self.poison_vars(p);
                    }
                    typed.push((arg, found, p));
                }
                None => {
                    self.expr(arg, None);
                }
            }
        }
        if self.pure.is_some() {
            let kind = self
                .b
                .table
                .routines
                .get(&member)
                .map_or(crate::types::RoutineKind::Fn, |s| s.kind);
            self.note_call(expr, None, kind, Some(member), &typed);
        }
        let ret = call.ret;
        self.trait_call_finish(trait_def, member, &call);
        // What a reported `Self` gives, as its `Self::Item`, is reported too.
        if self.holds_problem(call.self_var) {
            self.poison_vars(ret);
        }
        ret
    }

    /// B4.6: the `impl` chosen for `Self` at `expr`, once it is known.
    /// Kept out of [`Self::trait_member_call`], which recurses.
    #[inline(never)]
    pub(super) fn want_self_impl(&mut self, expr: ExprId, trait_def: DefId, call: &TraitCall) {
        self.bound_checks.push(crate::types::check::BoundCheck {
            expr,
            of: crate::types::ChosenFor::SelfType,
            ty: call.self_var,
            wanted: crate::types::check::Wanted::Called {
                trait_def,
                asked: call.inst.clone(),
            },
        });
    }

    /// The member's signature with `Self` and the trait's parameters as
    /// fresh variables.
    #[inline(never)]
    pub(super) fn trait_call_start(
        &mut self,
        trait_def: DefId,
        member: DefId,
    ) -> Option<Box<TraitCall>> {
        let self_var = self.fresh(VarKind::Any);
        let mut inst = Inst {
            self_ty: Some(self_var),
            trait_def: Some(trait_def),
            ..Inst::default()
        };
        // A trait built by a `fn`: its parameters are not known yet.
        if let ItemKind::Routine(r) = self
            .b
            .program
            .file(trait_def.file)
            .hir
            .item(trait_def.item)
            .kind
        {
            let n = self.b.program.file(trait_def.file).hir.list(r.params).len();
            for i in 0..n {
                let v = self.fresh(VarKind::Any);
                inst.const_params
                    .insert((trait_def, crate::program::to_index(i)), v);
            }
        }
        let found = Found { def: member, inst };
        let (receiver, params, ret) = self.found_signature(&found, None, &[])?;
        let params = receiver.into_iter().chain(params).collect();
        Some(Box::new(TraitCall {
            self_var,
            inst: found.inst,
            params,
            ret,
        }))
    }

    /// Now `Self` is known: the `impl`'s own signature, where it has the
    /// member, says more (its associated `const`s are concrete). For a
    /// `Self` and trait arguments with no variable left, as `?` mostly
    /// makes, the answer is kept for every body.
    #[inline(never)]
    pub(super) fn trait_call_finish(&mut self, trait_def: DefId, member: DefId, call: &TraitCall) {
        let s = self.shallow(call.self_var);
        let key = match (self.settled(s), self.trait_as_asked(trait_def, &call.inst)) {
            (Some(s), Some(asked)) => self.settled(asked).map(|asked| (member, s, asked)),
            _ => None,
        };
        if let Some(key) = key
            && let Some(&cached) = self.b.trait_calls.get(&key)
        {
            if let Some(ret) = cached {
                self.unify(call.ret, ret);
            }
            return;
        }
        let found = self.impl_ret(trait_def, member, s, &call.inst);
        if let Some(ret) = found {
            self.unify(call.ret, ret);
        }
        if let Some(key) = key {
            match found {
                None => {
                    self.b.trait_calls.insert(key, None);
                }
                Some(ret) => {
                    if let Some(ret) = self.settled(ret) {
                        self.b.trait_calls.insert(key, Some(ret));
                    }
                }
            }
        }
    }

    /// What the `impl` of `trait_def` for `s` says `member` gives.
    pub(super) fn impl_ret(
        &mut self,
        trait_def: DefId,
        member: DefId,
        s: TyId,
        asked: &Inst,
    ) -> Option<TyId> {
        let ItemKind::Routine(r) = self.b.program.file(member.file).hir.item(member.item).kind
        else {
            return None;
        };
        let name = r.name.name;
        // Several is reported where the call's `impl` is asked for again,
        // once inference is over.
        let ImplFor::One(index, mut inst) = self.impl_for(s, trait_def, asked) else {
            return None;
        };
        let entry = self.b.impls.all[index].clone();
        inst.trait_def = Some(trait_def);
        let def = match self.member_named(&entry, name) {
            Some(item) => DefId {
                file: entry.def.file,
                item,
            },
            None => member,
        };
        let (_, _, ret) = self.found_signature(&Found { def, inst }, None, &[])?;
        Some(ret)
    }

    /// `ty` with its bound variables put in, if no unbound one is left.
    pub(super) fn settled(&mut self, ty: TyId) -> Option<TyId> {
        let mut unbound = false;
        let out = self.settle(ty, &mut unbound, 0);
        (!unbound).then_some(out)
    }

    pub(super) fn settle(&mut self, ty: TyId, unbound: &mut bool, depth: u32) -> TyId {
        if !self.b.table.has_var(ty) {
            return ty;
        }
        if depth > crate::types::MAX_NESTING {
            *unbound = true;
            return ty;
        }
        if let TyKind::Var(id) = self.kind(ty) {
            return match self.var(id).and_then(|i| self.vars[i].bound) {
                Some(bound) => self.settle(bound, unbound, depth + 1),
                None => {
                    *unbound = true;
                    ty
                }
            };
        }
        self.map(ty, &mut |c, t| Some(c.settle(t, unbound, depth + 1)))
    }

    /// The trait as this call asks for it: `FromResidual(R)` with `R` the
    /// call's variable.
    pub(in crate::types::check) fn trait_as_asked(
        &mut self,
        trait_def: DefId,
        inst: &Inst,
    ) -> Option<TyId> {
        match self
            .b
            .program
            .file(trait_def.file)
            .hir
            .item(trait_def.item)
            .kind
        {
            ItemKind::Routine(r) => {
                let n = self.b.program.file(trait_def.file).hir.list(r.params).len();
                let args = (0..n)
                    .map(|i| {
                        let v = inst
                            .const_params
                            .get(&(trait_def, crate::program::to_index(i)))
                            .copied()
                            .unwrap_or_else(|| self.intern(TyKind::Unknown));
                        TyArg::Ty(v)
                    })
                    .collect();
                Some(self.intern(TyKind::Apply {
                    def: trait_def,
                    args,
                }))
            }
            _ => Some(self.intern(TyKind::Named(trait_def))),
        }
    }
}
