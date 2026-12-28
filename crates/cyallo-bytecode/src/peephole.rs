//! Clean-up over a function's instructions before they are laid out: what
//! lowering leaves because it works a statement at a time.
//!
//! - **Copy propagation:** inside a run of instructions with no label
//!   between, a read of a register that was copied from another reads the
//!   other.
//! - **Dead definitions:** a pure instruction whose register is never read
//!   again is dropped, if the register is a temporary (at or above
//!   [`Limits::temps_from`]); the registers of locals are kept, since the
//!   tiers may read them.
//! - **Jump threading:** a jump to a `br` goes where it goes, and a `br`
//!   to a `br.ret` returns. A `br.loop` goes through plain `br`s too, but
//!   a jump is never moved past a `br.loop`, which charges the budget.
//! - **Known switches:** a path that sets a register to a constant and
//!   then reaches a short run of moves ending in a `br.case` on it goes
//!   straight to the case, with its own copy of the moves.
//! - **Unreachable code**, and a `br` to the next instruction, are
//!   dropped.
//!
//! Which registers an instruction reads and writes is known for the
//! instructions below; any other reads every register and writes none, so
//! nothing is moved or dropped across it that it might see. A call reads
//! and may write every register from its window on, and no other (the
//! callee's frame starts there).
//!
//! An instruction a stack map follows (a call) is never dropped, and the
//! marks and labels move with what is kept.

use crate::decode::MAX_OPERANDS;
use crate::encode::{Arg, Args, Assembler, Label};
use crate::module::MirLocation;
use crate::op::Op;
use cyallo_mir::bits::BitSet;

/// What the optimizer needs to know of the function.
#[derive(Clone, Copy)]
pub struct Limits<'a> {
    /// How many registers the frame has.
    pub registers: u32,
    /// How many registers `br.ret` gives back, from register 0.
    pub returns: u32,
    /// The first register that holds no local: what may be dropped, when
    /// `needs` is not given.
    pub temps_from: u32,
    /// The registers whose locals are live at a MIR location. Given, a
    /// write to the register of a local that is dead at every resume point
    /// after it may go (`docs/proposal_dead_locals.md`); not given, only a
    /// write to a temporary may. It hands each register to the callback.
    pub needs: Option<&'a Needs<'a>>,
    /// The registers that hold locals.
    pub locals: &'a [u32],
    /// Test mode: before each resume point, the registers of the locals
    /// not live there are filled with a pattern, to show a read of one.
    pub poison: bool,
}

/// Hands each register whose local is live at a MIR location to the
/// callback.
pub type Needs<'a> = dyn Fn(MirLocation, &mut dyn FnMut(u32)) + 'a;

/// The registers each instruction needs intact as a resume point, one run
/// of `regs` per instruction.
struct Needed {
    regs: Vec<u32>,
    starts: Vec<usize>,
}

impl Needed {
    /// The registers instruction `i` needs.
    fn of(&self, i: usize) -> &[u32] {
        &self.regs[self.starts[i]..self.starts[i + 1]]
    }
}

/// True if an instruction is a resume point: a call, a loop's back edge, or
/// a write or count change that must not happen twice. An allocation is one
/// too, as the collector reads the registers there: a local that only holds
/// an object must be in its own.
fn is_resume(op: Op) -> bool {
    let name = op.mnemonic();
    name.starts_with("br.call")
        || name == "br.loop"
        || matches!(op, Op::GcAlloc | Op::GcResize | Op::GcFree | Op::MemCopyN)
        || name.starts_with("mem.store")
        || name == "mem.copy"
        || name == "mem.fill"
        || name.starts_with("heap.")
        || name.starts_with("rc.")
        || name.starts_with("int.")
}

/// What poison fills a dead local's register with.
pub const POISON: i64 = 0x5EAD_BEEF;

/// What an instruction does to registers.
#[derive(Default)]
struct Effect {
    /// The operand written, if one register is.
    def: Option<usize>,
    /// The operands read, each one register.
    uses: Operands,
    /// Reads every register from this one on.
    uses_from: Option<u32>,
    /// Reads every register below this one.
    uses_below: Option<u32>,
    /// Reads every register.
    uses_all: bool,
    /// May write every register from this one on.
    kills_from: Option<u32>,
    /// May write any register.
    kills_all: bool,
    /// Has no effect but its register, and can't trap.
    pure: bool,
}

