//! Shadow mode: the interpreter with a second state beside the first,
//! for finding what a borrow checker let through (`docs/shadow_mode.md`).
//!
//! The shadow loop decodes each instruction, checks and updates the shadow
//! state, then runs the unchanged handler ([`crate::exec`]). Each register
//! and each byte of memory is live, moved out of, or dead; a reference
//! carries a tag, in a register or in the memory it was stored to, and
//! each byte has a stack of the tags allowed to use it ([`state`]). The
//! rules work from what runs. They never read the borrow checker's
//! regions.
//!
//! The `shadow.*` instructions lowering emits say what the instructions
//! around them don't: a reference was made, a value was moved out of, a
//! local's storage ended. Everything else is followed by what it does to
//! registers and memory: a copy moves a tag along, an address computed
//! from a reference keeps its tag, a load or store is an access through it.
//! An instruction the shadow can't follow is an error, never a pass.

mod state;

use std::fmt;

use cyallo_bytecode::decode::{Insn, decode};
use cyallo_bytecode::encode::Width;
use cyallo_bytecode::{BorrowMode, GC_HEADER, Op};

use crate::Trap;
use crate::cx::{Cx, Fp, Ip, Step};
use crate::exec::exec;
use crate::intrinsic::{OK, UNIT};
use state::{Borrow, Kind, Liveness, Memory, Region, Tag, Tags, access, borrow};

/// What the shadow state found a program to do wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsound {
    /// A value used, or moved again, after it was moved out.
    UseAfterMove,
    /// A local used after its storage ended: a reference outlived it.
    UseAfterStorageEnd,
    /// A heap block used after it was freed or resized.
    UseAfterFree,
    /// A reference used after another access took its place: its tag is no
    /// longer on the byte's stack.
    InvalidatedBorrow,
    /// A write through a shared reference.
    WriteThroughShared,
    /// Something the shadow can't follow, so it can't say.
    Unmodelled(Unmodelled),
}

/// What shadow mode doesn't model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unmodelled {
    /// The intrinsic at this index of the module's list.
    Intrinsic(u32),
    /// The runtime routine at this index of the module's list.
    Runtime(u32),
    /// More borrows than there are tags: a run of over four billion.
    Borrows,
}

impl fmt::Display for Unsound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UseAfterMove => "a value was used after it was moved out",
            Self::UseAfterStorageEnd => "a local was used after its storage ended",
            Self::UseAfterFree => "a heap block was used after it was freed",
            Self::InvalidatedBorrow => "a reference was used after another access invalidated it",
            Self::WriteThroughShared => "a write went through a shared reference",
            Self::Unmodelled(Unmodelled::Intrinsic(_)) => {
                "an intrinsic that shadow mode doesn't model was called"
            }
            Self::Unmodelled(Unmodelled::Runtime(_)) => {
                "a runtime routine that shadow mode doesn't model was called"
            }
            Self::Unmodelled(Unmodelled::Borrows) => {
                "the run made more borrows than shadow mode can tell apart"
            }
        })
    }
}

/// What shadow mode knows of one register.
#[derive(Clone, Copy, Debug)]
struct Reg {
    state: Liveness,
    /// The tag of the reference it holds, if it holds one.
    tag: Option<Tag>,
}

impl Reg {
    /// A register holding a value of no reference.
    const LIVE: Self = Self {
        state: Liveness::Live,
        tag: None,
    };
}

/// How many bytes a word, which holds a reference, takes.
const WORD: usize = size_of::<u64>();

/// How many bytes before an `rc` value its strong count is.
const RC_COUNT: u64 = crate::cx::RC_HEADER;

/// The shadow state of a run.
#[derive(Default)]
struct Shadow {
    /// Each register of the stack, by its index in it: call windows
    /// overlap, so a register keeps its state across a call.
    regs: Vec<Reg>,
    mem: Memory,
    tags: Tags,
    /// What a copy reads before it writes, kept to reuse.
    bytes: Vec<(Liveness, Option<Tag>)>,
}

