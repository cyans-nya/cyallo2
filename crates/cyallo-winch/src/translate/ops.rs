//! What each instruction becomes. An instruction reads its operands from
//! the frame, checks everything that could stop it, and only then writes:
//! one that leaves has changed nothing.

use std::mem::{offset_of, size_of};

use cranelift_codegen::MachLabel;
use cyallo_bytecode::decode::Insn;
use cyallo_bytecode::{AREA_ALIGN, Function, Op};

use super::emit::Translator;
use super::{CallFrame, CompileError, Context, Exit};
use crate::isa::reg::Reg;
use crate::masm::{
    DivKind, Extend, ExtendKind, FloatCmpKind, Imm, IntCmpKind, MacroAssembler, MulWideKind,
    OperandSize, RegImm, RemKind, ShiftKind, Signed, TruncKind, Zero,
};
use crate::stack::TypedReg;

/// Rust's `as`: a float beyond the integer's range gives the nearest
/// value in it, and NaN gives 0. Winch calls that checked; its unchecked
/// conversion is the one that traps.
const SATURATING: TruncKind = TruncKind::Checked;

use IntCmpKind::{Eq, GtS, GtU, LeS, LtS, LtU, Ne};
use OperandSize::{S8, S16, S32, S64};

/// An integer type: how many bytes it has, and whether it is signed.
#[derive(Clone, Copy)]
struct Int {
    size: OperandSize,
    signed: bool,
}

impl Int {
    const I8: Self = Self::signed(S8);
    const I16: Self = Self::signed(S16);
    const I32: Self = Self::signed(S32);
    const I64: Self = Self::signed(S64);
    const U8: Self = Self::unsigned(S8);
    const U16: Self = Self::unsigned(S16);
    const U32: Self = Self::unsigned(S32);
    const U64: Self = Self::unsigned(S64);

    const fn signed(size: OperandSize) -> Self {
        Self { size, signed: true }
    }

    const fn unsigned(size: OperandSize) -> Self {
        Self {
            size,
            signed: false,
        }
    }

    fn bits(self) -> u32 {
        match self.size {
            S8 => 8,
            S16 => 16,
            S32 => 32,
            S64 | OperandSize::S128 => 64,
        }
    }

    fn wide(self) -> bool {
        self.bits() == 64
    }

    /// The least value, as a register holds it.
    fn min(self) -> u64 {
        if self.signed {
            (-1i64 << (self.bits() - 1)) as u64
        } else {
            0
        }
    }

    /// The greatest value.
    fn max(self) -> u64 {
        let used = self.bits() - u32::from(self.signed);
        u64::MAX >> (64 - used)
    }

    /// How a register is brought back to a value of this type, if it is
    /// narrower than the register.
    fn extend(self) -> Option<ExtendKind> {
        Some(match (self.size, self.signed) {
            (S8, true) => Extend::<Signed>::I64Extend8.into(),
            (S16, true) => Extend::<Signed>::I64Extend16.into(),
            (S32, true) => Extend::<Signed>::I64Extend32.into(),
            (S8, false) => Extend::<Zero>::I64Extend8.into(),
            (S16, false) => Extend::<Zero>::I64Extend16.into(),
            (S32, false) => Extend::<Zero>::I64Extend32.into(),
            _ => return None,
        })
    }
}

/// Addition or subtraction, which check for overflow alike.
#[derive(Clone, Copy)]
enum Sum {
    Add,
    Sub,
}

/// A bitwise operation.
#[derive(Clone, Copy)]
enum Bit {
    And,
    Or,
    Xor,
}

/// A float operation of two operands.
#[derive(Clone, Copy)]
enum Float {
    Add,
    Sub,
    Mul,
    Div,
}

/// The operand in `slot` as a register or an index.
fn index(insn: &Insn, slot: usize) -> u32 {
    // Verified operands other than immediates and targets are unsigned and
    // at most 32 bits.
    insn.operand(slot) as u32
}

