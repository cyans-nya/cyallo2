//! Which `gc` objects never leave the body that makes them (Q60): such a
//! one lives in the frame area, and nothing is allocated.
//!
//! An object stays if its pointer is only ever kept in locals, or in
//! objects that stay, and gone through (`p.*`): never stored anywhere
//! else, passed, returned, compared, captured or made weak, and with no
//! reference taken into it. Locals that one is copied to another among form
//! a *group*, and one use of any of them that isn't on that list lets the
//! whole group escape. That is coarser than need be, and only allocates
//! more.
//!
//! Each `gc x` that stays has one slot, so in a loop its next object takes
//! the place of its last. So no other local of the group may be live after
//! it: that one could still hold the last.
//!
//! A pointer put into a value being built, a new `gc` object included,
//! brings both into one group, and so does one read back out of an object.
//! Such a group *holds*: its pointers lie where liveness of locals says
//! nothing of them, so it stays only if none of its `gc x` is in a loop.
//! A pointer stored by a write after the object is made escapes, and so
//! does the group of one put where a weak pointer may be, since a weak
//! pointer to a frame object would be cleared.
//!
//! The pointer is the slot's address, which the stack maps shift with the
//! frame block as they do a reference, and the slot is traced at every call
//! and `gc.alloc`, so what the object points to stays alive. A `gc` object
//! has no destructor, so a program can't tell.

use cyallo_hir::hir::{AllocKind, PointerKind};
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{
    BlockId, Body, Callee, LocalId, Operand, Place, Projection, Rvalue, StatementKind,
    TerminatorKind,
};

use super::cty::{CTy, Types};
use super::shadow::each_operand;
use crate::module::Trace;

/// What a value of a type has of pointers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Carries {
    Nothing,
    /// Addresses only.
    Strong,
    /// A weak pointer, or what can't be told.
    Weak,
}

fn weak(trace: &Trace) -> bool {
    match trace {
        Trace::Addr(_) => false,
        Trace::Case { items, .. } | Trace::Within { items, .. } | Trace::Repeat { items, .. } => {
            items.iter().any(weak)
        }
        Trace::Weak(_) | Trace::Owned(..) => true,
    }
}

/// What a value of type `ty` carries. `traces` is a buffer.
fn carried(types: &Types<'_>, ty: &CTy, traces: &mut Vec<Trace>) -> Carries {
    traces.clear();
    if types.trace_mem(ty, 0, traces).is_err() || traces.iter().any(weak) {
        Carries::Weak
    } else if traces.is_empty() {
        Carries::Nothing
    } else {
        Carries::Strong
    }
}

/// The locals of one body, in the groups found so far.
struct Groups<'t> {
    tys: &'t [CTy],
    /// What each local carries, where objects may hold one another. Empty
    /// in the pass where they may not.
    carries: Vec<Carries>,
    /// For each local, another of its group, or itself for the one that
    /// stands for the group.
    parent: Vec<usize>,
    /// Whether the group a local stands for escapes.
    escapes: Vec<bool>,
    /// Whether something in the group was put into a value or read out of
    /// an object, and whether something read out of one of its objects went
    /// where it isn't followed. Marked on any of the group's locals.
    holds: Vec<bool>,
    leaks: Vec<bool>,
}

