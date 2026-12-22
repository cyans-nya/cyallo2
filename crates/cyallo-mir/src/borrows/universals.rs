//! B1.7, B4.3: which universal region is known to outlive which, and
//! the ones that must outlive one they aren't known to.

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;
use std::collections::VecDeque;

use cyallo_air::program::Program;
use cyallo_hir::hir::{GenericParam, GenericParamKind, ItemKind, ParamKind};
use cyallo_lexer::{Span, Symbol};

use super::closures::{Need, Slot};
use super::regions::Regions;
use super::rty::{Key, Universal, Var};
use crate::error::{MirError, RegionName};
use crate::mir::Body;

/// Which universal region is known to outlive which (B4.3), by their
/// positions: written and implied facts, then what holds of every body:
/// each region from outside outlives `'body`, and nothing outlives
/// [`Universal::Owned`] that it doesn't outlive in turn.
pub(super) fn known_facts<A: MirAlloc>(
    universals: &[(Var, Universal)],
    facts: &[(Var, Var)],
    alloc: A,
) -> Vec<Vec<bool>> {
    let n = universals.len();
    let mut index: Map<Var, usize, A> = map_in(alloc);
    index.extend(universals.iter().enumerate().map(|(i, &(v, _))| (v, i)));
    let mut known = vec![vec![false; n]; n];
    let body = universals.iter().position(|u| u.1 == Universal::Body);
    for (i, &(_, kind)) in universals.iter().enumerate() {
        known[i][i] = true;
        match kind {
            Universal::Owned => known[i].iter_mut().for_each(|k| *k = true),
            Universal::Named(_)
            | Universal::Elided(_)
            | Universal::Captures(_)
            | Universal::Param(_)
            | Universal::Associated => {
                if let Some(b) = body {
                    known[i][b] = true;
                }
            }
            Universal::Body | Universal::Placeholder => {}
        }
    }
    for (sup, sub) in facts {
        if let (Some(&i), Some(&j)) = (index.get(sup), index.get(sub)) {
            known[i][j] = true;
        }
    }
    for k in 0..n {
        for i in 0..n {
            if known[i][k] {
                for j in 0..n {
                    if known[k][j] {
                        known[i][j] = true;
                    }
                }
            }
        }
    }
    known
}

/// B1.7: the universal regions that must outlive one they aren't known
/// to.
pub(super) struct Universals<'r, A: MirAlloc> {
    pub program: &'r Program,
    pub body: &'r Body<A>,
    pub regions: &'r Regions<A>,
    pub spans: &'r Map<(Var, Var), Span, A>,
    pub universals: &'r [(Var, Universal)],
    pub known: &'r [Vec<bool>],
    /// Where each region of a closure's capture is (B4.8).
    pub slots: &'r Map<Var, Slot, A>,
    pub count: usize,
}

