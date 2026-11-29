//! Which declarations are referenced: those reachable from the entry
//! point. Only they get past HIR, so only their type errors are reported
//! (`docs/design_note.md`, "When errors are reported").
//!
//! An item is reached when a reached item names it. An `impl` is reached
//! when the item its self type names is, and its trait too for
//! `impl Trait for Type`: method calls can't be resolved without types, so
//! every method of such an `impl` is kept.

use std::collections::{HashSet, VecDeque};

use crate::lang::LangItems;
use crate::res::DefId;
use crate::resolve::{Reference, Resolution};

/// The items reachable from `entry`, in the order they were reached.
pub fn reachable(entry: DefId, resolution: &Resolution, lang: &LangItems) -> Vec<DefId> {
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    let mut queue = VecDeque::from([entry]);
    loop {
        while let Some(def) = queue.pop_front() {
            if !seen.insert(def) {
                continue;
            }
            order.push(def);
            for reference in resolution.references.get(&def).into_iter().flatten() {
                let next = match *reference {
                    Reference::Def(def) => Some(def),
                    Reference::Lang(item) => lang.get(item).map(|target| target.def()),
                };
                if let Some(next) = next.filter(|d| !seen.contains(d)) {
                    queue.push_back(next);
                }
            }
        }
        let impls: Vec<DefId> = resolution
            .impls
            .iter()
            .filter(|info| !seen.contains(&info.def))
            .filter(|info| info.self_def.is_some_and(|d| seen.contains(&d)))
            .filter(|info| info.trait_def.is_none_or(|d| seen.contains(&d)))
            .map(|info| info.def)
            .collect();
        if impls.is_empty() {
            return order;
        }
        queue.extend(impls);
    }
}