impl Groups<'_> {
    fn of(&self, mut local: usize) -> usize {
        while self.parent[local] != local {
            local = self.parent[local];
        }
        local
    }

    fn escape(&mut self, local: LocalId) {
        let group = self.of(local.index());
        self.escapes[group] = true;
    }

    /// A pointer is copied from `from` to `to`.
    fn join(&mut self, to: LocalId, from: LocalId) {
        // Made weak, or anything else a copy may turn it into.
        if !self.strong(to) || !self.strong(from) {
            self.escape(to);
            self.escape(from);
            return;
        }
        self.union(to, from);
    }

    fn union(&mut self, to: LocalId, from: LocalId) {
        let (to, from) = (self.of(to.index()), self.of(from.index()));
        self.escapes[to] |= self.escapes[from];
        self.holds[to] |= self.holds[from];
        self.leaks[to] |= self.leaks[from];
        self.parent[from] = to;
    }

    /// `operand` becomes part of what `dest` is or points to. False if that
    /// isn't followed, and the operand is only read.
    fn flow<A: MirAlloc>(&mut self, dest: LocalId, operand: &Operand<A>) -> bool {
        let Some(&into) = self.carries.get(dest.index()) else {
            return false;
        };
        let (Operand::Copy(place) | Operand::Move(place)) = operand else {
            return true;
        };
        let from = self.carries[place.local.index()];
        match place.projection.first() {
            // Only scalars go into what carries no pointer, so one read
            // out of an object is followed no further.
            Some(Projection::Deref) if into == Carries::Nothing => return true,
            _ if into == Carries::Nothing => return false,
            None if from == Carries::Nothing => return true,
            None | Some(Projection::Deref) => {}
            Some(_) => return false,
        }
        self.union(dest, place.local);
        let group = self.of(dest.index());
        self.holds[group] = true;
        if into == Carries::Weak || from == Carries::Weak {
            self.escapes[group] = true;
        }
        true
    }

    /// True if `local` is a plain `gc` pointer.
    fn strong(&self, local: LocalId) -> bool {
        matches!(
            self.tys[local.index()],
            CTy::Pointer {
                kind: PointerKind::Gc | PointerKind::FrozenGc,
                ..
            }
        )
    }

    /// `place` is read, written or looked into: only going through the
    /// pointer keeps it in.
    fn reached<A: MirAlloc>(&mut self, place: &Place<A>) {
        if place.projection.first() != Some(&Projection::Deref) {
            self.escape(place.local);
        }
    }

    /// A reference into an object past a second pointer is one into another
    /// object of the group.
    fn leak(&mut self, local: LocalId) {
        let group = self.of(local.index());
        self.leaks[group] = true;
    }

    fn read<A: MirAlloc>(&mut self, operand: &Operand<A>) {
        if let Operand::Copy(place) | Operand::Move(place) = operand {
            self.reached(place);
            if place.projection.first() == Some(&Projection::Deref) {
                self.leak(place.local);
            }
        }
    }

    /// `place` is written. Setting a whole local only ends what it held.
    fn written<A: MirAlloc>(&mut self, place: &Place<A>) {
        if !place.projection.is_empty() {
            self.reached(place);
        }
    }

    fn assign<A: MirAlloc>(&mut self, dest: &Place<A>, rvalue: &Rvalue<A>) {
        if let Rvalue::Use(Operand::Copy(from) | Operand::Move(from)) = rvalue
            && from.projection.is_empty()
            && dest.projection.is_empty()
        {
            let carries = |local: LocalId| self.carries.get(local.index()).copied();
            match (carries(dest.local), carries(from.local)) {
                (Some(Carries::Nothing), Some(Carries::Nothing)) => {}
                // A value that carries pointers, such as an enum, is copied.
                (Some(Carries::Strong), Some(Carries::Strong)) => {
                    self.union(dest.local, from.local);
                }
                _ => self.join(dest.local, from.local),
            }
            return;
        }
        self.written(dest);
        let whole = dest.projection.is_empty().then_some(dest.local);
        // What is read out of an object into a local is followed there.
        if let Some(to) = whole
            && let Rvalue::Use(operand @ (Operand::Copy(from) | Operand::Move(from))) = rvalue
            && from.projection.first() == Some(&Projection::Deref)
            && self.flow(to, operand)
        {
            return;
        }
        match rvalue {
            Rvalue::Aggregate(_, operands) if whole.is_some() => {
                for operand in operands {
                    if !self.flow(dest.local, operand) {
                        self.read(operand);
                    }
                }
            }
            Rvalue::Alloc(AllocKind::Gc | AllocKind::FrozenGc, operand) if whole.is_some() => {
                if !self.flow(dest.local, operand) {
                    self.read(operand);
                }
            }
            // One past a second pointer is not into this object.
            // A `gc ref` is a pointer to the object, as a reference is.
            Rvalue::Ref { place, .. } | Rvalue::GcRef { place, .. } => {
                let derefs = place.projection.iter();
                if derefs.filter(|p| **p == Projection::Deref).count() < 2 {
                    self.escape(place.local);
                } else {
                    self.leak(place.local);
                }
                self.reached(place);
            }
            Rvalue::Discriminant(place) | Rvalue::Len(place) => self.reached(place),
            // A primitive operation gives a scalar: what it reads goes no
            // further.
            Rvalue::Binary(..) | Rvalue::Unary(..) => {
                each_operand(rvalue, &mut |operand| {
                    if let Operand::Copy(place) | Operand::Move(place) = operand {
                        self.reached(place);
                    }
                });
            }
            _ => each_operand(rvalue, &mut |operand| self.read(operand)),
        }
    }

    fn branch<A: MirAlloc>(&mut self, kind: &TerminatorKind<A>) {
        match kind {
            TerminatorKind::Switch { discr, .. } => self.read(discr),
            TerminatorKind::Call {
                callee, args, dest, ..
            } => {
                match callee {
                    Callee::Value(o) | Callee::Prop { object: o, .. } => self.read(o),
                    Callee::Routine(_)
                    | Callee::Operator(_)
                    | Callee::Init { .. }
                    | Callee::Path(..) => {}
                }
                args.iter().for_each(|arg| self.read(arg));
                self.written(dest);
            }
            // Dropping the pointer itself does nothing. What drops a part
            // of the object is given its address.
            TerminatorKind::Drop { place, .. } => {
                if !place.projection.is_empty() {
                    self.escape(place.local);
                }
            }
            TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }
}

