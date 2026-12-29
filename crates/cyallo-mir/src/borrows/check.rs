//! Loans, and the accesses that conflict with them (B2, B3), `mut`
//! (B2.5), and gc effects (B5).

use crate::map::{Map, Set, map_in, set_in};
use crate::mir::MirAlloc;
use std::borrow::Cow;
use std::collections::VecDeque;

use cyallo_air::program::Program;
use cyallo_air::types::TyKind;
use cyallo_lexer::Span;

use super::closures::{Captured, Closures};
use super::gc;
use super::liveness::drop_acts;
use super::regions::{Regions, Var};
use super::types::TypeFacts;
use super::{At, Points, index_locals, operand_place, place_name, rvalue_operands};
use crate::bits::BitSet;
use crate::dataflow::{self, Flow, State};
use crate::error::{Access, Change, GcEffect, Immutable, LoanKind, MirError};
use crate::mir::{
    BlockId, Body, BodyId, BodyOwner, Callee, LocalId, LocalKind, LocalName, Operand, Place,
    Projection, Rvalue, StatementKind, TerminatorKind,
};

/// A loan: what one `&` or `&mut` lends, and for how long (B2.1).
struct Loan<A: MirAlloc> {
    point: usize,
    place: Place<A>,
    mutable: bool,
    region: Var,
    span: Span,
    /// For a two-phase borrow (B2.6): the point of its one use, where it
    /// becomes a `&mut`, and the local that holds it until then.
    two_phase: Option<(Option<usize>, crate::mir::LocalId)>,
    /// A gc loan (B5.1): its place goes through a `gc` or `rc` pointer
    /// that isn't `frozen`.
    gc: bool,
    /// The local that holds the `gc` or `frozen gc` object it is into
    /// (B5.5).
    hold: Option<LocalId>,
    /// It is into one that nothing holds.
    unheld: bool,
    /// The position of the last dereference of `place` that isn't a
    /// lasting one (B5.7). Writing what comes before it leaves what is
    /// borrowed as it was.
    breaks: Option<usize>,
}

/// Where each hold of a body was copied from (B5.5), by local. A reference
/// made through a hold is one into what the user wrote, so it is checked
/// and named as that.
struct Holds<'a, A: MirAlloc>(Map<LocalId, &'a Place<A>, A>);

impl<'a, A: MirAlloc> Holds<'a, A> {
    fn new(body: &'a Body<A>) -> Self {
        let mut from = map_in(body.alloc());
        for statement in body.blocks.iter().flat_map(|b| &b.statements) {
            if let Some((hold, place)) = held(body, &statement.kind) {
                from.insert(hold, place);
            }
        }
        Self(from)
    }

    /// `place` as it was written.
    fn written<'p>(&self, place: &'p Place<A>) -> Cow<'p, Place<A>> {
        match self.0.get(&place.local) {
            Some(&from) => {
                let mut whole = from.clone();
                whole.projection.extend_from_slice(&place.projection);
                Cow::Owned(whole)
            }
            None => Cow::Borrowed(place),
        }
    }
}

/// The hold a statement sets, and the pointer it copies.
fn held<'a, A: MirAlloc>(
    body: &Body<A>,
    kind: &'a StatementKind<A>,
) -> Option<(LocalId, &'a Place<A>)> {
    match kind {
        StatementKind::Assign(dest, Rvalue::Use(Operand::Copy(from)))
            if body.local(dest.local).kind == LocalKind::Hold =>
        {
            Some((dest.local, from))
        }
        _ => None,
    }
}

/// Whether an access reads or changes what it touches (B2.3).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Write,
}

/// How far an access reaches (B2.2): through references in the place
/// (`Deep`), or only the place itself and what is inside it (`Shallow`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Depth {
    Shallow,
    Deep,
}

/// One access at a point. Its place is borrowed from the body, except a
/// local's whole place or a loan's, which hold no projection to copy.
struct Touch<'a, A: MirAlloc> {
    place: Cow<'a, Place<A>>,
    kind: Kind,
    depth: Depth,
    access: Access,
    /// A two-phase loan being activated, which doesn't conflict with
    /// itself.
    activates: Option<usize>,
}

