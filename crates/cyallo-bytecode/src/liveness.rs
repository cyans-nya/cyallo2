//! Which registers are live after each instruction: for the peephole,
//! which drops what nothing reads, and for the stack maps, which trace
//! only what may be read again ([`StackMaps`](crate::StackMaps)).
//!
//! A **safepoint** is an instruction during which the frame block may move
//! or the collector may run: a call, and `gc.alloc`. What the stack maps
//! find there is found through a register's type, so lowering must leave
//! the frame in a state they can read:
//!
//! - **An enum's tag** says which payload its registers hold, so where a
//!   traced register of the payload is live, the tag is too, though no
//!   instruction may read it again.
//! - **A reference is read from the register whose map says it is one**: the
//!   peephole doesn't read another in its place across a safepoint, as the
//!   other may be traced as something else, as a `weak gc` pointer, or not
//!   at all.

use cyallo_mir::bits::BitSet;

use crate::encode::{Arg, Assembler};
use crate::module::{MirLocation, Trace, live_words, set_live};
use crate::op::Op;
use crate::peephole::{Effect, Limits, effect};

/// True if the frame block may move or the collector may run during `op`.
pub(crate) fn is_safepoint(op: Op) -> bool {
    matches!(op, Op::BrCall | Op::BrCallDyn | Op::GcAlloc | Op::GcResize)
}

/// Adds to `out` each register `traces` finds a reference in, tags aside.
pub(crate) fn traced(traces: &[Trace], out: &mut impl Extend<u32>) {
    for trace in traces {
        match trace {
            Trace::Addr(r) | Trace::Weak(r) => out.extend([*r]),
            Trace::Case { items, .. }
            | Trace::Within { items, .. }
            | Trace::Repeat { items, .. } => traced(items, out),
            // In no stack map.
            Trace::Owned(..) => {}
        }
    }
}

/// True if a register `trace` finds a reference in is in `live`.
fn is_live(trace: &Trace, live: &BitSet) -> bool {
    match trace {
        Trace::Addr(r) | Trace::Weak(r) => live.contains(*r as usize),
        Trace::Case { items, .. } | Trace::Within { items, .. } | Trace::Repeat { items, .. } => {
            items.iter().any(|t| is_live(t, live))
        }
        Trace::Owned(..) => false,
    }
}

/// Adds to `out` the tags that say what the live registers of `trace`
/// hold.
fn keep_tags(trace: &Trace, live: &BitSet, out: &mut BitSet) {
    match trace {
        // A tag may lie in the payload's unused values (Q61.7).
        Trace::Case { tag, items, .. } | Trace::Within { tag, items, .. } => {
            if is_live(trace, live) {
                out.insert(*tag as usize);
                items.iter().for_each(|t| keep_tags(t, live, out));
            }
        }
        Trace::Repeat { items, .. } => items.iter().for_each(|t| keep_tags(t, live, out)),
        Trace::Addr(_) | Trace::Weak(_) | Trace::Owned(..) => {}
    }
}

/// What is live at each safepoint of a function, in order.
pub(crate) struct Safepoints {
    /// One run of [`live_words`] for each, a bit for each trace: those of
    /// the registers, then those of the area.
    pub(crate) live: Vec<u64>,
    /// Which of the marks made before, by position, was each one's.
    pub(crate) marks: Vec<Option<usize>>,
}

