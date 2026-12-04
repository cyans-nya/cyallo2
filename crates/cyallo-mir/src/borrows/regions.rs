//! Regions in a body (B1): their variables, what relates them, and the
//! points each holds once solved.
//!
//! **Variables.** B1.1 asks for one variable per reference in a local's
//! type. MIR doesn't type every temporary yet (an automatic `&self` has no
//! type), so step 1 gives each local at most two: `outer`, the region of
//! the reference the local is, if it is one, and `inner`, every region in
//! what it holds or points to, merged. Merging only adds constraints, so
//! it rejects more than B1.1 would, never less. A temporary with no type
//! is a reference if it is set by `&` or from a reference.
//!
//! **Points.** A region is a set of points, plus [`END`](Regions::end),
//! which stands for the time after the body. A local's variables hold each
//! point where it is live (B1.3); an argument's and the return value's
//! hold every point and the end (B1.7, step 1).

use std::collections::HashMap;

use cyallo_air::types::{ParamSig, Region, TyId, TyKind};
use cyallo_hir::hir::SelfMode;

use super::bits::BitSet;
use super::types::TypeFacts;
use super::{At, Points, index_locals, operand_place, rvalue_operands};
use crate::mir::{
    Body, Callee, LocalId, LocalKind, Operand, Place, Projection, Rvalue, StatementKind,
    TerminatorKind,
};
use crate::ty::place_ty;

/// A region variable.
pub(super) type Var = usize;

/// The region variables of one local.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LocalRegions {
    /// The region of the reference the local is.
    pub outer: Option<Var>,
    /// Every region in what it holds or points to.
    pub inner: Option<Var>,
    /// `Some(mutable)` if the local is a reference.
    pub reference: Option<bool>,
    /// True if what it holds can be written through (B4.7), so values
    /// flowing in and out keep exactly its regions.
    pub invariant: bool,
}

/// The regions of a value, to relate them to another's (B1.2).
#[derive(Clone, Debug, Default)]
struct Val {
    outer: Option<Var>,
    inner: Vec<Var>,
    /// `Some(mutable)` for a whole reference: a local that is one, or a
    /// `&` just made.
    reference: Option<bool>,
    invariant: bool,
}

impl Val {
    fn all(&self) -> Vec<Var> {
        self.outer.iter().chain(&self.inner).copied().collect()
    }

    fn join(&mut self, other: Self) {
        self.inner.extend(other.all());
        self.invariant |= other.invariant;
        self.reference = None;
        self.outer = None;
    }

    /// Everything in one list, as a value that isn't a whole reference.
    fn merged(mut self) -> Self {
        self.inner = self.all();
        self.outer = None;
        self.reference = None;
        self
    }
}

/// Liveness (B1.3): the locals live as each point begins, and the locals
/// each point uses.
pub(super) struct Liveness {
    pub live_in: Vec<BitSet>,
    pub uses: Vec<Vec<LocalId>>,
}

/// The solved regions of a body.
pub(super) struct Regions {
    pub locals: Vec<LocalRegions>,
    /// The region of each `&`, by its point.
    pub borrows: HashMap<usize, Var>,
    /// Each variable's points, and [`Regions::end`] for the time after.
    pub values: Vec<BitSet>,
    /// For each variable, the ones it must outlive.
    pub outlives: Vec<Vec<Var>>,
    pub liveness: Liveness,
}

impl Regions {
    /// True if `var` holds `point`.
    pub fn contains(&self, var: Var, point: usize) -> bool {
        self.values[var].contains(point)
    }

    /// The variables `var` must outlive, at any depth, `var` included:
    /// the ones whose points it holds.
    pub fn outlived_by(&self, var: Var) -> Vec<Var> {
        let mut seen = vec![false; self.values.len()];
        let mut stack = vec![var];
        let mut out = Vec::new();
        while let Some(v) = stack.pop() {
            if std::mem::replace(&mut seen[v], true) {
                continue;
            }
            out.push(v);
            stack.extend(&self.outlives[v]);
        }
        out
    }
}

