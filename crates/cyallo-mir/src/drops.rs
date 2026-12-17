//! Drop elaboration (Q37.3), as rustc does it: building writes a `drop`
//! wherever a value's scope ends, moved or not, and this pass decides what
//! each one does, from the initialization dataflow.
//!
//! - A value set on every path to the `drop` is dropped.
//! - One set on no path isn't: the `drop` goes.
//! - One set on some paths only is dropped if its **drop flag** says so: a
//!   `bool` local set to `true` where the value is set and to `false`
//!   where it is moved.
//! - A record or tuple some of whose fields were moved out is dropped
//!   field by field, each field as above.
//! - An enum some of whose payload was moved out is dropped by switching
//!   on its variant, each variant's payload as above.
//!
//! [`forget_inert`] then removes, after the borrow checks, the drops that
//! do nothing.
//!
//! [`prune`] tidies a body: it skips blocks that only jump on, and removes
//! the ones nothing reaches.

use std::collections::HashMap;

use cyallo_air::program::Program;
use cyallo_air::types::{TyId, TyKind};
use cyallo_air::{AnalysisRef, DefId};
use cyallo_hir::hir::{LitKind, PointerKind};

use crate::borrows::Destructors;
use crate::dataflow::{self, Event, Flow, PathId, State};
use crate::mir::{
    BlockData, BlockId, Body, Constant, LocalDecl, LocalId, LocalKind, Operand, Place, Projection,
    Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use crate::ty::{Types, place_ty};

/// The core types whose values own something no field shows.
const OWNING: [&str; 3] = ["Vec", "Box", "Int"];

/// How deep a type is looked into before it is taken to need its drop.
const MAX_DEPTH: u32 = 16;

/// Removes each `drop` of a value that has nothing to destroy, and joins
/// the blocks that leaves. Run after the borrow checks, which see every
/// `drop`.
pub fn forget_inert(
    program: &Program,
    analysis: AnalysisRef<'_>,
    destructors: &Destructors,
    body: &mut Body,
) {
    let types = Types {
        program,
        table: analysis.types,
    };
    let owning: Vec<DefId> = OWNING
        .iter()
        .filter_map(|&name| analysis.lang.decls.get(name).copied())
        .collect();
    let inert = Inert {
        types,
        destructors,
        owning,
    };
    let mut changed = false;
    for block in 0..body.blocks.len() {
        let TerminatorKind::Drop { place, target } = &body.blocks[block].terminator.kind else {
            continue;
        };
        let target = *target;
        if inert.holds(place_ty(types, body, place), 0) {
            body.blocks[block].terminator.kind = TerminatorKind::Goto(target);
            changed = true;
        }
    }
    if changed {
        prune(body);
    }
}

/// Which types do nothing when a value of them is dropped. Anything not
/// known for sure keeps its `drop`.
struct Inert<'a> {
    types: Types<'a>,
    destructors: &'a Destructors,
    owning: Vec<DefId>,
}

impl Inert<'_> {
    fn holds(&self, ty: TyId, depth: u32) -> bool {
        if ty == TyId::NONE || depth > MAX_DEPTH {
            return false;
        }
        let inner = |t: TyId| self.holds(t, depth + 1);
        match self.types.kind(ty) {
            TyKind::Prim(p) => !p.is_text() && self.types.is_copy(ty),
            TyKind::Ref { .. } => true,
            // A routine value owns what it captured, and frees it.
            TyKind::Routine { .. } => false,
            // `gc` values have no destructors (Q28); `rc` ones count.
            TyKind::Pointer { kind, .. } => matches!(
                kind,
                PointerKind::Gc | PointerKind::FrozenGc | PointerKind::WeakGc
            ),
            TyKind::Tuple(items) => items.iter().all(|&t| inner(t)),
            TyKind::Array { elem, .. } => inner(*elem),
            TyKind::Named(def) | TyKind::Apply { def, .. } => {
                !self.owning.contains(def)
                    && !self.destructors.may_have(*def)
                    && self.parts(ty, depth)
            }
            TyKind::Shape { .. } | TyKind::Enum(..) => self.parts(ty, depth),
            _ => false,
        }
    }

    /// True if `ty` has fields or variants, all of them inert.
    fn parts(&self, ty: TyId, depth: u32) -> bool {
        if self.types.is_dynamic(ty) {
            return false;
        }
        if let Some(fields) = self.types.fields(ty) {
            return fields.iter().all(|f| self.holds(f.ty, depth + 1));
        }
        self.types.variants(ty).is_some_and(|variants| {
            variants
                .iter()
                .filter_map(|(_, payload)| *payload)
                .all(|t| self.holds(t, depth + 1))
        })
    }
}