/// The local a `gc x` is assigned to whole, if `kind` is that.
fn made<A: MirAlloc>(kind: &StatementKind<A>) -> Option<LocalId> {
    match kind {
        StatementKind::Assign(dest, Rvalue::Alloc(AllocKind::Gc | AllocKind::FrozenGc, _))
            if dest.projection.is_empty() =>
        {
            Some(dest.local)
        }
        _ => None,
    }
}

/// True if `block` can be run again after it has. `seen` and `next` are
/// buffers.
fn in_loop<A: MirAlloc>(
    body: &Body<A>,
    block: usize,
    seen: &mut Vec<bool>,
    next: &mut Vec<BlockId>,
) -> bool {
    seen.clear();
    seen.resize(body.blocks.len(), false);
    next.clear();
    next.extend(body.blocks[block].terminator.kind.successors());
    while let Some(at) = next.pop() {
        if at.index() == block {
            return true;
        }
        if !std::mem::replace(&mut seen[at.index()], true) {
            next.extend(body.blocks[at.index()].terminator.kind.successors());
        }
    }
    false
}

/// For each local of `body`, whose types are `tys`, whether every `gc`
/// object assigned to it stays in the body. Empty if none does.
pub(super) fn staying<A: MirAlloc>(types: &Types<'_>, body: &Body<A>, tys: &[CTy]) -> Vec<bool> {
    let statements = || body.blocks.iter().flat_map(|b| &b.statements);
    if !statements().any(|s| made(&s.kind).is_some()) {
        return Vec::new();
    }
    // Once for a body that makes a `gc` object. What an object holds is
    // what lies behind its pointer.
    let mut traces = Vec::new();
    let carries = tys
        .iter()
        .map(|ty| match ty {
            CTy::Pointer {
                kind: PointerKind::Gc | PointerKind::FrozenGc,
                inner,
            } => match carried(types, inner, &mut traces) {
                Carries::Weak => Carries::Weak,
                Carries::Nothing | Carries::Strong => Carries::Strong,
            },
            _ => carried(types, ty, &mut traces),
        })
        .collect();
    // A group that holds may fail where its members would stay alone, so
    // what stays without holding stays.
    let mut stays = analyze(body, tys, Vec::new());
    for (stays, holding) in stays.iter_mut().zip(analyze(body, tys, carries)) {
        *stays |= holding;
    }
    stays
}

fn analyze<A: MirAlloc>(body: &Body<A>, tys: &[CTy], carries: Vec<Carries>) -> Vec<bool> {
    let statements = || body.blocks.iter().flat_map(|b| &b.statements);
    let locals = body.locals.len();
    let mut groups = Groups {
        tys,
        carries,
        parent: (0..locals).collect(),
        escapes: vec![false; locals],
        holds: vec![false; locals],
        leaks: vec![false; locals],
    };
    groups.escape(LocalId::RETURN);
    for block in &body.blocks {
        for statement in &block.statements {
            match &statement.kind {
                StatementKind::Assign(dest, rvalue) => groups.assign(dest, rvalue),
                StatementKind::SetProp { object, value, .. } => {
                    groups.read(object);
                    groups.read(value);
                }
                StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {}
            }
        }
        groups.branch(&block.terminator.kind);
    }
    for local in 0..locals {
        let group = groups.of(local);
        groups.holds[group] |= groups.holds[local];
        groups.leaks[group] |= groups.leaks[local];
    }
    for group in 0..locals {
        if groups.holds[group] && groups.leaks[group] {
            groups.escapes[group] = true;
        }
    }
    let (mut seen, mut next) = (Vec::new(), Vec::new());
    for (b, block) in body.blocks.iter().enumerate() {
        for local in block.statements.iter().filter_map(|s| made(&s.kind)) {
            let group = groups.of(local.index());
            if groups.holds[group] && in_loop(body, b, &mut seen, &mut next) {
                groups.escapes[group] = true;
            }
        }
    }
    let mut stays = vec![false; body.locals.len()];
    for local in statements().filter_map(|s| made(&s.kind)) {
        stays[local.index()] = groups.strong(local) && !groups.escapes[groups.of(local.index())];
    }
    for (b, block) in body.blocks.iter().enumerate() {
        for (i, statement) in block.statements.iter().enumerate() {
            let Some(local) = made(&statement.kind) else {
                continue;
            };
            // Where liveness wasn't worked out, any may be.
            let after = body.live_in.get(b).and_then(|points| points.get(i + 1));
            let group = groups.of(local.index());
            // One that holds is made only once.
            if groups.holds[group] {
                continue;
            }
            let alone = after.is_some_and(|live| {
                live.iter()
                    .all(|&l| l == local || groups.of(l.index()) != group)
            });
            stays[local.index()] &= alone;
        }
    }
    stays
}