impl<A: MirAlloc> Universals<'_, A> {
    /// The errors, and what a closure's body needs of its captures.
    pub fn violations(&self) -> (Vec<MirError>, Vec<Need>) {
        let mut out = Vec::new();
        let mut needs = Vec::new();
        let mut seen = Vec::new();
        for (i, &(var, longer)) in self.universals.iter().enumerate() {
            for (j, &(sub, shorter)) in self.universals.iter().enumerate() {
                if i == j || self.known[i][j] || !self.regions.values[var].contains(self.count + j)
                {
                    continue;
                }
                if let (Some(&longer), Some(&shorter)) =
                    (self.slots.get(&var), self.slots.get(&sub))
                {
                    needs.push(Need { longer, shorter });
                    continue;
                }
                let span = self.blame(var, sub).unwrap_or(self.body.span);
                if seen.contains(&span) {
                    continue;
                }
                seen.push(span);
                out.push(MirError::LifetimeTooShort {
                    file: self.body.file,
                    span,
                    longer: self.name(longer),
                    shorter: self.name(shorter),
                });
            }
        }
        self.escapes(&mut seen, &mut out);
        (out, needs)
    }

    /// Reports a routine type's own lifetime, a placeholder, that must
    /// outlive a region chosen outside the type: that region would have to
    /// be chosen for the lifetime, which is any one (B4.5).
    fn escapes(&self, seen: &mut Vec<Span>, out: &mut Vec<MirError>) {
        for &(placeholder, kind) in self.universals {
            if kind != Universal::Placeholder {
                continue;
            }
            let mut visited = vec![placeholder];
            let mut next = 0;
            while let Some(&v) = visited.get(next) {
                next += 1;
                for &held in &self.regions.outlives[v] {
                    if !visited.contains(&held) {
                        visited.push(held);
                    }
                }
            }
            // One another lifetime already reports is one mistake.
            let Some(&outside) = visited
                .iter()
                .find(|&&v| v < placeholder && !self.universals.iter().any(|&(u, _)| u == v))
            else {
                continue;
            };
            let span = self.blame(placeholder, outside).unwrap_or(self.body.span);
            if seen.contains(&span) {
                continue;
            }
            seen.push(span);
            out.push(MirError::LifetimeTooShort {
                file: self.body.file,
                span,
                longer: self.name(kind),
                shorter: self.name(kind),
            });
        }
    }

    /// The code that made `from` outlive `to`: the first spanned edge on
    /// a shortest path.
    fn blame(&self, from: Var, to: Var) -> Option<Span> {
        let mut parent: Map<Var, Var, A> = map_in(self.body.alloc());
        let mut queue = VecDeque::from([from]);
        while let Some(v) = queue.pop_front() {
            if v == to {
                break;
            }
            for &next in &self.regions.outlives[v] {
                if next != from && !parent.contains_key(&next) {
                    parent.insert(next, v);
                    queue.push_back(next);
                }
            }
        }
        let mut path = vec![to];
        let mut at = to;
        while let Some(&p) = parent.get(&at) {
            path.push(p);
            at = p;
            if p == from {
                break;
            }
        }
        path.reverse();
        path.windows(2)
            .find_map(|w| self.spans.get(&(w[0], w[1])).copied())
    }

    fn name(&self, kind: Universal) -> RegionName {
        region_name(self.program, kind)
    }
}

/// How a message names what the type `key` borrows.
fn param_name(program: &Program, key: Key) -> RegionName {
    let (def, index, constant) = match key {
        Key::Param(def, index) => (def, index, false),
        Key::ConstParam(def, index) => (def, index, true),
        Key::SelfTy => return RegionName::SelfType,
        Key::Projection(_) => unreachable!("associated types share `Universal::Associated`"),
    };
    let hir = &program.file(def.file).hir;
    let name = match hir.item(def.item).kind {
        ItemKind::Routine(r) if constant => {
            match hir.list(r.params).get(index as usize).map(|p| p.kind) {
                Some(ParamKind::Const { name, .. }) => Some(name.name),
                _ => None,
            }
        }
        ItemKind::Routine(r) => generic_name(hir.list(r.generics), index),
        ItemKind::Impl { generics, .. } => generic_name(hir.list(generics), index),
        _ => None,
    };
    let Some(name) = name else {
        unreachable!("a parameter's key names a parameter of its routine or `impl`");
    };
    RegionName::Param(program.name(name).into())
}

/// The name of the `index`-th generic parameter in `generics`.
fn generic_name(generics: &[GenericParam], index: u32) -> Option<Symbol> {
    match generics.get(index as usize)?.kind {
        GenericParamKind::Type { name, .. } => Some(name.name),
        GenericParamKind::Lifetime { .. } => None,
    }
}

/// How a message names a universal region.
pub(super) fn region_name(program: &Program, kind: Universal) -> RegionName {
    match kind {
        Universal::Named(sym) => RegionName::Named(program.name(sym).into()),
        Universal::Elided(n) => RegionName::Elided(n),
        Universal::Body => RegionName::Body,
        Universal::Owned => RegionName::Owned,
        Universal::Captures(sym) => RegionName::Captured(program.name(sym).into()),
        Universal::Placeholder => RegionName::Bound,
        Universal::Param(key) => param_name(program, key),
        Universal::Associated => RegionName::Associated,
    }
}