pub(super) fn run<A: MirAlloc>(
    program: &Program,
    (id, body): (BodyId, &Body<A>),
    closures: &Closures<A>,
    points: &Points,
    regions: &Regions<A>,
    facts: &mut TypeFacts<'_, A>,
    errors: &mut impl Extend<MirError>,
) {
    let holds = Holds::new(body);
    let loans = loans((id, closures), body, points, regions, facts, &holds);
    let mut checker = Checker {
        closure: (id, closures),
        program,
        body,
        points,
        regions,
        facts,
        at_point: map_in(body.alloc()),
        loans,
        holds,
        reported: set_in(body.alloc()),
        found: Vec::new(),
    };
    let points_of = checker.loans.iter().enumerate();
    checker
        .at_point
        .extend(points_of.map(|(i, l)| (l.point, i)));
    checker.check_unheld();
    let entry = checker.in_scope();
    let flow = dataflow::analyze(body);
    // Each block starts from its entry state, copied into buffers kept for
    // the whole body, as are the accesses of each point.
    let mut state = BitSet::new(0);
    let mut init = flow.entry[0].clone();
    let mut touches = Vec::new();
    for block in body.block_ids() {
        state.clone_from(&entry[block.index()]);
        init.clone_from(&flow.entry[block.index()]);
        for (point, at) in points.of_block(body, block) {
            checker.leave_regions(&mut state, point);
            checker.mutability(&at, &init, &flow);
            touches.clear();
            checker.touches(&at, point, &mut touches);
            for touch in &touches {
                checker.check(&state, touch, point, block, at.span());
            }
            if let Some(effect) =
                gc::effect(checker.facts, (id, closures), body, &regions.locals, &at)
            {
                checker.check_gc(&state, effect, point, block, at.span());
            }
            if let At::Statement(stmt) = &at
                && let StatementKind::StorageDead(local) = stmt.kind
            {
                checker.check_held(&state, local);
            }
            if let At::Terminator(term) = &at
                && matches!(term.kind, TerminatorKind::Return)
            {
                checker.check_escapes(&state);
            }
            checker.transfer(&mut state, &at, point);
            advance(&mut init, &flow, &at);
        }
    }
    errors.extend(checker.found);
}

/// What an rvalue lends.
struct Lent<'a, A: MirAlloc> {
    mutable: bool,
    two_phase: bool,
    /// What is lent, or for a property the pointer or view it is read
    /// through.
    place: &'a Place<A>,
    /// A property's value, which lies in the object (B5.1).
    property: bool,
}

/// What `value` makes a new reference to, if it makes one. Every rvalue is
/// named: one that made a reference with no loan would be checked by
/// nothing.
fn lent<A: MirAlloc>(value: &Rvalue<A>) -> Option<Lent<'_, A>> {
    match value {
        Rvalue::Ref {
            mutable,
            place,
            two_phase,
        } => Some(Lent {
            mutable: *mutable,
            two_phase: *two_phase,
            place,
            property: false,
        }),
        // A property the object's type doesn't declare is read as a
        // `&dynamic` into it; one it does has no region here, and is no
        // loan. A constant is no object.
        Rvalue::GetProp { object, .. } => operand_place(object).map(|place| Lent {
            mutable: false,
            two_phase: false,
            place,
            property: true,
        }),
        // These pass on references they are given, whose loans are known,
        // or hold none.
        Rvalue::Use(_)
        | Rvalue::Cast { .. }
        | Rvalue::ToDyn { .. }
        | Rvalue::Aggregate(..)
        | Rvalue::Repeat(..)
        | Rvalue::Alloc(..)
        | Rvalue::DeleteProp { .. }
        | Rvalue::Closure { .. }
        | Rvalue::Specialize(_)
        | Rvalue::Binary(..)
        | Rvalue::Unary(..)
        | Rvalue::Discriminant(_)
        | Rvalue::Len(_)
        | Rvalue::GcRef { .. } => None,
    }
}

