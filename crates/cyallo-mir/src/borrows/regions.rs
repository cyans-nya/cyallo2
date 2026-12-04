//! Regions in a body (B1, B4): their variables, what relates them, and
//! the points each holds once solved.
//!
//! **Variables.** Each local's regions are laid out as its type is
//! ([`RTy`], B1.1). An argument's and the result's are universal regions
//! (B4.1), from the signature; a temporary MIR gives no type is a
//! reference if `&` or another reference sets it, and opaque otherwise.
//!
//! **Points.** A region is a set of points, plus an *end* for each
//! universal region, which stands for the time after the body during
//! which that region lasts. A local's variables hold each point where it
//! is live (B1.3); a universal region holds every point and its own end.
//! A universal region that comes to hold another's end must be known to
//! outlive it (B1.7).

use std::collections::{HashMap, VecDeque};

use cyallo_air::program::Program;
use cyallo_air::types::{Region, TyId, TyKind};
use cyallo_lexer::{Span, Symbol};

use super::bits::BitSet;
use super::layout::{Cx, Layouts};
use super::liveness::liveness;
use super::rty::{Graph, Head, Key, Lt, RTy, Unify, Universal, Variance};
use super::sig::{self, Mode};
use super::types::TypeFacts;
use super::{At, Points, rvalue_operands};
use crate::error::{MirError, RegionName};
use crate::mir::{
    Aggregate, Body, BodyOwner, Callee, Capture, Constant, LocalId, LocalKind, Operand, Place,
    Projection, Rvalue, StatementKind, TerminatorKind,
};
use crate::ty::place_ty;

pub(super) use super::rty::Var;