impl<M: MacroAssembler> Translator<'_, '_, M> {
    /// Translates one instruction.
    pub(super) fn instruction(&mut self, insn: &Insn) -> Result<(), CompileError> {
        let r = |slot| index(insn, slot);
        let imm = |slot: usize| insn.operand(slot) as u64;
        match insn.op {
            Op::MoveReg => {
                let value = self.read(r(1))?;
                self.write(r(0), value)
            }
            Op::MoveImm => {
                let value = self.constant(imm(1))?;
                self.write(r(0), value)
            }
            Op::MoveConst => {
                let value = self.constant(self.body.constants[r(1) as usize])?;
                self.write(r(0), value)
            }
            Op::AddrFrame => {
                let base = self.field(offset_of!(Context, block_start))?;
                let area = self.field(offset_of!(Context, area_base))?;
                self.add(base, area)?;
                self.free(area);
                self.add_constant(r(0), base, imm(1))
            }
            Op::AddrData => {
                let base = self.field(offset_of!(Context, data_start))?;
                self.add_constant(r(0), base, imm(1))
            }
            Op::AddrOffset => {
                let base = self.read(r(1))?;
                self.add_constant(r(0), base, imm(2))
            }
            Op::MemLoadI8 => self.load(insn, Int::I8),
            Op::MemLoadU8 => self.load(insn, Int::U8),
            Op::MemLoadI16 => self.load(insn, Int::I16),
            Op::MemLoadU16 => self.load(insn, Int::U16),
            Op::MemLoadI32 => self.load(insn, Int::I32),
            Op::MemLoadU32 => self.load(insn, Int::U32),
            Op::MemLoadI64 => self.load(insn, Int::I64),
            Op::MemStoreI8 => self.store(insn, S8),
            Op::MemStoreI16 => self.store(insn, S16),
            Op::MemStoreI32 => self.store(insn, S32),
            Op::MemStoreI64 => self.store(insn, S64),
            Op::AddrElemN => {
                let at = self.read(r(2))?;
                let len = self.constant(u64::from(r(4)))?;
                self.trap_if(IntCmpKind::GeU, at, len)?;
                self.step(r(0), r(1), at, r(3))
            }
            Op::AddrElem => {
                let at = self.read(r(2))?;
                let len = self.read(r(3))?;
                self.trap_if(IntCmpKind::GeU, at, len)?;
                self.free(len);
                self.step(r(0), r(1), at, r(4))
            }
            Op::AddrStep => {
                let at = self.read(r(2))?;
                self.step(r(0), r(1), at, r(3))
            }
            Op::TrapRange => {
                let start = self.read(r(0))?;
                let end = self.read(r(1))?;
                self.trap_if(GtU, start, end)?;
                let len = self.read(r(2))?;
                self.trap_if(GtU, end, len)
            }
            Op::MathAddI8 => self.sum(insn, Sum::Add, Int::I8),
            Op::MathAddI16 => self.sum(insn, Sum::Add, Int::I16),
            Op::MathAddI32 => self.sum(insn, Sum::Add, Int::I32),
            Op::MathAddI64 => self.sum(insn, Sum::Add, Int::I64),
            Op::MathAddU8 => self.sum(insn, Sum::Add, Int::U8),
            Op::MathAddU16 => self.sum(insn, Sum::Add, Int::U16),
            Op::MathAddU32 => self.sum(insn, Sum::Add, Int::U32),
            Op::MathAddU64 => self.sum(insn, Sum::Add, Int::U64),
            Op::MathSubI8 => self.sum(insn, Sum::Sub, Int::I8),
            Op::MathSubI16 => self.sum(insn, Sum::Sub, Int::I16),
            Op::MathSubI32 => self.sum(insn, Sum::Sub, Int::I32),
            Op::MathSubI64 => self.sum(insn, Sum::Sub, Int::I64),
            Op::MathSubU8 => self.sum(insn, Sum::Sub, Int::U8),
            Op::MathSubU16 => self.sum(insn, Sum::Sub, Int::U16),
            Op::MathSubU32 => self.sum(insn, Sum::Sub, Int::U32),
            Op::MathSubU64 => self.sum(insn, Sum::Sub, Int::U64),
            Op::MathMulI8 => self.mul(insn, Int::I8),
            Op::MathMulI16 => self.mul(insn, Int::I16),
            Op::MathMulI32 => self.mul(insn, Int::I32),
            Op::MathMulI64 => self.mul(insn, Int::I64),
            Op::MathMulU8 => self.mul(insn, Int::U8),
            Op::MathMulU16 => self.mul(insn, Int::U16),
            Op::MathMulU32 => self.mul(insn, Int::U32),
            Op::MathMulU64 => self.mul(insn, Int::U64),
            Op::MathDivI8 => self.divide(insn, Int::I8, false),
            Op::MathDivI16 => self.divide(insn, Int::I16, false),
            Op::MathDivI32 => self.divide(insn, Int::I32, false),
            Op::MathDivI64 => self.divide(insn, Int::I64, false),
            Op::MathDivU8 => self.divide(insn, Int::U8, false),
            Op::MathDivU16 => self.divide(insn, Int::U16, false),
            Op::MathDivU32 => self.divide(insn, Int::U32, false),
            Op::MathDivU64 => self.divide(insn, Int::U64, false),
            Op::MathRemI8 => self.divide(insn, Int::I8, true),
            Op::MathRemI16 => self.divide(insn, Int::I16, true),
            Op::MathRemI32 => self.divide(insn, Int::I32, true),
            Op::MathRemI64 => self.divide(insn, Int::I64, true),
            Op::MathRemU8 => self.divide(insn, Int::U8, true),
            Op::MathRemU16 => self.divide(insn, Int::U16, true),
            Op::MathRemU32 => self.divide(insn, Int::U32, true),
            Op::MathRemU64 => self.divide(insn, Int::U64, true),
            Op::MathNegI8 => self.negate(insn, Int::I8),
            Op::MathNegI16 => self.negate(insn, Int::I16),
            Op::MathNegI32 => self.negate(insn, Int::I32),
            Op::MathNegI64 => self.negate(insn, Int::I64),
            Op::MathWrapAdd => self.wrapping(insn, Self::add),
            Op::MathWrapSub => self.wrapping(insn, Self::sub),
            Op::MathWrapMul => self.wrapping(insn, Self::times),
            Op::TrapOutside => {
                let constant = |i| self.body.constants[r(i) as usize];
                let (low, high) = (constant(1), constant(2));
                self.trap_outside(r(0), low, high)
            }
            Op::BitsAnd => self.bitwise(insn, Bit::And),
            Op::BitsOr => self.bitwise(insn, Bit::Or),
            Op::BitsXor => self.bitwise(insn, Bit::Xor),
            Op::BitsNotI64 | Op::BitsNotU64 => self.not(insn, u64::MAX),
            Op::BitsNotU8 => self.not(insn, Int::U8.max()),
            Op::BitsNotU16 => self.not(insn, Int::U16.max()),
            Op::BitsNotU32 => self.not(insn, Int::U32.max()),
            Op::BitsNotBool => {
                let value = self.read(r(1))?;
                let zero = self.constant(0)?;
                self.set_if(Eq, value, zero)?;
                self.write(r(0), value)
            }
            Op::BitsShlI8 => self.shift(insn, ShiftKind::Shl, Int::I8),
            Op::BitsShlI16 => self.shift(insn, ShiftKind::Shl, Int::I16),
            Op::BitsShlI32 => self.shift(insn, ShiftKind::Shl, Int::I32),
            Op::BitsShlI64 => self.shift(insn, ShiftKind::Shl, Int::I64),
            Op::BitsShlU8 => self.shift(insn, ShiftKind::Shl, Int::U8),
            Op::BitsShlU16 => self.shift(insn, ShiftKind::Shl, Int::U16),
            Op::BitsShlU32 => self.shift(insn, ShiftKind::Shl, Int::U32),
            Op::BitsShlU64 => self.shift(insn, ShiftKind::Shl, Int::U64),
            Op::BitsShrI8 => self.shift(insn, ShiftKind::ShrS, Int::I8),
            Op::BitsShrI16 => self.shift(insn, ShiftKind::ShrS, Int::I16),
            Op::BitsShrI32 => self.shift(insn, ShiftKind::ShrS, Int::I32),
            Op::BitsShrI64 => self.shift(insn, ShiftKind::ShrS, Int::I64),
            Op::BitsShrU8 => self.shift(insn, ShiftKind::ShrU, Int::U8),
            Op::BitsShrU16 => self.shift(insn, ShiftKind::ShrU, Int::U16),
            Op::BitsShrU32 => self.shift(insn, ShiftKind::ShrU, Int::U32),
            Op::BitsShrU64 => self.shift(insn, ShiftKind::ShrU, Int::U64),
            Op::CmpEq => self.compare(insn, Eq),
            Op::CmpNe => self.compare(insn, Ne),
            Op::CmpLtI64 => self.compare(insn, LtS),
            Op::CmpLeI64 => self.compare(insn, LeS),
            Op::CmpLtU64 => self.compare(insn, LtU),
            Op::CmpLeU64 => self.compare(insn, IntCmpKind::LeU),
            Op::CmpEqF32 => self.compare_float(insn, FloatCmpKind::Eq, S32),
            Op::CmpNeF32 => self.compare_float(insn, FloatCmpKind::Ne, S32),
            Op::CmpLtF32 => self.compare_float(insn, FloatCmpKind::Lt, S32),
            Op::CmpLeF32 => self.compare_float(insn, FloatCmpKind::Le, S32),
            Op::CmpEqF64 => self.compare_float(insn, FloatCmpKind::Eq, S64),
            Op::CmpNeF64 => self.compare_float(insn, FloatCmpKind::Ne, S64),
            Op::CmpLtF64 => self.compare_float(insn, FloatCmpKind::Lt, S64),
            Op::CmpLeF64 => self.compare_float(insn, FloatCmpKind::Le, S64),
            Op::MathAddF32 => self.float(insn, Float::Add, S32),
            Op::MathSubF32 => self.float(insn, Float::Sub, S32),
            Op::MathMulF32 => self.float(insn, Float::Mul, S32),
            Op::MathDivF32 => self.float(insn, Float::Div, S32),
            Op::MathAddF64 => self.float(insn, Float::Add, S64),
            Op::MathSubF64 => self.float(insn, Float::Sub, S64),
            Op::MathMulF64 => self.float(insn, Float::Mul, S64),
            Op::MathDivF64 => self.float(insn, Float::Div, S64),
            Op::MathNegF32 => self.negate_float(insn, S32),
            Op::MathNegF64 => self.negate_float(insn, S64),
            Op::ConvWrapI8 => self.wrap(insn, Int::I8),
            Op::ConvWrapI16 => self.wrap(insn, Int::I16),
            Op::ConvWrapI32 => self.wrap(insn, Int::I32),
            Op::ConvWrapU8 => self.wrap(insn, Int::U8),
            Op::ConvWrapU16 => self.wrap(insn, Int::U16),
            Op::ConvWrapU32 => self.wrap(insn, Int::U32),
            Op::ConvI64F32 => self.int_to_float(insn, true, S32),
            Op::ConvU64F32 => self.int_to_float(insn, false, S32),
            Op::ConvI64F64 => self.int_to_float(insn, true, S64),
            Op::ConvU64F64 => self.int_to_float(insn, false, S64),
            Op::ConvF32F64 => {
                let value = self.read_float(r(1), S32)?;
                self.masm.promote(Self::to(value), value)?;
                self.write_float(r(0), value, S64)
            }
            Op::ConvF64F32 => {
                let value = self.read_float(r(1), S64)?;
                self.masm.demote(Self::to(value), value)?;
                self.write_float(r(0), value, S32)
            }
            Op::ConvF64I8 => self.float_to_int(insn, Int::I8),
            Op::ConvF64I16 => self.float_to_int(insn, Int::I16),
            Op::ConvF64I32 => self.float_to_int(insn, Int::I32),
            Op::ConvF64I64 => self.float_to_int(insn, Int::I64),
            Op::ConvF64U8 => self.float_to_int(insn, Int::U8),
            Op::ConvF64U16 => self.float_to_int(insn, Int::U16),
            Op::ConvF64U32 => self.float_to_int(insn, Int::U32),
            Op::ConvF64U64 => self.float_to_u64(insn),
            Op::Br => self.jump(insn.target(0)),
            Op::BrLoop => self.back_edge(insn),
            Op::BrIf => {
                let value = self.read(r(0))?;
                let zero = self.constant(0)?;
                let to = self.target(insn.target(1))?;
                self.jump_if(Ne, value, zero, to)
            }
            Op::BrCase => {
                let value = self.read(r(0))?;
                let body = self.body;
                let table = &body.tables[r(1) as usize];
                for &(case, to) in &table.cases {
                    let case = self.constant(case)?;
                    let to = self.label(to as usize)?;
                    self.jump_if(Eq, value, case, to)?;
                    self.free(case);
                }
                self.jump(i64::from(table.otherwise))
            }
            Op::BrCall => self.call(insn),
            Op::BrRet => self.ret(),
            Op::Trap => self.leave(Exit::Trap),
            // Only the shadow interpreter reads these.
            Op::ShadowBorrow
            | Op::ShadowBorrowN
            | Op::ShadowMove
            | Op::ShadowMoveReg
            | Op::ShadowDead
            | Op::ShadowDeadReg
            | Op::ShadowTag => Ok(()),
            Op::MemCopy => self.copy(r(0), r(1), imm(2)),
            Op::MemFill => self.fill(r(0), imm(1), imm(2)),
            Op::TrapChar => self.trap_char(r(0), r(1), r(2)),
            Op::RcRetain => self.retain(r(0)),
            Op::RcRelease => self.release(r(0), r(1)),
            Op::IntRetain => self.int_retain(r(0)),
            Op::IntRelease => self.int_release(r(0)),
            // No barrier while marking stops the task, as in the
            // interpreter.
            Op::GcBarrier => Ok(()),
            Op::GcAlloc => self.gc_alloc(r(0), r(1)),
            // The interpreter runs these: they need the heap or the host.
            Op::HeapAlloc
            | Op::HeapFree
            | Op::HeapResize
            | Op::GcResize
            | Op::GcFree
            | Op::MemCopyN
            | Op::MemEq
            | Op::GcPin
            | Op::GcUnpin
            | Op::GcRootNew
            | Op::GcRootGet
            | Op::GcRootFree
            | Op::MathRemF32
            | Op::MathRemF64
            | Op::BrCallDyn
            | Op::BrCallIntr
            | Op::BrCallRt => self.leave(Exit::Unsupported),
        }
    }