/// Gives every local its region variables, relates them, and solves.
pub(super) fn solve(body: &Body, points: &Points, facts: &mut TypeFacts<'_>) -> Regions {
    let mut builder = Builder {
        body,
        facts,
        locals: Vec::new(),
        vars: 0,
        edges: Vec::new(),
        borrows: HashMap::new(),
    };
    builder.shapes();
    builder.constraints(points);
    let liveness = liveness(body, points, builder.facts, &builder.locals);

    let end = points.count();
    let bound = end + 1;
    let mut values = vec![BitSet::new(bound); builder.vars];
    for (local, regions) in builder.locals.iter().enumerate() {
        let vars = regions.outer.into_iter().chain(regions.inner);
        let kind = body.locals[local].kind;
        if matches!(kind, LocalKind::Arg | LocalKind::Return) {
            // From outside the body: every point, and after (B1.7).
            for var in vars {
                values[var].fill(bound);
            }
            continue;
        }
        for var in vars {
            for (point, live) in liveness.live_in.iter().enumerate() {
                if live.contains(local) {
                    values[var].insert(point);
                }
            }
        }
    }
    let mut outlives = vec![Vec::new(); builder.vars];
    let mut outlived = vec![Vec::new(); builder.vars];
    for &(sup, sub) in &builder.edges {
        if sup != sub {
            outlives[sup].push(sub);
            outlived[sub].push(sup);
        }
    }
    // Each variable holds the points of those it outlives (B1.6).
    let mut work: Vec<Var> = (0..builder.vars).collect();
    while let Some(sub) = work.pop() {
        for &sup in &outlived[sub] {
            let from = values[sub].clone();
            if values[sup].union(&from) && !work.contains(&sup) {
                work.push(sup);
            }
        }
    }
    Regions {
        locals: builder.locals,
        borrows: builder.borrows,
        values,
        outlives,
        liveness,
    }
}

struct Builder<'b, 'f, 'a> {
    body: &'b Body,
    facts: &'f mut TypeFacts<'a>,
    locals: Vec<LocalRegions>,
    vars: usize,
    /// `(sup, sub)`: `sup` outlives `sub`.
    edges: Vec<(Var, Var)>,
    borrows: HashMap<usize, Var>,
}