/// What an intrinsic does that shadow mode follows.
enum Effect {
    /// Computes from its parameters' values.
    Values,
    /// Also reads the bytes its first two parameters, an address and a
    /// length, say, and gives the address on.
    ReadsBytes,
    /// Writes text to the buffer its second parameter points to, as many
    /// bytes as its result says.
    WritesText,
    /// Takes a `Vec` of units this many bytes long, which it gives back
    /// or frees.
    ChecksVec(usize),
    /// Reads the units of its first number of bytes at its first
    /// parameter, as many as the second says, and gives a new `Vec` of
    /// units of the second number.
    Transcodes(usize, usize),
    /// Reads the address and the length of the `Vec` its parameter points
    /// to.
    ReadsVec,
}

/// What shadow mode follows of the intrinsic at `path`.
fn effect(path: &str) -> Option<Effect> {
    Some(match path {
        "core::utf8::utf8::from_bytes" | "core::int::from_bytes" => Effect::ReadsBytes,
        "core::text::Utf8::from_bytes" => Effect::ChecksVec(1),
        "core::text::Utf16::from_units" => Effect::ChecksVec(UNIT),
        "core::text::Utf8::from_utf16" => Effect::Transcodes(UNIT, 1),
        "core::text::Utf16::from_utf8" => Effect::Transcodes(1, UNIT),
        "core::text::Utf8::as_utf8" | "core::text::Utf16::as_utf16" => Effect::ReadsVec,
        "core::fmt::format_f64" | "core::fmt::format_f32" => Effect::WritesText,
        "core::int::Int::add"
        | "core::int::Int::sub"
        | "core::int::Int::mul"
        | "core::int::Int::div"
        | "core::int::Int::rem"
        | "core::int::Int::neg"
        | "core::int::Int::eq"
        | "core::int::Int::cmp"
        | "core::int::Int::drop"
        | "core::int::bit_and"
        | "core::int::bit_or"
        | "core::int::bit_xor"
        | "core::int::shl"
        | "core::int::shr"
        | "core::int::not"
        | "core::int::compare"
        | "core::int::low_bits"
        | "core::int::from_i64" => Effect::Values,
        _ => return None,
    })
}

/// The one runtime routine shadow mode follows: it reads a text.
const DEBUG_WRITE: &str = "debug::write";

/// Runs from the instruction at `ip` until the outermost function returns
/// or a trap, as [`crate::dispatch::run`] does, with the shadow state
/// checked at each instruction.
pub(crate) fn run(cx: &mut Cx<'_>, mut ip: Ip, mut fp: Fp) -> Result<(), Trap> {
    let mut shadow = Shadow::default();
    loop {
        let function = cx.function;
        let offset = ip.addr().wrapping_sub(function.code.as_ptr().addr());
        let Ok(insn) = decode(&function.code, offset) else {
            unreachable!("the verifier decoded every instruction");
        };
        let base = cx.index_of(fp);
        if let Err(why) = shadow.before(cx, base, &insn) {
            cx.note_trap(ip);
            return Err(Trap::Unsound(why));
        }
        // The handler takes the code past the opcode, and the width its
        // operands are read at.
        let prefix = usize::from(insn.width != Width::Narrow);
        let operands = ip.wrapping_add(prefix + 1);
        let step = match insn.width {
            Width::Narrow => exec::<{ Width::Narrow as usize }>(insn.op, cx, operands, fp),
            Width::Wide16 => exec::<{ Width::Wide16 as usize }>(insn.op, cx, operands, fp),
            Width::Wide32 => exec::<{ Width::Wide32 as usize }>(insn.op, cx, operands, fp),
        };
        match step {
            Step::Go(next, frame) => {
                if let Err(why) = shadow.after(cx, base, &insn, cx.index_of(frame)) {
                    cx.note_trap(ip);
                    return Err(Trap::Unsound(why));
                }
                (ip, fp) = (next, frame);
            }
            Step::Done(result) => return result,
        }
    }
}

impl Shadow {
    /// Register `at`'s state.
    fn reg(&mut self, at: usize) -> &mut Reg {
        if self.regs.len() <= at {
            self.regs.resize(at + 1, Reg::LIVE);
        }
        &mut self.regs[at]
    }