    /// The label of the instruction at `offset`, as a jump names it.
    fn target(&mut self, offset: i64) -> Result<MachLabel, CompileError> {
        let offset = usize::try_from(offset).map_err(|_| CompileError::BadTarget(self.offset))?;
        self.label(offset)
    }

    fn jump(&mut self, offset: i64) -> Result<(), CompileError> {
        let to = self.target(offset)?;
        self.masm.jmp(to)?;
        Ok(())
    }

    /// A back edge: charges what the interpreter charges, or leaves it to
    /// the interpreter to charge and see the budget run out.
    fn back_edge(&mut self, insn: &Insn) -> Result<(), CompileError> {
        let back = insn.operand(0);
        let cost = back.unsigned_abs() + 1 + insn.width.bytes() as u64;
        self.charge(self.source.function, self.body, cost)?;
        self.jump(insn.target(0))
    }

    /// Charges `cost` to `function`'s budget, filling it here if it runs
    /// out and that is still allowed, as the interpreter's slow path does;
    /// otherwise leaves, having changed nothing.
    fn charge(&mut self, function: u32, of: &Function, cost: u64) -> Result<(), CompileError> {
        let budgets = self.field(offset_of!(Context, budgets))?;
        let at = self.constant(u64::from(function) * 8)?;
        self.add(budgets, at)?;
        self.free(at);
        let budget = self.load_at(budgets, 0, S64)?;
        let cost = self.constant(cost)?;
        self.sub(budget, cost)?;
        self.free(cost);
        let zero = self.constant(0)?;
        let charged = self.masm.get_label()?;
        self.jump_if(GtS, budget, zero, charged)?;
        let left = self.field(offset_of!(Context, work_left))?;
        let full = of.code.len() as u64 * u64::from(self.options.budget_factor);
        let full_reg = self.constant(full)?;
        let out = self.exit(Exit::Budget)?;
        self.jump_if(LtU, left, full_reg, out)?;
        self.sub(left, full_reg)?;
        self.set_field(offset_of!(Context, work_left), left)?;
        self.count(offset_of!(Context, interrupts))?;
        self.mov(budget, full_reg)?;
        self.masm.bind(charged)?;
        self.store_at(budgets, 0, budget, S64)?;
        for reg in [budgets, budget, zero, left, full_reg] {
            self.free(reg);
        }
        Ok(())
    }

