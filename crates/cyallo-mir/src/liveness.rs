//! Which locals are live at each point of a body, for lowering: the
//! locals whose registers must hold their values at a resume point
//! (`docs/proposal_dead_locals.md`).
//!
//! A backward dataflow over locals, by point: the statements of a block,
//! then its branch. A read uses a local, as does a write through it or to
//! part of it; setting a whole local, or a call giving its result to one,
//! ends it. A local whose address is taken is live at every point, since a
//! reference reads it later and this pass does not follow references; so is
//! a `frozen gc ref` borrowed through, which keeps the object (B5.7). A
//! local that holds an object for a reference into it is live until its
//! storage ends (B5.5).
//!
//! A point's set also has the local it sets, if that is read afterwards:
//! its code may write it and then still write memory.

use crate::bits::BitSet;
use crate::mir::MirAlloc;

use crate::mir::{
    Body, Callee, LocalId, LocalKind, Operand, Place, Projection, Rvalue, StatementKind,
    TerminatorKind, collect_in,
};

/// The locals live as each point begins, and the one it sets: `live_in[block][i]` for the
/// block's `i`th statement, and for its branch at `i == statements.len()`.
pub type LiveIn<A> = Vec<Vec<Box<[LocalId], A>, A>, A>;

/// What a point reads, and the local it sets whole.
#[derive(Default)]
struct Point {
    uses: Vec<usize>,
    def: Option<usize>,
}

fn place_uses<A: MirAlloc>(place: &Place<A>, out: &mut impl Extend<usize>) {
    out.extend([place.local.index()]);
    for step in &place.projection {
        if let Projection::Index(l) = step {
            out.extend([l.index()]);
        }
    }
}

fn operand_uses<A: MirAlloc>(operand: &Operand<A>, out: &mut impl Extend<usize>) {
    if let Operand::Copy(p) | Operand::Move(p) = operand {
        place_uses(p, out);
    }
}

fn rvalue_uses<A: MirAlloc>(rvalue: &Rvalue<A>, out: &mut impl Extend<usize>) {
    match rvalue {
        Rvalue::Use(o)
        | Rvalue::Unary(_, o)
        | Rvalue::Alloc(_, o)
        | Rvalue::Specialize(o)
        | Rvalue::Cast { operand: o, .. }
        | Rvalue::ToDyn { operand: o, .. }
        | Rvalue::GetProp { object: o, .. }
        | Rvalue::DeleteProp { object: o, .. } => operand_uses(o, out),
        Rvalue::Ref { place, .. }
        | Rvalue::Discriminant(place)
        | Rvalue::Len(place)
        | Rvalue::GcRef { place, .. } => {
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
fn written<A: MirAlloc>(place: &Place<A>, point: &mut Point) {
    if place.projection.is_empty() {
        point.def = Some(place.local.index());
    } else {
        place_uses(place, &mut point.uses);
    }
}

fn statement_point<A: MirAlloc>(body: &Body<A>, kind: &StatementKind<A>) -> Point {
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
        // An object is held until here, though nothing reads the pointer
        // again.
        StatementKind::StorageDead(local) if body.local(*local).kind == LocalKind::Hold => {
            point.uses.push(local.index());
        }
        StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {}
    }
    point
}

fn terminator_point<A: MirAlloc>(kind: &TerminatorKind<A>) -> Point {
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

/// The locals that are live wherever a reference to them, or into what
/// they keep alive, may be used: those whose address is taken, and each
/// `frozen gc ref` borrowed through (B5.7).
fn address_taken<A: MirAlloc>(body: &Body<A>) -> impl Iterator<Item = usize> + '_ {
    let taken = body
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, Rvalue::Ref { place, .. })
                if !place.projection.contains(&Projection::Deref) =>
            {
                Some(place.local.index())
            }
            _ => None,
        });
    let kept = body.locals.iter().enumerate();
    taken.chain(kept.filter_map(|(i, local)| local.kept.then_some(i)))
}

/// The locals live at each point of `body`.
pub fn analyze<A: MirAlloc>(body: &Body<A>) -> LiveIn<A> {
    let locals = body.locals.len();
    let points: Vec<Vec<Point>> = body
        .blocks
        .iter()
        .map(|b| {
            let mut v: Vec<Point> = b
                .statements
                .iter()
                .map(|s| statement_point(body, &s.kind))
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
    let alloc = body.alloc();
    let blocks = live.into_iter().map(|block| {
        let points = block.into_iter().map(|bits| {
            let locals = bits.iter().map(|l| LocalId(to_u32(l)));
            collect_in(locals, alloc.clone()).into_boxed_slice()
        });
        collect_in(points, alloc.clone())
    });
    collect_in(blocks, alloc.clone())
}

use cyallo_lexer::error::to_offset as to_u32;
