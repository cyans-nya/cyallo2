//! Routines named where a bound is met (B4.5, B4.6): a routine made a
//! value, and the `impl`s chosen for a generic routine's bounds, whose
//! headers are proven where they are chosen.

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;

use cyallo_air::DefId;
use cyallo_air::types::{Chosen, ChosenFor};
use cyallo_lexer::Symbol;

use super::Builder;
use crate::borrows::regions::Var;
use crate::borrows::rty::{Key, Lt, RTy, RoutineRTy, Unify, Variance};
use crate::borrows::sig::{self, Bound, Mode};

impl<A: MirAlloc> Builder<'_, '_, '_, A> {
    /// B4.5: the routine `def` made a value. Each lifetime a fact of its
    /// signature names is fixed here, with that fact proven here; the
    /// others stay bound in its type.
    pub(super) fn routine_value(&mut self, def: cyallo_air::DefId, chosen: &[Chosen]) -> RTy {
        let Some(mut inst) =
            sig::instantiate(&mut self.layouts, &mut self.g, def, Mode::Value, None)
        else {
            return RTy::None;
        };
        // A trait's member made a value from a bound: its trait's arguments
        // are those of each bound here that names the trait.
        if let Some(&trait_def) = self.layouts.types.table.member_traits.get(&def) {
            let args: Vec<Vec<RTy>> = self
                .bounds
                .iter()
                .filter(|b| b.trait_def == trait_def)
                .map(|b| b.args.clone())
                .collect();
            let mut unify = Unify::new_in(self.g.alloc.clone());
            for args in args {
                self.bind_args(trait_def, &inst, args, &mut unify);
            }
            for (key, rty) in unify.bindings {
                let Some(&var) = inst.keyed.get(&key) else {
                    continue;
                };
                inst.params = inst.params.iter().map(|p| p.put(var, &rty)).collect();
                inst.ret = inst.ret.put(var, &rty);
            }
        }
        let mut facts = std::mem::take(&mut inst.written);
        // B4.6: a parameter whose bound an `impl` met here is that `impl`'s
        // self type, its lifetimes fixed here and its header proven here.
        let mut chosen_vars = Vec::new();
        for c in chosen {
            let Some(&var) = inst.keyed.get(&key(def, c.of)) else {
                continue;
            };
            let chosen_key = key(def, c.of);
            let asked: Vec<&Bound> = inst.bounds.iter().filter(|b| b.key == chosen_key).collect();
            let Some((rty, _)) = self.chosen_layout(c.impl_def, &c.nested, &asked, &mut facts)
            else {
                continue;
            };
            // What no `impl` here tells, one opaque variable per parameter.
            let mut opaque: Map<Option<Key>, Var, A> = map_in(self.g.alloc.clone());
            for k in rty.holes() {
                opaque.entry(k).or_insert_with(|| self.g.fresh());
            }
            let rty = rty.fill(&|k| opaque.get(&k).map_or(RTy::None, |&v| RTy::Opaque(v)));
            chosen_vars.extend(rty.vars());
            inst.params = inst.params.iter().map(|p| p.put(var, &rty)).collect();
            inst.ret = inst.ret.put(var, &rty);
        }
        for rty in inst.params.iter().chain([&inst.ret]).chain(&inst.self_rty) {
            self.layouts.implied(&mut self.g, rty, &mut facts);
        }
        let fixed: Vec<Var> = facts
            .iter()
            .filter(|(a, b)| a != b)
            .flat_map(|&(a, b)| [a, b])
            .chain(chosen_vars)
            .collect();
        for &(sup, sub) in &facts {
            self.g.outlives(sup, sub);
        }
        let mut bound: Map<Var, u32, A> = map_in(self.g.alloc.clone());
        let mut bind = |lt: Lt| match lt {
            Lt::Var(v) if !fixed.contains(&v) => {
                let next = bound.len() as u32;
                Lt::Bound(*bound.entry(v).or_insert(next))
            }
            other => other,
        };
        let params = inst.params.iter().map(|p| p.map_lt(&mut bind)).collect();
        let ret = inst.ret.map_lt(&mut bind);
        RTy::Routine(Box::new(RoutineRTy {
            capture: Lt::Var(self.g.fresh()),
            params,
            ret,
            loose: Vec::new(),
            leak: Lt::Var(self.g.fresh()),
            written: true,
        }))
    }

    /// B4.6: the `impl` `chosen` met a bound where its self type is
    /// `given`, and `bounds` are what was asked of it. What its header
    /// writes and what its self type implies, with the lifetimes those
    /// have, are proven here, and so are those of the `impl`s that met its
    /// own bounds.
    pub(super) fn chosen_impl(&mut self, chosen: &Chosen, given: &RTy, bounds: &[&Bound]) {
        let mut facts = Vec::new();
        let Some((rty, consts)) =
            self.chosen_layout(chosen.impl_def, &chosen.nested, bounds, &mut facts)
        else {
            return;
        };
        let mut unify = Unify::new_in(self.g.alloc.clone());
        unify.unify(&mut self.g, given, &rty, Variance::Inv);
        let fill = |k: Option<Key>| {
            k.and_then(|k| unify.bindings.get(&k).cloned())
                .unwrap_or(RTy::None)
        };
        let filled = rty.fill(&fill);
        self.layouts.implied(&mut self.g, &filled, &mut facts);
        // What the bound fixes is what this `impl` gives.
        for (name, wanted) in bounds.iter().flat_map(|b| &b.consts) {
            for (_, given) in consts.iter().filter(|(n, _)| n == name) {
                self.g.relate(&given.fill(&fill), wanted, Variance::Inv);
            }
        }
        for (sup, sub) in facts {
            self.g.outlives(sup, sub);
        }
    }

    /// The self type of the `impl` `def`, its lifetimes fresh variables.
    /// Its trait's arguments are those of `bounds`, the bound it met, so
    /// a parameter the two name, as `T` in `impl[T] From(T) for T`, is
    /// laid out as the bound has it. So is one whose own bound an `impl`
    /// in `nested` met; the others are holes. What each header writes is
    /// added to `facts`.
    fn chosen_layout(
        &mut self,
        def: cyallo_air::DefId,
        nested: &[Chosen],
        bounds: &[&Bound],
        facts: &mut impl Extend<(Var, Var)>,
    ) -> Option<(RTy, Vec<(Symbol, RTy)>)> {
        let mut header = sig::impl_header(&mut self.layouts, &mut self.g, def)?;
        facts.extend(header.facts);
        let mut unify = Unify::new_in(self.g.alloc.clone());
        if let Some((trait_def, params)) = &header.trait_of {
            for bound in bounds.iter().filter(|b| b.trait_def == *trait_def) {
                for (given, param) in bound.args.iter().zip(params) {
                    unify.unify(&mut self.g, given, param, Variance::Inv);
                }
            }
        }
        let mut inner = unify.bindings;
        for c in nested {
            let key = key(def, c.of);
            // What was asked of the nested `impl`, as far as this one's
            // parameters are known.
            let asked: Vec<Bound> = header
                .bounds
                .iter()
                .filter(|b| b.key == key)
                .map(|b| b.filled(&inner))
                .collect();
            let asked: Vec<&Bound> = asked.iter().collect();
            let Some((r, _)) = self.chosen_layout(c.impl_def, &c.nested, &asked, facts) else {
                continue;
            };
            match inner.get(&key) {
                // Two bounds of one parameter met: one type.
                Some(first) => self.g.relate(first, &r, Variance::Inv),
                None => {
                    inner.insert(key, r);
                }
            }
        }
        let fill = |k: Option<Key>| {
            k.and_then(|k| inner.get(&k).cloned())
                .unwrap_or(RTy::Hole(k))
        };
        for (_, value) in &mut header.consts {
            *value = value.fill(&fill);
        }
        Some((header.self_rty.fill(&fill), header.consts))
    }
}

/// The key a borrow-checked signature of `def` gives what an `impl` was
/// chosen for.
pub(super) fn key(def: DefId, of: ChosenFor) -> Key {
    match of {
        ChosenFor::Param(index) => Key::Param(def, index),
        ChosenFor::SelfType => Key::SelfTy,
    }
}

/// `rty` with the references around it taken off.
pub(super) fn peel_refs(rty: &RTy) -> RTy {
    match rty {
        RTy::Ref { inner, .. } => peel_refs(inner),
        other => other.clone(),
    }
}