    /// A call, if the callee has native code and there is room for its
    /// frame: the interpreter's `enter`, then a jump. Every check comes
    /// before anything changes, so leaving here leaves the call to do.
    fn call(&mut self, insn: &Insn) -> Result<(), CompileError> {
        let callee_index = index(insn, 0);
        let window = u64::from(index(insn, 1));
        let module = self.source.module;
        let callee = &module.functions[callee_index as usize];
        let out = self.exit(Exit::Unsupported)?;

        let table = self.field(offset_of!(Context, functions))?;
        let target = self.load_at(table, callee_index * 8, S64)?;
        self.free(table);
        let zero = self.constant(0)?;
        self.jump_if(Eq, target, zero, out)?;
        self.free(zero);

        // Room for its registers.
        let window = self.constant(window * 8)?;
        self.add(window, self.registers)?;
        let size = self.constant(u64::from(callee.registers) * 8)?;
        self.add(size, window)?;
        let end = self.field(offset_of!(Context, stack_end))?;
        self.jump_if(GtU, size, end, out)?;
        self.free(size);
        self.free(end);

        // And for its frame record.
        let top = self.field(offset_of!(Context, top))?;
        let limit = self.field(offset_of!(Context, limit))?;
        self.jump_if(IntCmpKind::GeU, top, limit, out)?;
        self.free(limit);

        // And for its area, which starts where this one's ends, aligned.
        // This one's start is aligned already.
        let caller_area = self.field(offset_of!(Context, area_base))?;
        let area = self.reg()?;
        self.mov(area, caller_area)?;
        let above = u64::from(self.body.area).next_multiple_of(u64::from(AREA_ALIGN));
        if above > 0 {
            let above = self.constant(above)?;
            self.add(area, above)?;
            self.free(above);
        }
        if callee.area > 0 {
            let end = self.constant(u64::from(callee.area))?;
            self.add(end, area)?;
            let len = self.field(offset_of!(Context, block_len))?;
            self.jump_if(GtU, end, len, out)?;
            self.free(end);
            self.free(len);
        }

        self.charge(callee_index, callee, callee.code.len() as u64)?;

        // The caller's record, then the callee's frame.
        let function = self.constant(u64::from(self.source.function))?;
        self.store_at(top, offset_of!(CallFrame, function) as u32, function, S32)?;
        self.free(function);
        let ret = self.constant((insn.offset + insn.size) as u64)?;
        self.store_at(top, offset_of!(CallFrame, ret) as u32, ret, S64)?;
        self.free(ret);
        let base = self.reg()?;
        self.mov(base, self.registers)?;
        let start = self.field(offset_of!(Context, stack_start))?;
        self.sub(base, start)?;
        self.free(start);
        self.masm
            .shift_ir(Self::to(base), Imm::i64(3), base, ShiftKind::ShrU, S64)?;
        self.store_at(top, offset_of!(CallFrame, base) as u32, base, S64)?;
        self.free(base);
        self.store_at(top, offset_of!(CallFrame, area) as u32, caller_area, S64)?;
        self.free(caller_area);
        let back = self.label(insn.offset + insn.size)?;
        let native = self.reg()?;
        self.masm.label_address(Self::to(native), back)?;
        self.store_at(top, offset_of!(CallFrame, native) as u32, native, S64)?;
        self.free(native);

        let size = self.constant(size_of::<CallFrame>() as u64)?;
        self.add(top, size)?;
        self.free(size);
        self.set_field(offset_of!(Context, top), top)?;
        if above > 0 {
            self.set_field(offset_of!(Context, area_base), area)?;
        }
        let index = self.constant(u64::from(callee_index))?;
        self.set_field(offset_of!(Context, function), index)?;
        self.count(offset_of!(Context, calls))?;
        self.mov(self.registers, window)?;
        self.masm.jmp_reg(target)?;
        Ok(())
    }

    /// A return, natively if the call was made so: the interpreter's
    /// `leave`, then a jump back.
    fn ret(&mut self) -> Result<(), CompileError> {
        let out = self.exit(Exit::Return)?;
        let top = self.field(offset_of!(Context, top))?;
        let bottom = self.field(offset_of!(Context, bottom))?;
        self.jump_if(Eq, top, bottom, out)?;
        self.free(bottom);
        let size = self.constant(size_of::<CallFrame>() as u64)?;
        self.sub(top, size)?;
        self.free(size);
        let native = self.load_at(top, offset_of!(CallFrame, native) as u32, S64)?;
        let zero = self.constant(0)?;
        self.jump_if(Eq, native, zero, out)?;
        self.free(zero);

        let caller = self.load_at(top, offset_of!(CallFrame, function) as u32, S32)?;
        self.set_field(offset_of!(Context, function), caller)?;
        self.free(caller);
        let area = self.load_at(top, offset_of!(CallFrame, area) as u32, S64)?;
        self.set_field(offset_of!(Context, area_base), area)?;
        self.free(area);
        let base = self.load_at(top, offset_of!(CallFrame, base) as u32, S64)?;
        self.masm
            .shift_ir(Self::to(base), Imm::i64(3), base, ShiftKind::Shl, S64)?;
        let start = self.field(offset_of!(Context, stack_start))?;
        self.add(base, start)?;
        self.free(start);
        self.set_field(offset_of!(Context, top), top)?;
        self.mov(self.registers, base)?;
        self.masm.jmp_reg(native)?;
        Ok(())
    }