impl Assembler {
    /// The registers live after each instruction, `effects` saying what
    /// each does.
    pub(crate) fn live_after(&self, limits: Limits<'_>, effects: &[Effect]) -> Vec<BitSet> {
        let n = self.insns.len();
        let regs = limits.registers;
        let set = |bits: &mut BitSet, r: u32| {
            if r < regs {
                bits.insert(r as usize);
            }
        };
        let empty = BitSet::new(regs as usize);
        let mut live_in: Vec<BitSet> = vec![empty.clone(); n];
        let mut live_out: Vec<BitSet> = vec![empty.clone(); n];
        // Each instruction's successors, `succs[starts[i]..starts[i + 1]]`.
        let mut succs = Vec::new();
        let mut starts = Vec::with_capacity(n + 1);
        for i in 0..n {
            starts.push(succs.len());
            self.successors(i, &mut succs);
        }
        starts.push(succs.len());
        let needed = self.needed(limits);
        // Buffers for one instruction's sets, kept across passes.
        let mut out = empty.clone();
        let mut inn = empty;
        loop {
            let mut changed = false;
            for i in (0..n).rev() {
                out.clear();
                for &s in &succs[starts[i]..starts[i + 1]] {
                    out.union(&live_in[s]);
                }
                inn.clone_from(&out);
                let fx = &effects[i];
                if let Some(d) = fx.def
                    && let Arg::Reg(d) = self.insns[i].args[d]
                    && d < regs
                {
                    inn.remove(d as usize);
                }
                if is_safepoint(self.insns[i].op) {
                    for trace in limits.traces {
                        keep_tags(trace, &out, &mut inn);
                    }
                }
                for u in fx.uses.iter() {
                    if let Arg::Reg(r) = self.insns[i].args[u] {
                        set(&mut inn, r);
                    }
                }
                if let Some(from) = fx.uses_from {
                    (from..regs).for_each(|r| set(&mut inn, r));
                }
                if let Some(below) = fx.uses_below {
                    (0..below.min(regs)).for_each(|r| set(&mut inn, r));
                }
                if fx.uses_all {
                    (0..regs).for_each(|r| set(&mut inn, r));
                }
                for &r in needed.of(i) {
                    set(&mut inn, r);
                }
                if out != live_out[i] || inn != live_in[i] {
                    std::mem::swap(&mut live_out[i], &mut out);
                    std::mem::swap(&mut live_in[i], &mut inn);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        live_out
    }

    /// Finds the safepoints of the finished instructions and which traces
    /// are live at each: one of a register that may be read after it, or
    /// the `k`th of `area` traces if `area_live` says so. Every safepoint is
    /// marked, in place of the marks made before.
    pub(crate) fn safepoints(
        &mut self,
        limits: Limits<'_>,
        area: usize,
        area_live: &dyn Fn(Option<MirLocation>, usize) -> bool,
    ) -> Safepoints {
        let mut points = Safepoints {
            live: Vec::new(),
            marks: Vec::new(),
        };
        if limits.traces.is_empty() && area == 0 && self.marks.is_empty() {
            return points;
        }
        let effects: Vec<Effect> = self
            .insns
            .iter()
            .map(|p| effect(p.op, &p.args, limits.returns))
            .collect();
        let mut live_after = self.live_after(limits, &effects);
        let registers = limits.traces.len();
        let words = live_words(registers + area);
        let before = std::mem::take(&mut self.marks);
        for (i, insn) in self.insns.iter().enumerate() {
            if !is_safepoint(insn.op) {
                continue;
            }
            let start = points.live.len();
            points.live.resize(start + words, 0);
            let bits = &mut points.live[start..];
            let live = &mut live_after[i];
            // What the instruction itself gives isn't there yet.
            if let Some(Arg::Reg(given)) = effects[i].def.map(|d| insn.args[d]) {
                live.remove(given as usize);
            }
            for (k, _) in (limits.traces.iter().enumerate()).filter(|(_, t)| is_live(t, live)) {
                set_live(bits, k);
            }
            for k in (0..area).filter(|&k| area_live(insn.location, k)) {
                set_live(bits, registers + k);
            }
            points.marks.push(before.iter().position(|&m| m == i + 1));
            self.marks.push(i + 1);
        }
        points
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Registers from `r3` hold nothing that must be kept.
    fn limits(traces: &[Trace]) -> Limits<'_> {
        Limits {
            registers: 20,
            returns: 1,
            temps_from: 3,
            needs: None,
            locals: &[],
            traces,
            poison: false,
        }
    }

    fn live(a: &mut Assembler, traces: &[Trace]) -> Vec<u64> {
        a.safepoints(limits(traces), 0, &|_, _| false).live
    }

    #[test]
    fn a_reference_is_read_from_its_own_register_past_a_safepoint() {
        // `r3` is weak, so only `r4` keeps the object for the read.
        let traces = [Trace::Weak(3), Trace::Addr(4)];
        let mut a = Assembler::new();
        a.emit(Op::MoveReg, &[Arg::Reg(4), Arg::Reg(3)]);
        a.emit(Op::GcAlloc, &[Arg::Reg(16), Arg::Imm(0)]);
        a.emit(Op::MemStoreI64, &[Arg::Reg(16), Arg::Imm(0), Arg::Reg(4)]);
        a.emit(Op::BrRet, &[]);
        a.optimize(limits(&traces));
        assert_eq!(a.insns[2].args[2], Arg::Reg(4));
        assert_eq!(live(&mut a, &traces), [0b10]);
    }

    #[test]
    fn a_tag_in_the_payload_is_kept_while_the_rest_is_live() {
        // An enum in `r3` and `r4`, whose variant `r3`'s value tells.
        let traces = [Trace::Within {
            tag: 3,
            bytes: 1,
            low: 0,
            span: 1,
            items: Box::new([Trace::Addr(4)]),
        }];
        let mut a = Assembler::new();
        a.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(1)]);
        a.emit(Op::GcAlloc, &[Arg::Reg(4), Arg::Imm(0)]);
        a.emit(Op::GcAlloc, &[Arg::Reg(16), Arg::Imm(0)]);
        a.emit(Op::MemStoreI64, &[Arg::Reg(16), Arg::Imm(0), Arg::Reg(4)]);
        a.emit(Op::BrRet, &[]);
        a.optimize(limits(&traces));
        assert_eq!(a.insns[0].op, Op::MoveImm);
        assert_eq!(live(&mut a, &traces), [0b0, 0b1]);
    }

    #[test]
    fn a_tag_is_kept_while_its_payload_is_live() {
        // An enum in `r3` and `r4`, whose tag nothing reads.
        let traces = [
            Trace::Case {
                tag: 3,
                value: 1,
                items: Box::new([Trace::Addr(4)]),
            },
            Trace::Addr(5),
        ];
        let mut a = Assembler::new();
        a.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(1)]);
        a.emit(Op::GcAlloc, &[Arg::Reg(4), Arg::Imm(0)]);
        a.emit(Op::GcAlloc, &[Arg::Reg(16), Arg::Imm(0)]);
        a.emit(Op::MemStoreI64, &[Arg::Reg(16), Arg::Imm(0), Arg::Reg(4)]);
        a.emit(Op::BrRet, &[]);
        a.optimize(limits(&traces));
        assert_eq!(a.insns[0].op, Op::MoveImm);
        // Not yet at the allocation that gives it; `r5` never is.
        assert_eq!(live(&mut a, &traces), [0b00, 0b01]);
    }

    #[test]
    fn nothing_falls_through_a_switch() {
        // The code that reads `r4` comes right after the switch, but is only
        // reached past what sets it.
        let traces = [Trace::Addr(4)];
        let mut a = Assembler::new();
        let (switch, set, read, end) = (a.label(), a.label(), a.label(), a.label());
        let table = a.table(vec![(0, set)], end);
        a.emit(Op::GcAlloc, &[Arg::Reg(16), Arg::Imm(0)]);
        a.emit(Op::Br, &[Arg::Target(switch)]);
        a.bind(set);
        a.emit(Op::MoveReg, &[Arg::Reg(4), Arg::Reg(16)]);
        a.emit(Op::Br, &[Arg::Target(read)]);
        a.bind(switch);
        a.emit(Op::BrCase, &[Arg::Reg(17), Arg::Table(table)]);
        a.bind(read);
        a.emit(Op::MemStoreI64, &[Arg::Reg(16), Arg::Imm(0), Arg::Reg(4)]);
        a.bind(end);
        a.emit(Op::BrRet, &[]);
        assert_eq!(live(&mut a, &traces), [0b0]);
    }
}