/// Every loan of the body, with where each two-phase one is used.
fn loans<A: MirAlloc>(
    closure: (BodyId, &Closures<A>),
    body: &Body<A>,
    points: &Points,
    regions: &Regions<A>,
    facts: &mut TypeFacts<'_, A>,
    holds: &Holds<'_, A>,
) -> Vec<Loan<A>> {
    let mut out = Vec::new();
    for block in body.block_ids() {
        for (point, at) in points.of_block(body, block) {
            let At::Statement(stmt) = at else { continue };
            let StatementKind::Assign(dest, value) = &stmt.kind else {
                continue;
            };
            let Some(Lent {
                mutable,
                two_phase,
                place,
                property,
            }) = lent(value)
            else {
                continue;
            };
            let Some(&region) = regions.borrows.get(&point) else {
                continue;
            };
            let two_phase = (two_phase && dest.projection.is_empty())
                .then(|| (use_of(body, points, dest), dest.local));
            let gc = property || gc::through_gc(facts.types, closure, body, &regions.locals, place);
            let hold = (body.local(place.local).kind == LocalKind::Hold).then_some(place.local);
            let unheld = !property && gc::unheld(facts.types, closure, body, place);
            let mut place = holds.written(place).into_owned();
            if property {
                place = place.project(Projection::Deref);
            }
            let breaks = gc::derefs(facts.types, closure, body, &place)
                .filter(|&(_, lasting)| !lasting)
                .last()
                .map(|(i, _)| i);
            out.push(Loan {
                breaks,
                point,
                place,
                mutable,
                region,
                span: stmt.span,
                two_phase,
                gc,
                hold,
                unheld,
            });
        }
    }
    out
}

/// The point of the first operand that reads `holder` whole.
fn use_of<A: MirAlloc>(body: &Body<A>, points: &Points, holder: &Place<A>) -> Option<usize> {
    for block in body.block_ids() {
        for (point, at) in points.of_block(body, block) {
            if operands(&at).any(|op| operand_place(op) == Some(holder)) {
                return Some(point);
            }
        }
    }
    None
}

/// What holds a point's operands: up to two on their own, an rvalue, and
/// a list of them.
type Read<'a, A> = (
    [Option<&'a Operand<A>>; 2],
    Option<&'a Rvalue<A>>,
    &'a [Operand<A>],
);

/// The operands a point reads.
fn operands<'a, A: MirAlloc>(at: &At<'a, A>) -> impl Iterator<Item = &'a Operand<A>> {
    let (pair, rvalue, args): Read<'a, A> = match at {
        At::Statement(stmt) => match &stmt.kind {
            StatementKind::Assign(_, value) => ([None, None], Some(value), &[]),
            StatementKind::SetProp { object, value, .. } => {
                ([Some(object), Some(value)], None, &[])
            }
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {
                ([None, None], None, &[])
            }
        },
        At::Terminator(term) => match &term.kind {
            TerminatorKind::Switch { discr, .. } => ([Some(discr), None], None, &[]),
            TerminatorKind::Call { callee, args, .. } => {
                let callee = match callee {
                    Callee::Value(op) | Callee::Prop { object: op, .. } => Some(op),
                    Callee::Routine(_)
                    | Callee::Operator(_)
                    | Callee::Init { .. }
                    | Callee::Path(..) => None,
                };
                ([callee, None], None, args)
            }
            TerminatorKind::Goto(_)
            | TerminatorKind::Drop { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => ([None, None], None, &[]),
        },
    };
    pair.into_iter()
        .flatten()
        .chain(rvalue.into_iter().flat_map(rvalue_operands))
        .chain(args)
}

/// Moves the initialization state past one point.
fn advance<A: MirAlloc>(state: &mut State, flow: &Flow<A>, at: &At<'_, A>) {
    let events = match at {
        At::Statement(stmt) => dataflow::statement_events(&stmt.kind),
        At::Terminator(term) => dataflow::terminator_events(&term.kind),
    };
    for e in &events {
        state.apply(&flow.paths, e);
    }
}