/// The regions of one local.
#[derive(Clone, Debug)]
pub(super) struct LocalRegions {
    pub rty: RTy,
    /// Every variable of `rty`.
    pub vars: Vec<Var>,
    /// `Some(mutable)` if the local is a reference.
    pub reference: Option<bool>,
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
    /// Each variable's points, then the end of each universal region.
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

/// Gives every local its regions, relates them, solves, and reports a
/// universal region that must outlive one it isn't known to (B1.7).
pub(super) fn solve(
    program: &Program,
    body: &Body,
    points: &Points,
    facts: &mut TypeFacts<'_>,
    errors: &mut Vec<MirError>,
) -> Regions {
    let mut g = Graph::default();
    let owned = g.universal(Universal::Owned);
    let body_var = g.universal(Universal::Body);
    let layouts = Layouts::new(facts.types, owned);
    let mut builder = Builder {
        body,
        facts,
        layouts,
        g,
        locals: Vec::new(),
        borrows: HashMap::new(),
        body_var,
        names: HashMap::new(),
        known: Vec::new(),
        captures: HashMap::new(),
    };
    let signature = builder.signature(errors);
    builder.shapes(signature);
    builder.constraints(points);
    let liveness = liveness(body, points, builder.facts, &builder.locals);

    let g = builder.g;
    let count = points.count();
    let bound = count + g.universals.len();
    let mut values = vec![BitSet::new(bound); g.vars];
    for (u, &(var, _)) in g.universals.iter().enumerate() {
        values[var].fill(count);
        values[var].insert(count + u);
    }
    for (local, regions) in builder.locals.iter().enumerate() {
        if matches!(body.locals[local].kind, LocalKind::Arg | LocalKind::Return)
            && !matches!(body.owner, BodyOwner::Closure { .. })
        {
            continue;
        }
        for &var in &regions.vars {
            for (point, live) in liveness.live_in.iter().enumerate() {
                if live.contains(local) {
                    values[var].insert(point);
                }
            }
        }
    }
    let mut outlives = vec![Vec::new(); g.vars];
    let mut outlived = vec![Vec::new(); g.vars];
    let mut spans: HashMap<(Var, Var), Span> = HashMap::new();
    for &(sup, sub, span) in &g.edges {
        outlives[sup].push(sub);
        outlived[sub].push(sup);
        if let Some(span) = span {
            spans.entry((sup, sub)).or_insert(span);
        }
    }
    // Each variable holds the points of those it outlives (B1.6).
    let mut work: Vec<Var> = (0..g.vars).collect();
    while let Some(sub) = work.pop() {
        for &sup in &outlived[sub] {
            let from = values[sub].clone();
            if values[sup].union(&from) && !work.contains(&sup) {
                work.push(sup);
            }
        }
    }
    let regions = Regions {
        locals: builder.locals,
        borrows: builder.borrows,
        values,
        outlives,
        liveness,
    };
    let known = known_facts(&g.universals, &builder.known);
    let found = Universals {
        program,
        body,
        regions: &regions,
        spans: &spans,
        universals: &g.universals,
        known: &known,
        count,
    }
    .violations();
    // An unnamed result already reported (B4.2) borrows nothing; what
    // that rejects is the same mistake.
    let named = !errors
        .iter()
        .any(|e| matches!(e, MirError::ElisionNeedsName { .. }));
    errors.extend(found.into_iter().filter(|e| {
        named
            || !matches!(
                e,
                MirError::LifetimeTooShort {
                    shorter: RegionName::Owned,
                    ..
                }
            )
    }));
    regions
}

/// Which universal region is known to outlive which (B4.3), by their
/// positions: written and implied facts, then what holds of every body:
/// each region from outside outlives `'body`, and nothing outlives
/// [`Universal::Owned`] that it doesn't outlive in turn.
fn known_facts(universals: &[(Var, Universal)], facts: &[(Var, Var)]) -> Vec<Vec<bool>> {
    let n = universals.len();
    let index: HashMap<Var, usize> = universals
        .iter()
        .enumerate()
        .map(|(i, &(v, _))| (v, i))
        .collect();
    let mut known = vec![vec![false; n]; n];
    let body = universals.iter().position(|u| u.1 == Universal::Body);
    for (i, &(_, kind)) in universals.iter().enumerate() {
        known[i][i] = true;
        match kind {
            Universal::Owned => known[i].iter_mut().for_each(|k| *k = true),
            Universal::Named(_) | Universal::Elided(_) | Universal::Captures(_) => {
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
struct Universals<'r> {
    program: &'r Program,
    body: &'r Body,
    regions: &'r Regions,
    spans: &'r HashMap<(Var, Var), Span>,
    universals: &'r [(Var, Universal)],
    known: &'r [Vec<bool>],
    count: usize,
}

impl Universals<'_> {
    fn violations(&self) -> Vec<MirError> {
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for (i, &(var, longer)) in self.universals.iter().enumerate() {
            for (j, &(sub, shorter)) in self.universals.iter().enumerate() {
                if i == j || self.known[i][j] || !self.regions.values[var].contains(self.count + j)
                {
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
        out
    }

    /// The code that made `from` outlive `to`: the first spanned edge on
    /// a shortest path.
    fn blame(&self, from: Var, to: Var) -> Option<Span> {
        let mut parent: HashMap<Var, Var> = HashMap::new();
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
        match kind {
            Universal::Named(sym) => RegionName::Named(self.program.name(sym)),
            Universal::Elided(n) => RegionName::Elided(n),
            Universal::Body => RegionName::Body,
            Universal::Owned => RegionName::Owned,
            Universal::Captures(sym) => RegionName::Captured(self.program.name(sym)),
            Universal::Placeholder => RegionName::Bound,
        }
    }
}

/// A body's own local: its lifetimes are fresh, those its signature
/// names are the signature's.
struct LocalCx<'n> {
    names: &'n HashMap<Symbol, Var>,
}

impl Cx for LocalCx<'_> {
    fn region(&mut self, g: &mut Graph, region: &Region) -> Var {
        match region {
            Region::Named(name) => self.names.get(name).copied().unwrap_or_else(|| g.fresh()),
            Region::Elided | Region::Anonymous => g.fresh(),
        }
    }

    fn param(&mut self, _: &mut Graph, _: Key) -> RTy {
        RTy::None
    }

    fn unknown(&mut self, g: &mut Graph) -> RTy {
        RTy::Opaque(g.fresh())
    }
}

/// A field of a named type, whose lifetimes, elided, hold nothing
/// borrowed (Q45.5).
struct OwnedCx {
    owned: Var,
}

impl Cx for OwnedCx {
    fn region(&mut self, _: &mut Graph, _: &Region) -> Var {
        self.owned
    }

    fn param(&mut self, _: &mut Graph, _: Key) -> RTy {
        RTy::None
    }

    fn unknown(&mut self, _: &mut Graph) -> RTy {
        RTy::None
    }
}

struct Builder<'b, 'f, 'a> {
    body: &'b Body,
    facts: &'f mut TypeFacts<'a>,
    layouts: Layouts<'a>,
    g: Graph,
    locals: Vec<LocalRegions>,
    borrows: HashMap<usize, Var>,
    /// `'body` (B1.4).
    body_var: Var,
    /// The signature's lifetimes, by name.
    names: HashMap<Symbol, Var>,
    /// Known facts among universal regions, written and implied (B4.3).
    known: Vec<(Var, Var)>,
    /// In a closure's body, each capture's universal region (B4.8).
    captures: HashMap<Symbol, Var>,
}

impl Builder<'_, '_, '_> {
    /// The layouts of the arguments and the result, from the signature
    /// (B4.1), with the facts it lets the body assume (B4.3).
    fn signature(&mut self, errors: &mut Vec<MirError>) -> Vec<RTy> {
        let body = self.body;
        let arity = body.arg_count as usize;
        let arg_types: Vec<TyId> = body.locals[1..=arity].iter().map(|l| l.ty).collect();
        let (args, ret) = match body.owner {
            BodyOwner::Routine(def) => {
                match sig::instantiate(&mut self.layouts, &mut self.g, def, Mode::Body, Some(arity))
                {
                    Some(inst) => {
                        if inst.needs_name {
                            errors.push(MirError::ElisionNeedsName {
                                file: body.file,
                                span: body.span,
                            });
                        }
                        self.names = inst.names;
                        self.known.extend(inst.written);
                        (inst.params, inst.ret)
                    }
                    None => {
                        let args = sig::from_types(&mut self.layouts, &mut self.g, &arg_types);
                        let ret =
                            sig::from_types(&mut self.layouts, &mut self.g, &[body.locals[0].ty]);
                        (args, ret.into_iter().next().unwrap_or(RTy::None))
                    }
                }
            }
            BodyOwner::Const(_) => {
                let ret = self.local_layout(body.locals[0].ty);
                let vars = ret.vars();
                let b = self.body_var;
                self.g.equate_all(&[b], &vars);
                (Vec::new(), ret)
            }
            BodyOwner::Closure { .. } => {
                // `_1` is the closure; its captures get regions as they
                // are reached (`project`). Its result is an ordinary
                // local: what it holds is bounded where it is called.
                let mut args = vec![RTy::None];
                args.extend(sig::from_types(
                    &mut self.layouts,
                    &mut self.g,
                    &arg_types[1..],
                ));
                let ret = self.local_layout(body.locals[0].ty);
                (args, ret)
            }
        };
        for rty in args.iter().chain([&ret]) {
            let mut found = Vec::new();
            self.layouts.implied(&mut self.g, rty, &mut found);
            self.known.extend(found);
        }
        let mut out = vec![ret];
        out.extend(args);
        out
    }

    fn local_layout(&mut self, ty: TyId) -> RTy {
        let mut cx = LocalCx { names: &self.names };
        self.layouts.layout(&mut self.g, ty, &mut cx)
    }

    /// Every local's layout (B1.1).
    fn shapes(&mut self, signature: Vec<RTy>) {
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
        let mut signature = signature.into_iter();
        for (i, local) in body.locals.iter().enumerate() {
            let rty = match signature.next() {
                Some(rty) => rty,
                None if local.ty != TyId::NONE => self.local_layout(local.ty),
                None => match reference[i] {
                    Some(mutable) => {
                        let region = self.g.fresh();
                        let inner = match referent[i] {
                            Some(t) => self.local_layout(t),
                            None => RTy::Opaque(self.g.fresh()),
                        };
                        RTy::Ref {
                            region: Lt::Var(region),
                            mutable,
                            inner: Box::new(inner),
                        }
                    }
                    None => RTy::Opaque(self.g.fresh()),
                },
            };
            self.locals.push(LocalRegions {
                vars: rty.vars(),
                reference: rty.reference().or(reference[i]),
                rty,
            });
        }
    }

    /// The layout of the value at `place`.
    fn place(&mut self, place: &Place) -> RTy {
        let mut cur = self.locals[place.local.index()].rty.clone();
        for i in 0..place.projection.len() {
            cur = self.project(cur, place, i);
        }
        cur
    }

    /// The layout reached by `place`'s `i`-th step from `cur`.
    fn project(&mut self, cur: RTy, place: &Place, i: usize) -> RTy {
        let step = &place.projection[i];
        if i == 0
            && place.local == LocalId(1)
            && matches!(self.body.owner, BodyOwner::Closure { .. })
            && let Projection::Field(name) = step
        {
            let g = &mut self.g;
            let var = *self
                .captures
                .entry(*name)
                .or_insert_with(|| g.universal(Universal::Captures(*name)));
            return RTy::Opaque(var);
        }
        match (step, cur) {
            (_, RTy::Opaque(o)) => RTy::Opaque(o),
            (Projection::Deref, RTy::Ref { inner, .. }) => *inner,
            (
                Projection::Deref | Projection::Index(_),
                RTy::Node {
                    head: Head::Pointer(_) | Head::Array | Head::Slice,
                    parts,
                },
            ) => parts.into_iter().next().map_or(RTy::None, |p| p.1),
            (
                Projection::TupleField(k),
                RTy::Node {
                    head: Head::Tuple,
                    parts,
                },
            ) => parts
                .into_iter()
                .nth(*k as usize)
                .map_or(RTy::None, |p| p.1),
            (
                Projection::Field(_) | Projection::Downcast { .. },
                RTy::Node {
                    head: Head::Apply(def),
                    parts,
                },
            ) => match self.layouts.part(&mut self.g, def, &parts, step) {
                Some(rty) => rty,
                None => {
                    let v = self.g.fresh();
                    let all: Vec<Var> = parts.iter().flat_map(|p| p.1.vars()).collect();
                    self.g.equate_all(&[v], &all);
                    RTy::Opaque(v)
                }
            },
            (Projection::Field(name), _) => {
                let prefix = self.prefix_ty(place, i);
                match self.facts.types.field(prefix, *name) {
                    Some(t) => self.owned_layout(t),
                    None => RTy::None,
                }
            }
            (Projection::Downcast { index, .. }, _) => {
                let prefix = self.prefix_ty(place, i);
                match self.facts.types.payload(prefix, *index) {
                    Some(t) => self.owned_layout(t),
                    None => RTy::None,
                }
            }
            _ => RTy::None,
        }
    }

    fn prefix_ty(&self, place: &Place, i: usize) -> TyId {
        let prefix = Place {
            local: place.local,
            projection: place.projection[..i].to_vec(),
        };
        place_ty(self.facts.types, self.body, &prefix)
    }

    fn owned_layout(&mut self, ty: TyId) -> RTy {
        let mut cx = OwnedCx {
            owned: self.layouts.owned,
        };
        self.layouts.layout(&mut self.g, ty, &mut cx)
    }

    fn operand(&mut self, op: &Operand) -> RTy {
        match op {
            Operand::Copy(place) | Operand::Move(place) => self.place(place),
            // B1.4.
            Operand::Constant(Constant::Text { .. }) => RTy::Ref {
                region: Lt::Var(self.body_var),
                mutable: false,
                inner: Box::new(RTy::None),
            },
            Operand::Constant(Constant::Routine(def)) => self.routine_value(*def),
            Operand::Constant(_) => RTy::None,
        }
    }

    /// B4.5: the routine `def` made a value. Each lifetime a fact of its
    /// signature names is fixed here, with that fact proven here; the
    /// others stay bound in its type.
    fn routine_value(&mut self, def: cyallo_air::DefId) -> RTy {
        let Some(inst) = sig::instantiate(&mut self.layouts, &mut self.g, def, Mode::Value, None)
        else {
            return RTy::None;
        };
        let mut facts = inst.written;
        for rty in inst.params.iter().chain([&inst.ret]) {
            self.layouts.implied(&mut self.g, rty, &mut facts);
        }
        let fixed: Vec<Var> = facts
            .iter()
            .filter(|(a, b)| a != b)
            .flat_map(|&(a, b)| [a, b])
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
        RTy::Routine(Box::new(super::rty::RoutineRTy {
            capture: Lt::Var(self.g.fresh()),
            params,
            ret,
            loose: Vec::new(),
        }))
    }

    /// B1.5: each reference a borrowed place goes through outlives the
    /// new one, outermost first, as far as the first `&`: what is behind
    /// a `&` can be copied out, so the path to it doesn't matter.
    /// Dereferencing a `gc` or `rc` pointer adds none.
    fn reborrow(&mut self, place: &Place, region: Var) {
        let mut cur = self.locals[place.local.index()].rty.clone();
        let mut through = Vec::new();
        for i in 0..place.projection.len() {
            if place.projection[i] == Projection::Deref {
                match &cur {
                    RTy::Ref {
                        region: Lt::Var(q),
                        mutable,
                        ..
                    } => through.push((*q, *mutable)),
                    RTy::Opaque(q) => through.push((*q, true)),
                    _ => {}
                }
            }
            cur = self.project(cur, place, i);
        }
        for (q, mutable) in through.into_iter().rev() {
            self.g.outlives(q, region);
            if !mutable {
                break;
            }
        }
    }

    /// Every constraint of the body.
    fn constraints(&mut self, points: &Points) {
        let body = self.body;
        for block in body.block_ids() {
            for (point, at) in points.of_block(body, block) {
                self.g.span = Some(at.span());
                match at {
                    At::Statement(stmt) => match &stmt.kind {
                        StatementKind::Assign(dest, value) => self.assign(dest, value, point),
                        StatementKind::SetProp { object, value, .. } => {
                            let src = self.operand(value).vars();
                            let dest = self.operand(object).vars();
                            self.g.equate_all(&src, &dest);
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
        self.g.span = None;
    }

    /// B1.2: `value` goes into `dest`.
    fn assign(&mut self, dest: &Place, value: &Rvalue, point: usize) {
        let d = self.place(dest);
        match value {
            Rvalue::Ref { mutable, place, .. } => {
                let region = self.g.fresh();
                self.borrows.insert(point, region);
                self.reborrow(place, region);
                let inner = self.place(place);
                let made = RTy::Ref {
                    region: Lt::Var(region),
                    mutable: *mutable,
                    inner: Box::new(inner),
                };
                self.g.relate(&made, &d, Variance::Co);
            }
            Rvalue::Aggregate(kind, ops) => {
                for (i, op) in ops.iter().enumerate() {
                    let src = self.operand(op);
                    let part = self.aggregate_part(dest, &d, kind, i);
                    self.g.relate(&src, &part, Variance::Co);
                }
            }
            Rvalue::Repeat(op, _) | Rvalue::Alloc(_, op) => {
                let src = self.operand(op);
                let part = match &d {
                    RTy::Node { parts, .. } if parts.len() == 1 => parts[0].1.clone(),
                    other => other.clone(),
                };
                self.g.relate(&src, &part, Variance::Co);
            }
            Rvalue::Closure { captures, .. } => self.closure(&d, captures),
            Rvalue::GetProp { object, .. } | Rvalue::DeleteProp { object, .. } => {
                let src = self.operand(object).vars();
                self.g.equate_all(&src, &d.vars());
            }
            Rvalue::Binary(..) | Rvalue::Discriminant(_) | Rvalue::Len(_) => {}
            other => {
                for op in rvalue_operands(other) {
                    let src = self.operand(op);
                    self.g.relate(&src, &d, Variance::Co);
                }
            }
        }
    }

    /// Where the `i`-th operand of an aggregate goes in `dest`.
    fn aggregate_part(&mut self, dest: &Place, d: &RTy, kind: &Aggregate, i: usize) -> RTy {
        let step = match kind {
            Aggregate::Tuple | Aggregate::Array => {
                return match d {
                    RTy::Node {
                        head: Head::Tuple,
                        parts,
                    } => parts.get(i).map_or(RTy::None, |p| p.1.clone()),
                    RTy::Node {
                        head: Head::Array,
                        parts,
                    } => parts[0].1.clone(),
                    other => other.clone(),
                };
            }
            Aggregate::Record { fields, .. } => Projection::Field(fields[i]),
            Aggregate::Variant { index, name, .. } => Projection::Downcast {
                index: *index,
                name: *name,
            },
        };
        let mut place = dest.clone();
        place.projection.push(step);
        self.place(&place)
    }

    /// A closure value: what it captures outlives its capture bound.
    /// Inside, each capture is a universal region of its own (B4.8):
    /// nothing a closure does may need one capture to outlive another.
    fn closure(&mut self, d: &RTy, captures: &[Capture]) {
        for c in captures {
            let src = self.operand(&c.operand);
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
    }

    /// B4.4: a call relates its arguments and result through the
    /// callee's signature, and proves the callee's facts.
    fn call(&mut self, callee: &Callee, args: &[Operand], dest: &Place) {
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
                let mut unify = Unify::default();
                for (arg, param) in args.iter().zip(&inst.params) {
                    unify.unify(&mut self.g, arg, param, Variance::Co);
                }
                unify.unify(&mut self.g, &d, &inst.ret, Variance::Contra);
                // What only a later stage can tell (`T::Item`) holds
                // regions of the types the call is given.
                let mut env: Vec<Var> = inst.names.values().copied().collect();
                env.extend(unify.bindings.values().flat_map(RTy::vars));
                let deferred = std::mem::take(&mut unify.deferred);
                self.g.equate_all(&deferred, &env);
                // B0: every fact the callee knows is proven here.
                let fill = |k: Option<super::rty::Key>| {
                    k.and_then(|k| unify.bindings.get(&k).cloned())
                        .unwrap_or(RTy::None)
                };
                let mut facts = inst.written.clone();
                for rty in inst.params.iter().chain([&inst.ret]) {
                    let filled = rty.fill(&fill);
                    self.layouts.implied(&mut self.g, &filled, &mut facts);
                }
                for (sup, sub) in facts {
                    self.g.outlives(sup, sub);
                }
            }
            Callee::Value(op) => match self.operand(op) {
                RTy::Routine(r) if r.params.len() == args.len() => {
                    let inst = self.g.instantiate(&r, false);
                    for (arg, param) in args.iter().zip(&inst.params) {
                        self.g.relate(arg, param, Variance::Co);
                    }
                    self.g.relate(&inst.ret, &d, Variance::Co);
                    // The result may hold what the routine captured.
                    if let Lt::Var(c) = inst.capture {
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
            _ => self.worst(&args, &d),
        }
    }

    /// A call whose callee's signature isn't known, at its worst: the
    /// result may hold anything any argument holds, and a `&mut` argument
    /// may come to hold, and give, anything any other one holds.
    fn worst(&mut self, args: &[RTy], dest: &RTy) {
        let dest_vars = dest.vars();
        for arg in args {
            for v in arg.vars() {
                for &d in &dest_vars {
                    self.g.outlives(v, d);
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
                    self.g.equate_all(&other.vars(), &targets);
                }
            }
        }
    }
}
