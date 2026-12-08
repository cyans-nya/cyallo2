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

use std::collections::HashMap;

use cyallo_air::program::Program;
use cyallo_air::types::{Chosen, ChosenFor, Region, TyId, TyKind};
use cyallo_lexer::{Span, Symbol};

use super::closures::{Closures, Need, SELF, Slot};
use super::layout::{Cx, Layouts};
use super::liveness::liveness;
use super::rty::{Graph, Head, Key, Lt, RTy, Unify, Universal, Variance};
use super::sig::{self, Mode};
use super::types::TypeFacts;
use super::universals::{Universals, known_facts, region_name};
use super::{At, Points, rvalue_operands};
use crate::bits::BitSet;
use crate::error::{MirError, RegionName};
use crate::mir::{
    Aggregate, Body, BodyId, BodyOwner, Callee, Capture, Constant, LocalId, LocalKind, LocalName,
    Operand, Place, Projection, Rvalue, StatementKind, TerminatorKind,
};
use crate::ty::place_ty;

mod chosen;

use chosen::{by_value, peel_refs};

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
/// universal region that must outlive one it isn't known to (B1.7). In a
/// closure's body, one capture that must outlive another isn't reported
/// but returned, to be proven where the closure is made (B4.8).
pub(super) fn solve(
    program: &Program,
    (id, body): (BodyId, &Body),
    points: &Points,
    facts: &mut TypeFacts<'_>,
    closures: &Closures,
    errors: &mut Vec<MirError>,
) -> (Regions, Vec<Need>) {
    let mut g = Graph::default();
    let owned = g.universal(Universal::Owned);
    let body_var = g.universal(Universal::Body);
    let layouts = Layouts::new(facts.types, owned);
    let mut builder = Builder {
        program,
        closures,
        id,
        body,
        facts,
        layouts,
        g,
        locals: Vec::new(),
        borrows: HashMap::new(),
        body_var,
        names: HashMap::new(),
        known: Vec::new(),
        unproven: Vec::new(),
        drop_unproven: Vec::new(),
        captures: HashMap::new(),
        slots: HashMap::new(),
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
    // B4.6: what a trait `impl`'s member writes must follow from what it
    // knows; it is then assumed, so the body isn't blamed for it again.
    let known = known_facts(&g.universals, &builder.known);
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
    let known = known_facts(&g.universals, &builder.known);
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
    (regions, needs)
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

/// A capture in a closure's body: each lifetime, and each part whose
/// structure isn't known, is a universal region of its own (B4.8).
struct CaptureCx {
    name: Symbol,
}

impl Cx for CaptureCx {
    fn region(&mut self, g: &mut Graph, _: &Region) -> Var {
        g.universal(Universal::Captures(self.name))
    }

    fn param(&mut self, _: &mut Graph, _: Key) -> RTy {
        RTy::None
    }

    fn unknown(&mut self, g: &mut Graph) -> RTy {
        RTy::Opaque(g.universal(Universal::Captures(self.name)))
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
    program: &'b Program,
    /// Each closure's captures, and what those checked so far need of
    /// them (B4.8).
    closures: &'b Closures,
    id: BodyId,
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
    /// Facts a trait `impl`'s member writes, each to be implied by
    /// `known` (B4.6).
    unproven: Vec<(Var, Var)>,
    /// The header facts of a `Drop` impl, whose member this is, each to
    /// be implied by `known` (B4.6).
    drop_unproven: Vec<(Var, Var)>,
    /// In a closure's body, each capture's layout, its regions universal
    /// (B4.8).
    captures: HashMap<Symbol, RTy>,
    /// Where each of those regions is in its capture's layout.
    slots: HashMap<Var, Slot>,
}

impl Builder<'_, '_, '_> {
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
                        let args = sig::from_types(&mut self.layouts, &mut self.g, &arg_types);
                        let ret =
                            sig::from_types(&mut self.layouts, &mut self.g, &[body.locals[0].ty]);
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
            Operand::Constant(Constant::Routine(def, chosen)) => self.routine_value(*def, chosen),
            Operand::Constant(_) => RTy::None,
        }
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
                            callee,
                            args,
                            dest,
                            chosen,
                            ..
                        } = &term.kind
                        {
                            self.call(callee, args, dest, chosen);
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
            Rvalue::Closure { body, captures } => self.closure(&d, *body, captures),
            Rvalue::ToDyn {
                operand, chosen, ..
            } => self.coerce_dyn(&d, operand, chosen),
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

    /// B4.6: a reference seen as a reference to a trait object, `d`. The
    /// value behind it outlives the new reference, and each `impl` chosen
    /// for its type has its header proven here: once the type is erased,
    /// nothing is left to prove it, and a call through the object needs
    /// no proof of its own.
    fn coerce_dyn(&mut self, d: &RTy, operand: &Operand, chosen: &[Chosen]) {
        let src = self.operand(operand);
        self.g.relate(&src, d, Variance::Co);
        let (
            RTy::Ref { inner, .. },
            RTy::Ref {
                region: Lt::Var(object),
                ..
            },
        ) = (&src, d)
        else {
            return;
        };
        for v in inner.vars() {
            self.g.outlives(v, *object);
        }
        // As for an argument, the value may be seen at a subtype.
        let given = self.g.fresh_copy(inner);
        self.g.relate(inner, &given, Variance::Co);
        for c in chosen {
            self.chosen_impl(c, &given);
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

    /// In a closure's body, the capture `name`: laid out as its type,
    /// each region a universal region of its own, which knows what the
    /// layout implies (B4.8). A capture whose type isn't known is one
    /// region.
    fn capture(&mut self, name: Symbol) -> RTy {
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
            self.slots.entry(var).or_insert(Slot {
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
    fn closure(&mut self, d: &RTy, body: BodyId, captures: &[Capture]) {
        let mut held: HashMap<Symbol, Vec<Var>> = HashMap::new();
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
        let at = |slot: &Slot| -> Vec<Var> {
            let vars = held.get(&slot.name).map_or(&[][..], Vec::as_slice);
            if vars.len() == slot.of {
                vec![vars[slot.index]]
            } else {
                vars.to_vec()
            }
        };
        for need in self.closures.needs(body) {
            let subs = at(&need.shorter);
            for sup in at(&need.longer) {
                for &sub in &subs {
                    self.g.outlives(sup, sub);
                }
            }
        }
    }

    /// B4.4: a call relates its arguments and result through the
    /// callee's signature, and proves the callee's facts.
    fn call(&mut self, callee: &Callee, args: &[Operand], dest: &Place, chosen: &[Chosen]) {
        // B4.6: a trait's member, by path (`Trait::member(x)`) or by lang
        // item (`for`), whose `impl` was chosen for `Self`: that `impl`'s
        // member of the same name is what is called, where it has one.
        let name = match callee {
            Callee::Path(file, expr) => sig::path_name(&self.layouts, (*file, *expr)),
            Callee::Routine(def) => sig::trait_member_name(&self.layouts, *def),
            _ => None,
        };
        if let Some(name) = name
            && let Some(member) = chosen.iter().find_map(|c| {
                (c.of == ChosenFor::SelfType)
                    .then(|| sig::impl_member(&self.layouts, c.impl_def, name))
                    .flatten()
            })
        {
            return self.call(&Callee::Routine(member), args, dest, chosen);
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
                // B0: every fact the callee knows is proven here, its
                // `impl`'s header's among them (B4.6).
                let fill = |k: Option<super::rty::Key>| {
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
                        self.chosen_impl(c, given);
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
            Callee::Operator { trait_name, .. } => {
                self.worst(&args, &d);
                // B4.6: an operator's `impl` is chosen for its receiver's
                // type, taken by value or behind a reference.
                // As for an argument, the value may be seen at a subtype.
                if let Some(receiver) = args.first() {
                    let receiver = if by_value(trait_name) {
                        receiver.clone()
                    } else {
                        peel_refs(receiver)
                    };
                    let given = self.g.fresh_copy(&receiver);
                    self.g.relate(&receiver, &given, Variance::Co);
                    for c in chosen {
                        self.chosen_impl(c, &given);
                    }
                }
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