/// True if an access to `access` reaches the loan of `loan` (B2.4).
/// `aliased` says if both go through a `gc` or `rc` pointer: two such
/// pointers may name one object, so the places may overlap whatever local
/// each starts at (B5.2).
fn conflicts<A: MirAlloc>(
    of: &Loan<A>,
    access: &Place<A>,
    depth: Depth,
    aliased: impl FnOnce() -> bool,
) -> bool {
    let loan = &of.place;
    if loan.local != access.local {
        return aliased();
    }
    for (a, b) in loan.projection.iter().zip(&access.projection) {
        let disjoint = match (a, b) {
            (Projection::Field(x), Projection::Field(y)) => x != y,
            (Projection::TupleField(x), Projection::TupleField(y)) => x != y,
            (Projection::Downcast { index: x, .. }, Projection::Downcast { index: y, .. }) => {
                x != y
            }
            _ => false,
        };
        if disjoint {
            return false;
        }
    }
    let shared = access.projection.len();
    if loan.projection.len() <= shared {
        return true;
    }
    depth == Depth::Deep || of.breaks.is_none_or(|at| at < shared)
}

struct Checker<'a, 'f, 't, A: MirAlloc> {
    /// The body's id and what closures capture, to type a capture.
    closure: (BodyId, &'a Closures<A>),
    program: &'a Program,
    body: &'a Body<A>,
    points: &'a Points,
    regions: &'a Regions<A>,
    facts: &'f mut TypeFacts<'t, A>,
    loans: Vec<Loan<A>>,
    holds: Holds<'a, A>,
    at_point: Map<usize, usize, A>,
    reported: Set<(u32, u32), A>,
    found: Vec<MirError>,
}

impl<'a, A: MirAlloc> Checker<'a, '_, '_, A> {
    /// The loans in scope as each block begins (B2.1).
    fn in_scope(&mut self) -> Vec<BitSet> {
        let count = self.loans.len();
        let body = self.body;
        let mut entry: Vec<Option<BitSet>> = vec![None; body.blocks.len()];
        entry[BlockId::START.index()] = Some(BitSet::new(count));
        let mut work = vec![BlockId::START];
        // One block's state, refilled from its entry for each block.
        let mut state = BitSet::new(0);
        while let Some(block) = work.pop() {
            let Some(at_entry) = &entry[block.index()] else {
                continue;
            };
            state.clone_from(at_entry);
            for (point, at) in self.points.of_block(body, block) {
                self.leave_regions(&mut state, point);
                self.transfer(&mut state, &at, point);
            }
            for next in body.block(block).terminator.kind.successors() {
                let changed = match &mut entry[next.index()] {
                    Some(s) => s.union(&state),
                    slot @ None => {
                        *slot = Some(state.clone());
                        true
                    }
                };
                if changed && !work.contains(&next) {
                    work.push(next);
                }
            }
        }
        entry
            .into_iter()
            .map(|s| s.unwrap_or_else(|| BitSet::new(count)))
            .collect()
    }

    /// A loan whose region doesn't hold `point` is out of scope there,
    /// and on every path on from it.
    fn leave_regions(&self, state: &mut BitSet, point: usize) {
        let gone: Vec<usize> = state
            .iter()
            .filter(|&i| !self.regions.contains(self.loans[i].region, point))
            .collect();
        for i in gone {
            state.remove(i);
        }
    }

    /// What a point does to the loans in scope: a borrow adds one, and
    /// setting a whole local ends the loans through it (B2.1).
    fn transfer(&self, state: &mut BitSet, at: &At<'_, A>, point: usize) {
        let set = match at {
            At::Statement(stmt) => match &stmt.kind {
                StatementKind::Assign(dest, _) if dest.projection.is_empty() => Some(dest.local),
                StatementKind::StorageDead(l) => Some(*l),
                StatementKind::Assign(..)
                | StatementKind::StorageLive(_)
                | StatementKind::SetProp { .. } => None,
            },
            At::Terminator(term) => match &term.kind {
                TerminatorKind::Call { dest, .. } if dest.projection.is_empty() => Some(dest.local),
                TerminatorKind::Call { .. }
                | TerminatorKind::Goto(_)
                | TerminatorKind::Switch { .. }
                | TerminatorKind::Drop { .. }
                | TerminatorKind::Return
                | TerminatorKind::Unreachable => None,
            },
        };
        if let Some(local) = set {
            let ended: Vec<usize> = state
                .iter()
                .filter(|&i| {
                    // A gc loan stays: the object it borrows from may still
                    // be reached through another `gc` or `rc` pointer, or
                    // through the one written again, so it doesn't end
                    // with the pointer that reached it. That only rejects
                    // more. A held object is kept by its hold.
                    let loan = &self.loans[i];
                    match loan.hold {
                        Some(hold) => hold == local,
                        None => loan.place.local == local && loan.breaks.is_some() && !loan.gc,
                    }
                })
                .collect();
            for i in ended {
                state.remove(i);
            }
        }
        if let Some(&loan) = self.at_point.get(&point) {
            state.insert(loan);
        }
    }

