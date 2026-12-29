//! Borrow checking, `docs/borrow_check.md` (Q45.1): loans and the
//! accesses that conflict with them inside each body (B1–B3),
//! signatures (B4), and the gc-effect rule (B5).
//!
//! 1. [`regions`]: each local's regions are laid out as its type is
//!    ([`rty`], [`layout`]); an argument's and the result's are the
//!    signature's universal regions ([`sig`], B4.1). Values flowing
//!    (B1.2), reborrows (B1.5) and calls through the callee's signature
//!    (B4.4) relate them, and each holds the points where its local is
//!    live ([`liveness`], B1.3). Solving gives each region its points
//!    (B1.6), and a universal region that must outlive one it isn't known
//!    to is reported (B1.7, [`universals`]). A closure's body is checked
//!    before the body it is written in, and what it needs of its captures
//!    is proven where it is made ([`closures`], B4.8).
//! 2. [`check`]: each `&` is a loan, in scope while its region holds the
//!    point (B2.1); every access is checked against the loans in scope
//!    (B2.3), with two-phase borrows (B2.6), drops (B3) and `mut`
//!    (B2.5). A loan through a `gc` or `rc` pointer ends at the next gc
//!    effect ([`gc`], B5).

mod check;
mod closures;
mod gc;
mod layout;
mod liveness;
mod regions;
mod rty;
mod sig;
mod types;
mod universals;

use crate::mir::MirAlloc;
use cyallo_air::AnalysisRef;
use cyallo_air::program::Program;
use cyallo_lexer::Span;

use crate::error::MirError;
use crate::mir::{
    BlockId, Body, BodyId, BodyOwner, Capture, LocalId, LocalKind, LocalName, Operand, Place,
    Projection, Rvalue, Statement, Terminator,
};
use crate::ty::Types;

pub use closures::Closures;
pub use types::Destructors;

/// Checks the borrows of `body`, the body `id`, adding what it finds to
/// `errors`. A closure's body is checked before the body it is written
/// in, which proves what it needs, kept in `closures`.
pub fn check<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    destructors: &Destructors<A>,
    (id, body): (BodyId, &Body<A>),
    closures: &mut Closures<A>,
    errors: &mut impl Extend<MirError>,
) {
    let types = Types {
        program,
        table: analysis.types,
    };
    let mut facts = types::TypeFacts::new(types, destructors, body.alloc());
    let points = Points::new(body);
    let (regions, needs, flows) =
        regions::solve(program, (id, body), &points, &mut facts, closures, errors);
    closures.record(id, needs, flows);
    check::run(
        program,
        (id, body),
        closures,
        &points,
        &regions,
        &mut facts,
        errors,
    );
}

/// Every point of a body in one numbering: a block's statements, then its
/// terminator, block after block.
pub(super) struct Points {
    start: Vec<usize>,
    count: usize,
}

/// What is at a point.
pub(super) enum At<'a, A: MirAlloc> {
    Statement(&'a Statement<A>),
    Terminator(&'a Terminator<A>),
}

impl<A: MirAlloc> At<'_, A> {
    pub fn span(&self) -> Span {
        match self {
            Self::Statement(s) => s.span,
            Self::Terminator(t) => t.span,
        }
    }
}

impl Points {
    fn new<A: MirAlloc>(body: &Body<A>) -> Self {
        let mut start = Vec::with_capacity(body.blocks.len());
        let mut count = 0;
        for block in &body.blocks {
            start.push(count);
            count += block.statements.len() + 1;
        }
        Self { start, count }
    }

    /// How many points there are.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The first point of `block`.
    pub fn entry(&self, block: BlockId) -> usize {
        self.start[block.index()]
    }