/// What one `drop` becomes: steps run in order.
enum Step {
    /// Drops the place.
    Drop(Place),
    /// Drops the place if the drop flag of the path says it is there.
    Flagged(Place, PathId),
    /// Switches on the variant of the enum at the place, and runs the steps
    /// of the variant's arm; a variant with no arm has nothing to drop.
    Enum(Place, Vec<(u32, Vec<Step>)>),
}

/// Calls `f` on the move path of each flagged step, nested ones too.
fn for_flagged(steps: &[Step], f: &mut impl FnMut(PathId)) {
    for step in steps {
        match step {
            Step::Flagged(_, path) => f(*path),
            Step::Enum(_, arms) => arms.iter().for_each(|(_, s)| for_flagged(s, f)),
            Step::Drop(_) => {}
        }
    }
}

/// Elaborates every `drop` in `body`.
pub fn elaborate(program: &Program, analysis: AnalysisRef<'_>, body: &mut Body) {
    let types = Types {
        program,
        table: analysis.types,
    };
    let flow = dataflow::analyze(body);
    let mut plans: Vec<(BlockId, Vec<Step>, BlockId)> = Vec::new();
    // One block's state, refilled from its entry for each block.
    let mut state = dataflow::State::new(0);
    for block in body.block_ids() {
        let data = body.block(block);
        let TerminatorKind::Drop { place, target } = &data.terminator.kind else {
            continue;
        };
        state.clone_from(&flow.entry[block.index()]);
        for stmt in &data.statements {
            for e in dataflow::statement_events(&stmt.kind) {
                state.apply(&flow.paths, &e);
            }
        }
        let mut steps = Vec::new();
        match flow.paths.lookup(place) {
            Some(l) if l.through.is_none() && l.exact => {
                plan(types, body, &flow, &state, place, l.path, &mut steps);
            }
            // Through a pointer, or not a path: there to drop.
            _ => steps.push(Step::Drop(place.clone())),
        }
        plans.push((block, steps, *target));
    }
    let mut flags: HashMap<PathId, LocalId> = HashMap::new();
    for (_, steps, _) in &plans {
        for_flagged(steps, &mut |path| {
            flags.entry(path).or_insert_with(|| {
                let local = LocalId(body.locals.len() as u32);
                body.locals.push(LocalDecl {
                    kind: LocalKind::DropFlag,
                    borrow: None,
                    ty: TyId::NONE,
                    name: None,
                    mutable: true,
                    copy: true,
                    span: body.span,
                });
                local
            });
        });
    }
    if !flags.is_empty() {
        maintain_flags(body, &flow, &flags);
    }
    for (block, steps, target) in plans {
        let span = body.block(block).terminator.span;
        let next = chain(body, steps, target, &flags, span);
        body.blocks[block.index()].terminator.kind = TerminatorKind::Goto(next);
    }
    prune(body);
}

/// Blocks that run `steps` in order and then go to `target`; the first.
fn chain(
    body: &mut Body,
    steps: Vec<Step>,
    target: BlockId,
    flags: &HashMap<PathId, LocalId>,
    span: cyallo_lexer::Span,
) -> BlockId {
    let mut next = target;
    for step in steps.into_iter().rev() {
        next = match step {
            Step::Drop(place) => push_block(
                body,
                TerminatorKind::Drop {
                    place,
                    target: next,
                },
                span,
            ),
            Step::Flagged(place, path) => {
                let drop = push_block(
                    body,
                    TerminatorKind::Drop {
                        place,
                        target: next,
                    },
                    span,
                );
                match flags.get(&path).copied() {
                    Some(flag) => push_block(
                        body,
                        TerminatorKind::Switch {
                            discr: Operand::Copy(Place::local(flag)),
                            targets: vec![(0, next)],
                            otherwise: drop,
                        },
                        span,
                    ),
                    None => drop,
                }
            }
            Step::Enum(place, arms) => {
                let targets: Vec<(u128, BlockId)> = arms
                    .into_iter()
                    .map(|(index, steps)| {
                        (u128::from(index), chain(body, steps, next, flags, span))
                    })
                    .collect();
                let tag = LocalId(body.locals.len() as u32);
                body.locals.push(LocalDecl {
                    kind: LocalKind::Tag,
                    borrow: None,
                    ty: TyId::NONE,
                    name: None,
                    mutable: true,
                    copy: true,
                    span,
                });
                let switch = push_block(
                    body,
                    TerminatorKind::Switch {
                        discr: Operand::Copy(Place::local(tag)),
                        targets,
                        otherwise: next,
                    },
                    span,
                );
                body.blocks[switch.index()].statements.push(Statement {
                    kind: StatementKind::Assign(Place::local(tag), Rvalue::Discriminant(place)),
                    span,
                });
                switch
            }
        };
    }
    next
}