    /// The accesses a point makes, in order (B2.2).
    fn touches(&mut self, at: &At<'a, A>, point: usize, out: &mut impl Extend<Touch<'a, A>>) {
        // The borrow a hold is for reads the pointer: a touch there, of the
        // place as written, checks it with only what it borrows.
        if let At::Statement(stmt) = at
            && held(self.body, &stmt.kind).is_some()
        {
            return;
        }
        for op in operands(at) {
            if let Some(place) = operand_place(op) {
                let (kind, access) = match op {
                    Operand::Move(_) => (Kind::Write, Access::Move),
                    Operand::Copy(_) | Operand::Constant(_) => (Kind::Read, Access::Use),
                };
                self.index_reads(place, out);
                // B2.2: what a `gc` pointer points to isn't part of it.
                let depth = if gc::is_pointer(self.facts.types, self.closure, self.body, place) {
                    Depth::Shallow
                } else {
                    Depth::Deep
                };
                out.extend([Touch {
                    place: Cow::Borrowed(place),
                    kind,
                    depth,
                    access,
                    activates: None,
                }]);
                // The one use of a two-phase borrow activates it (B2.6).
                for (i, loan) in self.loans.iter().enumerate() {
                    if let Some((Some(used), holder)) = loan.two_phase
                        && used == point
                        && place.projection.is_empty()
                        && place.local == holder
                    {
                        out.extend([Touch {
                            place: Cow::Owned(loan.place.clone()),
                            kind: Kind::Write,
                            depth: Depth::Deep,
                            access: Access::BorrowMut,
                            activates: Some(i),
                        }]);
                    }
                }
            }
        }
        match at {
            At::Statement(stmt) => match &stmt.kind {
                StatementKind::Assign(dest, value) => {
                    match value {
                        Rvalue::Ref {
                            mutable,
                            place,
                            two_phase,
                        } => {
                            self.index_reads(place, out);
                            let writes = *mutable && !*two_phase;
                            out.extend([Touch {
                                place: self.holds.written(place),
                                kind: if writes { Kind::Write } else { Kind::Read },
                                depth: Depth::Deep,
                                access: if *mutable {
                                    Access::BorrowMut
                                } else {
                                    Access::BorrowShared
                                },
                                activates: None,
                            }]);
                        }
                        Rvalue::Discriminant(place)
                        | Rvalue::Len(place)
                        | Rvalue::GcRef { place, .. } => {
                            self.index_reads(place, out);
                            out.extend([Touch {
                                place: Cow::Borrowed(place),
                                kind: Kind::Read,
                                depth: Depth::Shallow,
                                access: Access::Use,
                                activates: None,
                            }]);
                        }
                        // What these read are operands, taken above.
                        Rvalue::Use(_)
                        | Rvalue::Binary(..)
                        | Rvalue::Unary(..)
                        | Rvalue::Cast { .. }
                        | Rvalue::ToDyn { .. }
                        | Rvalue::Aggregate(..)
                        | Rvalue::Repeat(..)
                        | Rvalue::Alloc(..)
                        | Rvalue::GetProp { .. }
                        | Rvalue::DeleteProp { .. }
                        | Rvalue::Closure { .. }
                        | Rvalue::Specialize(_) => {}
                    }
                    self.index_reads(dest, out);
                    out.extend([Touch {
                        place: Cow::Borrowed(dest),
                        kind: Kind::Write,
                        depth: Depth::Shallow,
                        access: Access::Assign,
                        activates: None,
                    }]);
                }
                StatementKind::StorageDead(local) => out.extend([Touch {
                    place: Cow::Owned(self.body.place(*local)),
                    kind: Kind::Write,
                    depth: Depth::Shallow,
                    access: Access::StorageEnd,
                    activates: None,
                }]),
                StatementKind::StorageLive(_) | StatementKind::SetProp { .. } => {}
            },
            At::Terminator(term) => match &term.kind {
                TerminatorKind::Call { dest, .. } => {
                    self.index_reads(dest, out);
                    out.extend([Touch {
                        place: Cow::Borrowed(dest),
                        kind: Kind::Write,
                        depth: Depth::Shallow,
                        access: Access::Assign,
                        activates: None,
                    }]);
                }
                TerminatorKind::Drop { place, .. }
                    if drop_acts(self.body, place, self.facts, &self.regions.locals) =>
                {
                    out.extend([Touch {
                        place: Cow::Borrowed(place),
                        kind: Kind::Write,
                        depth: Depth::Deep,
                        access: Access::Drop,
                        activates: None,
                    }]);
                }
                // A closure's captures have no `StorageDead`, and its type
                // doesn't tie its result to the closure's own life, so what
                // it holds by value ends for its body here (B4.8).
                TerminatorKind::Return if matches!(self.body.owner, BodyOwner::Closure { .. }) => {
                    out.extend([Touch {
                        place: Cow::Owned(self.body.place(LocalId(1))),
                        kind: Kind::Write,
                        depth: Depth::Shallow,
                        access: Access::StorageEnd,
                        activates: None,
                    }]);
                }
                TerminatorKind::Drop { .. }
                | TerminatorKind::Goto(_)
                | TerminatorKind::Switch { .. }
                | TerminatorKind::Return
                | TerminatorKind::Unreachable => {}
            },
        }
    }

