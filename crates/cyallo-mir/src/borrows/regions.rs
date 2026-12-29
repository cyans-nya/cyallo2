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

use crate::map::{Map, map_in};
use crate::mir::MirAlloc;

use cyallo_air::program::Program;
use cyallo_air::types::{Chosen, ChosenFor, Region, TyId};
use cyallo_lexer::{Span, Symbol};

use super::closures::{Closures, Flows, Need, SELF, Slot};
use super::layout::{Cx, Layouts};
use super::liveness::liveness;
use super::rty::{Graph, Head, Key, Lt, RTy, RoutineRTy, Unify, Universal, Variance};
use super::sig::{self, Mode};
use super::types::TypeFacts;
use super::universals::{Universals, known_facts, region_name};
use super::{At, Points, operand_place, rvalue_operands};
use crate::bits::BitSet;
use crate::error::{MirError, RegionName};
use crate::mir::{
    Aggregate, Body, BodyId, BodyOwner, Callee, Capture, Constant, LocalId, LocalKind, LocalName,
    Operand, Place, Projection, Rvalue, StatementKind, TerminatorKind,
};

mod calls;
mod chosen;
mod constraints;

use chosen::peel_refs;
use cyallo_hir::Receiver;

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
pub(super) struct Regions<A: MirAlloc> {
    pub locals: Vec<LocalRegions>,
    /// The region of each `&`, by its point.
    pub borrows: Map<usize, Var, A>,
    /// Each variable's points, then the end of each universal region.
    pub values: Vec<BitSet>,
    /// For each variable, the ones it must outlive.
    pub outlives: Vec<Vec<Var>>,
    pub liveness: Liveness,
}

