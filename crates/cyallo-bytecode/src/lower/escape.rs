//! Which `gc` objects never leave the body that makes them (Q60): such a
//! one lives in the frame area, and nothing is allocated.
//!
//! An object stays if its pointer is only ever kept in locals and gone
//! through (`p.*`): never stored, passed, returned, compared, captured or
//! made weak, and with no reference taken into it. Locals that one is
//! copied to another among form a *group*, and one use of any of them that
//! isn't on that list lets the whole group escape. That is coarser than
//! need be, and only allocates more.
//!
//! Each `gc x` that stays has one slot, so in a loop its next object takes
//! the place of its last. So no other local of the group may be live after
//! it: that one could still hold the last.
//!
//! The pointer is the slot's address, which the stack maps shift with the
//! frame block as they do a reference, and the slot is traced at every call
//! and `gc.alloc`, so what the object points to stays alive. A `gc` object
//! has no destructor, so a program can't tell.

use cyallo_hir::hir::{AllocKind, PointerKind};
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{
    Body, Callee, LocalId, Operand, Place, Projection, Rvalue, StatementKind, TerminatorKind,
};

use super::cty::CTy;
use super::shadow::each_operand;

/// The locals of one body, in the groups found so far.
struct Groups<'t> {
    tys: &'t [CTy],
    /// For each local, another of its group, or itself for the one that
    /// stands for the group.
    parent: Vec<usize>,
    /// Whether the group a local stands for escapes.
    escapes: Vec<bool>,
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
        let (to, from) = (self.of(to.index()), self.of(from.index()));
        self.escapes[to] |= self.escapes[from];
        self.parent[from] = to;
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

    fn read<A: MirAlloc>(&mut self, operand: &Operand<A>) {
        if let Operand::Copy(place) | Operand::Move(place) = operand {
            self.reached(place);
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
            self.join(dest.local, from.local);
            return;
        }
        self.written(dest);
        match rvalue {
            // One past a second pointer is not into this object.
            // A `gc ref` is a pointer to the object, as a reference is.
            Rvalue::Ref { place, .. } | Rvalue::GcRef { place, .. } => {
                let derefs = place.projection.iter();
                if derefs.filter(|p| **p == Projection::Deref).count() < 2 {
                    self.escape(place.local);
                }
                self.reached(place);
            }
            Rvalue::Discriminant(place) | Rvalue::Len(place) => self.reached(place),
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

/// For each local of `body`, whose types are `tys`, whether every `gc`
/// object assigned to it stays in the body. Empty if none does.
pub(super) fn staying<A: MirAlloc>(body: &Body<A>, tys: &[CTy]) -> Vec<bool> {
    let statements = || body.blocks.iter().flat_map(|b| &b.statements);
    if !statements().any(|s| made(&s.kind).is_some()) {
        return Vec::new();
    }
    // Once for a body that makes a `gc` object.
    let mut groups = Groups {
        tys,
        parent: (0..body.locals.len()).collect(),
        escapes: vec![false; body.locals.len()],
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
            let alone = after.is_some_and(|live| {
                live.iter()
                    .all(|&l| l == local || groups.of(l.index()) != group)
            });
            stays[local.index()] &= alone;
        }
    }
    stays
}