/// A set of an instruction's operands, by index: one bit each, as no
/// instruction has more than [`MAX_OPERANDS`].
#[derive(Clone, Copy, Default)]
struct Operands(u8);

const _: () = assert!(MAX_OPERANDS <= u8::BITS as usize);

impl Operands {
    /// The operand `i` alone.
    fn one(i: usize) -> Self {
        Self(1 << i)
    }

    /// The operands in `range` that are registers.
    fn registers(args: &[Arg], range: std::ops::Range<usize>) -> Self {
        let mut bits = 0;
        for i in range {
            if matches!(args.get(i), Some(Arg::Reg(_))) {
                bits |= 1 << i;
            }
        }
        Self(bits)
    }

    /// The operands' indices, in order.
    fn iter(self) -> impl Iterator<Item = usize> {
        (0..MAX_OPERANDS).filter(move |&i| self.0 & (1 << i) != 0)
    }
}

fn effect(op: Op, args: &[Arg], returns: u32) -> Effect {
    let name = op.mnemonic();
    let reg_args = |range: std::ops::Range<usize>| Operands::registers(args, range);
    let def_uses = |pure: bool| Effect {
        def: Some(0),
        uses: reg_args(1..args.len()),
        pure,
        ..Effect::default()
    };
    match op {
        Op::MoveReg
        | Op::MoveImm
        | Op::MoveConst
        | Op::AddrFrame
        | Op::AddrData
        | Op::AddrOffset => def_uses(true),
        // `gc.alloc` and `gc.resize` are never dropped: they may collect, and
        // the stack maps say what they see there.
        // The root table changes, so reading it is not pure either.
        Op::AddrElemN
        | Op::AddrElem
        | Op::AddrStep
        | Op::HeapAlloc
        | Op::GcAlloc
        | Op::GcResize
        | Op::MemEq
        | Op::GcRootNew
        | Op::GcRootGet => def_uses(false),
        Op::MemCopy => Effect {
            uses: reg_args(0..2),
            ..Effect::default()
        },
        Op::MemFill
        | Op::HeapFree
        | Op::GcFree
        | Op::GcBarrier
        | Op::GcPin
        | Op::GcUnpin
        | Op::GcRootFree
        | Op::BrIf
        | Op::BrCase => Effect {
            uses: Operands::one(0),
            ..Effect::default()
        },
        Op::TrapRange | Op::TrapChar | Op::MemCopyN => Effect {
            uses: reg_args(0..3),
            ..Effect::default()
        },
        Op::TrapOutside => Effect {
            uses: Operands::one(0),
            ..Effect::default()
        },
        Op::Br | Op::BrLoop | Op::Trap => Effect::default(),
        Op::BrRet => Effect {
            uses_below: Some(returns),
            ..Effect::default()
        },
        Op::BrCall => {
            let Some(&Arg::Reg(window)) = args.get(1) else {
                return unknown();
            };
            Effect {
                uses_from: Some(window),
                kills_from: Some(window),
                ..Effect::default()
            }
        }
        Op::BrCallDyn => {
            let Some(&Arg::Reg(window)) = args.get(2) else {
                return unknown();
            };
            Effect {
                uses: Operands::one(0),
                uses_from: Some(window),
                kills_from: Some(window),
                ..Effect::default()
            }
        }
        _ if name.starts_with("mem.load") => def_uses(false),
        _ if name.starts_with("mem.store") => Effect {
            uses: reg_args(0..3),
            ..Effect::default()
        },
        // Floating-point and bit operations can't trap; the integer
        // arithmetic and shifts can.
        _ if name.starts_with("cmp.") || name.starts_with("conv.f") => def_uses(true),
        _ if name.starts_with("bits.and")
            || name.starts_with("bits.or")
            || name.starts_with("bits.xor")
            || name.starts_with("bits.not") =>
        {
            def_uses(true)
        }
        _ if name.starts_with("math.") && (name.ends_with(".f32") || name.ends_with(".f64")) => {
            def_uses(true)
        }
        Op::MathWrapAdd | Op::MathWrapSub | Op::MathWrapMul => def_uses(true),
        _ if name.starts_with("math.")
            || name.starts_with("bits.")
            || name.starts_with("conv.") =>
        {
            def_uses(false)
        }
        _ => unknown(),
    }
}