    /// The points of `block`, in order: its statements, then its
    /// terminator.
    pub fn of_block<'a, A: MirAlloc>(
        &self,
        body: &'a Body<A>,
        block: BlockId,
    ) -> impl Iterator<Item = (usize, At<'a, A>)> + use<'a, A> {
        let data = body.block(block);
        let first = self.entry(block);
        data.statements
            .iter()
            .map(At::Statement)
            .chain(std::iter::once(At::Terminator(&data.terminator)))
            .enumerate()
            .map(move |(i, at)| (first + i, at))
    }

    /// The points that may come right after `point`, the last of `block`
    /// if it is its terminator.
    pub fn successors<'a, A: MirAlloc>(
        &'a self,
        body: &'a Body<A>,
        block: BlockId,
        point: usize,
    ) -> impl Iterator<Item = usize> + 'a {
        let last = self.entry(block) + body.block(block).statements.len();
        let (next, ends) = if point < last {
            (Some(point + 1), None)
        } else {
            (None, Some(body.block(block).terminator.kind.successors()))
        };
        next.into_iter()
            .chain(ends.into_iter().flatten().map(|b| self.entry(b)))
    }

    /// `block`'s points, in order.
    pub fn range<A: MirAlloc>(&self, body: &Body<A>, block: BlockId) -> std::ops::Range<usize> {
        let first = self.entry(block);
        first..first + body.block(block).statements.len() + 1
    }
}

/// The operands an rvalue holds: up to two on their own, a list of them,
/// and a closure's captures.
type Held<'a, A> = (
    [Option<&'a Operand<A>>; 2],
    &'a [Operand<A>],
    &'a [Capture<A>],
);

/// The operands an rvalue reads, in order.
pub(super) fn rvalue_operands<A: MirAlloc>(value: &Rvalue<A>) -> impl Iterator<Item = &Operand<A>> {
    let (pair, list, captures): Held<'_, A> = match value {
        Rvalue::Use(op)
        | Rvalue::Unary(_, op)
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::ToDyn { operand: op, .. }
        | Rvalue::Alloc(_, op)
        | Rvalue::Specialize(op)
        | Rvalue::GetProp { object: op, .. }
        | Rvalue::DeleteProp { object: op, .. } => ([Some(op), None], &[], &[]),
        Rvalue::Binary(_, a, b) | Rvalue::Repeat(a, b) => ([Some(a), Some(b)], &[], &[]),
        Rvalue::Aggregate(_, ops) => ([None, None], ops, &[]),
        Rvalue::Closure { captures, .. } => ([None, None], &[], captures),
        Rvalue::Ref { .. } | Rvalue::Discriminant(_) | Rvalue::Len(_) | Rvalue::GcRef { .. } => {
            ([None, None], &[], &[])
        }
    };
    pair.into_iter()
        .flatten()
        .chain(list)
        .chain(captures.iter().map(|c| &c.operand))
}

/// The place an operand reads, if it reads one.
pub(super) fn operand_place<A: MirAlloc>(op: &Operand<A>) -> Option<&Place<A>> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => Some(p),
        Operand::Constant(_) => None,
    }
}

/// The locals a place's indexes read.
pub(super) fn index_locals<'a, A: MirAlloc>(
    place: &'a Place<A>,
) -> impl Iterator<Item = LocalId> + 'a {
    place.projection.iter().filter_map(|step| match step {
        Projection::Index(local) => Some(*local),
        _ => None,
    })
}

/// A place as the user wrote it, if it starts at a variable the user
/// named or at a closure's capture: `v`, `p.x`, `r.*`, `xs[_]`. A
/// dereference shows only as the last step; earlier ones, as in `r.x`,
/// are implied.
pub(super) fn place_name<A: MirAlloc>(
    program: &Program,
    body: &Body<A>,
    place: &Place<A>,
) -> Option<String> {
    let local = body.local(place.local);
    let mut steps = place.projection.iter().peekable();
    let mut text = match (local.kind, local.name) {
        (LocalKind::User | LocalKind::Arg, Some(LocalName::Ident(sym))) => program.name(sym),
        (LocalKind::Arg, Some(LocalName::SelfValue)) => "self".to_owned(),
        (LocalKind::User, Some(LocalName::Generated(_))) => "$".to_owned(),
        (LocalKind::Arg, None)
            if place.local == LocalId(1) && matches!(body.owner, BodyOwner::Closure { .. }) =>
        {
            match steps.next() {
                Some(Projection::Field(f)) => LocalName::shown(program.name(*f)),
                _ => return None,
            }
        }
        _ => return None,
    };
    while let Some(step) = steps.next() {
        match step {
            Projection::Field(f) => {
                text.push('.');
                text.push_str(&program.name(*f));
            }
            Projection::TupleField(i) => {
                text.push('.');
                text.push_str(&i.to_string());
            }
            Projection::Index(_) => text.push_str("[_]"),
            Projection::Deref if steps.peek().is_none() => text.push_str(".*"),
            Projection::Deref => {}
            Projection::Downcast { .. } => break,
        }
    }
    Some(text)
}