    /// Register `at` is written: it holds a value of `tag`.
    fn set(&mut self, at: usize, tag: Option<Tag>) {
        *self.reg(at) = Reg {
            state: Liveness::Live,
            tag,
        };
    }

    /// Register `at` is used, not only copied: it must hold a value.
    fn used(&mut self, at: usize) -> Result<(), Unsound> {
        match self.reg(at).state {
            Liveness::Live => Ok(()),
            Liveness::Moved => Err(Unsound::UseAfterMove),
            Liveness::Dead => Err(Unsound::UseAfterStorageEnd),
        }
    }

    /// The registers `first` for `count` are in `state`, with no tag.
    fn mark_regs(&mut self, first: usize, count: usize, state: Liveness) {
        for at in first..first + count {
            *self.reg(at) = Reg { state, tag: None };
        }
    }

    /// Fails if every one of `count` registers from `first` already is
    /// moved out of, or ended: a value moved twice, or moved after its
    /// storage ended. An enum's unused payload may be, so one is not
    /// enough.
    fn all_regs(&self, first: usize, count: usize) -> Result<(), Unsound> {
        let all = |state| {
            count > 0
                && (first..first + count)
                    .all(|at| self.regs.get(at).map(|r| r.state) == Some(state))
        };
        if all(Liveness::Moved) {
            Err(Unsound::UseAfterMove)
        } else if all(Liveness::Dead) {
            Err(Unsound::UseAfterStorageEnd)
        } else {
            Ok(())
        }
    }