/// An instruction that may read any register and write any.
fn unknown() -> Effect {
    Effect {
        uses_all: true,
        kills_all: true,
        ..Effect::default()
    }
}

/// How many times the clean-ups run over a function at most: each round
/// may open chances for the others, so they repeat until none changes or
/// this many have run.
const MAX_ROUNDS: usize = 16;

/// How many jumps to jumps are followed from one jump, so a cycle of them
/// ends.
const MAX_JUMP_CHAIN: usize = 8;

/// True if control never goes on to the next instruction.
fn ends_flow(op: Op) -> bool {
    matches!(op, Op::Br | Op::BrLoop | Op::BrRet | Op::Trap)
}

impl Assembler {
    /// Cleans up the instructions so far; see the module.
    pub fn optimize(&mut self, limits: Limits<'_>) {
        for _ in 0..MAX_ROUNDS {
            let mut changed = self.propagate_copies(limits);
            changed |= self.thread_jumps();
            changed |= self.fold_switches(limits);
            changed |= self.drop_dead(limits);
            if !changed {
                break;
            }
        }
        self.poison(limits);
    }

    /// The instruction a label is bound to, if it is bound to one.
    fn target_of(&self, label: Label) -> Option<usize> {
        self.labels
            .get(label.0 as usize)
            .copied()
            .flatten()
            .filter(|&i| i < self.insns.len())
    }

    /// Where instruction `i` may go next, as instruction indices.
    fn successors(&self, i: usize, out: &mut impl Extend<usize>) {
        let insn = &self.insns[i];
        if !ends_flow(insn.op) && i + 1 < self.insns.len() {
            out.extend([i + 1]);
        }
        for arg in &insn.args {
            match *arg {
                Arg::Target(label) => out.extend(self.target_of(label)),
                Arg::Table(t) => {
                    if let Some((cases, otherwise)) = self.tables.get(t as usize) {
                        for &(_, label) in cases {
                            out.extend(self.target_of(label));
                        }
                        out.extend(self.target_of(*otherwise));
                    }
                }
                _ => {}
            }
        }
    }

    /// Which instructions some jump goes to.
    fn jump_targets(&self) -> Vec<bool> {
        let mut is = vec![false; self.insns.len() + 1];
        let mut mark = |label: Label| {
            if let Some(Some(at)) = self.labels.get(label.0 as usize) {
                is[(*at).min(self.insns.len())] = true;
            }
        };
        for insn in &self.insns {
            for arg in &insn.args {
                match *arg {
                    Arg::Target(label) => mark(label),
                    Arg::Table(t) => {
                        if let Some((cases, otherwise)) = self.tables.get(t as usize) {
                            cases.iter().for_each(|&(_, label)| mark(label));
                            mark(*otherwise);
                        }
                    }
                    _ => {}
                }
            }
        }
        is
    }

    fn propagate_copies(&mut self, limits: Limits<'_>) -> bool {
        let targets = self.jump_targets();
        let mut facts: Vec<(u32, u32)> = Vec::new();
        // The registers live at one resume point, refilled at each.
        let mut live = Vec::new();
        let mut changed = false;
        for i in 0..self.insns.len() {
            if targets[i] {
                facts.clear();
            }
            let op = self.insns[i].op;
            let fx = effect(op, &self.insns[i].args, limits.returns);
            // From a resume point on, only a live local's register may be
            // read in another's place: a dead one may hold anything, and a
            // temporary can't be rebuilt for a local.
            if let (Some(needs), Some(at)) = (limits.needs, self.insns[i].location)
                && is_resume(op)
            {
                live.clear();
                needs(at, &mut |r| live.push(r));
                let local = |r: &u32| limits.locals.contains(r);
                facts.retain(|(d, s)| live.contains(s) || (!local(d) && !local(s)));
            }
            for u in fx.uses.iter() {
                if let Arg::Reg(r) = self.insns[i].args[u]
                    && let Some(&(_, src)) = facts.iter().find(|&&(d, _)| d == r)
                {
                    self.insns[i].args[u] = Arg::Reg(src);
                    changed = true;
                }
            }
            if let Some(d) = fx.def
                && let Arg::Reg(d) = self.insns[i].args[d]
            {
                facts.retain(|&(k, v)| k != d && v != d);
            }
            if fx.kills_all {
                facts.clear();
            }
            if let Some(from) = fx.kills_from {
                facts.retain(|&(k, v)| k < from && v < from);
            }
            if op == Op::MoveReg
                && let [Arg::Reg(d), Arg::Reg(s)] = self.insns[i].args[..]
                && d != s
            {
                facts.push((d, s));
            }
        }
        changed
    }