impl Builder<'_, '_, '_> {
    fn fresh(&mut self) -> Var {
        self.vars += 1;
        self.vars - 1
    }

    fn outlives(&mut self, sup: Var, sub: Var) {
        self.edges.push((sup, sub));
    }

    /// Which locals are references, and what each holds (B1.1).
    fn shapes(&mut self) {
        let body = self.body;
        // A temporary with no type is a reference if `&` or another
        // reference sets it; `referent` is then what it points to.
        let mut reference: Vec<Option<bool>> = body
            .locals
            .iter()
            .map(|l| self.facts.reference(l.ty))
            .collect();
        let mut referent: Vec<Option<TyId>> = body
            .locals
            .iter()
            .map(|l| match self.facts.types.kind(l.ty) {
                TyKind::Ref { inner, .. } => Some(*inner),
                _ => None,
            })
            .collect();
        let mut changed = true;
        while changed {
            changed = false;
            for block in &body.blocks {
                for stmt in &block.statements {
                    let StatementKind::Assign(dest, value) = &stmt.kind else {
                        continue;
                    };
                    if !dest.projection.is_empty()
                        || body.local(dest.local).ty != TyId::NONE
                        || reference[dest.local.index()].is_some()
                    {
                        continue;
                    }
                    let found = match value {
                        Rvalue::Ref { mutable, place, .. } => {
                            let ty = place_ty(self.facts.types, body, place);
                            Some((*mutable, (ty != TyId::NONE).then_some(ty)))
                        }
                        Rvalue::Use(Operand::Copy(from) | Operand::Move(from))
                            if from.projection.is_empty() =>
                        {
                            reference[from.local.index()].map(|m| (m, referent[from.local.index()]))
                        }
                        _ => None,
                    };
                    if let Some((mutable, to)) = found {
                        reference[dest.local.index()] = Some(mutable);
                        referent[dest.local.index()] = to;
                        changed = true;
                    }
                }
            }
        }
        for (i, local) in body.locals.iter().enumerate() {
            let regions = match reference[i] {
                Some(mutable) => {
                    let holds = referent[i].is_none_or(|t| self.facts.holds_regions(t));
                    let invariant = match referent[i] {
                        Some(t) if !mutable => self.facts.invariant(t),
                        _ => holds,
                    };
                    LocalRegions {
                        outer: Some(self.fresh()),
                        inner: holds.then(|| self.fresh()),
                        reference: Some(mutable),
                        invariant,
                    }
                }
                None if self.facts.holds_regions(local.ty) => LocalRegions {
                    outer: None,
                    inner: Some(self.fresh()),
                    reference: None,
                    invariant: self.facts.invariant(local.ty),
                },
                None => LocalRegions::default(),
            };
            self.locals.push(regions);
        }
    }

    /// The regions of the value at `place`.
    fn place(&mut self, place: &Place) -> Val {
        let local = self.locals[place.local.index()];
        if place.projection.is_empty() {
            return Val {
                outer: local.outer,
                inner: local.inner.into_iter().collect(),
                reference: local.reference,
                invariant: local.invariant,
            };
        }
        if local.reference.is_some() && place.projection[0] == Projection::Deref {
            // What a reference points to.
            let ty = place_ty(self.facts.types, self.body, place);
            let invariant = self.facts.invariant(ty);
            return Val {
                outer: None,
                inner: local.inner.into_iter().collect(),
                reference: None,
                invariant,
            };
        }
        Val {
            outer: None,
            inner: local.outer.into_iter().chain(local.inner).collect(),
            reference: None,
            invariant: local.invariant,
        }
    }

    fn operand(&mut self, op: &Operand) -> Val {
        match operand_place(op) {
            Some(place) => self.place(place),
            None => Val::default(),
        }
    }

    /// The regions of `value`, made at `point`.
    fn rvalue(&mut self, value: &Rvalue, point: usize) -> Val {
        match value {
            Rvalue::Ref { mutable, place, .. } => {
                let region = self.fresh();
                self.borrows.insert(point, region);
                self.reborrow(place, region);
                let held = self.place(place);
                Val {
                    outer: Some(region),
                    inner: held.all(),
                    reference: Some(*mutable),
                    invariant: *mutable || held.invariant,
                }
            }
            Rvalue::Binary(..) | Rvalue::Discriminant(_) | Rvalue::Len(_) => Val::default(),
            other => {
                let mut out = Val::default();
                for op in rvalue_operands(other) {
                    let v = self.operand(op);
                    out.join(v);
                }
                out
            }
        }
    }

    /// B1.5: each reference a borrowed place goes through outlives the
    /// new one. Dereferencing a `gc` or `rc` pointer adds none.
    fn reborrow(&mut self, place: &Place, region: Var) {
        let local = self.locals[place.local.index()];
        for (i, step) in place.projection.iter().enumerate() {
            if *step != Projection::Deref {
                continue;
            }
            let prefix = Place {
                local: place.local,
                projection: place.projection[..i].to_vec(),
            };
            let ty = place_ty(self.facts.types, self.body, &prefix);
            if ty != TyId::NONE && self.facts.reference(ty).is_none() {
                continue;
            }
            let through = if i == 0 && local.reference.is_some() {
                local.outer
            } else {
                local.inner
            };
            if let Some(var) = through {
                self.outlives(var, region);
            }
        }
    }

    /// B1.2: a value of `src`'s regions flows into a place of `dest`'s.
    fn flow(&mut self, src: Val, dest: Val) {
        if let (Some(mutable), Some(_)) = (src.reference, dest.reference) {
            if let (Some(s), Some(d)) = (src.outer, dest.outer) {
                self.outlives(s, d);
            }
            for &s in &src.inner {
                for &d in &dest.inner {
                    self.outlives(s, d);
                    if mutable || src.invariant {
                        self.outlives(d, s);
                    }
                }
            }
            return;
        }
        let (src, dest) = (src.merged(), dest.merged());
        let both = src.invariant || dest.invariant;
        for &s in &src.inner {
            for &d in &dest.inner {
                self.outlives(s, d);
                if both {
                    self.outlives(d, s);
                }
            }
        }
    }

    /// Every constraint of the body.
    fn constraints(&mut self, points: &Points) {
        let body = self.body;
        for block in body.block_ids() {
            for (point, at) in points.of_block(body, block) {
                match at {
                    At::Statement(stmt) => match &stmt.kind {
                        StatementKind::Assign(dest, value) => {
                            let src = self.rvalue(value, point);
                            let dest = self.place(dest);
                            self.flow(src, dest);
                        }
                        StatementKind::SetProp { object, value, .. } => {
                            let src = self.operand(value);
                            let dest = self.operand(object);
                            self.flow(src, dest.merged());
                        }
                        StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {}
                    },
                    At::Terminator(term) => {
                        if let TerminatorKind::Call {
                            callee, args, dest, ..
                        } = &term.kind
                        {
                            self.call(callee, args, dest);
                        }
                    }
                }
            }
        }
    }

    /// Step 1's call (B4.4 comes in step 2). The result may hold any
    /// region of what the arguments hold, and, if its declared type names
    /// a region itself, the region of any argument that is a reference
    /// too. An argument that is a `&mut` to data holding references may
    /// store any other argument's references in it, but never a
    /// reference whose parameter's lifetime is elided: nothing in the
    /// signature lets it outlive the call.
    fn call(&mut self, callee: &Callee, args: &[Operand], dest: &Place) {
        let mut inputs: Vec<Val> = args.iter().map(|a| self.operand(a)).collect();
        // For each argument, `Some(elided)` if its parameter is a
        // reference: the result can't hold its own region unless the
        // result's type names one, and if its lifetime is elided, no other
        // argument can store it.
        let mut by_reference: Vec<Option<bool>> = vec![None; inputs.len()];
        let mut names_region = true;
        if let Callee::Routine(def) = callee
            && let Some(sig) = self.facts.types.table.routines.get(def)
        {
            names_region = self.facts.mentions_region(sig.ret);
            let types = self.facts.types;
            let params = sig.params.iter().filter_map(|p| match p {
                ParamSig::SelfShort(mode) => Some((*mode != SelfMode::Value).then_some(true)),
                ParamSig::Value(ty) | ParamSig::SelfTyped(ty) => Some(match types.kind(*ty) {
                    TyKind::Ref { region, .. } => {
                        Some(matches!(region, Region::Elided | Region::Anonymous))
                    }
                    _ => None,
                }),
                _ => None,
            });
            for (slot, is_ref) in by_reference.iter_mut().zip(params) {
                *slot = is_ref;
            }
        }
        if let Callee::Value(op) | Callee::Prop { object: op, .. } = callee {
            let v = self.operand(op);
            inputs.push(v);
            by_reference.push(None);
        }
        let result = self.place(dest).merged();
        for (input, &by_ref) in inputs.iter().zip(&by_reference) {
            let held = if by_ref.is_some() && !names_region && input.reference.is_some() {
                input.inner.clone()
            } else {
                input.all()
            };
            let invariant = input.invariant || result.invariant;
            for &s in &held {
                for &d in &result.inner {
                    self.outlives(s, d);
                }
            }
            // Where what the result holds can be written through, it
            // keeps exactly what the argument holds; never the argument's
            // own region.
            if invariant {
                let inner = if input.reference.is_some() {
                    input.inner.clone()
                } else {
                    input.all()
                };
                for &s in &inner {
                    for &d in &result.inner {
                        self.outlives(d, s);
                    }
                }
            }
        }
        for (i, store) in inputs.iter().enumerate() {
            let targets = match store.reference {
                Some(true) => store.inner.clone(),
                Some(false) => Vec::new(),
                None if store.invariant => store.all(),
                None => Vec::new(),
            };
            for (j, input) in inputs.iter().enumerate() {
                if i == j {
                    continue;
                }
                let stored = if by_reference[j] == Some(true) && input.reference.is_some() {
                    input.inner.clone()
                } else {
                    input.all()
                };
                for s in stored {
                    for &t in &targets {
                        self.outlives(s, t);
                    }
                }
            }
        }
    }
}