impl<A: MirAlloc> Regions<A> {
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
/// universal region that must outlive one it isn't known to (B1.7). In a
/// closure's body, one capture that must outlive another isn't reported
/// but returned, to be proven where the closure is made (B4.8).
pub(super) fn solve<A: MirAlloc>(
    program: &Program,
    (id, body): (BodyId, &Body<A>),
    points: &Points,
    facts: &mut TypeFacts<'_, A>,
    closures: &Closures<A>,
    errors: &mut impl Extend<MirError>,
) -> (Regions<A>, Vec<Need>, Flows) {
    let mut errors = NotesElision {
        out: errors,
        seen: false,
    };
    let mut g = Graph::new_in(body.alloc());
    let owned = g.universal(Universal::Owned);
    let body_var = g.universal(Universal::Body);
    let layouts = Layouts::new(facts.types, owned, body.alloc());
    let mut builder = Builder {
        program,
        closures,
        id,
        body,
        facts,
        layouts,
        g,
        locals: Vec::new(),
        borrows: map_in(body.alloc()),
        body_var,
        names: map_in(body.alloc()),
        bounds: Vec::new(),
        known: Vec::new(),
        unproven: Vec::new(),
        drop_unproven: Vec::new(),
        captures: map_in(body.alloc()),
        slots: map_in(body.alloc()),
        keys: Vec::new(),
        fixed: Vec::new(),
    };
    let signature = builder.signature(&mut errors);
    builder.shapes(signature);
    builder.constraints(points);
    let liveness = liveness(body, points, builder.facts, &builder.locals);
    // What a closure's body needs of the lifetimes it names is proven
    // where the closure is made, as for its captures' (B4.8).
    if matches!(body.owner, BodyOwner::Closure { .. }) {
        for (&name, &var) in &builder.names {
            builder.slots.insert(var, Slot::Lifetime(name));
        }
    }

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
    let mut spans: Map<(Var, Var), Span, A> = map_in(body.alloc());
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
    let flows = match body.owner {
        BodyOwner::Closure { .. } => flows(body, &builder.locals, &builder.slots, &outlives),
        _ => Flows::default(),
    };
    let regions = Regions {
        locals: builder.locals,
        borrows: builder.borrows,
        values,
        outlives,
        liveness,
    };
    // B4.6: what a trait `impl`'s member writes must follow from what it
    // knows; it is then assumed, so the body isn't blamed for it again.
    let known = known_facts(&g.universals, &builder.known, body.alloc());
    let unproven = builder.unproven.iter().map(|f| (f, false));
    let drops = builder.drop_unproven.iter().map(|f| (f, true));
    for (&(sup, sub), drop) in unproven.chain(drops) {
        let at = |v: Var| g.universals.iter().position(|u| u.0 == v);
        if let (Some(i), Some(j)) = (at(sup), at(sub))
            && !known[i][j]
        {
            let (file, span) = (body.file, body.span);
            let longer = region_name(program, g.universals[i].1);
            let shorter = region_name(program, g.universals[j].1);
            errors.extend([if drop {
                MirError::DropAssumesMore {
                    file,
                    span,
                    longer,
                    shorter,
                }
            } else {
                MirError::ImplAssumesMore {
                    file,
                    span,
                    longer,
                    shorter,
                }
            }]);
        }
    }
    builder.known.extend(&builder.unproven);
    builder.known.extend(&builder.drop_unproven);
    let known = known_facts(&g.universals, &builder.known, body.alloc());
    let (found, needs) = Universals {
        program,
        body,
        regions: &regions,
        spans: &spans,
        universals: &g.universals,
        known: &known,
        slots: &builder.slots,
        count,
    }
    .violations();
    // An unnamed result already reported (B4.2) borrows nothing; what
    // that rejects is the same mistake.
    let named = !errors.seen;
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
    (regions, needs, flows)
}

/// What a closure's body returns of its parameters and captures: those of
/// their regions that must outlive one of the result's.
fn flows<A: MirAlloc>(
    body: &Body<A>,
    locals: &[LocalRegions],
    slots: &Map<Var, Slot, A>,
    outlives: &[Vec<Var>],
) -> Flows {
    let mut out = Flows::default();
    let Some(ret) = locals.first() else {
        return out;
    };
    let results = ret.rty.lifetimes();
    // The places of the result that `from` must outlive.
    let reaches = |from: Var| {
        let mut seen = vec![false; outlives.len()];
        let mut stack = vec![from];
        while let Some(v) = stack.pop() {
            if !std::mem::replace(&mut seen[v], true) {
                stack.extend(&outlives[v]);
            }
        }
        results
            .iter()
            .enumerate()
            .filter_map(move |(at, lt)| match lt {
                Lt::Var(v) if seen[*v] => Some(at),
                _ => None,
            })
    };
    // `_1` is the closure itself; its parameters follow.
    let params = locals.iter().skip(2);
    for (index, local) in params
        .take(body.arg_count.saturating_sub(1) as usize)
        .enumerate()
    {
        for (place, lt) in local.rty.lifetimes().into_iter().enumerate() {
            if let Lt::Var(v) = lt {
                out.params
                    .extend(reaches(v).map(|result| (index, place, result)));
            }
        }
    }
    for (&var, &slot) in slots {
        if reaches(var).next().is_some() && !out.leaks.contains(&slot) {
            out.leaks.push(slot);
        }
    }
    out
}

/// A closure value's layout with its result tied to the parameters its body
/// returns, whatever its type says, so that wherever it goes, a type that
/// ties them otherwise rejects it (B4.8).
fn tie<A: MirAlloc>(routine: &mut RoutineRTy, flows: &Flows, alloc: A) {
    let params: Vec<Vec<Lt>> = routine.params.iter().map(RTy::lifetimes).collect();
    // Parameters that go to one place are one lifetime.
    let mut same: Map<u32, Lt, A> = map_in(alloc.clone());
    let mut at: Map<usize, Lt, A> = map_in(alloc);
    for &(param, place, result) in &flows.params {
        let Some(&lt) = params.get(param).and_then(|p| p.get(place)) else {
            continue;
        };
        match at.get(&result) {
            None => {
                at.insert(result, lt);
            }
            Some(&first) => {
                if let Lt::Bound(k) = lt
                    && first != lt
                {
                    same.insert(k, first);
                }
            }
        }
    }
    let renamed = |mut lt: Lt| {
        while let Lt::Bound(k) = lt
            && let Some(&to) = same.get(&k)
        {
            lt = to;
        }
        lt
    };
    for param in &mut routine.params {
        *param = param.map_lt(&mut |lt| renamed(lt));
    }
    let mut place = 0;
    routine.ret = routine.ret.map_lt(&mut |lt| {
        let lt = at.get(&place).copied().unwrap_or(lt);
        place += 1;
        renamed(lt)
    });
}

/// Passes errors on, and notes whether one said a result needs a name.
struct NotesElision<'a, E> {
    out: &'a mut E,
    seen: bool,
}