    /// The `size` bytes at `base + offset`, zero-extended.
    pub(super) fn load_at(
        &mut self,
        base: Reg,
        offset: u32,
        size: OperandSize,
    ) -> Result<Reg, CompileError> {
        let from = self.masm.address_at_reg(base, offset)?;
        let reg = self.reg()?;
        self.masm.load(from, Self::to(reg), size)?;
        Ok(reg)
    }

    pub(super) fn store_at(
        &mut self,
        base: Reg,
        offset: u32,
        value: Reg,
        size: OperandSize,
    ) -> Result<(), CompileError> {
        let to = self.masm.address_at_reg(base, offset)?;
        self.masm.store(RegImm::reg(value), to, size)?;
        Ok(())
    }

    /// Adds one to the 64-bit field of the [`Context`] at byte `at`.
    fn count(&mut self, at: usize) -> Result<(), CompileError> {
        let count = self.field(at)?;
        let one = self.constant(1)?;
        self.add(count, one)?;
        self.set_field(at, count)?;
        self.free(one);
        self.free(count);
        Ok(())
    }

    pub(super) fn add(&mut self, to: Reg, value: Reg) -> Result<(), CompileError> {
        self.masm.add(Self::to(to), to, RegImm::reg(value), S64)?;
        Ok(())
    }

    pub(super) fn sub(&mut self, from: Reg, value: Reg) -> Result<(), CompileError> {
        self.masm
            .sub(Self::to(from), from, RegImm::reg(value), S64)?;
        Ok(())
    }

    pub(super) fn and(&mut self, to: Reg, value: Reg) -> Result<(), CompileError> {
        self.masm.and(Self::to(to), to, RegImm::reg(value), S64)?;
        Ok(())
    }

    fn xor(&mut self, to: Reg, value: Reg) -> Result<(), CompileError> {
        self.masm.xor(Self::to(to), to, RegImm::reg(value), S64)?;
        Ok(())
    }

    fn times(&mut self, to: Reg, value: Reg) -> Result<(), CompileError> {
        self.masm.mul(Self::to(to), to, RegImm::reg(value), S64)?;
        Ok(())
    }

    /// `to = to kind other`, 0 or 1.
    fn set_if(&mut self, kind: IntCmpKind, to: Reg, other: Reg) -> Result<(), CompileError> {
        self.masm
            .cmp_with_set(Self::to(to), RegImm::reg(other), kind, S64)?;
        Ok(())
    }

    /// Brings `reg` back to a value of `int`.
    fn extend(&mut self, reg: Reg, int: Int) -> Result<(), CompileError> {
        if let Some(kind) = int.extend() {
            self.masm.extend(Self::to(reg), reg, kind)?;
        }
        Ok(())
    }

    /// Writes `base + value` to register `dst`.
    fn add_constant(&mut self, dst: u32, base: Reg, value: u64) -> Result<(), CompileError> {
        let value = self.constant(value)?;
        self.add(base, value)?;
        self.write(dst, base)
    }

    /// Writes register `pointer + at * stride` to register `dst`.
    fn step(&mut self, dst: u32, pointer: u32, at: Reg, stride: u32) -> Result<(), CompileError> {
        let stride = self.constant(u64::from(stride))?;
        self.times(at, stride)?;
        let pointer = self.read(pointer)?;
        self.add(pointer, at)?;
        self.write(dst, pointer)
    }

    /// Addition and subtraction. Narrow ones are exact on 64 bits, so
    /// overflow is a result its type can't hold.
    fn sum(&mut self, insn: &Insn, sum: Sum, int: Int) -> Result<(), CompileError> {
        let x = self.read(index(insn, 1))?;
        let y = self.read(index(insn, 2))?;
        let result = self.reg()?;
        self.mov(result, x)?;
        if int.wide() && !int.signed && matches!(sum, Sum::Sub) {
            self.trap_if(LtU, x, y)?;
        }
        match sum {
            Sum::Add => self.add(result, y)?,
            Sum::Sub => self.sub(result, y)?,
        }
        if !int.wide() {
            let narrow = self.reg()?;
            self.mov(narrow, result)?;
            self.extend(narrow, int)?;
            self.trap_if(Ne, narrow, result)?;
        } else if int.signed {
            // Overflow flips the sign: of the result from both operands
            // of a sum, and from the minuend of a difference whose
            // operands differ in sign.
            let first = self.reg()?;
            self.mov(first, x)?;
            let second = self.reg()?;
            match sum {
                Sum::Add => {
                    self.xor(first, result)?;
                    self.mov(second, y)?;
                    self.xor(second, result)?;
                }
                Sum::Sub => {
                    self.xor(first, y)?;
                    self.mov(second, x)?;
                    self.xor(second, result)?;
                }
            }
            self.and(first, second)?;
            let zero = self.constant(0)?;
            self.trap_if(LtS, first, zero)?;
        } else if matches!(sum, Sum::Add) {
            self.trap_if(LtU, result, x)?;
        }
        self.write(index(insn, 0), result)
    }

    /// `op` on all 64 bits, which `op` does to its first register.
    fn wrapping(
        &mut self,
        insn: &Insn,
        op: impl FnOnce(&mut Self, Reg, Reg) -> Result<(), CompileError>,
    ) -> Result<(), CompileError> {
        let x = self.read(index(insn, 1))?;
        let y = self.read(index(insn, 2))?;
        op(self, x, y)?;
        self.write(index(insn, 0), x)
    }

    fn mul(&mut self, insn: &Insn, int: Int) -> Result<(), CompileError> {
        if !int.wide() {
            // Two 32-bit values' product fits in 64 bits.
            let x = self.read(index(insn, 1))?;
            let y = self.read(index(insn, 2))?;
            self.times(x, y)?;
            let narrow = self.reg()?;
            self.mov(narrow, x)?;
            self.extend(narrow, int)?;
            self.trap_if(Ne, narrow, x)?;
            return self.write(index(insn, 0), x);
        }
        let x = self.read(index(insn, 1))?;
        let y = self.read(index(insn, 2))?;
        self.push_int(x);
        self.push_int(y);
        let kind = if int.signed {
            MulWideKind::Signed
        } else {
            MulWideKind::Unsigned
        };
        self.masm.mul_wide(&mut self.context, kind)?;
        let (low, high) = self.pop_pair()?;
        // The high half of a product that fits repeats the low half's
        // sign, or is zero.
        let fits = if int.signed {
            let sign = self.reg()?;
            self.mov(sign, low)?;
            self.masm.shift_ir(
                Self::to(sign),
                crate::masm::Imm::i64(63),
                sign,
                ShiftKind::ShrS,
                S64,
            )?;
            sign
        } else {
            self.constant(0)?
        };
        self.trap_if(Ne, high, fits)?;
        self.write(index(insn, 0), low)
    }