/// B1.3: which locals are live as each point begins, by a backward
/// dataflow. A read uses a local, as does a write through it and a drop
/// that runs a destructor (B3.2); setting a whole local, or freeing its
/// storage, ends it.
fn liveness(
    body: &Body,
    points: &Points,
    facts: &mut TypeFacts<'_>,
    shapes: &[LocalRegions],
) -> Liveness {
    let count = points.count();
    let locals = body.locals.len();
    let mut uses = vec![Vec::new(); count];
    let mut defs: Vec<Option<LocalId>> = vec![None; count];
    for block in body.block_ids() {
        for (point, at) in points.of_block(body, block) {
            let (u, d) = point_uses(body, &at, facts, shapes);
            uses[point] = u;
            defs[point] = d;
        }
    }
    let mut live_in = vec![BitSet::new(locals); count];
    let mut changed = true;
    while changed {
        changed = false;
        let blocks: Vec<_> = body.block_ids().collect();
        for &block in blocks.iter().rev() {
            let block_points: Vec<usize> = points.of_block(body, block).map(|(p, _)| p).collect();
            for &point in block_points.iter().rev() {
                let mut live = BitSet::new(locals);
                for next in points.successors(body, block, point) {
                    live.union(&live_in[next]);
                }
                if let Some(d) = defs[point] {
                    live.remove(d.index());
                }
                for u in &uses[point] {
                    live.insert(u.index());
                }
                if live_in[point] != live {
                    live_in[point] = live;
                    changed = true;
                }
            }
        }
    }
    Liveness { live_in, uses }
}