    /// Checks the instruction `insn`, in the frame at register `base`,
    /// before it runs, and updates the state for what it will do.
    fn before(&mut self, cx: &Cx<'_>, base: usize, insn: &Insn) -> Result<(), Unsound> {
        let at = |slot: usize| base + insn.operand(slot) as usize;
        let imm = |slot: usize| insn.operand(slot);
        match insn.op {
            Op::MathAddI8
            | Op::MathAddI16
            | Op::MathAddI32
            | Op::MathAddI64
            | Op::MathAddU8
            | Op::MathAddU16
            | Op::MathAddU32
            | Op::MathAddU64
            | Op::MathSubI8
            | Op::MathSubI16
            | Op::MathSubI32
            | Op::MathSubI64
            | Op::MathSubU8
            | Op::MathSubU16
            | Op::MathSubU32
            | Op::MathSubU64
            | Op::MathMulI8
            | Op::MathMulI16
            | Op::MathMulI32
            | Op::MathMulI64
            | Op::MathMulU8
            | Op::MathMulU16
            | Op::MathMulU32
            | Op::MathMulU64
            | Op::MathDivI8
            | Op::MathDivI16
            | Op::MathDivI32
            | Op::MathDivI64
            | Op::MathDivU8
            | Op::MathDivU16
            | Op::MathDivU32
            | Op::MathDivU64
            | Op::MathRemI8
            | Op::MathRemI16
            | Op::MathRemI32
            | Op::MathRemI64
            | Op::MathRemU8
            | Op::MathRemU16
            | Op::MathRemU32
            | Op::MathRemU64
            | Op::MathNegI8
            | Op::MathNegI16
            | Op::MathNegI32
            | Op::MathNegI64
            | Op::MathWrapAdd
            | Op::MathWrapSub
            | Op::MathWrapMul
            | Op::BitsAnd
            | Op::BitsOr
            | Op::BitsXor
            | Op::BitsNotI64
            | Op::BitsNotU8
            | Op::BitsNotU16
            | Op::BitsNotU32
            | Op::BitsNotU64
            | Op::BitsNotBool
            | Op::BitsShlI8
            | Op::BitsShlI16
            | Op::BitsShlI32
            | Op::BitsShlI64
            | Op::BitsShlU8
            | Op::BitsShlU16
            | Op::BitsShlU32
            | Op::BitsShlU64
            | Op::BitsShrI8
            | Op::BitsShrI16
            | Op::BitsShrI32
            | Op::BitsShrI64
            | Op::BitsShrU8
            | Op::BitsShrU16
            | Op::BitsShrU32
            | Op::BitsShrU64
            | Op::CmpEq
            | Op::CmpNe
            | Op::CmpLtI64
            | Op::CmpLeI64
            | Op::CmpLtU64
            | Op::CmpLeU64
            | Op::CmpEqF32
            | Op::CmpNeF32
            | Op::CmpLtF32
            | Op::CmpLeF32
            | Op::CmpEqF64
            | Op::CmpNeF64
            | Op::CmpLtF64
            | Op::CmpLeF64
            | Op::MathAddF32
            | Op::MathSubF32
            | Op::MathMulF32
            | Op::MathDivF32
            | Op::MathRemF32
            | Op::MathNegF32
            | Op::MathAddF64
            | Op::MathSubF64
            | Op::MathMulF64
            | Op::MathDivF64
            | Op::MathRemF64
            | Op::MathNegF64
            | Op::ConvWrapI8
            | Op::ConvWrapI16
            | Op::ConvWrapI32
            | Op::ConvWrapU8
            | Op::ConvWrapU16
            | Op::ConvWrapU32
            | Op::ConvI64F32
            | Op::ConvU64F32
            | Op::ConvI64F64
            | Op::ConvU64F64
            | Op::ConvF32F64
            | Op::ConvF64F32
            | Op::ConvF64I8
            | Op::ConvF64I16
            | Op::ConvF64I32
            | Op::ConvF64I64
            | Op::ConvF64U8
            | Op::ConvF64U16
            | Op::ConvF64U32
            | Op::ConvF64U64 => {
                let operands = insn.op.operands().len();
                for slot in 1..operands {
                    self.used(at(slot))?;
                }
                self.set(at(0), None);
            }
            Op::MoveReg => {
                let from = *self.reg(at(1));
                *self.reg(at(0)) = from;
            }
            Op::MoveImm | Op::MoveConst | Op::AddrFrame | Op::AddrData => self.set(at(0), None),
            Op::AddrOffset | Op::AddrStep => {
                self.used(at(1))?;
                if insn.op == Op::AddrStep {
                    self.used(at(2))?;
                }
                let tag = self.reg(at(1)).tag;
                self.set(at(0), tag);
            }
            Op::AddrElemN | Op::AddrElem => {
                for slot in 1..insn.op.operands().len() {
                    if insn.op.operands()[slot] == cyallo_bytecode::op::OperandKind::Reg {
                        self.used(at(slot))?;
                    }
                }
                let tag = self.reg(at(1)).tag;
                self.set(at(0), tag);
            }
            Op::TrapOutside => self.used(at(0))?,
            Op::TrapRange | Op::TrapChar => {
                for slot in 0..3 {
                    self.used(at(slot))?;
                }
            }
            Op::MemLoadI8 | Op::MemLoadU8 => self.load(cx, base, insn, 1)?,
            Op::MemLoadI16 | Op::MemLoadU16 => self.load(cx, base, insn, 2)?,
            Op::MemLoadI32 | Op::MemLoadU32 => self.load(cx, base, insn, 4)?,
            Op::MemLoadI64 => self.load(cx, base, insn, WORD)?,
            Op::MemStoreI8 => self.store(cx, base, insn, 1)?,
            Op::MemStoreI16 => self.store(cx, base, insn, 2)?,
            Op::MemStoreI32 => self.store(cx, base, insn, 4)?,
            Op::MemStoreI64 => self.store(cx, base, insn, WORD)?,
            Op::MemCopy => self.copy(cx, base, insn, imm(2) as usize)?,
            Op::MemCopyN => {
                self.used(at(2))?;
                let len = usize::try_from(cx.stack[at(2)]).unwrap_or(usize::MAX);
                self.copy(cx, base, insn, len)?;
            }
            Op::MemEq => {
                self.used(at(3))?;
                let len = usize::try_from(cx.stack[at(3)]).unwrap_or(usize::MAX);
                for ptr in [at(1), at(2)] {
                    self.used(ptr)?;
                    let via = self.reg(ptr).tag;
                    if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[ptr], len) {
                        access(cells, region, Kind::Read, via)?;
                    }
                }
                self.set(at(0), None);
            }
            Op::MemFill => {
                let ptr = at(0);
                self.used(ptr)?;
                let via = self.reg(ptr).tag;
                let address = cx.stack[ptr];
                let unit = imm(1) as usize;
                let total = unit.saturating_mul(imm(2) as usize);
                if let Some((cells, region)) = span(&mut self.mem, cx, address, total) {
                    access(cells, region, Kind::Write, via)?;
                    // The first copy was written already: the rest repeat it.
                    for i in unit..total {
                        let (state, tag) = (cells[i % unit].state, cells[i % unit].tag);
                        cells[i].reset(state);
                        cells[i].tag = tag.filter(|_| i % WORD == 0);
                    }
                }
            }
            Op::HeapAlloc | Op::GcAlloc => self.set(at(0), None),
            Op::GcBarrier | Op::GcPin | Op::GcUnpin | Op::GcRootFree => self.used(at(0))?,
            Op::GcRootNew | Op::GcRootGet => {
                self.used(at(1))?;
                self.set(at(0), None);
            }
            Op::HeapFree => self.free(cx, at(0), 0)?,
            Op::GcFree => self.free(cx, at(0), u64::from(GC_HEADER))?,
            Op::HeapResize => {
                self.used(at(2))?;
                self.free(cx, at(1), 0)?;
            }
            Op::GcResize => {
                self.used(at(3))?;
                self.free(cx, at(1), u64::from(GC_HEADER))?;
            }
            Op::RcRetain | Op::RcRelease => {
                let ptr = if insn.op == Op::RcRetain {
                    at(0)
                } else {
                    at(1)
                };
                self.used(ptr)?;
                let via = self.reg(ptr).tag;
                let count = cx.stack[ptr].wrapping_sub(RC_COUNT);
                if let Some((cells, region)) = span(&mut self.mem, cx, count, WORD) {
                    access(cells, region, Kind::Write, via)?;
                }
                if insn.op == Op::RcRelease {
                    self.set(at(0), None);
                }
            }
            Op::IntRetain | Op::IntRelease => self.used(at(0))?,
            Op::Br | Op::BrLoop | Op::Trap => {}
            Op::BrIf | Op::BrCase => self.used(at(0))?,
            Op::BrCall | Op::BrCallDyn => {}
            Op::BrRet => {
                // The frame's area ends with it.
                let (from, len) = (cx.area_base, cx.function.area as usize);
                self.mem.reset_area(from, len, Liveness::Dead);
            }
            Op::BrCallIntr => self.intrinsic(cx, base, insn)?,
            Op::BrCallRt => self.runtime(cx, base, insn)?,
            Op::ShadowBorrow | Op::ShadowBorrowN => self.borrow(cx, base, insn)?,
            Op::ShadowMove => {
                let ptr = at(0);
                self.used(ptr)?;
                let via = self.reg(ptr).tag;
                let address = cx.stack[ptr].wrapping_add_signed(imm(1));
                let size = imm(2) as usize;
                if let Some((cells, region)) = span(&mut self.mem, cx, address, size) {
                    if !cells.is_empty() && cells.iter().all(|c| c.state == Liveness::Moved) {
                        return Err(Unsound::UseAfterMove);
                    }
                    // Moving out is a write to every borrow of what moves.
                    access(cells, region, Kind::Write, via)?;
                    cells.iter_mut().for_each(|c| c.reset(Liveness::Moved));
                }
            }
            Op::ShadowDead => {
                let ptr = at(0);
                self.used(ptr)?;
                let address = cx.stack[ptr].wrapping_add_signed(imm(1));
                if let Some((cells, _)) = span(&mut self.mem, cx, address, imm(2) as usize) {
                    cells.iter_mut().for_each(|c| c.reset(Liveness::Dead));
                }
            }
            Op::ShadowMoveReg => {
                let (first, count) = (at(0), imm(1) as usize);
                self.all_regs(first, count)?;
                self.mark_regs(first, count, Liveness::Moved);
            }
            Op::ShadowDeadReg => self.mark_regs(at(0), imm(1) as usize, Liveness::Dead),
            Op::ShadowTag => match self.reg(at(0)).state {
                Liveness::Moved => self.mark_regs(at(0), 1, Liveness::Live),
                Liveness::Live | Liveness::Dead => self.used(at(0))?,
            },
        }
        Ok(())
    }

    /// Updates the state for what the instruction `insn` did: where it
    /// called, where it allocated, what it wrote.
    fn after(
        &mut self,
        cx: &Cx<'_>,
        base: usize,
        insn: &Insn,
        frame: usize,
    ) -> Result<(), Unsound> {
        match insn.op {
            Op::BrCallIntr => {
                let intrinsic = cx.intrinsics[insn.operand(0) as usize];
                let args = base + intrinsic.returns as usize;
                match effect(intrinsic.path) {
                    Some(Effect::WritesText) => {
                        let buffer = args + 1;
                        let len = usize::try_from(cx.stack[base]).unwrap_or(usize::MAX);
                        let via = self.reg(buffer).tag;
                        if let Some((cells, region)) =
                            span(&mut self.mem, cx, cx.stack[buffer], len)
                        {
                            access(cells, region, Kind::Write, via)?;
                            cells.iter_mut().for_each(|c| c.reset(Liveness::Live));
                        }
                    }
                    Some(Effect::ChecksVec(_)) => {
                        // It freed the block of a `Vec` it didn't accept.
                        if cx.stack[base] != OK && cx.stack[args + 2] != 0 {
                            self.mem.free(cx.stack[args]);
                        }
                    }
                    Some(Effect::Transcodes(_, unit)) => {
                        let (block, len) = (cx.stack[base], cx.stack[base + 1]);
                        if len != 0 {
                            self.mem.alloc(block, len as usize * unit, &[]);
                        }
                    }
                    Some(Effect::Values | Effect::ReadsBytes | Effect::ReadsVec) | None => {}
                }
            }
            Op::HeapAlloc => {
                let address = cx.stack[base + insn.operand(0) as usize];
                self.mem.alloc(address, insn.operand(1) as usize, &[]);
            }
            Op::GcAlloc => {
                self.swept(cx);
                // The block is followed from its start, header and all, as
                // the heap hands it out: a block that later takes its place
                // replaces it.
                let payload = cx.stack[base + insn.operand(0) as usize];
                let size = cx.module().gc_types[insn.operand(1) as usize].size;
                self.mem.alloc(
                    payload - u64::from(GC_HEADER),
                    (GC_HEADER + size) as usize,
                    &[],
                );
            }
            Op::GcResize => {
                self.swept(cx);
                let payload = cx.stack[base + insn.operand(0) as usize];
                let stride = cx.module().gc_types[insn.operand(2) as usize].size as usize;
                let count = cx.stack[base + insn.operand(3) as usize] as usize;
                self.bytes.truncate(GC_HEADER as usize + count * stride);
                self.mem.alloc(
                    payload - u64::from(GC_HEADER),
                    GC_HEADER as usize + count * stride,
                    &self.bytes,
                );
            }
            Op::HeapResize => {
                let address = cx.stack[base + insn.operand(0) as usize];
                let size = cx.stack[base + insn.operand(2) as usize];
                self.mem.alloc(address, size as usize, &self.bytes);
            }
            Op::BrCall | Op::BrCallDyn => {
                // The callee's frame starts at the window, with its
                // arguments in place; the rest of it is unwritten.
                let callee = cx.function;
                let passed = (callee.returns + callee.params) as usize;
                let (returns, end) = (callee.returns as usize, callee.registers as usize);
                self.mark_regs(frame, returns, Liveness::Live);
                self.mark_regs(frame + passed, end.saturating_sub(passed), Liveness::Live);
                // Its area is fresh.
                self.mem
                    .reset_area(cx.area_base, callee.area as usize, Liveness::Live);
            }
            _ => {}
        }
        Ok(())
    }

    /// Marks what the collector freed as dead: a reference into it used
    /// again would be the collector's bug.
    fn swept(&mut self, cx: &Cx<'_>) {
        for &start in &cx.collector.swept {
            self.mem.free(start as u64);
        }
    }

    /// The block whose contents start `header` bytes into it, where the
    /// register `ptr` points, is freed: a write to all of it. What its
    /// bytes were is kept in `bytes`, for the block that takes its place.
    fn free(&mut self, cx: &Cx<'_>, ptr: usize, header: u64) -> Result<(), Unsound> {
        self.used(ptr)?;
        let via = self.reg(ptr).tag;
        let address = cx.stack[ptr].wrapping_sub(header);
        self.bytes.clear();
        if let Some((live, cells)) = self.mem.block(address) {
            if !live {
                return Err(Unsound::UseAfterFree);
            }
            access(cells, Region::Heap, Kind::Write, via)?;
            self.bytes.extend(cells.iter().map(|c| (c.state, c.tag)));
            self.mem.free(address);
        }
        Ok(())
    }

    /// `dst = memory[ptr + offset]`, `bytes` of it.
    fn load(&mut self, cx: &Cx<'_>, base: usize, insn: &Insn, bytes: usize) -> Result<(), Unsound> {
        let ptr = base + insn.operand(1) as usize;
        self.used(ptr)?;
        let via = self.reg(ptr).tag;
        let address = cx.stack[ptr].wrapping_add_signed(insn.operand(2));
        let mut loaded = Reg::LIVE;
        if let Some((cells, region)) = span(&mut self.mem, cx, address, bytes) {
            access(cells, region, Kind::Read, via)?;
            for cell in cells.iter() {
                loaded.state = loaded.state.worst(cell.state);
            }
            if bytes == WORD {
                loaded.tag = cells[0].tag;
            }
        }
        *self.reg(base + insn.operand(0) as usize) = loaded;
        Ok(())
    }

    /// `memory[ptr + offset] = src`, `bytes` of it.
    fn store(
        &mut self,
        cx: &Cx<'_>,
        base: usize,
        insn: &Insn,
        bytes: usize,
    ) -> Result<(), Unsound> {
        let ptr = base + insn.operand(0) as usize;
        self.used(ptr)?;
        let via = self.reg(ptr).tag;
        let address = cx.stack[ptr].wrapping_add_signed(insn.operand(1));
        let stored = *self.reg(base + insn.operand(2) as usize);
        if let Some((cells, region)) = span(&mut self.mem, cx, address, bytes) {
            access(cells, region, Kind::Write, via)?;
            // What a stale register holds isn't kept: a value is, or isn't.
            cells.iter_mut().for_each(|c| {
                c.state = Liveness::Live;
                c.tag = None;
            });
            if bytes == WORD {
                cells[0].tag = stored.tag;
            }
        }
        Ok(())
    }

    /// `memory[dst..dst + size] = memory[src..src + size]`.
    fn copy(&mut self, cx: &Cx<'_>, base: usize, insn: &Insn, size: usize) -> Result<(), Unsound> {
        let (dst, src) = (
            base + insn.operand(0) as usize,
            base + insn.operand(1) as usize,
        );
        self.used(dst)?;
        self.used(src)?;
        let (to, from) = (self.reg(dst).tag, self.reg(src).tag);
        self.bytes.clear();
        if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[src], size) {
            access(cells, region, Kind::Read, from)?;
            self.bytes.extend(cells.iter().map(|c| (c.state, c.tag)));
        } else {
            self.bytes.resize(size, (Liveness::Live, None));
        }
        if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[dst], size) {
            access(cells, region, Kind::Write, to)?;
            for (cell, &(state, tag)) in cells.iter_mut().zip(&self.bytes) {
                cell.state = state;
                cell.tag = tag;
            }
        }
        Ok(())
    }

    /// A new borrow: the register's tag is the parent's, and its new one
    /// goes on the stacks of the bytes it covers.
    fn borrow(&mut self, cx: &Cx<'_>, base: usize, insn: &Insn) -> Result<(), Unsound> {
        let ptr = base + insn.operand(0) as usize;
        self.used(ptr)?;
        let (size, mode) = if insn.op == Op::ShadowBorrow {
            (insn.operand(1) as usize, insn.operand(2))
        } else {
            let len = base + insn.operand(1) as usize;
            self.used(len)?;
            let items = usize::try_from(cx.stack[len]).unwrap_or(usize::MAX);
            (
                items.saturating_mul(insn.operand(2) as usize),
                insn.operand(3),
            )
        };
        let how = match BorrowMode::from_value(mode) {
            Some(BorrowMode::Shared) => Borrow::Shared,
            Some(BorrowMode::Mutable) => Borrow::Mutable,
            Some(BorrowMode::TwoPhase) => Borrow::TwoPhase,
            None => unreachable!("the verifier checked the mode"),
        };
        let via = self.reg(ptr).tag;
        let tag = self.tags.mint()?;
        if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[ptr], size) {
            borrow(cells, region, via, tag, how)?;
        }
        self.reg(ptr).tag = Some(tag);
        Ok(())
    }

    /// An intrinsic, on the frame's parameters.
    fn intrinsic(&mut self, cx: &Cx<'_>, base: usize, insn: &Insn) -> Result<(), Unsound> {
        let k = insn.operand(0) as usize;
        let intrinsic = cx.intrinsics[k];
        let Some(effect) = effect(intrinsic.path) else {
            return Err(Unsound::Unmodelled(Unmodelled::Intrinsic(k as u32)));
        };
        let (returns, params) = (intrinsic.returns as usize, intrinsic.params as usize);
        for at in base + returns..base + returns + params {
            self.used(at)?;
        }
        let first = base + returns;
        let tag = self.reg(first).tag;
        match effect {
            Effect::Values => self.mark_regs(base, returns, Liveness::Live),
            Effect::ReadsBytes => {
                let len = usize::try_from(cx.stack[first + 1]).unwrap_or(usize::MAX);
                if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[first], len) {
                    access(cells, region, Kind::Read, tag)?;
                }
                self.mark_regs(base, returns, Liveness::Live);
                // The text it accepts is the bytes it was given.
                if returns > 1 && intrinsic.path.starts_with("core::utf8") {
                    self.reg(base + 1).tag = tag;
                }
            }
            Effect::ChecksVec(unit) | Effect::Transcodes(unit, _) => {
                let len = usize::try_from(cx.stack[first + 1]).unwrap_or(usize::MAX);
                let bytes = len.saturating_mul(unit);
                if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[first], bytes) {
                    access(cells, region, Kind::Read, tag)?;
                }
                self.mark_regs(base, returns, Liveness::Live);
            }
            Effect::ReadsVec => {
                let words = returns * WORD;
                if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[first], words) {
                    access(cells, region, Kind::Read, tag)?;
                }
                self.mark_regs(base, returns, Liveness::Live);
            }
            // Written once it has run, and its length is known.
            Effect::WritesText => self.mark_regs(base, returns, Liveness::Live),
        }
        Ok(())
    }

    /// A routine the host provides, on the frame's parameters.
    fn runtime(&mut self, cx: &Cx<'_>, base: usize, insn: &Insn) -> Result<(), Unsound> {
        let k = insn.operand(0) as usize;
        if cx.module.runtime[k].as_ref() != DEBUG_WRITE {
            return Err(Unsound::Unmodelled(Unmodelled::Runtime(k as u32)));
        }
        let routine = cx.runtime_routines[k];
        let (returns, params) = (routine.returns as usize, routine.params as usize);
        for at in base + returns..base + returns + params {
            self.used(at)?;
        }
        let first = base + returns;
        let tag = self.reg(first).tag;
        let len = usize::try_from(cx.stack[first + 1]).unwrap_or(usize::MAX);
        if let Some((cells, region)) = span(&mut self.mem, cx, cx.stack[first], len) {
            access(cells, region, Kind::Read, tag)?;
        }
        self.mark_regs(base, returns, Liveness::Live);
        Ok(())
    }
}

/// The shadow bytes of the `len` bytes at `address`, and where they are,
/// if shadow mode follows them.
fn span<'m>(
    mem: &'m mut Memory,
    cx: &Cx<'_>,
    address: u64,
    len: usize,
) -> Option<(&'m mut [state::Cell], Region)> {
    let in_frame = usize::try_from(address)
        .ok()
        .and_then(|address| cx.area.offset(address));
    match in_frame {
        // A frame access past the block traps; nothing to follow there.
        Some(offset) if offset.checked_add(len)? > cx.area.len() => None,
        _ => mem.span(in_frame, address, len),
    }
}