impl<E: Extend<MirError>> Extend<MirError> for NotesElision<'_, E> {
    fn extend<I: IntoIterator<Item = MirError>>(&mut self, errors: I) {
        let seen = &mut self.seen;
        self.out.extend(errors.into_iter().inspect(|e| {
            *seen |= matches!(e, MirError::ElisionNeedsName { .. });
        }));
    }
}

/// A body's own local: its lifetimes are fresh, but those its routine
/// declares are the routine's. A type may carry a name from another
/// declaration, as a callee's, which means nothing here.
struct LocalCx<'n, A: MirAlloc> {
    names: &'n Map<Symbol, Var, A>,
}

impl<A: MirAlloc> Cx<A> for LocalCx<'_, A> {
    fn written(&self) -> bool {
        false
    }

    fn region(&mut self, g: &mut Graph<A>, region: &Region) -> Var {
        match region {
            Region::Named(name) => self.names.get(name).copied().unwrap_or_else(|| g.fresh()),
            Region::Elided | Region::Anonymous | Region::Inferred => g.fresh(),
        }
    }

    fn param(&mut self, g: &mut Graph<A>, key: Key) -> RTy {
        RTy::Opaque(g.param_region(key))
    }

    fn unknown(&mut self, g: &mut Graph<A>) -> RTy {
        RTy::Opaque(g.fresh())
    }
}

/// A capture in a closure's body: each lifetime, and each part whose
/// structure isn't known, is a universal region of its own (B4.8).
struct CaptureCx {
    name: Symbol,
}

impl<A: MirAlloc> Cx<A> for CaptureCx {
    fn written(&self) -> bool {
        false
    }

    fn region(&mut self, g: &mut Graph<A>, _: &Region) -> Var {
        g.universal(Universal::Captures(self.name))
    }

    fn param(&mut self, g: &mut Graph<A>, key: Key) -> RTy {
        RTy::Opaque(g.param_region(key))
    }

    fn unknown(&mut self, g: &mut Graph<A>) -> RTy {
        RTy::Opaque(g.universal(Universal::Captures(self.name)))
    }
}

/// A field of a named type, whose lifetimes, elided, hold nothing
/// borrowed (Q45.5).
struct OwnedCx {
    owned: Var,
}

impl<A: MirAlloc> Cx<A> for OwnedCx {
    fn region(&mut self, _: &mut Graph<A>, _: &Region) -> Var {
        self.owned
    }

    fn param(&mut self, _: &mut Graph<A>, _: Key) -> RTy {
        RTy::None
    }

    fn unknown(&mut self, _: &mut Graph<A>) -> RTy {
        RTy::None
    }
}

struct Builder<'b, 'f, 'a, A: MirAlloc> {
    program: &'b Program,
    /// Each closure's captures, and what those checked so far need of
    /// them (B4.8).
    closures: &'b Closures<A>,
    id: BodyId,
    body: &'b Body<A>,
    facts: &'f mut TypeFacts<'a, A>,
    layouts: Layouts<'a, A>,
    g: Graph<A>,
    locals: Vec<LocalRegions>,
    borrows: Map<usize, Var, A>,
    /// `'body` (B1.4).
    body_var: Var,
    /// The signature's lifetimes, by name.
    names: Map<Symbol, Var, A>,
    /// The bounds the body is checked under, laid out.
    bounds: Vec<sig::Bound>,
    /// Known facts among universal regions, written and implied (B4.3).
    known: Vec<(Var, Var)>,
    /// Facts a trait `impl`'s member writes, each to be implied by
    /// `known` (B4.6).
    unproven: Vec<(Var, Var)>,
    /// The header facts of a `Drop` impl, whose member this is, each to
    /// be implied by `known` (B4.6).
    drop_unproven: Vec<(Var, Var)>,
    /// In a closure's body, each capture's layout, its regions universal
    /// (B4.8).
    captures: Map<Symbol, RTy, A>,
    /// Where each of those regions is in its capture's layout.
    slots: Map<Var, Slot, A>,
    /// The holes of the signature a call is matched against, one call's
    /// at a time.
    keys: Vec<Option<Key>>,
    /// The associated types a bound fixed at that call.
    fixed: Vec<Key>,
}

