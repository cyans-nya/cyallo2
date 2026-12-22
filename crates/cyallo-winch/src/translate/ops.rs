//! What each instruction becomes. An instruction reads its operands from
//! the frame, checks everything that could stop it, and only then writes:
//! one that leaves has changed nothing.

use std::mem::{offset_of, size_of};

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
                let base = self.field(offset_of!(Context, frame_area))?;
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
            | Op::ShadowDeadReg => Ok(()),
            // The interpreter runs these.
            Op::MemCopy
            | Op::MemFill
            | Op::HeapAlloc
            | Op::HeapFree
            | Op::HeapResize
            | Op::GcAlloc
            | Op::GcBarrier
            | Op::GcPin
            | Op::GcUnpin
            | Op::GcRootNew
            | Op::GcRootGet
            | Op::GcRootFree
            | Op::RcRetain
            | Op::RcRelease
            | Op::IntRetain
            | Op::IntRelease
            | Op::TrapChar
            | Op::MathRemF32
            | Op::MathRemF64
            | Op::BrCallDyn
            | Op::BrCallIntr
            | Op::BrCallRt => self.leave(Exit::Unsupported),
        }
    }

    /// The label of the instruction at `offset`, as a jump names it.
    fn target(&mut self, offset: i64) -> Result<cranelift_codegen::MachLabel, CompileError> {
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
        let depth = self.field(offset_of!(Context, depth))?;
        let max = self.field(offset_of!(Context, max_depth))?;
        self.jump_if(IntCmpKind::GeU, depth, max, out)?;
        self.free(max);

        // And for its area.
        let area = self.field(offset_of!(Context, area_end))?;
        let round = self.constant(u64::from(AREA_ALIGN) - 1)?;
        self.add(area, round)?;
        self.free(round);
        let mask = self.constant(!(u64::from(AREA_ALIGN) - 1))?;
        self.and(area, mask)?;
        self.free(mask);
        if callee.area > 0 {
            let area_end = self.constant(u64::from(callee.area))?;
            self.add(area_end, area)?;
            let len = self.field(offset_of!(Context, block_len))?;
            self.jump_if(GtU, area_end, len, out)?;
            self.free(area_end);
            self.free(len);
        }

        self.charge(callee_index, callee, callee.code.len() as u64)?;

        // The caller's record, then the callee's frame.
        let record = self.record(depth)?;
        let function = self.constant(u64::from(self.source.function))?;
        self.store_at(
            record,
            offset_of!(CallFrame, function) as u32,
            function,
            S32,
        )?;
        self.free(function);
        let ret = self.constant((insn.offset + insn.size) as u64)?;
        self.store_at(record, offset_of!(CallFrame, ret) as u32, ret, S64)?;
        self.free(ret);
        let base = self.reg()?;
        self.mov(base, self.registers)?;
        let start = self.field(offset_of!(Context, stack_start))?;
        self.sub(base, start)?;
        self.free(start);
        self.masm
            .shift_ir(Self::to(base), Imm::i64(3), base, ShiftKind::ShrU, S64)?;
        self.store_at(record, offset_of!(CallFrame, base) as u32, base, S64)?;
        self.free(base);
        let caller_area = self.field(offset_of!(Context, area_base))?;
        self.store_at(record, offset_of!(CallFrame, area) as u32, caller_area, S64)?;
        self.free(caller_area);
        self.free(record);

        let one = self.constant(1)?;
        self.add(depth, one)?;
        self.free(one);
        self.set_field(offset_of!(Context, depth), depth)?;
        self.set_field(offset_of!(Context, registers), window)?;
        self.set_field(offset_of!(Context, area_base), area)?;
        for (at, value) in [
            (offset_of!(Context, entry), 0),
            (offset_of!(Context, function), u64::from(callee_index)),
        ] {
            let value = self.constant(value)?;
            self.set_field(at, value)?;
            self.free(value);
        }
        self.count(offset_of!(Context, calls))?;
        self.masm.jmp_reg(target)?;
        Ok(())
    }

    /// A return, natively if the caller waiting has native code: the
    /// interpreter's `leave`, then a jump.
    fn ret(&mut self) -> Result<(), CompileError> {
        let out = self.exit(Exit::Return)?;
        let depth = self.field(offset_of!(Context, depth))?;
        let zero = self.constant(0)?;
        self.jump_if(Eq, depth, zero, out)?;
        let one = self.constant(1)?;
        self.sub(depth, one)?;
        self.free(one);
        let record = self.record(depth)?;
        let caller = self.load_at(record, offset_of!(CallFrame, function) as u32, S32)?;
        let table = self.field(offset_of!(Context, functions))?;
        let eight = self.constant(8)?;
        let slot = self.reg()?;
        self.mov(slot, caller)?;
        self.times(slot, eight)?;
        self.free(eight);
        self.add(table, slot)?;
        self.free(slot);
        let target = self.load_at(table, 0, S64)?;
        self.free(table);
        self.jump_if(Eq, target, zero, out)?;
        self.free(zero);

        self.set_field(offset_of!(Context, function), caller)?;
        self.free(caller);
        let entry = self.load_at(record, offset_of!(CallFrame, ret) as u32, S64)?;
        self.set_field(offset_of!(Context, entry), entry)?;
        self.free(entry);
        let base = self.load_at(record, offset_of!(CallFrame, base) as u32, S64)?;
        self.masm
            .shift_ir(Self::to(base), Imm::i64(3), base, ShiftKind::Shl, S64)?;
        let start = self.field(offset_of!(Context, stack_start))?;
        self.add(base, start)?;
        self.set_field(offset_of!(Context, registers), base)?;
        self.free(base);
        self.free(start);
        let area = self.load_at(record, offset_of!(CallFrame, area) as u32, S64)?;
        self.set_field(offset_of!(Context, area_base), area)?;
        self.set_field(offset_of!(Context, depth), depth)?;
        self.masm.jmp_reg(target)?;
        Ok(())
    }

    /// The address of the frame record `depth` records in.
    fn record(&mut self, depth: Reg) -> Result<Reg, CompileError> {
        let record = self.reg()?;
        self.mov(record, depth)?;
        let size = self.constant(size_of::<CallFrame>() as u64)?;
        self.times(record, size)?;
        self.free(size);
        let frames = self.field(offset_of!(Context, frames))?;
        self.add(record, frames)?;
        self.free(frames);
        Ok(record)
    }

    /// The `size` bytes at `base + offset`, zero-extended.
    fn load_at(&mut self, base: Reg, offset: u32, size: OperandSize) -> Result<Reg, CompileError> {
        let from = self.masm.address_at_reg(base, offset)?;
        let reg = self.reg()?;
        self.masm.load(from, Self::to(reg), size)?;
        Ok(reg)
    }

    fn store_at(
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

    fn sub(&mut self, from: Reg, value: Reg) -> Result<(), CompileError> {
        self.masm
            .sub(Self::to(from), from, RegImm::reg(value), S64)?;
        Ok(())
    }

    fn and(&mut self, to: Reg, value: Reg) -> Result<(), CompileError> {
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
        let end = self.field(offset_of!(Context, area_end))?;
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