    /// Division and remainder. Narrow ones are done on 64 bits, where only
    /// the one quotient their type can't hold needs its own check.
    fn divide(&mut self, insn: &Insn, int: Int, remainder: bool) -> Result<(), CompileError> {
        let x = self.read(index(insn, 1))?;
        let y = self.read(index(insn, 2))?;
        let zero = self.constant(0)?;
        self.trap_if(Eq, y, zero)?;
        if int.signed {
            let fine = self.masm.get_label()?;
            let minus_one = self.constant(u64::MAX)?;
            self.jump_if(Ne, y, minus_one, fine)?;
            let least = self.constant(int.min())?;
            self.trap_if(Eq, x, least)?;
            self.masm.bind(fine)?;
        }
        // Division wants particular registers on some targets.
        self.free_all();
        let x = self.read(index(insn, 1))?;
        let y = self.read(index(insn, 2))?;
        self.push_int(x);
        self.push_int(y);
        if remainder {
            let kind = if int.signed {
                RemKind::Signed
            } else {
                RemKind::Unsigned
            };
            self.masm.rem(&mut self.context, kind, S64)?;
        } else {
            let kind = if int.signed {
                DivKind::Signed
            } else {
                DivKind::Unsigned
            };
            self.masm.div(&mut self.context, kind, S64)?;
        }
        let result = self.pop()?;
        self.write(index(insn, 0), result)
    }

    fn negate(&mut self, insn: &Insn, int: Int) -> Result<(), CompileError> {
        let value = self.read(index(insn, 1))?;
        let least = self.constant(int.min())?;
        self.trap_if(Eq, value, least)?;
        let result = self.constant(0)?;
        self.sub(result, value)?;
        self.write(index(insn, 0), result)
    }

    /// Exits unless register `at` is from `low` to `high`, by one unsigned
    /// comparison of how far past `low` it is, as the interpreter's.
    fn trap_outside(&mut self, at: u32, low: u64, high: u64) -> Result<(), CompileError> {
        let past = self.read(at)?;
        if low != 0 {
            let low = self.constant(low)?;
            self.sub(past, low)?;
        }
        let span = self.constant(high.wrapping_sub(low))?;
        self.trap_if(GtU, past, span)
    }

    fn bitwise(&mut self, insn: &Insn, bit: Bit) -> Result<(), CompileError> {
        let x = self.read(index(insn, 1))?;
        let y = self.read(index(insn, 2))?;
        match bit {
            Bit::And => self.and(x, y)?,
            Bit::Xor => self.xor(x, y)?,
            Bit::Or => {
                self.masm.or(Self::to(x), x, RegImm::reg(y), S64)?;
            }
        }
        self.write(index(insn, 0), x)
    }

    /// Flips the bits of `within`, keeping only those.
    fn not(&mut self, insn: &Insn, within: u64) -> Result<(), CompileError> {
        let value = self.read(index(insn, 1))?;
        let mask = self.constant(within)?;
        self.and(value, mask)?;
        self.xor(value, mask)?;
        self.write(index(insn, 0), value)
    }

    fn shift(&mut self, insn: &Insn, kind: ShiftKind, int: Int) -> Result<(), CompileError> {
        let by = self.read(index(insn, 2))?;
        let width = self.constant(u64::from(int.bits()))?;
        self.trap_if(IntCmpKind::GeU, by, width)?;
        // A shift wants its amount in a particular register on some
        // targets.
        self.free_all();
        let x = self.read(index(insn, 1))?;
        let by = self.read(index(insn, 2))?;
        self.push_int(x);
        self.push_int(by);
        self.masm.shift(&mut self.context, kind, S64)?;
        let result = self.pop()?;
        self.extend(result, int)?;
        self.write(index(insn, 0), result)
    }

    fn compare(&mut self, insn: &Insn, kind: IntCmpKind) -> Result<(), CompileError> {
        let x = self.read(index(insn, 1))?;
        let y = self.read(index(insn, 2))?;
        self.set_if(kind, x, y)?;
        self.write(index(insn, 0), x)
    }

    fn compare_float(
        &mut self,
        insn: &Insn,
        kind: FloatCmpKind,
        size: OperandSize,
    ) -> Result<(), CompileError> {
        let x = self.read_float(index(insn, 1), size)?;
        let y = self.read_float(index(insn, 2), size)?;
        let result = self.reg()?;
        self.masm
            .float_cmp_with_set(Self::to(result), x, y, kind, size)?;
        self.write(index(insn, 0), result)
    }

    fn float(&mut self, insn: &Insn, op: Float, size: OperandSize) -> Result<(), CompileError> {
        let x = self.read_float(index(insn, 1), size)?;
        let y = self.read_float(index(insn, 2), size)?;
        let to = Self::to(x);
        match op {
            Float::Add => self.masm.float_add(to, x, y, size)?,
            Float::Sub => self.masm.float_sub(to, x, y, size)?,
            Float::Mul => self.masm.float_mul(to, x, y, size)?,
            Float::Div => self.masm.float_div(to, x, y, size)?,
        }
        self.write_float(index(insn, 0), x, size)
    }

    fn negate_float(&mut self, insn: &Insn, size: OperandSize) -> Result<(), CompileError> {
        let value = self.read_float(index(insn, 1), size)?;
        self.masm.float_neg(Self::to(value), size)?;
        self.write_float(index(insn, 0), value, size)
    }

    fn wrap(&mut self, insn: &Insn, int: Int) -> Result<(), CompileError> {
        let value = self.read(index(insn, 1))?;
        self.extend(value, int)?;
        self.write(index(insn, 0), value)
    }

    fn int_to_float(
        &mut self,
        insn: &Insn,
        signed: bool,
        size: OperandSize,
    ) -> Result<(), CompileError> {
        let value = self.read(index(insn, 1))?;
        let result = self.float_reg()?;
        if signed {
            self.masm
                .signed_convert(Self::to(result), value, S64, size)?;
        } else {
            let scratch = self.reg()?;
            self.masm
                .unsigned_convert(Self::to(result), value, scratch, S64, size)?;
        }
        self.write_float(index(insn, 0), result, size)
    }

