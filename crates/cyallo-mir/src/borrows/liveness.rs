//! Liveness (B1.3), and what a drop does to it (B3).

use super::regions::{Liveness, LocalRegions};
use super::types::TypeFacts;
use super::{At, Points, index_locals, operand_place, rvalue_operands};
use crate::bits::BitSet;
use crate::mir::MirAlloc;
use crate::mir::{Body, Callee, LocalId, Place, Rvalue, StatementKind, TerminatorKind};
use crate::ty::place_ty;

/// B1.3: which locals are live as each point begins, by a backward
/// dataflow. A read uses a local, as does a write through it and a drop
/// that runs a destructor (B3.2); setting a whole local, or freeing its
/// storage, ends it.
pub(super) fn liveness<A: MirAlloc>(
    body: &Body<A>,
    points: &Points,
    facts: &mut TypeFacts<'_, A>,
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
    // One set reused for every point: each is built here, then swapped in
    // only when it differs.
    let mut live = BitSet::new(locals);
    let mut changed = true;
    while changed {
        changed = false;
        for block in body.block_ids().rev() {
            for point in points.range(body, block).rev() {
                live.clear();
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
                    std::mem::swap(&mut live_in[point], &mut live);
                    changed = true;
                }
            }
        }
    }
    Liveness { live_in, uses }
}

/// The locals a point uses, and the local it sets whole or frees.
fn point_uses<A: MirAlloc>(
    body: &Body<A>,
    at: &At<'_, A>,
    facts: &mut TypeFacts<'_, A>,
    shapes: &[LocalRegions],
) -> (Vec<LocalId>, Option<LocalId>) {
    let mut uses = Vec::new();
    let def = match at {
        At::Statement(stmt) => match &stmt.kind {
            StatementKind::Assign(dest, value) => {
                match value {
                    Rvalue::Ref { place, .. }
                    | Rvalue::Discriminant(place)
                    | Rvalue::Len(place)
                    | Rvalue::GcRef { place, .. } => {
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
            // The caller reads the result. A routine's holds its signature's
            // regions, which last past the end; a closure's is an ordinary
            // local, whose borrows must last to here (B4.8).
            TerminatorKind::Return => {
                uses.extend([LocalId::RETURN]);
                None
            }
            TerminatorKind::Goto(_) | TerminatorKind::Unreachable => None,
        },
    };
    (uses, def)
}

fn read<A: MirAlloc>(place: &Place<A>, uses: &mut impl Extend<LocalId>) {
    uses.extend([place.local]);
    uses.extend(index_locals(place));
}

/// A write sets a whole local, or uses the local it writes through.
fn write<A: MirAlloc>(place: &Place<A>, uses: &mut impl Extend<LocalId>) -> Option<LocalId> {
    uses.extend(index_locals(place));
    if place.projection.is_empty() {
        Some(place.local)
    } else {
        if place.has_deref() {
            uses.extend([place.local]);
        }
        None
    }
}

/// True if dropping `place` frees or runs something (B3.1).
pub(super) fn drop_acts<A: MirAlloc>(
    body: &Body<A>,
    place: &Place<A>,
    facts: &mut TypeFacts<'_, A>,
    shapes: &[LocalRegions],
) -> bool {
    let whole_reference =
        place.projection.is_empty() && shapes[place.local.index()].reference.is_some();
    !whole_reference && !facts.trivial_drop(place_ty(facts.types, body, place))
}

/// True if dropping `place` uses the references it holds (B3.2): it runs
/// a destructor.
fn drop_uses<A: MirAlloc>(
    body: &Body<A>,
    place: &Place<A>,
    facts: &mut TypeFacts<'_, A>,
    shapes: &[LocalRegions],
) -> bool {
    drop_acts(body, place, facts, shapes)
        && facts.has_destructor(place_ty(facts.types, body, place))
}