fn push_block(body: &mut Body, kind: TerminatorKind, span: cyallo_lexer::Span) -> BlockId {
    let id = BlockId(body.blocks.len() as u32);
    body.blocks.push(BlockData {
        statements: Vec::new(),
        terminator: Terminator { kind, span },
    });
    id
}

/// What dropping `place`, the move path `path`, takes in `state`.
fn plan(
    types: Types<'_>,
    body: &Body,
    flow: &Flow,
    state: &State,
    place: &Place,
    path: PathId,
    out: &mut impl Extend<Step>,
) {
    let paths = &flow.paths;
    let all = paths.with_children(path);
    let init = |p: PathId| state.maybe_init.contains(p);
    let uninit = |p: PathId| state.maybe_uninit.contains(p);
    if all.iter().all(|&p| !uninit(p)) {
        out.extend([Step::Drop(place.clone())]);
        return;
    }
    if all.iter().all(|&p| !init(p)) {
        return;
    }
    let uniform = all
        .iter()
        .all(|&p| (init(p), uninit(p)) == (init(path), uninit(path)));
    let fields = fields(types, body, place);
    if uniform {
        out.extend([Step::Flagged(place.clone(), path)]);
        return;
    }
    if let Some(variants) = types.variants(place_ty(types, body, place))
        && !types.is_dynamic(place_ty(types, body, place))
    {
        let mut arms = Vec::new();
        for (index, (_, payload)) in variants.iter().enumerate() {
            let Some(payload) = *payload else { continue };
            if types.is_copy(payload) {
                continue;
            }
            let index = index as u32;
            let variant = place.project(Projection::Downcast { index, name: None });
            let mut steps = Vec::new();
            match paths.lookup(&variant) {
                Some(l) if l.exact && l.path != path => {
                    plan(types, body, flow, state, &variant, l.path, &mut steps);
                }
                _ if !uninit(path) => steps.push(Step::Drop(variant)),
                _ if init(path) => steps.push(Step::Flagged(variant, path)),
                _ => {}
            }
            if !steps.is_empty() {
                arms.push((index, steps));
            }
        }
        out.extend([Step::Enum(place.clone(), arms)]);
        return;
    }
    if fields.is_none() {
        out.extend([Step::Flagged(place.clone(), path)]);
        return;
    }
    // Some fields were moved out: drop the others, one by one.
    for (step, ty) in fields.unwrap_or_default() {
        if types.is_copy(ty) {
            continue;
        }
        let field = place.project(step);
        match paths.lookup(&field) {
            Some(l) if l.exact && l.path != path => {
                plan(types, body, flow, state, &field, l.path, out);
            }
            _ if !uninit(path) => out.extend([Step::Drop(field)]),
            _ if init(path) => out.extend([Step::Flagged(field, path)]),
            _ => {}
        }
    }
}

/// The fields of the value at `place`, if it is a tuple or record.
fn fields(types: Types<'_>, body: &Body, place: &Place) -> Option<Vec<(Projection, TyId)>> {
    let ty = place_ty(types, body, place);
    if let TyKind::Tuple(items) = types.kind(ty) {
        return Some(
            items
                .iter()
                .enumerate()
                .map(|(i, &t)| (Projection::TupleField(i as u32), t))
                .collect(),
        );
    }
    if types.variants(ty).is_some() || types.is_dynamic(ty) {
        return None;
    }
    types.fields(ty).map(|f| {
        f.iter()
            .map(|f| (Projection::Field(f.name), f.ty))
            .collect()
    })
}