impl<A: MirAlloc> Builder<'_, '_, '_, A> {
    /// The layouts of the arguments and the result, from the signature
    /// (B4.1), with the facts it lets the body assume (B4.3).
    fn signature(&mut self, errors: &mut impl Extend<MirError>) -> Vec<RTy> {
        let body = self.body;
        let arity = body.arg_count as usize;
        let arg_types: Vec<TyId> = body.locals[1..=arity].iter().map(|l| l.ty).collect();
        let (args, ret) = match body.owner {
            BodyOwner::Routine(def) => {
                match sig::instantiate(&mut self.layouts, &mut self.g, def, Mode::Body, Some(arity))
                {
                    Some(inst) => {
                        if inst.needs_name {
                            errors.extend([MirError::ElisionNeedsName {
                                file: body.file,
                                span: body.span,
                            }]);
                        }
                        self.names = inst.names;
                        self.bounds =
                            sig::body_bounds(&mut self.layouts, &mut self.g, def, &mut self.names);
                        self.owned_bounds();
                        if let Some(Some(member)) = sig::trait_member(&self.layouts, def) {
                            self.impl_member(member, &inst.params, &inst.ret);
                            // B4.6: a `Drop` impl's header must follow from
                            // its self type, for a drop can't prove it.
                            let drop = sig::impl_item(&self.layouts, def)
                                .is_some_and(|i| self.facts.is_drop_impl(i));
                            if drop {
                                self.drop_unproven = inst.header_written;
                            } else {
                                self.known.extend(inst.header_written);
                            }
                            self.unproven = inst.own_written;
                            if let Some(rty) = &inst.self_rty {
                                self.layouts.implied(&mut self.g, rty, &mut self.known);
                            }
                            return Self::layouts(inst.params, inst.ret);
                        }
                        self.known.extend(inst.written);
                        if let Some(rty) = &inst.self_rty {
                            self.layouts.implied(&mut self.g, rty, &mut self.known);
                        }
                        (inst.params, inst.ret)
                    }
                    None => {
                        let args = sig::from_types(
                            &mut self.layouts,
                            &mut self.g,
                            &arg_types,
                            &mut self.names,
                        );
                        let ret = sig::from_types(
                            &mut self.layouts,
                            &mut self.g,
                            &[body.locals[0].ty],
                            &mut self.names,
                        );
                        (args, ret.into_iter().next().unwrap_or(RTy::None))
                    }
                }
            }
            BodyOwner::Const(_) | BodyOwner::Anon { .. } => {
                let ret = self.local_layout(body.locals[0].ty);
                let vars = ret.vars();
                let b = self.body_var;
                self.g.equate_all(&[b], &vars);
                (Vec::new(), ret)
            }
            BodyOwner::Closure { .. } => {
                // The lifetimes of the routine around it, each a region
                // from outside (B4.8).
                if let Some(routine) = self.closures.routine_of(self.id) {
                    for name in sig::declared_lifetimes(&self.layouts, routine) {
                        let var = self.g.universal(Universal::Named(name));
                        self.names.insert(name, var);
                    }
                    self.bounds =
                        sig::body_bounds(&mut self.layouts, &mut self.g, routine, &mut self.names);
                    self.owned_bounds();
                }
                // `_1` is the closure; its captures get regions as they
                // are reached (`project`). Its result is an ordinary
                // local: what it holds is bounded where it is called.
                let mut args = vec![RTy::None];
                args.extend(sig::from_types(
                    &mut self.layouts,
                    &mut self.g,
                    &arg_types[1..],
                    &mut self.names,
                ));
                let ret = self.local_layout(body.locals[0].ty);
                (args, ret)
            }
        };
        for rty in args.iter().chain([&ret]) {
            self.layouts.implied(&mut self.g, rty, &mut self.known);
        }
        Self::layouts(args, ret)
    }

    /// The result's layout, then the arguments'.
    fn layouts(args: Vec<RTy>, ret: RTy) -> Vec<RTy> {
        let mut out = vec![ret];
        out.extend(args);
        out
    }

    /// B4.6: a member of a trait `impl` knows the facts the trait's
    /// `member` gives, with the `impl`'s types in place, and no others of
    /// its own signature.
    fn impl_member(&mut self, member: cyallo_air::DefId, params: &[RTy], ret: &RTy) {
        let facts = sig::trait_facts(&mut self.layouts, &mut self.g, member, params, ret);
        self.known.extend(facts);
    }

    /// Q33.4: `T: Owned` holds `T: 'a` for every `'a`.
    fn owned_bounds(&mut self) {
        for bound in &self.bounds {
            if self.facts.is_owned_marker(bound.trait_def) {
                let region = self.g.param_region(bound.key);
                self.known.push((region, self.layouts.owned));
            }
        }
    }

    fn local_layout(&mut self, ty: TyId) -> RTy {
        let mut cx = LocalCx { names: &self.names };
        self.layouts.layout(&mut self.g, ty, &mut cx)
    }

    /// Every local's layout (B1.1).
    fn shapes(&mut self, signature: Vec<RTy>) {
        let body = self.body;
        let mut signature = signature.into_iter();
        for local in &body.locals {
            let rty = match signature.next() {
                Some(rty) => rty,
                None => match local.borrow {
                    Some(borrow) => {
                        let of = self.referent(local.ty);
                        let inner = if borrow.slice {
                            RTy::Node {
                                head: Head::Slice,
                                parts: vec![(Variance::Co, of)],
                            }
                        } else {
                            of
                        };
                        RTy::Ref {
                            region: Lt::Var(self.g.fresh()),
                            mutable: borrow.mutable,
                            inner: Box::new(inner),
                        }
                    }
                    None => self.referent(local.ty),
                },
            };
            self.locals.push(LocalRegions {
                vars: rty.vars(),
                reference: rty.reference(),
                rty,
            });
        }
        self.tie_closures();
    }

    /// Ties the result of each closure value to what its body returns. MIR
    /// makes one in a temporary of its own.
    fn tie_closures(&mut self) {
        let body = self.body;
        for statement in body.blocks.iter().flat_map(|b| &b.statements) {
            let StatementKind::Assign(dest, Rvalue::Closure { body: closure, .. }) =
                &statement.kind
            else {
                continue;
            };
            let Some(local) = self.locals.get_mut(dest.local.index()) else {
                continue;
            };
            if let RTy::Routine(routine) = &mut local.rty {
                tie(routine, self.closures.flows(*closure), self.body.alloc());
                local.vars = local.rty.vars();
            }
        }
    }

    /// The layout of a value of type `ty`, in a region of its own where
    /// checking gave none.
    fn referent(&mut self, ty: TyId) -> RTy {
        match ty {
            TyId::NONE => RTy::Opaque(self.g.fresh()),
            ty => self.local_layout(ty),
        }
    }

    /// The layout of the value at `place`.
    fn place(&mut self, place: &Place<A>) -> RTy {
        let mut cur = self.locals[place.local.index()].rty.clone();
        for i in 0..place.projection.len() {
            cur = self.project(cur, place, i);
        }
        cur
    }

    /// The layout reached by `place`'s `i`-th step from `cur`.
    fn project(&mut self, cur: RTy, place: &Place<A>, i: usize) -> RTy {
        let step = &place.projection[i];
        if i == 0
            && place.local == LocalId(1)
            && matches!(self.body.owner, BodyOwner::Closure { .. })
            && let Projection::Field(name) = step
        {
            return self.capture(*name);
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

    /// The type `place`'s first `i` steps reach. A closure's captures are
    /// typed where it is made, since its body doesn't know them.
    fn prefix_ty(&self, place: &Place<A>, i: usize) -> TyId {
        self.closures
            .place(
                self.facts.types,
                self.id,
                self.body,
                place.local,
                &place.projection[..i],
            )
            .filter(|c| c.by_ref.is_none())
            .map_or(TyId::NONE, |c| c.ty)
    }

    fn owned_layout(&mut self, ty: TyId) -> RTy {
        let mut cx = OwnedCx {
            owned: self.layouts.owned,
        };
        self.layouts.layout(&mut self.g, ty, &mut cx)
    }

    fn operand(&mut self, op: &Operand<A>) -> RTy {
        match op {
            Operand::Copy(place) | Operand::Move(place) => self.place(place),
            // B1.4.
            Operand::Constant(Constant::Text { .. }) => RTy::Ref {
                region: Lt::Var(self.body_var),
                mutable: false,
                inner: Box::new(RTy::None),
            },
            Operand::Constant(Constant::Routine(def, chosen)) => self.routine_value(*def, chosen),
            Operand::Constant(_) => RTy::None,
        }
    }

    /// B1.5: each reference a borrowed place goes through outlives the
    /// new one, outermost first, as far as the first `&`: what is behind
    /// a `&` can be copied out, so the path to it doesn't matter.
    /// Dereferencing a `gc` or `rc` pointer adds none.
    fn reborrow(&mut self, place: &Place<A>, region: Var) {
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
                            callee,
                            args,
                            dest,
                            chosen,
                            via,
                            ..
                        } = &term.kind
                        {
                            self.call(callee, args, dest, (chosen, *via));
                        }
                    }
                }
            }
        }
        self.g.span = None;
    }

    /// B1.2: `value` goes into `dest`.
    fn assign(&mut self, dest: &Place<A>, value: &Rvalue<A>, point: usize) {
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
            Rvalue::Closure { body, captures } => self.closure(&d, *body, captures),
            Rvalue::ToDyn {
                operand, chosen, ..
            } => self.coerce_dyn(&d, operand, chosen),
            // An undeclared property is read as a `&dynamic` into the
            // object, a loan of it (B5.1). What it refers to is `Owned`
            // (Q45.6), so no other region of the object's is in it.
            Rvalue::GetProp { object, name, .. }
                if let Some(place) = operand_place(object)
                    && !self.declares(place, *name) =>
            {
                let region = self.g.fresh();
                self.borrows.insert(point, region);
                self.reborrow(&place.project(Projection::Deref), region);
                for v in d.vars() {
                    self.g.outlives(region, v);
                }
            }
            Rvalue::GetProp { object, .. } | Rvalue::DeleteProp { object, .. } => {
                let src = self.operand(object).vars();
                self.g.equate_all(&src, &d.vars());
            }
            // What the reference is to is what the object holds there.
            Rvalue::GcRef { place, .. } => {
                let held = self.place(place).vars();
                let part = match &d {
                    RTy::Node { parts, .. } if parts.len() == 1 => parts[0].1.vars(),
                    other => other.vars(),
                };
                self.g.equate_all(&held, &part);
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

    /// True if the type of the object at `place`, behind references and
    /// pointers, declares the property `name`, whose value is then read by
    /// itself. One not known declares nothing, which only rejects more.
    fn declares(&self, place: &Place<A>, name: Symbol) -> bool {
        let types = self.facts.types;
        let mut ty = self.prefix_ty(place, place.projection.len());
        while let Some(inner) = types.deref(ty) {
            ty = inner;
        }
        types
            .fields(ty)
            .is_some_and(|fields| fields.iter().any(|f| f.name == name))
    }

    /// B4.6: a reference seen as a reference to a trait object, `d`. The
    /// value behind it outlives the object's bound, and each `impl` chosen
    /// for its type has its header proven here, its trait's arguments the
    /// object's: once the type is erased, nothing is left to prove it, and
    /// a call through the object needs no proof of its own.
    fn coerce_dyn(&mut self, d: &RTy, operand: &Operand<A>, chosen: &[Chosen]) {
        let src = self.operand(operand);
        let (
            RTy::Ref {
                region: from,
                inner: value,
                ..
            },
            RTy::Ref {
                region: to,
                mutable,
                inner: object,
            },
        ) = (&src, d)
        else {
            return self.g.relate(&src, d, Variance::Co);
        };
        let (
            Lt::Var(from),
            Lt::Var(to),
            RTy::Node {
                head: Head::Dyn,
                parts,
            },
        ) = (from, to, &**object)
        else {
            return self.g.relate(&src, d, Variance::Co);
        };
        self.g.outlives(*from, *to);
        for (_, bound) in parts.iter().take(1) {
            for bound in bound.vars() {
                self.g.outlives(bound, *to);
                for v in value.vars() {
                    self.g.outlives(v, bound);
                }
            }
        }
        // As for an argument, a value only read may be seen at a subtype.
        let given = if *mutable {
            (**value).clone()
        } else {
            let given = self.g.fresh_copy(value);
            self.g.relate(value, &given, Variance::Co);
            given
        };
        let asked: Vec<sig::Bound> = parts
            .iter()
            .skip(1)
            .filter_map(|(_, part)| match part {
                RTy::Node {
                    head: Head::Trait(trait_def),
                    parts,
                } => Some(sig::Bound {
                    // A trait with an associated `const` makes no object,
                    // so a coercion has none to prove.
                    consts: Vec::new(),
                    key: Key::SelfTy,
                    trait_def: *trait_def,
                    args: parts.iter().map(|(_, a)| a.clone()).collect(),
                }),
                _ => None,
            })
            .collect();
        let asked: Vec<&sig::Bound> = asked.iter().collect();
        for c in chosen {
            self.chosen_impl(c, &given, &asked);
        }
    }

    /// Where the `i`-th operand of an aggregate goes in `dest`.
    fn aggregate_part(&mut self, dest: &Place<A>, d: &RTy, kind: &Aggregate<A>, i: usize) -> RTy {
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
}