    /// The most moves copied to thread an edge past a `br.case`.
    const MAX_COPIED: usize = 6;

    /// Threads one edge into a run of moves and a `br.case` whose value
    /// the edge's path knows. Gives true if it did.
    fn fold_switches(&mut self, limits: Limits<'_>) -> bool {
        let targets = self.jump_targets();
        let n = self.insns.len();
        let mut consts: Vec<(u32, u64)> = Vec::new();
        // What `known_case` tracks along the moves it would copy, kept for
        // every site tried.
        let mut known: Vec<(u32, u64)> = Vec::new();
        for i in 0..n {
            // The path that falls into a jump target.
            if targets[i]
                && i > 0
                && !ends_flow(self.insns[i - 1].op)
                && let Some((copy, to)) = self.known_case(&consts, &mut known, i, &targets)
            {
                let mut seq = copy;
                seq.push(self.branch_to(to, i - 1));
                self.insert_at(i, seq);
                return true;
            }
            if targets[i] {
                consts.clear();
            }
            let insn = &self.insns[i];
            // A jump to a jump target.
            if insn.op == Op::Br
                && let Some(&Arg::Target(label)) = insn.args.first()
                && let Some(j) = self.target_of(label)
                && j != i + 1
                && let Some((copy, to)) = self.known_case(&consts, &mut known, j, &targets)
            {
                let mut seq = copy;
                seq.push(self.branch_to(to, i));
                let by = seq.len() - 1;
                self.insns.splice(i..=i, seq);
                self.shift_after(i, by);
                return true;
            }
            // A branch on what the path knows.
            match (insn.op, &insn.args[..]) {
                (Op::BrCase, [Arg::Reg(r), Arg::Table(t)])
                    if let Some(&(_, value)) = consts.iter().find(|&&(reg, _)| reg == *r)
                        && let Some((cases, otherwise)) = self.tables.get(*t as usize) =>
                {
                    let to = cases
                        .iter()
                        .find(|&&(v, _)| v == value)
                        .map_or(*otherwise, |&(_, l)| l);
                    self.insns[i].op = Op::Br;
                    self.insns[i].args = Args::new(&[Arg::Target(to)]);
                    return true;
                }
                (Op::BrIf, [Arg::Reg(r), Arg::Target(to)])
                    if let Some(&(_, value)) = consts.iter().find(|&&(reg, _)| reg == *r) =>
                {
                    if value != 0 {
                        let to = *to;
                        self.insns[i].op = Op::Br;
                        self.insns[i].args = Args::new(&[Arg::Target(to)]);
                        return true;
                    }
                    // Never taken.
                    let mut keep = vec![true; n];
                    keep[i] = false;
                    self.remove(&keep);
                    return true;
                }
                _ => {}
            }
            let insn = &self.insns[i];
            let fx = effect(insn.op, &insn.args, limits.returns);
            if let Some(d) = fx.def
                && let Arg::Reg(d) = insn.args[d]
            {
                consts.retain(|&(r, _)| r != d);
                match (insn.op, &insn.args[..]) {
                    (Op::MoveImm, [_, Arg::Imm(v)]) => consts.push((d, *v as u64)),
                    (Op::MoveReg, [_, Arg::Reg(s)]) => {
                        if let Some(&(_, v)) = consts.iter().find(|&&(r, _)| r == *s) {
                            consts.push((d, v));
                        }
                    }
                    _ => {}
                }
            }
            if fx.kills_all {
                consts.clear();
            }
            if let Some(from) = fx.kills_from {
                consts.retain(|&(r, _)| r < from);
            }
        }
        false
    }

