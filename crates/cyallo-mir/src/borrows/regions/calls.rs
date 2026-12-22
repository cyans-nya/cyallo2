//! Constraints from closures, their captures, and calls.

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;
use cyallo_air::DefId;
use cyallo_air::types::ParamSig;

use crate::borrows::rty::Head;

use super::{
    BodyId, Builder, Callee, Capture, CaptureCx, Chosen, ChosenFor, Key, LocalName, Lt, Mode,
    Operand, Place, RTy, Receiver, SELF, Slot, Symbol, TyId, Unify, Universal, Var, Variance,
    chosen, peel_refs, sig,
};

impl<A: MirAlloc> Builder<'_, '_, '_, A> {
    /// In a closure's body, the capture `name`: laid out as its type,
    /// each region a universal region of its own, which knows what the
    /// layout implies (B4.8). A capture whose type isn't known is one
    /// region.
    pub(super) fn capture(&mut self, name: Symbol) -> RTy {
        if let Some(rty) = self.captures.get(&name) {
            return rty.clone();
        }
        let captured = self.closures.captured(self.id, name);
        let mut cx = CaptureCx { name };
        let rty = match captured {
            Some(c) if c.ty != TyId::NONE => {
                let inner = self.layouts.layout(&mut self.g, c.ty, &mut cx);
                match c.by_ref {
                    Some(mutable) => RTy::Ref {
                        region: Lt::Var(self.g.universal(Universal::Captures(name))),
                        mutable,
                        inner: Box::new(inner),
                    },
                    None => inner,
                }
            }
            _ => RTy::Opaque(self.g.universal(Universal::Captures(name))),
        };
        let vars = rty.vars();
        for (index, &var) in vars.iter().enumerate() {
            self.slots.entry(var).or_insert(Slot::Capture {
                name,
                index,
                of: vars.len(),
            });
        }
        let mut implied = Vec::new();
        self.layouts.implied(&mut self.g, &rty, &mut implied);
        self.known.extend(implied);
        self.captures.insert(name, rty.clone());
        rty
    }

    /// A closure value: what it captures outlives its capture bound.
    /// Inside, each region of a capture is a universal region of its own
    /// (B4.8); what its body needs one to outlive another is proven here,
    /// between the regions at the same places in the captures' layouts
    /// here, or all of them if those aren't laid out alike.
    pub(super) fn closure(&mut self, d: &RTy, body: BodyId, captures: &[Capture<A>]) {
        let mut held: Map<Symbol, Vec<Var>, A> = map_in(self.g.alloc.clone());
        for c in captures {
            let src = self.operand(&c.operand);
            let name = match c.name {
                LocalName::Ident(sym) => Some(sym),
                LocalName::SelfValue => self.program.intern(SELF),
                LocalName::Generated(_) => None,
            };
            if let Some(name) = name {
                held.entry(name).or_default().extend(src.vars());
            }
            match d {
                RTy::Routine(r) => {
                    if let Lt::Var(bound) = r.capture {
                        for v in src.vars() {
                            self.g.outlives(v, bound);
                        }
                    }
                }
                other => self.g.relate(&src, other, Variance::Co),
            }
        }
        let names = &self.names;
        let at = |slot: &Slot| -> Vec<Var> {
            match *slot {
                Slot::Capture { name, index, of } => {
                    let vars = held.get(&name).map_or(&[][..], Vec::as_slice);
                    if vars.len() == of {
                        vec![vars[index]]
                    } else {
                        vars.to_vec()
                    }
                }
                // A closure inside a closure knows it too, from the same
                // routine, and passes the need on.
                Slot::Lifetime(name) => names.get(&name).copied().into_iter().collect(),
            }
        };
        if let RTy::Routine(r) = d
            && let Lt::Var(leak) = r.leak
        {
            for slot in &self.closures.flows(body).leaks {
                for v in at(slot) {
                    self.g.outlives(v, leak);
                }
            }
        }
        let facts: Vec<(Vec<Var>, Vec<Var>)> = self
            .closures
            .needs(body)
            .iter()
            .map(|need| (at(&need.longer), at(&need.shorter)))
            .collect();
        for (sups, subs) in facts {
            for &sup in &sups {
                for &sub in &subs {
                    self.g.outlives(sup, sub);
                }
            }
        }
    }

    /// B4.4: a call relates its arguments and result through the
    /// callee's signature, and proves the callee's facts.
    pub(super) fn call(
        &mut self,
        callee: &Callee<A>,
        args: &[Operand<A>],
        dest: &Place<A>,
        (chosen, via): (&[Chosen], Option<(DefId, u32)>),
    ) {
        // B4.6: a trait's member, by path (`Trait::member(x)`) or by lang
        // item (`for`), whose `impl` was chosen for `Self`: that `impl`'s
        // member of the same name is what is called, where it has one.
        let name = match callee {
            Callee::Path(file, expr) => sig::path_name(self.layouts.types, (*file, *expr)),
            Callee::Routine(def) => sig::trait_member_name(self.layouts.types, *def),
            _ => None,
        };
        if let Some(name) = name
            && let Some(member) = chosen.iter().find_map(|c| {
                (c.of == ChosenFor::SelfType)
                    .then(|| sig::impl_member(self.layouts.types, c.impl_def, name))
                    .flatten()
            })
        {
            return self.call(&Callee::Routine(member), args, dest, (chosen, via));
        }
        // A member a bound gave, named by a path, has its trait's signature.
        if let Callee::Path(file, expr) = callee
            && let Some(bound) = via
            && let Some(member) = match self.layouts.types.table.resolved.get(&(*file, *expr)) {
                Some(found) => Some(found.def),
                None => name.and_then(|name| self.member_of_bound(bound, name)),
            }
        {
            let member = Callee::Routine(member);
            return self.call(&member, args, dest, (chosen, via));
        }
        let args: Vec<RTy> = args.iter().map(|a| self.operand(a)).collect();
        let d = self.place(dest);
        match callee {
            Callee::Routine(def) => {
                let Some(inst) = sig::instantiate(
                    &mut self.layouts,
                    &mut self.g,
                    *def,
                    Mode::Call,
                    Some(args.len()),
                ) else {
                    return self.worst(&args, &d);
                };
                let mut unify = Unify::new_in(self.g.alloc.clone());
                self.bind_trait(*def, &inst, args.first(), via, &mut unify);
                for (arg, param) in args.iter().zip(&inst.params) {
                    unify.unify(&mut self.g, arg, param, Variance::Co);
                }
                self.apply_constraints(*def, &inst, via, &mut unify);
                // An associated type only the result names could hold
                // anything its base does.
                let ret = inst.ret.fill(&|k| match k {
                    Some(key @ Key::Projection(_)) if !unify.bindings.contains_key(&key) => {
                        RTy::Hole(None)
                    }
                    k => RTy::Hole(k),
                });
                unify.unify(&mut self.g, &d, &ret, Variance::Contra);
                self.prove_constraints(&inst, &mut unify);
                // What only a later stage can tell (`T::Item`) holds
                // regions of the types the call is given.
                let mut env: Vec<Var> = inst.names.values().copied().collect();
                env.extend(unify.bindings.values().flat_map(RTy::vars));
                // So does an associated type the arguments give: what it
                // holds comes from its base, which isn't followed.
                let mut deferred = std::mem::take(&mut unify.deferred);
                deferred.extend(
                    unify
                        .bindings
                        .iter()
                        .filter(|(key, _)| {
                            matches!(key, Key::Projection(_)) && !self.fixed.contains(key)
                        })
                        .flat_map(|(_, rty)| rty.vars()),
                );
                self.g.may_hold(&deferred, &env);
                // B0: every fact the callee knows is proven here, its
                // `impl`'s header's among them (B4.6).
                let fill = |k: Option<crate::borrows::rty::Key>| {
                    k.and_then(|k| unify.bindings.get(&k).cloned())
                        .unwrap_or(RTy::None)
                };
                let mut facts = inst.written.clone();
                for rty in inst.params.iter().chain([&inst.ret]).chain(&inst.self_rty) {
                    let filled = rty.fill(&fill);
                    self.layouts.implied(&mut self.g, &filled, &mut facts);
                }
                for (sup, sub) in facts {
                    self.g.outlives(sup, sub);
                }
                // B4.6: each `impl` chosen here, against what it was
                // chosen for: a type parameter, or `Self`.
                let self_rty = inst.self_rty.as_ref().map(|r| r.fill(&fill));
                for c in chosen {
                    let key = chosen::key(*def, c.of);
                    let given = unify.bindings.get(&key).or(match key {
                        Key::SelfTy => self_rty.as_ref(),
                        _ => None,
                    });
                    if let Some(given) = given {
                        let asked: Vec<sig::Bound> = inst
                            .bounds
                            .iter()
                            .filter(|b| b.key == key)
                            .map(|b| b.filled(&unify.bindings))
                            .collect();
                        let asked: Vec<&sig::Bound> = asked.iter().collect();
                        self.chosen_impl(c, given, &asked);
                    }
                }
            }
            Callee::Value(op) => match self.operand(op) {
                RTy::Routine(r) if r.params.len() == args.len() => {
                    let inst = self.g.instantiate(&r, false);
                    for (arg, param) in args.iter().zip(&inst.params) {
                        self.g.relate(arg, param, Variance::Co);
                    }
                    self.g.relate(&inst.ret, &d, Variance::Co);
                    // A declared type's result holds only what it names;
                    // another's may hold what the routine captured (B4.5).
                    if let Lt::Var(c) = inst.capture
                        && !r.written
                    {
                        for v in inst.ret.vars() {
                            self.g.outlives(c, v);
                        }
                    }
                }
                other => {
                    let mut all = args.clone();
                    all.push(other);
                    self.worst(&all, &d);
                }
            },
            Callee::Prop { object, .. } => {
                let mut all = args.clone();
                all.push(self.operand(object));
                self.worst(&all, &d);
            }
            Callee::Operator(operator) => {
                self.worst(&args, &d);
                // B4.6: an operator's `impl` is chosen for its receiver's
                // type, taken by value or behind a reference.
                // As for an argument, the value may be seen at a subtype.
                if let Some(receiver) = args.first() {
                    let receiver = if operator.receiver() == Receiver::Value {
                        receiver.clone()
                    } else {
                        peel_refs(receiver)
                    };
                    let given = self.g.fresh_copy(&receiver);
                    self.g.relate(&receiver, &given, Variance::Co);
                    for c in chosen {
                        self.chosen_impl(c, &given, &[]);
                    }
                }
            }
            _ => self.worst(&args, &d),
        }
    }

    /// B4.4: for a trait's member `def`, its trait's parameters are the
    /// arguments of the trait it is called through: the receiver's, a trait
    /// object, or else the bound `via` of this body's generic parameter.
    fn bind_trait(
        &mut self,
        def: DefId,
        inst: &sig::Instance<A>,
        receiver: Option<&RTy>,
        via: Option<(DefId, u32)>,
        unify: &mut Unify<A>,
    ) {
        let table = self.layouts.types.table;
        let Some(&trait_def) = table.member_traits.get(&def) else {
            return;
        };
        let object = receiver.map(peel_refs).and_then(|r| match r {
            RTy::Node {
                head: Head::Dyn,
                parts,
            } => parts.into_iter().find_map(|(_, part)| match part {
                RTy::Node {
                    head: Head::Trait(t),
                    parts,
                } if t == trait_def => Some(parts.into_iter().map(|(_, a)| a).collect()),
                _ => None,
            }),
            _ => None,
        });
        let args: Option<Vec<RTy>> = object.or_else(|| {
            let (owner, index) = via?;
            let key = Key::Param(owner, index);
            self.bounds
                .iter()
                .find(|b| b.key == key && b.trait_def == trait_def)
                .map(|b| b.args.clone())
        });
        if let Some(args) = args {
            self.bind_args(trait_def, inst, args, unify);
        }
    }

    /// Puts `args` for the parameters of the trait-building `fn`
    /// `trait_def` in the signature `inst`.
    pub(super) fn bind_args(
        &mut self,
        trait_def: DefId,
        inst: &sig::Instance<A>,
        args: Vec<RTy>,
        unify: &mut Unify<A>,
    ) {
        let Some(sig) = self.layouts.types.table.routines.get(&trait_def) else {
            return;
        };
        for (index, (param, arg)) in sig.params.iter().zip(args).enumerate() {
            match (param, arg) {
                (ParamSig::Lifetime(name), RTy::Lifetime(Lt::Var(v))) => {
                    if let Some(&own) = inst.names.get(name) {
                        self.g.equate(own, v);
                    }
                }
                (_, arg) => {
                    let key = Key::ConstParam(trait_def, index as u32);
                    match unify.bindings.get(&key) {
                        Some(known) => self.g.relate(known, &arg, Variance::Inv),
                        None => {
                            unify.bindings.insert(key, arg);
                        }
                    }
                }
            }
        }
    }

    /// A call whose callee's signature isn't known, at its worst: the
    /// result may hold anything any argument holds, and a `&mut` argument
    /// may come to hold, and give, anything any other one holds.
    pub(super) fn worst(&mut self, args: &[RTy], dest: &RTy) {
        let dest_vars = dest.vars();
        for arg in args {
            for v in arg.vars() {
                for &d in &dest_vars {
                    self.g.may_flow(v, d);
                }
            }
        }
        for (i, store) in args.iter().enumerate() {
            let RTy::Ref {
                mutable: true,
                inner,
                ..
            } = store
            else {
                continue;
            };
            let targets = inner.vars();
            for (j, other) in args.iter().enumerate() {
                if i != j {
                    self.g.may_hold(&targets, &other.vars());
                }
            }
        }
    }
}