/// The locals a point uses, and the local it sets whole or frees.
fn point_uses(
    body: &Body,
    at: &At<'_>,
    facts: &mut TypeFacts<'_>,
    shapes: &[LocalRegions],
) -> (Vec<LocalId>, Option<LocalId>) {
    let mut uses = Vec::new();
    let def = match at {
        At::Statement(stmt) => match &stmt.kind {
            StatementKind::Assign(dest, value) => {
                match value {
                    Rvalue::Ref { place, .. }
                    | Rvalue::Discriminant(place)
                    | Rvalue::Len(place) => {
                        read(place, &mut uses);
                    }
                    other => {
                        for op in rvalue_operands(other) {
                            if let Some(p) = operand_place(op) {
                                read(p, &mut uses);
                            }
                        }
                    }
                }
                write(dest, &mut uses)
            }
            StatementKind::SetProp { object, value, .. } => {
                for op in [object, value] {
                    if let Some(p) = operand_place(op) {
                        read(p, &mut uses);
                    }
                }
                None
            }
            StatementKind::StorageLive(l) | StatementKind::StorageDead(l) => Some(*l),
        },
        At::Terminator(term) => match &term.kind {
            TerminatorKind::Switch { discr, .. } => {
                if let Some(p) = operand_place(discr) {
                    read(p, &mut uses);
                }
                None
            }
            TerminatorKind::Call {
                callee, args, dest, ..
            } => {
                if let Callee::Value(op) | Callee::Prop { object: op, .. } = callee
                    && let Some(p) = operand_place(op)
                {
                    read(p, &mut uses);
                }
                for a in args {
                    if let Some(p) = operand_place(a) {
                        read(p, &mut uses);
                    }
                }
                write(dest, &mut uses)
            }
            TerminatorKind::Drop { place, .. } => {
                if drop_uses(body, place, facts, shapes) {
                    read(place, &mut uses);
                }
                None
            }
            TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => None,
        },
    };
    (uses, def)
}

fn read(place: &Place, uses: &mut Vec<LocalId>) {
    uses.push(place.local);
    uses.extend(index_locals(place));
}

/// A write sets a whole local, or uses the local it writes through.
fn write(place: &Place, uses: &mut Vec<LocalId>) -> Option<LocalId> {
    uses.extend(index_locals(place));
    if place.projection.is_empty() {
        Some(place.local)
    } else {
        if place.has_deref() {
            uses.push(place.local);
        }
        None
    }
}

/// True if dropping `place` frees or runs something (B3.1).
pub(super) fn drop_acts(
    body: &Body,
    place: &Place,
    facts: &TypeFacts<'_>,
    shapes: &[LocalRegions],
) -> bool {
    let whole_reference =
        place.projection.is_empty() && shapes[place.local.index()].reference.is_some();
    !whole_reference && !facts.trivial_drop(place_ty(facts.types, body, place))
}

/// True if dropping `place` uses the references it holds (B3.2): it runs
/// a destructor.
fn drop_uses(
    body: &Body,
    place: &Place,
    facts: &mut TypeFacts<'_>,
    shapes: &[LocalRegions],
) -> bool {
    drop_acts(body, place, facts, shapes)
        && facts.has_destructor(place_ty(facts.types, body, place))
}
