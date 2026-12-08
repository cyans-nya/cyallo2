//! Which locals are live at each point of a body, for lowering: the
//! locals whose registers must hold their values at a resume point
//! (`docs/proposal_dead_locals.md`).
//!
//! A backward dataflow over locals, by point: the statements of a block,
//! then its branch. A read uses a local, as does a write through it or to
//! part of it; setting a whole local, or a call giving its result to one,
//! ends it. A local whose address is taken is live at every point, since a
//! reference reads it later and this pass does not follow references.
//!
//! A point's set also has the local it sets, if that is read afterwards:
//! its code may write it and then still write memory.

use crate::bits::BitSet;
use crate::mir::{
    Body, Callee, LocalId, Operand, Place, Projection, Rvalue, StatementKind, TerminatorKind,
};

/// The locals live as each point begins, and the one it sets: `live_in[block][i]` for the
/// block's `i`th statement, and for its branch at `i == statements.len()`.
pub type LiveIn = Vec<Vec<Box<[LocalId]>>>;

/// What a point reads, and the local it sets whole.
#[derive(Default)]
struct Point {
    uses: Vec<usize>,
    def: Option<usize>,
}

fn place_uses(place: &Place, out: &mut impl Extend<usize>) {
    out.extend([place.local.index()]);
    for step in &place.projection {
        if let Projection::Index(l) = step {
            out.extend([l.index()]);
        }
    }
}

fn operand_uses(operand: &Operand, out: &mut impl Extend<usize>) {
    if let Operand::Copy(p) | Operand::Move(p) = operand {
        place_uses(p, out);
    }
}

fn rvalue_uses(rvalue: &Rvalue, out: &mut impl Extend<usize>) {
    match rvalue {
        Rvalue::Use(o)
        | Rvalue::Unary(_, o)
        | Rvalue::Alloc(_, o)
        | Rvalue::Specialize(o)
        | Rvalue::Cast { operand: o, .. }
        | Rvalue::ToDyn { operand: o, .. }
        | Rvalue::GetProp { object: o, .. }
        | Rvalue::DeleteProp { object: o, .. } => operand_uses(o, out),
        Rvalue::Ref { place, .. } | Rvalue::Discriminant(place) | Rvalue::Len(place) => {
            place_uses(place, out);
        }
        Rvalue::Binary(_, a, b) | Rvalue::Repeat(a, b) => {
            operand_uses(a, out);
            operand_uses(b, out);
        }
        Rvalue::Aggregate(_, parts) => parts.iter().for_each(|o| operand_uses(o, out)),
        Rvalue::Closure { captures, .. } => {
            captures.iter().for_each(|c| operand_uses(&c.operand, out));
        }
    }
}

/// The place written: a whole local is set, anything else is read to be
/// reached and the rest of the local lives on.
fn written(place: &Place, point: &mut Point) {
    if place.projection.is_empty() {
        point.def = Some(place.local.index());
    } else {
        place_uses(place, &mut point.uses);
    }
}

fn statement_point(kind: &StatementKind) -> Point {
    let mut point = Point::default();
    match kind {
        StatementKind::Assign(place, rvalue) => {
            rvalue_uses(rvalue, &mut point.uses);
            written(place, &mut point);
        }
        StatementKind::SetProp { object, value, .. } => {
            operand_uses(object, &mut point.uses);
            operand_uses(value, &mut point.uses);
        }
        StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {}
    }
    point
}

fn terminator_point(kind: &TerminatorKind) -> Point {
    let mut point = Point::default();
    match kind {
        TerminatorKind::Switch { discr, .. } => operand_uses(discr, &mut point.uses),
        TerminatorKind::Call {
            callee, args, dest, ..
        } => {
            match callee {
                Callee::Value(o) | Callee::Prop { object: o, .. } => {
                    operand_uses(o, &mut point.uses);
                }
                _ => {}
            }
            args.iter().for_each(|o| operand_uses(o, &mut point.uses));
            written(dest, &mut point);
        }
        TerminatorKind::Drop { place, .. } => place_uses(place, &mut point.uses),
        TerminatorKind::Return => point.uses.push(LocalId::RETURN.index()),
        TerminatorKind::Goto(_) | TerminatorKind::Unreachable => {}
    }
    point
}

/// The locals whose address is taken.
fn address_taken(body: &Body) -> Vec<usize> {
    let mut taken = Vec::new();
    for block in &body.blocks {
        for statement in &block.statements {
            if let StatementKind::Assign(_, Rvalue::Ref { place, .. }) = &statement.kind
                && !place.projection.contains(&Projection::Deref)
            {
                taken.push(place.local.index());
            }
        }
    }
    taken
}

/// The locals live at each point of `body`.
pub fn analyze(body: &Body) -> LiveIn {
    let locals = body.locals.len();
    let points: Vec<Vec<Point>> = body
        .blocks
        .iter()
        .map(|b| {
            let mut v: Vec<Point> = b
                .statements
                .iter()
                .map(|s| statement_point(&s.kind))
                .collect();
            v.push(terminator_point(&b.terminator.kind));
            v
        })
        .collect();
    let mut always = BitSet::new(locals);
    for l in address_taken(body) {
        always.insert(l);
    }
    // The live set at the start of each block.
    let mut block_in: Vec<BitSet> = vec![always.clone(); body.blocks.len()];
    let mut live: Vec<Vec<BitSet>> = points
        .iter()
        .map(|p| vec![always.clone(); p.len()])
        .collect();
    // Buffers for the set being built and a point's, kept across passes.
    let mut now = always.clone();
    let mut at = always.clone();
    loop {
        let mut changed = false;
        for b in (0..body.blocks.len()).rev() {
            now.clone_from(&always);
            for s in body.blocks[b].terminator.kind.successors() {
                now.union(&block_in[s.index()]);
            }
            for (i, point) in points[b].iter().enumerate().rev() {
                // The local it sets, if read after.
                let set = point.def.filter(|&d| now.contains(d));
                if let Some(d) = set
                    && !always.contains(d)
                {
                    now.remove(d);
                }
                for &u in &point.uses {
                    now.insert(u);
                }
                at.clone_from(&now);
                if let Some(d) = set {
                    at.insert(d);
                }
                if live[b][i] != at {
                    std::mem::swap(&mut live[b][i], &mut at);
                    changed = true;
                }
            }
            if block_in[b] != now {
                block_in[b].clone_from(&now);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    live.into_iter()
        .map(|block| {
            block
                .into_iter()
                .map(|bits| bits.iter().map(|l| LocalId(to_u32(l))).collect())
                .collect()
        })
        .collect()
}

/// A local's index as `u32`; a body has fewer locals than that.
fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