    /// An `f64` as an integer other than `u64`: to `i64`, saturating, then
    /// kept within the type's range.
    fn float_to_int(&mut self, insn: &Insn, int: Int) -> Result<(), CompileError> {
        let value = self.read_float(index(insn, 1), S64)?;
        let result = self.reg()?;
        self.masm
            .signed_truncate(Self::to(result), value, S64, S64, SATURATING)?;
        if !int.wide() {
            for (bound, beyond) in [(int.min(), LtS), (int.max(), GtS)] {
                let bound = self.constant(bound)?;
                self.masm.cmp(result, RegImm::reg(bound), S64)?;
                self.masm.cmov(Self::to(result), bound, beyond, S64)?;
                self.free(bound);
            }
        }
        self.write(index(insn, 0), result)
    }

    fn float_to_u64(&mut self, insn: &Insn) -> Result<(), CompileError> {
        let value = self.read_float(index(insn, 1), S64)?;
        self.push(TypedReg::f64(value));
        self.masm
            .unsigned_truncate(&mut self.context, S64, S64, SATURATING)?;
        let result = self.pop()?;
        self.write(index(insn, 0), result)
    }

    /// Where `pointer + offset` is, leaving before the instruction if the
    /// `bytes` bytes there may not be accessed by native code.
    fn address(
        &mut self,
        pointer: u32,
        offset: i64,
        bytes: u64,
        write: bool,
    ) -> Result<Reg, CompileError> {
        let at = self.read(pointer)?;
        if offset != 0 {
            let before = self.reg()?;
            self.mov(before, at)?;
            let by = self.constant(offset as u64)?;
            self.add(at, by)?;
            // The address must not wrap.
            self.trap_if(if offset > 0 { LtU } else { GtU }, at, before)?;
            self.free(before);
            self.free(by);
        }
        self.check(at, bytes, write)
    }

    /// Leaves unless the `bytes` bytes at the address in `at` may be read,
    /// or written if `write`, as the interpreter checks; gives `at` back.
    fn check(&mut self, at: Reg, bytes: u64, write: bool) -> Result<Reg, CompileError> {
        let within = self.reg()?;
        self.mov(within, at)?;
        let start = self.field(offset_of!(Context, block_start))?;
        self.sub(within, start)?;
        self.free(start);
        let len = self.field(offset_of!(Context, block_len))?;
        let outside = self.masm.get_label()?;
        let fine = self.masm.get_label()?;
        // Both paths read this, so it is loaded before they part.
        let count = self.constant(bytes)?;
        self.jump_if(IntCmpKind::GeU, within, len, outside)?;
        // In the frame block: within this frame's area or one below it.
        self.add(within, count)?;
        let end = self.field(offset_of!(Context, area_base))?;
        let size = self.constant(u64::from(self.body.area))?;
        self.add(end, size)?;
        self.free(size);
        self.trap_if(GtU, within, end)?;
        self.masm.jmp(fine)?;
        self.free(len);
        self.free(end);
        self.masm.bind(outside)?;
        if !self.options.trust_outside {
            if write {
                self.leave(Exit::Trap)?;
            } else {
                // All of it in the data.
                let data = self.field(offset_of!(Context, data_start))?;
                self.mov(within, at)?;
                self.sub(within, data)?;
                self.free(data);
                let last = self.field(offset_of!(Context, data_len))?;
                self.trap_if(LtU, last, count)?;
                self.sub(last, count)?;
                self.trap_if(GtU, within, last)?;
                self.free(last);
            }
        } else if write {
            // Nothing of it in the data: its last byte is neither in the
            // data nor less than its own length past it.
            let data = self.field(offset_of!(Context, data_start))?;
            self.mov(within, at)?;
            self.add(within, count)?;
            let one = self.constant(1)?;
            self.sub(within, one)?;
            self.sub(within, data)?;
            self.free(data);
            let limit = self.field(offset_of!(Context, data_len))?;
            self.add(limit, count)?;
            self.sub(limit, one)?;
            self.trap_if(LtU, within, limit)?;
            self.free(limit);
            self.free(one);
        }
        self.masm.bind(fine)?;
        self.free(within);
        self.free(count);
        Ok(at)
    }

    /// The address the register `pointer` holds, the `bytes` bytes from it
    /// checked.
    fn pointer(&mut self, pointer: u32, bytes: u64, write: bool) -> Result<Reg, CompileError> {
        self.address(pointer, 0, bytes, write)
    }

    /// Moves `len` bytes from `from` to `to`, `width` at a time and then
    /// byte by byte, from the lowest address up, or from the highest down
    /// if `down`. `from` and `to` are left as they were.
    fn move_bytes(
        &mut self,
        from: Reg,
        to: Reg,
        len: u64,
        width: OperandSize,
        down: bool,
    ) -> Result<(), CompileError> {
        let step = u64::from(Int::unsigned(width).bits() / 8);
        // The whole widths lie at the bottom, the odd bytes above them.
        let wide = len - len % step;
        let odd = (wide, len, 1, S8);
        let whole = (0, wide, step, width);
        for (start, end, step, size) in if down { [odd, whole] } else { [whole, odd] } {
            if start == end {
                continue;
            }
            let at = self.constant(if down { end } else { start })?;
            let stop = self.constant(if down { start } else { end })?;
            let by = self.constant(step)?;
            let source = self.reg()?;
            let target = self.reg()?;
            let value = self.reg()?;
            let top = self.masm.get_label()?;
            self.masm.bind(top)?;
            if down {
                self.sub(at, by)?;
            }
            self.mov(source, from)?;
            self.add(source, at)?;
            self.mov(target, to)?;
            self.add(target, at)?;
            let read = self.masm.address_at_reg(source, 0)?;
            self.masm.load(read, Self::to(value), size)?;
            let write = self.masm.address_at_reg(target, 0)?;
            self.masm.store(RegImm::reg(value), write, size)?;
            if !down {
                self.add(at, by)?;
            }
            self.jump_if(Ne, at, stop, top)?;
            for reg in [at, stop, by, source, target, value] {
                self.free(reg);
            }
        }
        Ok(())
    }

    /// `mem.copy`, which the two ranges may overlap for.
    fn copy(&mut self, dst: u32, src: u32, size: u64) -> Result<(), CompileError> {
        let from = self.pointer(src, size, false)?;
        let to = self.pointer(dst, size, true)?;
        let down = self.masm.get_label()?;
        let done = self.masm.get_label()?;
        // Downwards where the copy would overwrite what it has yet to read.
        self.jump_if(GtU, to, from, down)?;
        self.move_bytes(from, to, size, S64, false)?;
        self.masm.jmp(done)?;
        self.masm.bind(down)?;
        self.move_bytes(from, to, size, S64, true)?;
        self.masm.bind(done)?;
        Ok(())
    }