    /// If the run of moves at `j` ends in a `br.case` on a register whose
    /// value `consts` gives, the moves and where the case goes. `known` is
    /// a buffer for what the moves leave known, refilled from `consts`.
    fn known_case(
        &self,
        consts: &[(u32, u64)],
        known: &mut Vec<(u32, u64)>,
        j: usize,
        targets: &[bool],
    ) -> Option<(Vec<crate::encode::Pending>, Label)> {
        known.clear();
        known.extend_from_slice(consts);
        let mut k = j;
        while k < self.insns.len() && k - j <= Self::MAX_COPIED {
            if k > j && targets[k] {
                return None;
            }
            let insn = &self.insns[k];
            match (insn.op, &insn.args[..]) {
                (Op::MoveImm, [Arg::Reg(d), Arg::Imm(v)]) => {
                    known.retain(|&(r, _)| r != *d);
                    known.push((*d, *v as u64));
                }
                (Op::MoveReg, [Arg::Reg(d), Arg::Reg(s)]) => {
                    let value = known.iter().find(|&&(r, _)| r == *s).map(|&(_, v)| v);
                    known.retain(|&(r, _)| r != *d);
                    known.extend(value.map(|v| (*d, v)));
                }
                (Op::BrCase, [Arg::Reg(r), Arg::Table(t)]) => {
                    let &(_, value) = known.iter().find(|&&(reg, _)| reg == *r)?;
                    let (cases, otherwise) = self.tables.get(*t as usize)?;
                    let to = cases
                        .iter()
                        .find(|&&(v, _)| v == value)
                        .map_or(*otherwise, |&(_, l)| l);
                    return Some((self.insns[j..k].to_vec(), to));
                }
                _ => return None,
            }
            k += 1;
        }
        None
    }

    /// A `br` to `label`, from the instruction at `from`.
    fn branch_to(&self, label: Label, from: usize) -> crate::encode::Pending {
        crate::encode::Pending {
            op: Op::Br,
            args: Args::new(&[Arg::Target(label)]),
            location: self.insns[from].location,
        }
    }

    /// Puts `seq` in front of the instruction at `at`; a label there goes
    /// on to the instruction, and a mark there to `seq`.
    fn insert_at(&mut self, at: usize, seq: Vec<crate::encode::Pending>) {
        self.insert_with(at, seq, false);
    }

    /// As [`Self::insert_at`], but with `entered`, a label there goes on
    /// to `seq` itself: a jump to the instruction runs `seq` first.
    fn insert_with(&mut self, at: usize, seq: Vec<crate::encode::Pending>, entered: bool) {
        let by = seq.len();
        for slot in self.labels.iter_mut().flatten() {
            if *slot > at || (*slot == at && !entered) {
                *slot += by;
            }
        }
        for m in &mut self.marks {
            if *m > at {
                *m += by;
            }
        }
        self.insns.splice(at..at, seq);
    }

    /// Moves labels and marks past the instruction at `at` on by `by`.
    fn shift_after(&mut self, at: usize, by: usize) {
        for slot in self.labels.iter_mut().flatten() {
            if *slot > at {
                *slot += by;
            }
        }
        for m in &mut self.marks {
            if *m > at {
                *m += by;
            }
        }
    }

    fn thread_jumps(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.insns.len() {
            let op = self.insns[i].op;
            if !matches!(op, Op::Br | Op::BrLoop | Op::BrIf) {
                continue;
            }
            let Some(&Arg::Target(mut label)) = self.insns[i].args.last() else {
                continue;
            };
            for _ in 0..MAX_JUMP_CHAIN {
                let Some(at) = self.target_of(label) else {
                    break;
                };
                let next = &self.insns[at];
                match (next.op, next.args.first()) {
                    (Op::Br, Some(&Arg::Target(to))) if to != label => label = to,
                    _ => break,
                }
            }
            let last = self.insns[i].args.len() - 1;
            if self.insns[i].args[last] != Arg::Target(label) {
                self.insns[i].args[last] = Arg::Target(label);
                changed = true;
            }
            // A `br` to a `br.ret` returns.
            if op == Op::Br
                && let Some(at) = self.target_of(label)
                && self.insns[at].op == Op::BrRet
            {
                self.insns[i].op = Op::BrRet;
                self.insns[i].args.clear();
                changed = true;
            }
        }
        changed
    }