    /// The reads of the locals a place indexes by.
    fn index_reads(&self, place: &Place<A>, out: &mut impl Extend<Touch<'a, A>>) {
        out.extend(index_locals(place).map(|local| Touch {
            place: Cow::Owned(self.body.place(local)),
            kind: Kind::Read,
            depth: Depth::Shallow,
            access: Access::Use,
            activates: None,
        }));
    }

    /// Checks one access against the loans in scope (B2.3).
    fn check(
        &mut self,
        state: &BitSet,
        touch: &Touch<A>,
        point: usize,
        block: BlockId,
        span: Span,
    ) {
        for i in state.iter() {
            if touch.activates == Some(i) {
                continue;
            }
            let loan = &self.loans[i];
            // A write through a `gc` pointer is a gc effect, checked
            // against every gc loan on its own (B5.2).
            let aliased = || {
                touch.kind == Kind::Read
                    && loan.gc
                    && gc::through_gc(
                        self.facts.types,
                        self.closure,
                        self.body,
                        &self.regions.locals,
                        &touch.place,
                    )
            };
            if !conflicts(loan, &touch.place, touch.depth, aliased) {
                continue;
            }
            let lends_mut = loan.mutable && !self.reserved(loan, point);
            if touch.kind == Kind::Read && !lends_mut {
                continue;
            }
            let name = place_name(self.program, self.body, &touch.place)
                .or_else(|| place_name(self.program, self.body, &loan.place));
            // A value that doesn't live long enough is shown at its
            // borrow, as Rust does: the scope's end is the whole block.
            let span = if touch.access == Access::StorageEnd {
                loan.span
            } else {
                span
            };
            if !self.reported.insert((span.start, span.end)) {
                return;
            }
            let later = self.later_use(loan.region, point, block);
            self.found.push(MirError::Borrowed {
                file: self.body.file,
                span,
                name: name.map(Into::into),
                access: touch.access,
                loan: if lends_mut {
                    LoanKind::Mutable
                } else {
                    LoanKind::Shared
                },
                borrowed: loan.span,
                later,
            });
            return;
        }
    }