/// Sets each drop flag where its path is set or moved.
fn maintain_flags(body: &mut Body, flow: &Flow, flags: &HashMap<PathId, LocalId>) {
    let paths = &flow.paths;
    let set_flag = |local: LocalId, value: bool, span| Statement {
        kind: StatementKind::Assign(
            Place::local(local),
            Rvalue::Use(Operand::Constant(Constant::Lit {
                kind: LitKind::Bool(value),
                text: if value { "true" } else { "false" }.into(),
                ty: TyId::NONE,
            })),
        ),
        span,
    };
    // Which flags an event sets, and to what.
    let changes = |e: &Event<'_>| -> Vec<(LocalId, bool)> {
        let (path, value) = match e {
            Event::Write(place) => match paths.lookup(place) {
                Some(l) if l.exact && l.through.is_none() => (l.path, true),
                _ => return Vec::new(),
            },
            Event::Read { place, moves: true } => match paths.lookup(place) {
                Some(l) if l.through.is_none() => (l.path, false),
                _ => return Vec::new(),
            },
            Event::Storage(local) => match paths.of_local(*local) {
                Some(p) => (p, false),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        flags
            .iter()
            .filter(|(p, _)| paths.is_within(**p, path))
            .map(|(_, &f)| (f, value))
            .collect()
    };
    let original = body.blocks.len();
    for b in 0..original {
        let block = &body.blocks[b];
        let mut statements = Vec::with_capacity(block.statements.len());
        for stmt in &block.statements {
            statements.push(stmt.clone());
            for e in dataflow::statement_events(&stmt.kind) {
                for (flag, value) in changes(&e) {
                    statements.push(set_flag(flag, value, stmt.span));
                }
            }
        }
        // A branch's moves happen as it starts; what a call sets, once it
        // returns, on the way to its target.
        let span = block.terminator.span;
        let mut after = Vec::new();
        for e in dataflow::terminator_events(&block.terminator.kind) {
            for (flag, value) in changes(&e) {
                match e {
                    Event::Write(_) => after.push(set_flag(flag, value, span)),
                    _ => statements.push(set_flag(flag, value, span)),
                }
            }
        }
        body.blocks[b].statements = statements;
        if !after.is_empty()
            && let TerminatorKind::Call {
                target: Some(target),
                ..
            } = body.blocks[b].terminator.kind
        {
            let edge = push_block(body, TerminatorKind::Goto(target), span);
            body.blocks[edge.index()].statements = after;
            if let TerminatorKind::Call { target: t, .. } = &mut body.blocks[b].terminator.kind {
                *t = Some(edge);
            }
        }
    }
    // At the start, a flag says whether its path is an argument.
    let mut start = Vec::new();
    let entry = &flow.entry[BlockId::START.index()];
    let mut sorted: Vec<_> = flags.iter().collect();
    sorted.sort_by_key(|(_, l)| l.0);
    for (&path, &flag) in sorted {
        start.push(set_flag(
            flag,
            !entry.maybe_uninit.contains(path),
            body.span,
        ));
    }
    let first = &mut body.blocks[BlockId::START.index()].statements;
    start.append(first);
    *first = start;
}

/// Skips blocks that are empty and only jump on, then removes the blocks
/// nothing reaches from `bb0` and numbers the rest in order.
pub fn prune(body: &mut Body) {
    let count = body.blocks.len();
    // Where an empty jump-only block really leads.
    let forward = |body: &Body, mut b: BlockId| -> BlockId {
        for _ in 0..count {
            let data = body.block(b);
            match data.terminator.kind {
                TerminatorKind::Goto(next) if data.statements.is_empty() && next != b => b = next,
                _ => break,
            }
        }
        b
    };
    for b in 0..count {
        let mut kind = body.blocks[b].terminator.kind.clone();
        for t in kind.successors_mut() {
            *t = forward(body, *t);
        }
        body.blocks[b].terminator.kind = kind;
    }
    // A block reached only by a `goto` from one other block joins it.
    let mut preds = vec![0u32; count];
    for block in &body.blocks {
        for t in block.terminator.kind.successors() {
            preds[t.index()] += 1;
        }
    }
    let mut merged = vec![false; count];
    for b in 0..count {
        if merged[b] {
            continue;
        }
        while let TerminatorKind::Goto(next) = body.blocks[b].terminator.kind {
            let n = next.index();
            if n == b || n == BlockId::START.index() || preds[n] != 1 || merged[n] {
                break;
            }
            merged[n] = true;
            let taken = std::mem::take(&mut body.blocks[n].statements);
            body.blocks[b].statements.extend(taken);
            body.blocks[b].terminator = body.blocks[n].terminator.clone();
        }
    }
    let start = forward(body, BlockId::START);
    let mut order = vec![start];
    let mut seen = vec![false; count];
    seen[start.index()] = true;
    let mut i = 0;
    while i < order.len() {
        for next in body.block(order[i]).terminator.kind.successors() {
            if !seen[next.index()] {
                seen[next.index()] = true;
                order.push(next);
            }
        }
        i += 1;
    }
    let mut renumber = vec![BlockId(u32::MAX); count];
    for (new, old) in order.iter().enumerate() {
        renumber[old.index()] = BlockId(new as u32);
    }
    // Move each block to its new place by swaps, the blocks never reached
    // after the rest, then drop those: nothing is copied.
    let mut target: Vec<u32> = renumber.iter().map(|b| b.0).collect();
    let mut unreached = order.len() as u32;
    for t in &mut target {
        if *t == u32::MAX {
            *t = unreached;
            unreached += 1;
        }
    }
    for i in 0..count {
        while target[i] as usize != i {
            let j = target[i] as usize;
            body.blocks.swap(i, j);
            target.swap(i, j);
        }
    }
    body.blocks.truncate(order.len());
    for block in &mut body.blocks {
        for t in block.terminator.kind.successors_mut() {
            *t = renumber[t.index()];
        }
    }
}