    /// Drops what is unreachable, jumps to the next instruction, and
    /// pure definitions nothing reads.
    fn drop_dead(&mut self, limits: Limits<'_>) -> bool {
        let n = self.insns.len();
        if n == 0 {
            return false;
        }
        // Instructions a mark follows must stay.
        let mut pinned = vec![false; n];
        for &m in &self.marks {
            if m >= 1 && m - 1 < n {
                pinned[m - 1] = true;
            }
        }
        // Reachable from the start.
        let mut reach = vec![false; n];
        let mut stack: Vec<usize> = (0..n).filter(|&i| pinned[i]).collect();
        stack.push(0);
        while let Some(i) = stack.pop() {
            if std::mem::replace(&mut reach[i], true) {
                continue;
            }
            self.successors(i, &mut stack);
        }
        // Liveness.
        let regs = limits.registers;
        let fxs: Vec<Effect> = self
            .insns
            .iter()
            .map(|p| effect(p.op, &p.args, limits.returns))
            .collect();
        let set = |bits: &mut BitSet, r: u32| {
            if r < regs {
                bits.insert(r as usize);
            }
        };
        let get = |bits: &BitSet, r: u32| r < regs && bits.contains(r as usize);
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
                let fx = &fxs[i];
                if let Some(d) = fx.def
                    && let Arg::Reg(d) = self.insns[i].args[d]
                    && d < regs
                {
                    inn.remove(d as usize);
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
        let mut keep = vec![true; n];
        for i in 0..n {
            if pinned[i] {
                continue;
            }
            let insn = &self.insns[i];
            let dead_def = fxs[i].pure
                && matches!(fxs[i].def.map(|d| insn.args[d]), Some(Arg::Reg(d))
                    if (limits.needs.is_some() || d >= limits.temps_from)
                        && !get(&live_out[i], d));
            let self_move = insn.op == Op::MoveReg
                && matches!(insn.args[..], [Arg::Reg(a), Arg::Reg(b)] if a == b);
            let to_next = insn.op == Op::Br
                && matches!(insn.args.first(), Some(&Arg::Target(l)) if self.target_of(l) == Some(i + 1));
            if !reach[i] || dead_def || self_move || to_next {
                keep[i] = false;
            }
        }
        if keep.iter().all(|&k| k) {
            return false;
        }
        self.remove(&keep);
        true
    }

    /// The registers each instruction needs intact as a resume point.
    fn needed(&self, limits: Limits<'_>) -> Needed {
        let mut regs = Vec::new();
        let mut starts = Vec::with_capacity(self.insns.len() + 1);
        for p in &self.insns {
            starts.push(regs.len());
            if let (Some(needs), Some(at)) = (limits.needs, p.location)
                && is_resume(p.op)
            {
                needs(at, &mut |r| regs.push(r));
            }
        }
        starts.push(regs.len());
        Needed { regs, starts }
    }

    /// Fills the registers of the locals dead at each resume point with
    /// [`POISON`], if the limits ask.
    fn poison(&mut self, limits: Limits<'_>) {
        if !limits.poison {
            return;
        }
        let needed = self.needed(limits);
        let mut i = self.insns.len();
        while i > 0 {
            i -= 1;
            if needed.of(i).is_empty() && !is_resume(self.insns[i].op) {
                continue;
            }
            if self.insns[i].location.is_none() || !is_resume(self.insns[i].op) {
                continue;
            }
            // Test mode only: a list of fills per resume point is fine.
            let seq: Vec<_> = limits
                .locals
                .iter()
                .filter(|r| !needed.of(i).contains(r))
                .map(|&r| crate::encode::Pending {
                    op: Op::MoveImm,
                    args: Args::new(&[Arg::Reg(r), Arg::Imm(POISON)]),
                    location: self.insns[i].location,
                })
                .collect();
            if !seq.is_empty() {
                self.insert_with(i, seq, true);
            }
        }
    }

    /// Removes the instructions `keep` is false for; labels and marks go
    /// to the next one kept.
    fn remove(&mut self, keep: &[bool]) {
        let n = self.insns.len();
        // The new index of the first instruction kept at or after each.
        let mut at = vec![0usize; n + 1];
        let mut kept = keep.iter().filter(|&&k| k).count();
        at[n] = kept;
        for i in (0..n).rev() {
            if keep[i] {
                kept -= 1;
            }
            at[i] = kept;
        }
        for slot in self.labels.iter_mut().flatten() {
            *slot = at[(*slot).min(n)];
        }
        for m in &mut self.marks {
            *m = at[(*m).min(n)];
        }
        let mut i = 0;
        self.insns.retain(|_| {
            let k = keep[i];
            i += 1;
            k
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits<'static> = Limits {
        registers: 20,
        returns: 1,
        temps_from: 15,
        needs: None,
        locals: &[],
        poison: false,
    };

    fn ops(a: &Assembler) -> Vec<Op> {
        a.insns.iter().map(|p| p.op).collect()
    }

    #[test]
    fn a_chain_of_copies_reads_the_first() {
        let mut a = Assembler::new();
        a.emit(Op::MoveImm, &[Arg::Reg(5), Arg::Imm(0)]);
        a.emit(Op::MoveReg, &[Arg::Reg(17), Arg::Reg(5)]);
        a.emit(Op::MoveReg, &[Arg::Reg(15), Arg::Reg(17)]);
        a.emit(Op::MoveReg, &[Arg::Reg(3), Arg::Reg(15)]);
        a.emit(Op::MemStoreI64, &[Arg::Reg(14), Arg::Imm(0), Arg::Reg(3)]);
        a.emit(Op::BrRet, &[]);
        a.optimize(LIMITS);
        // The temporaries are gone; the local `r3` is kept.
        assert_eq!(
            ops(&a),
            [Op::MoveImm, Op::MoveReg, Op::MemStoreI64, Op::BrRet]
        );
        assert_eq!(a.insns[2].args[2], Arg::Reg(5));
    }

    #[test]
    fn a_copy_is_not_followed_past_a_label_or_a_write() {
        let mut a = Assembler::new();
        let top = a.label();
        a.emit(Op::MoveReg, &[Arg::Reg(16), Arg::Reg(5)]);
        a.bind(top);
        a.emit(Op::MemStoreI64, &[Arg::Reg(14), Arg::Imm(0), Arg::Reg(16)]);
        a.emit(Op::MoveImm, &[Arg::Reg(5), Arg::Imm(1)]);
        a.emit(Op::BrLoop, &[Arg::Target(top)]);
        a.optimize(LIMITS);
        assert_eq!(a.insns[1].args[2], Arg::Reg(16));
    }

    #[test]
    fn a_jump_to_a_jump_goes_through_and_a_jump_to_a_return_returns() {
        let mut a = Assembler::new();
        let (mid, end) = (a.label(), a.label());
        a.emit(Op::BrIf, &[Arg::Reg(2), Arg::Target(mid)]);
        a.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(1)]);
        a.emit(Op::Br, &[Arg::Target(mid)]);
        a.bind(mid);
        a.emit(Op::Br, &[Arg::Target(end)]);
        a.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(9)]);
        a.bind(end);
        a.emit(Op::BrRet, &[]);
        a.optimize(LIMITS);
        // Unreachable code and the jump on to the return are gone.
        assert_eq!(ops(&a), [Op::BrIf, Op::MoveImm, Op::BrRet, Op::BrRet]);
    }

    #[test]
    fn a_call_and_what_follows_stay() {
        let mut a = Assembler::new();
        a.emit(Op::BrCall, &[Arg::Func(0), Arg::Reg(16)]);
        a.mark();
        a.emit(Op::BrRet, &[]);
        a.optimize(LIMITS);
        assert_eq!(ops(&a), [Op::BrCall, Op::BrRet]);
        assert_eq!(a.marks, [1]);
    }

    #[test]
    fn a_switch_on_a_value_the_path_set_goes_straight_to_its_case() {
        let mut a = Assembler::new();
        let (join, some, none) = (a.label(), a.label(), a.label());
        let table = a.table(vec![(0, some)], none);
        a.emit(Op::BrIf, &[Arg::Reg(2), Arg::Target(join)]);
        a.emit(Op::MoveImm, &[Arg::Reg(16), Arg::Imm(1)]);
        a.emit(Op::Br, &[Arg::Target(join)]);
        a.bind(join);
        a.emit(Op::BrCase, &[Arg::Reg(16), Arg::Table(table)]);
        a.bind(some);
        a.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(7)]);
        a.bind(none);
        a.emit(Op::BrRet, &[]);
        a.optimize(LIMITS);
        // Only the path that doesn't know the value still switches.
        assert_eq!(
            ops(&a).iter().filter(|&&o| o == Op::BrCase).count(),
            1,
            "{:?}",
            ops(&a)
        );
    }

    #[test]
    fn a_switch_on_a_known_value_in_a_run_is_a_jump() {
        let mut a = Assembler::new();
        let (some, none) = (a.label(), a.label());
        let table = a.table(vec![(0, some)], none);
        a.emit(Op::MoveImm, &[Arg::Reg(16), Arg::Imm(0)]);
        a.emit(Op::BrCase, &[Arg::Reg(16), Arg::Table(table)]);
        a.bind(none);
        a.emit(Op::BrRet, &[]);
        a.bind(some);
        a.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(7)]);
        a.emit(Op::BrRet, &[]);
        a.optimize(LIMITS);
        assert!(!ops(&a).contains(&Op::BrCase), "{:?}", ops(&a));
    }

    /// Locals `r3`..`r5`, of which `live` are live everywhere.
    fn with_live(a: &mut Assembler, live: &[u32], poison: bool) {
        let needs = |_: MirLocation, each: &mut dyn FnMut(u32)| live.iter().copied().for_each(each);
        a.optimize(Limits {
            needs: Some(&needs),
            locals: &[3, 4, 5],
            poison,
            ..LIMITS
        });
    }

    const HERE: MirLocation = MirLocation {
        block: 0,
        statement: 0,
    };

    #[test]
    fn a_write_to_a_dead_local_goes_and_a_live_one_stays_to_a_resume_point() {
        let mut a = Assembler::new();
        a.at(HERE);
        a.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(1)]);
        a.emit(Op::MoveImm, &[Arg::Reg(4), Arg::Imm(2)]);
        a.emit(Op::MemStoreI64, &[Arg::Reg(14), Arg::Imm(0), Arg::Reg(15)]);
        a.emit(Op::BrRet, &[]);
        with_live(&mut a, &[4], false);
        assert_eq!(ops(&a), [Op::MoveImm, Op::MemStoreI64, Op::BrRet]);
        assert_eq!(a.insns[0].args[0], Arg::Reg(4));
    }

    #[test]
    fn a_dead_local_is_not_read_for_a_live_one_past_a_resume_point() {
        let mut a = Assembler::new();
        a.at(HERE);
        a.emit(Op::MoveReg, &[Arg::Reg(4), Arg::Reg(3)]);
        a.emit(Op::MemStoreI64, &[Arg::Reg(14), Arg::Imm(0), Arg::Reg(4)]);
        a.emit(Op::BrRet, &[]);
        with_live(&mut a, &[4], false);
        assert_eq!(a.insns[1].args[2], Arg::Reg(4));
    }

    #[test]
    fn poison_fills_the_dead_locals_before_a_resume_point() {
        let mut a = Assembler::new();
        a.at(HERE);
        a.emit(Op::MemStoreI64, &[Arg::Reg(14), Arg::Imm(0), Arg::Reg(15)]);
        a.emit(Op::BrRet, &[]);
        with_live(&mut a, &[4], true);
        let filled: Vec<Arg> = a
            .insns
            .iter()
            .filter(|p| p.args.last() == Some(&Arg::Imm(POISON)))
            .map(|p| p.args[0])
            .collect();
        assert_eq!(filled, [Arg::Reg(3), Arg::Reg(5)]);
    }
}