    /// B5.2: a gc effect is a deep write to every gc loan in scope.
    fn check_gc(
        &mut self,
        state: &BitSet,
        effect: GcEffect,
        point: usize,
        block: BlockId,
        span: Span,
    ) {
        let Some(i) = state.iter().find(|&i| self.loans[i].gc) else {
            return;
        };
        if !self.reported.insert((span.start, span.end)) {
            return;
        }
        let loan = &self.loans[i];
        let lends_mut = loan.mutable && !self.reserved(loan, point);
        let (name, borrowed, region) = (
            place_name(self.program, self.body, &loan.place),
            loan.span,
            loan.region,
        );
        let later = self.later_use(region, point, block);
        self.found.push(MirError::Borrowed {
            file: self.body.file,
            span,
            name: name.map(Into::into),
            access: Access::GcEffect(effect),
            loan: if lends_mut {
                LoanKind::Mutable
            } else {
                LoanKind::Shared
            },
            borrowed,
            later,
        });
    }

    /// B5.4: a gc loan still in scope where the body returns has left it,
    /// in the result, through a `&mut` parameter or in a capture. The
    /// caller doesn't know it as a gc loan, so nothing there would end it.
    fn check_escapes(&mut self, state: &BitSet) {
        for i in state.iter() {
            let loan = &self.loans[i];
            if loan.gc && self.reported.insert((loan.span.start, loan.span.end)) {
                self.found.push(MirError::GcEscapes {
                    file: self.body.file,
                    span: loan.span,
                });
            }
        }
    }

    /// B5.5: a loan into a `gc` object nothing keeps alive is rejected,
    /// however short.
    fn check_unheld(&mut self) {
        for loan in self.loans.iter().filter(|l| l.unheld) {
            if self.reported.insert((loan.span.start, loan.span.end)) {
                self.found.push(MirError::GcLoanOutlives {
                    file: self.body.file,
                    span: loan.span,
                });
            }
        }
    }

    /// B5.5: a loan into a `gc` object still in scope where `hold`, which
    /// keeps the object alive for it, ends.
    fn check_held(&mut self, state: &BitSet, hold: LocalId) {
        for i in state.iter() {
            let loan = &self.loans[i];
            if loan.hold == Some(hold) && self.reported.insert((loan.span.start, loan.span.end)) {
                self.found.push(MirError::GcLoanOutlives {
                    file: self.body.file,
                    span: loan.span,
                });
            }
        }
    }

    /// True if a two-phase loan is only reserved at `point` (B2.6): its
    /// holder is still waiting for its one use.
    fn reserved(&self, loan: &Loan<A>, point: usize) -> bool {
        match loan.two_phase {
            Some((used, holder)) => {
                used != Some(point) && self.regions.liveness.live_in[point].contains(holder.index())
            }
            None => false,
        }
    }

    /// The first point after `point` that uses a reference keeping
    /// `region` alive, for the report.
    fn later_use(&self, region: Var, point: usize, block: BlockId) -> Option<Span> {
        let mut vars: Set<Var, A> = set_in(self.body.alloc());
        vars.extend(self.regions.outlived_by(region));
        let keeps = |local: usize| {
            self.regions.locals[local]
                .vars
                .iter()
                .any(|v| vars.contains(v))
        };
        let spans = self.point_spans();
        let mut seen = set_in(self.body.alloc());
        let mut queue: VecDeque<usize> = self.points.successors(self.body, block, point).collect();
        while let Some(p) = queue.pop_front() {
            if !seen.insert(p) || !self.regions.contains(region, p) {
                continue;
            }
            if self.regions.liveness.uses[p]
                .iter()
                .any(|l| keeps(l.index()))
            {
                return spans.get(&p).map(|&(s, _)| s);
            }
            if let Some(&(_, b)) = spans.get(&p) {
                queue.extend(self.points.successors(self.body, b, p));
            }
        }
        None
    }

    /// Each point's span and block.
    fn point_spans(&self) -> Map<usize, (Span, BlockId), A> {
        let mut out = map_in(self.body.alloc());
        for block in self.body.block_ids() {
            for (p, at) in self.points.of_block(self.body, block) {
                out.insert(p, (at.span(), block));
            }
        }
        out
    }

