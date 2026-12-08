//! Routines named where a bound is met (B4.5, B4.6): a routine made a
//! value, and the `impl`s chosen for a generic routine's bounds, whose
//! headers are proven where they are chosen.

use std::collections::HashMap;

use cyallo_air::DefId;
use cyallo_air::types::{Chosen, ChosenFor};

use super::Builder;
use crate::borrows::regions::Var;
use crate::borrows::rty::{Key, Lt, RTy, RoutineRTy, Unify, Variance};
use crate::borrows::sig::{self, Mode};

impl Builder<'_, '_, '_> {
    /// B4.5: the routine `def` made a value. Each lifetime a fact of its
    /// signature names is fixed here, with that fact proven here; the
    /// others stay bound in its type.
    pub(super) fn routine_value(&mut self, def: cyallo_air::DefId, chosen: &[Chosen]) -> RTy {
        let Some(mut inst) =
            sig::instantiate(&mut self.layouts, &mut self.g, def, Mode::Value, None)
        else {
            return RTy::None;
        };
        let mut facts = inst.written;
        // B4.6: a parameter whose bound an `impl` met here is that `impl`'s
        // self type, its lifetimes fixed here and its header proven here.
        let mut chosen_vars = Vec::new();
        for c in chosen {
            let Some(&var) = inst.keyed.get(&key(def, c.of)) else {
                continue;
            };
            let Some(rty) = self.chosen_layout(c.impl_def, &c.nested, &mut facts) else {
                continue;
            };
            // What no `impl` here tells, one opaque variable per parameter.
            let mut opaque: HashMap<Option<Key>, Var> = HashMap::new();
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
        let mut bound: HashMap<Var, u32> = HashMap::new();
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
        }))
    }

    /// B4.6: the `impl` `chosen` met a bound where its self type is
    /// `given`. What its header writes and what its self type implies,
    /// with the lifetimes `given` has, are proven here, and so are those
    /// of the `impl`s that met its own bounds.
    pub(super) fn chosen_impl(&mut self, chosen: &Chosen, given: &RTy) {
        let mut facts = Vec::new();
        let Some(rty) = self.chosen_layout(chosen.impl_def, &chosen.nested, &mut facts) else {
            return;
        };
        let mut unify = Unify::default();
        unify.unify(&mut self.g, given, &rty, Variance::Inv);
        let fill = |k: Option<Key>| {
            k.and_then(|k| unify.bindings.get(&k).cloned())
                .unwrap_or(RTy::None)
        };
        let filled = rty.fill(&fill);
        self.layouts.implied(&mut self.g, &filled, &mut facts);
        for (sup, sub) in facts {
            self.g.outlives(sup, sub);
        }
    }

    /// The self type of the `impl` `def`, its lifetimes fresh variables,
    /// with each type parameter whose bound an `impl` in `nested` met laid
    /// out as that `impl`'s, and the others holes. What each header
    /// writes is added to `facts`.
    fn chosen_layout(
        &mut self,
        def: cyallo_air::DefId,
        nested: &[Chosen],
        facts: &mut impl Extend<(Var, Var)>,
    ) -> Option<RTy> {
        let (rty, written) = sig::impl_header(&mut self.layouts, &mut self.g, def)?;
        facts.extend(written);
        let mut inner: HashMap<Key, RTy> = HashMap::new();
        for c in nested {
            let Some(r) = self.chosen_layout(c.impl_def, &c.nested, facts) else {
                continue;
            };
            match inner.get(&key(def, c.of)) {
                // Two bounds of one parameter met: one type.
                Some(first) => self.g.relate(first, &r, Variance::Inv),
                None => {
                    inner.insert(key(def, c.of), r);
                }
            }
        }
        Some(rty.fill(&|k| {
            k.and_then(|k| inner.get(&k).cloned())
                .unwrap_or(RTy::Hole(k))
        }))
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

/// True if the operator trait `trait_name`'s method takes `self` by value:
/// the arithmetic ones and `Neg`, `Not`. The comparisons, `Index` and the
/// compound assignments take it behind a reference.
pub(super) fn by_value(trait_name: &str) -> bool {
    !matches!(trait_name, "PartialEq" | "PartialOrd" | "Index") && !trait_name.ends_with(ASSIGN)
}

/// The suffix of a compound assignment's trait: `AddAssign`.
const ASSIGN: &str = "Assign";

/// `rty` with the references around it taken off.
pub(super) fn peel_refs(rty: &RTy) -> RTy {
    match rty {
        RTy::Ref { inner, .. } => peel_refs(inner),
        other => other.clone(),
    }
}
