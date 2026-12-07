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

fn place_uses(place: &Place, out: &mut Vec<usize>) {
    out.push(place.local.index());
    for step in &place.projection {
        if let Projection::Index(l) = step {
            out.push(l.index());
        }
    }
}

fn operand_uses(operand: &Operand, out: &mut Vec<usize>) {
    if let Operand::Copy(p) | Operand::Move(p) = operand {
        place_uses(p, out);
    }
}

fn rvalue_uses(rvalue: &Rvalue, out: &mut Vec<usize>) {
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
    let words = locals.div_ceil(64).max(1);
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
    let mut always = vec![0u64; words];
    for l in address_taken(body) {
        always[l / 64] |= 1 << (l % 64);
    }
    // The live set at the start of each block.
    let mut block_in: Vec<Vec<u64>> = vec![always.clone(); body.blocks.len()];
    let mut live: Vec<Vec<Vec<u64>>> = points
        .iter()
        .map(|p| vec![always.clone(); p.len()])
        .collect();
    loop {
        let mut changed = false;
        for b in (0..body.blocks.len()).rev() {
            let mut now = always.clone();
            for s in body.blocks[b].terminator.kind.successors() {
                for (n, v) in now.iter_mut().zip(&block_in[s.index()]) {
                    *n |= v;
                }
            }
            for (i, point) in points[b].iter().enumerate().rev() {
                // The local it sets, if read after.
                let set = point
                    .def
                    .map(|d| (d / 64, 1u64 << (d % 64)))
                    .filter(|&(w, bit)| now[w] & bit != 0);
                if let Some((w, bit)) = set
                    && always[w] & bit == 0
                {
                    now[w] &= !bit;
                }
                for &u in &point.uses {
                    now[u / 64] |= 1 << (u % 64);
                }
                let mut at = now.clone();
                if let Some((w, bit)) = set {
                    at[w] |= bit;
                }
                if live[b][i] != at {
                    live[b][i] = at;
                    changed = true;
                }
            }
            if block_in[b] != now {
                block_in[b] = now;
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
                .map(|bits| {
                    (0..locals)
                        .filter(|&l| bits[l / 64] >> (l % 64) & 1 == 1)
                        .map(|l| LocalId(l as u32))
                        .collect()
                })
                .collect()
        })
        .collect()
}