    /// B2.5: a local not declared `mut` is set only once, and nothing is
    /// changed through a `&`.
    fn mutability(&mut self, at: &At<'_, A>, init: &State, flow: &Flow<A>) {
        let stmt = match at {
            At::Statement(stmt) => stmt,
            At::Terminator(term) => {
                // A call writes its result.
                if let TerminatorKind::Call { dest, .. } = &term.kind {
                    self.changed(dest, Change::Assign, Some((init, flow)), term.span);
                }
                return;
            }
        };
        let StatementKind::Assign(dest, value) = &stmt.kind else {
            return;
        };
        if let Rvalue::Ref {
            mutable: true,
            place,
            ..
        } = value
        {
            let place = self.holds.written(place);
            self.changed(&place, Change::BorrowMut, None, stmt.span);
        }
        self.changed(dest, Change::Assign, Some((init, flow)), stmt.span);
    }

    /// Reports a change to `place` that its local or a `&` forbids.
    fn changed(
        &mut self,
        place: &Place<A>,
        change: Change,
        init: Option<(&State, &Flow<A>)>,
        span: Span,
    ) {
        let body = self.body;
        if self.behind_shared(place) {
            self.not_mutable(place, change, Immutable::Shared, span);
            return;
        }
        if place.has_deref() {
            return;
        }
        let local = body.local(place.local);
        if local.mutable {
            return;
        }
        // Of the generated bindings, only a `|>`'s can be named by the
        // user, as `$`. A desugaring that changes its own declares it
        // `mut`.
        let why = match local.name {
            Some(LocalName::Generated(_)) => Immutable::Piped,
            Some(LocalName::Ident(name)) => Immutable::Local(self.program.name(name).into()),
            // `self` by value counts as `mut`, and what has no name is
            // MIR's own.
            Some(LocalName::SelfValue) | None => return,
        };
        if !matches!(local.kind, LocalKind::User | LocalKind::Arg) {
            return;
        }
        let whole = place.projection.is_empty();
        if change == Change::Assign && whole {
            // A first assignment is fine: only one to a local that may
            // already be set is a second.
            let Some((state, flow)) = init else { return };
            let Some(path) = flow.paths.of_local(place.local) else {
                return;
            };
            let set = flow
                .paths
                .with_children(path)
                .into_iter()
                .any(|p| state.maybe_init.contains(p));
            if !set {
                return;
            }
        }
        self.not_mutable(place, change, why, span);
    }

    /// True if `place` goes through a `&`. A dereference of what isn't
    /// known counts as one: that only rejects more.
    fn behind_shared(&self, place: &Place<A>) -> bool {
        let (id, closures) = self.closure;
        let types = self.facts.types;
        place.projection.iter().enumerate().any(|(i, step)| {
            if *step != Projection::Deref {
                return false;
            }
            // A temporary MIR didn't type is a reference if a borrow set it.
            if i == 0
                && let Some(mutable) = self.regions.locals[place.local.index()].reference
            {
                return !mutable;
            }
            // A closure's captures are typed where it is made.
            let at = closures.place(types, id, self.body, place.local, &place.projection[..i]);
            match at {
                Some(Captured {
                    by_ref: Some(mutable),
                    ..
                }) => !mutable,
                Some(Captured { ty, by_ref: None }) => match types.kind(ty) {
                    TyKind::Ref { mutable, .. } => !mutable,
                    // AIR reports a write into a `frozen gc` object by its
                    // type; one it missed is caught here.
                    TyKind::Pointer { kind, .. } => kind.is_frozen(),
                    // Reported already.
                    TyKind::Error => false,
                    _ => true,
                },
                None => true,
            }
        })
    }

    fn not_mutable(&mut self, place: &Place<A>, change: Change, why: Immutable, span: Span) {
        if !self.reported.insert((span.start, span.end)) {
            return;
        }
        self.found.push(MirError::NotMutable {
            file: self.body.file,
            span,
            name: place_name(self.program, self.body, place).map(Into::into),
            change,
            why,
        });
    }
}
