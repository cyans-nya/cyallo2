//! What it costs to inline a body, worked out once the body is built and
//! its drops are elaborated.
//!
//! MIR stays generic, so a trait member's callee is only known per
//! instance; whether to inline a call is decided when lowering resolves
//! it, from the cost kept here: the sum of the weights below, or the
//! reason the body can't be inlined at all.
//!
//! | what | weight |
//! |---|---|
//! | a move, a constant, a comparison, arithmetic, a cast | 1 |
//! | `/`, `%`, `<<`, `>>`, which can trap | 2 |
//! | each field, tuple field, `as Variant` or index step in a place | 1 |
//! | `Deref` of a reference | 1 |
//! | building a tuple, array, record or variant | 1 and 1 per part |
//! | `gc`/`rc` allocation | 8 |
//! | `switch` | 2, and 1 for each target past two |
//! | a call | 10, and 1 for each argument |
//! | a drop | 5 |
//! | `goto`, `return`, `unreachable`, storage markers | 0 |

use crate::mir::MirAlloc;
use cyallo_hir::hir::BinaryOp;

use crate::mir::{
    Aggregate, Body, BodyOwner, Callee, Operand, Place, Projection, Rvalue, StatementKind,
    TerminatorKind,
};

/// The most a body may cost and still be inlined.
pub const THRESHOLD: u32 = 30;

/// The most blocks a body may have and still be inlined.
pub const MAX_BLOCKS: usize = 12;

/// The most operands an array a body builds may have.
pub const MAX_ARRAY: usize = 16;

/// What inlining a body would cost, or why it can't be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InlineInfo {
    /// The sum of the weights; meaningless when `blocked` is set.
    pub cost: u32,
    /// How many of those calls it makes; the cost counts each at 10.
    pub calls: u32,
    /// Why the body can't be inlined, if so.
    pub blocked: Option<Blocked>,
}

/// Why a body is never inlined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// Its cost was never worked out.
    Unanalyzed,
    /// It isn't a routine's body: a closure, a `const` or an anonymous
    /// expression, which have no call to inline.
    NotARoutine,
    /// It has a loop, which would have to keep charging the tier-up
    /// budget (Q39.9) from inside its caller.
    Loop,
    /// It calls itself.
    Recursive,
    /// It never returns, so there is nothing to continue with.
    NeverReturns,
    /// It makes a closure, whose body is tied to this one.
    MakesClosure,
    /// It reads or writes a property of an `object` or `dynamic` value;
    /// the feedback slots belong to the body they are in.
    Dynamic,
    /// It has more blocks than [`MAX_BLOCKS`].
    TooManyBlocks,
    /// It fills or builds an array too large to be cheap, so it would
    /// need a large frame area.
    LargeArray,
}

impl Default for InlineInfo {
    /// A body not analyzed yet is never inlined.
    fn default() -> Self {
        Self {
            cost: 0,
            calls: 0,
            blocked: Some(Blocked::Unanalyzed),
        }
    }
}

impl InlineInfo {
    /// True if a call of the body may be inlined.
    pub fn inlinable(&self) -> bool {
        self.blocked.is_none() && self.cost <= THRESHOLD
    }

    /// The least it could cost, if every call it makes resolved to an
    /// instruction (a built-in rule on a primitive) that counts 1 and
    /// not a call that counts 10.
    pub fn best_case(&self) -> u32 {
        self.cost.saturating_sub(9 * self.calls)
    }

    /// What it costs when `cheap` of its calls resolved to
    /// instructions.
    pub fn cost_with(&self, cheap: u32) -> u32 {
        self.cost.saturating_sub(9 * cheap)
    }
}