    /// `mem.fill`: repeats the first `size` bytes until there are `count`
    /// copies, each byte copied from `size` below it.
    fn fill(&mut self, pointer: u32, size: u64, count: u64) -> Result<(), CompileError> {
        let Some(total) = size.checked_mul(count) else {
            return self.leave(Exit::Trap);
        };
        let from = self.pointer(pointer, total, true)?;
        if total <= size {
            return Ok(());
        }
        let to = self.reg()?;
        self.mov(to, from)?;
        let by = self.constant(size)?;
        self.add(to, by)?;
        self.free(by);
        // No wider than the copy is apart from what it copies.
        let width = match size {
            8.. => S64,
            4.. => S32,
            2.. => S16,
            _ => S8,
        };
        self.move_bytes(from, to, total - size, width, false)
    }

    /// `trap.char`: unless `index` is `end`, the byte there starts a
    /// character.
    fn trap_char(&mut self, pointer: u32, index: u32, end: u32) -> Result<(), CompileError> {
        let at = self.read(pointer)?;
        let offset = self.read(index)?;
        let end = self.read(end)?;
        let done = self.masm.get_label()?;
        self.jump_if(Eq, offset, end, done)?;
        self.add(at, offset)?;
        let at = self.check(at, 1, false)?;
        let from = self.masm.address_at_reg(at, 0)?;
        let byte = self.reg()?;
        self.masm.load(from, Self::to(byte), S8)?;
        self.extend(byte, Int::U8)?;
        // A continuation byte is `10xxxxxx`.
        let mask = self.constant(0xC0)?;
        self.and(byte, mask)?;
        let continuation = self.constant(0x80)?;
        self.trap_if(Eq, byte, continuation)?;
        self.masm.bind(done)?;
        Ok(())
    }

    /// Where the strong count of the `rc` value at `value` is.
    fn strong(&mut self, value: Reg) -> Result<Reg, CompileError> {
        let at = self.reg()?;
        self.mov(at, value)?;
        let header = self.constant(self.options.rc_header)?;
        self.sub(at, header)?;
        self.free(header);
        self.check(at, 8, true)
    }

    /// One more owner of the `rc` value at the address in `value`.
    fn count_up(&mut self, value: Reg) -> Result<(), CompileError> {
        let at = self.strong(value)?;
        let count = self.load_at(at, 0, S64)?;
        let max = self.constant(u64::MAX)?;
        self.trap_if(Eq, count, max)?;
        let one = self.constant(1)?;
        self.add(count, one)?;
        self.store_at(at, 0, count, S64)
    }

    fn retain(&mut self, pointer: u32) -> Result<(), CompileError> {
        let value = self.read(pointer)?;
        self.count_up(value)
    }

    fn release(&mut self, dst: u32, pointer: u32) -> Result<(), CompileError> {
        let value = self.read(pointer)?;
        let at = self.strong(value)?;
        let count = self.load_at(at, 0, S64)?;
        let zero = self.constant(0)?;
        self.trap_if(Eq, count, zero)?;
        let one = self.constant(1)?;
        self.sub(count, one)?;
        self.store_at(at, 0, count, S64)?;
        self.set_if(Eq, count, zero)?;
        self.write(dst, count)
    }

    /// Goes to `done` unless `value` is a big integer whose owners are
    /// counted: not zero, not a small one, which is odd, and not a literal's
    /// block in the data.
    fn unless_counted(&mut self, value: Reg, done: MachLabel) -> Result<(), CompileError> {
        let zero = self.constant(0)?;
        self.jump_if(Eq, value, zero, done)?;
        let small = self.reg()?;
        self.mov(small, value)?;
        let one = self.constant(1)?;
        self.and(small, one)?;
        self.jump_if(Ne, small, zero, done)?;
        // In the data: `LENGTH` bytes of it from there.
        let within = self.reg()?;
        self.mov(within, value)?;
        let data = self.field(offset_of!(Context, data_start))?;
        self.sub(within, data)?;
        let last = self.field(offset_of!(Context, data_len))?;
        let length = self.constant(8)?;
        let outside = self.masm.get_label()?;
        self.jump_if(LtU, last, length, outside)?;
        self.sub(last, length)?;
        self.jump_if(IntCmpKind::LeU, within, last, done)?;
        self.masm.bind(outside)?;
        for reg in [zero, small, one, within, data, last, length] {
            self.free(reg);
        }
        Ok(())
    }

    fn int_retain(&mut self, register: u32) -> Result<(), CompileError> {
        let value = self.read(register)?;
        let done = self.masm.get_label()?;
        self.unless_counted(value, done)?;
        self.count_up(value)?;
        self.masm.bind(done)?;
        Ok(())
    }

    /// `int.release`, but for the last owner, whose block the interpreter
    /// frees.
    fn int_release(&mut self, register: u32) -> Result<(), CompileError> {
        let value = self.read(register)?;
        let done = self.masm.get_label()?;
        self.unless_counted(value, done)?;
        let out = self.exit(Exit::Unsupported)?;
        let at = self.strong(value)?;
        let count = self.load_at(at, 0, S64)?;
        let one = self.constant(1)?;
        self.jump_if(IntCmpKind::LeU, count, one, out)?;
        self.sub(count, one)?;
        self.store_at(at, 0, count, S64)?;
        self.masm.bind(done)?;
        Ok(())
    }

    fn load(&mut self, insn: &Insn, int: Int) -> Result<(), CompileError> {
        let bytes = u64::from(int.bits() / 8);
        let at = self.address(index(insn, 1), insn.operand(2), bytes, false)?;
        let from = self.masm.address_at_reg(at, 0)?;
        let value = self.reg()?;
        self.masm.load(from, Self::to(value), int.size)?;
        self.extend(value, int)?;
        self.write(index(insn, 0), value)
    }

    fn store(&mut self, insn: &Insn, size: OperandSize) -> Result<(), CompileError> {
        let bytes = u64::from(Int::unsigned(size).bits() / 8);
        let at = self.address(index(insn, 0), insn.operand(1), bytes, true)?;
        let value = self.read(index(insn, 2))?;
        let to = self.masm.address_at_reg(at, 0)?;
        self.masm.store(RegImm::reg(value), to, size)?;
        Ok(())
    }
}