/// The inline cost of `body`.
pub fn analyze<A: MirAlloc>(body: &Body<A>) -> InlineInfo {
    let mut cost = 0u32;
    let mut calls = 0u32;
    let mut blocked = None;
    let mut block = |why: Blocked| {
        blocked.get_or_insert(why);
    };
    let BodyOwner::Routine(own) = body.owner else {
        return InlineInfo {
            cost: 0,
            calls: 0,
            blocked: Some(Blocked::NotARoutine),
        };
    };
    if body.blocks.len() > MAX_BLOCKS {
        block(Blocked::TooManyBlocks);
    }
    if has_loop(body) {
        block(Blocked::Loop);
    }
    let mut returns = false;
    for data in &body.blocks {
        for statement in &data.statements {
            match &statement.kind {
                StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {}
                StatementKind::SetProp { .. } => block(Blocked::Dynamic),
                StatementKind::Assign(place, rvalue) => {
                    cost += place_cost(place) + rvalue_cost(rvalue, &mut block);
                }
            }
        }
        match &data.terminator.kind {
            TerminatorKind::Goto(_) | TerminatorKind::Unreachable => {}
            TerminatorKind::Return => returns = true,
            TerminatorKind::Switch { discr, targets, .. } => {
                cost += 2 + operand_cost(discr) + (targets.len() as u32).saturating_sub(2);
            }
            TerminatorKind::Drop { place, .. } => cost += 5 + place_cost(place),
            TerminatorKind::Call {
                callee, args, dest, ..
            } => {
                calls += 1;
                cost += 10 + args.len() as u32 + place_cost(dest);
                match callee {
                    Callee::Routine(def) if *def == own => block(Blocked::Recursive),
                    Callee::Prop { .. } => block(Blocked::Dynamic),
                    _ => {}
                }
            }
        }
    }
    if !returns {
        block(Blocked::NeverReturns);
    }
    InlineInfo {
        cost,
        calls,
        blocked,
    }
}

/// True if some edge goes back to a block still being explored.
fn has_loop<A: MirAlloc>(body: &Body<A>) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    let mut marks = vec![Mark::New; body.blocks.len()];
    let mut stack = vec![(0usize, 0usize)];
    if body.blocks.is_empty() {
        return false;
    }
    marks[0] = Mark::Open;
    while let Some(&mut (block, ref mut next)) = stack.last_mut() {
        let mut successors = body.blocks[block].terminator.kind.successors();
        match successors.nth(*next) {
            Some(to) => {
                *next += 1;
                match marks[to.index()] {
                    Mark::Open => return true,
                    Mark::New => {
                        marks[to.index()] = Mark::Open;
                        stack.push((to.index(), 0));
                    }
                    Mark::Done => {}
                }
            }
            None => {
                marks[block] = Mark::Done;
                stack.pop();
            }
        }
    }
    false
}

fn place_cost<A: MirAlloc>(place: &Place<A>) -> u32 {
    place
        .projection
        .iter()
        .map(|p| match p {
            Projection::Deref
            | Projection::Field(_)
            | Projection::TupleField(_)
            | Projection::Index(_)
            | Projection::Downcast { .. } => 1,
        })
        .sum()
}

fn operand_cost<A: MirAlloc>(operand: &Operand<A>) -> u32 {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => place_cost(place),
        Operand::Constant(_) => 0,
    }
}

fn rvalue_cost<A: MirAlloc>(rvalue: &Rvalue<A>, block: &mut impl FnMut(Blocked)) -> u32 {
    1 + match rvalue {
        Rvalue::Use(o) | Rvalue::Unary(_, o) => operand_cost(o),
        Rvalue::Cast { operand, .. } | Rvalue::ToDyn { operand, .. } => operand_cost(operand),
        Rvalue::Ref { place, .. }
        | Rvalue::Discriminant(place)
        | Rvalue::Len(place)
        | Rvalue::GcRef { place, .. } => place_cost(place),
        Rvalue::Binary(op, a, b) => {
            let heavy = matches!(
                op,
                BinaryOp::Div | BinaryOp::Rem | BinaryOp::Shl | BinaryOp::Shr
            );
            u32::from(heavy) + operand_cost(a) + operand_cost(b)
        }
        Rvalue::Aggregate(kind, parts) => {
            if matches!(kind, Aggregate::Array) && parts.len() > MAX_ARRAY {
                block(Blocked::LargeArray);
            }
            parts.len() as u32 + parts.iter().map(operand_cost).sum::<u32>()
        }
        Rvalue::Repeat(..) => {
            block(Blocked::LargeArray);
            0
        }
        Rvalue::Alloc(_, o) => 7 + operand_cost(o),
        Rvalue::GetProp { .. } | Rvalue::DeleteProp { .. } | Rvalue::Specialize(_) => {
            block(Blocked::Dynamic);
            0
        }
        Rvalue::Closure { .. } => {
            block(Blocked::MakesClosure);
            0
        }
    }
}
