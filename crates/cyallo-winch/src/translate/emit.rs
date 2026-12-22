//! The translator: the instruction loop, and what the instructions are
//! built from.

use std::mem::offset_of;

use cranelift_codegen::{MachLabel, Writable};
use cyallo_bytecode::decode::{Insn, instructions};
use cyallo_bytecode::{Function, Op};
use smallvec::SmallVec;
use wasmtime_environ::WasmValType;

use super::{Code, CompileError, Context, Exit, Host, Options, Source, Stub};
use crate::codegen::{CodeGenContext, Emission};
use crate::isa::reg::{Reg, RegClass, writable};
use crate::masm::{IntCmpKind, MacroAssembler, OperandSize, RegImm};
use crate::stack::{TypedReg, Val};

/// The bytes a register of a frame takes.
const SLOT: u32 = 8;

/// The most registers one instruction holds at once.
const LIVE: usize = 12;

/// The native code of the source's function.
pub(super) fn translate<M: MacroAssembler>(
    host: Host<'_, M>,
    source: Source<'_>,
    options: Options,
    labels: &mut Vec<Option<MachLabel>>,
    stubs: &mut Vec<Stub>,
    entries: &mut Vec<u32>,
) -> Result<Code, CompileError> {
    let Host {
        mut masm,
        mut context,
        vmctx,
        argument,
        registers,
    } = host;
    let body = source.body;
    labels.clear();
    labels.resize(body.code.len(), None);
    stubs.clear();
    entries.clear();
    for insn in instructions(&body.code) {
        let insn = insn.map_err(CompileError::Decode)?;
        labels[insn.offset] = Some(masm.get_label()?);
        // A verified offset is within the code, which is short, so it fits.
        match insn.op {
            Op::BrLoop => entries.push(insn.target(0) as u32),
            // Where the interpreter may come back: after a call it returns
            // from, and after an instruction it runs for native code.
            op if goes_on_after(op) => entries.push((insn.offset + insn.size) as u32),
            _ => {}
        }
    }
    entries.sort_unstable();
    entries.dedup();

    // The machine frame is the same in every function, so that native code
    // can jump from one into another.
    masm.frame_setup()?;
    masm.mov(writable!(vmctx), RegImm::reg(argument), OperandSize::S64)?;
    // Held until the function ends.
    let registers = context.reg(registers, &mut masm)?;
    let exit = masm.get_label()?;
    let from_rust = masm.get_label()?;
    masm.jmp(from_rust)?;
    // A native call comes in here, with the frame register set. The move
    // does nothing; it keeps the address apart from the first instruction,
    // which the assembler may rearrange if it is a jump.
    let called = masm.current_code_offset()? as usize;
    masm.mov(
        writable!(registers),
        RegImm::reg(registers),
        OperandSize::S64,
    )?;
    let mut t = Translator {
        masm,
        context,
        source,
        body,
        options,
        vmctx,
        registers,
        labels,
        stubs,
        live: SmallVec::new(),
        offset: 0,
    };

    for insn in instructions(&body.code) {
        let insn: Insn = insn.map_err(CompileError::Decode)?;
        t.offset = insn.offset;
        let label = t.label(insn.offset)?;
        t.masm.bind(label)?;
        t.instruction(&insn)?;
        t.free_all();
    }

    t.masm.bind(from_rust)?;
    t.enter(entries, exit)?;

    let offset_at = offset_of!(Context, exit_offset);
    let reason_at = offset_of!(Context, exit_reason);
    for i in 0..t.stubs.len() {
        let Stub { label, offset, why } = t.stubs[i];
        t.masm.bind(label)?;
        // Offsets are below `MAX_CODE_BYTES`, so they fit.
        t.set_field32(offset_at, offset as i32)?;
        t.set_field32(reason_at, why as i32)?;
        t.masm.jmp(exit)?;
    }
    t.masm.bind(exit)?;
    // A native call or return changes the frame only in its register.
    let at = t
        .masm
        .address_at_reg(t.vmctx, offset_of!(Context, registers) as u32)?;
    t.masm
        .store(RegImm::reg(t.registers), at, OperandSize::S64)?;
    t.masm.frame_restore(0)?;

    let buffer = t.masm.finalize(None)?;
    if !buffer.relocs().is_empty() {
        return Err(CompileError::Relocation);
    }
    Code::new(buffer.data(), Box::from(entries.as_slice()), called)
}

/// True for a call, and for an instruction that isn't translated, after
/// which native code may be entered again.
fn goes_on_after(op: Op) -> bool {
    matches!(
        op,
        Op::BrCall
            | Op::BrCallDyn
            | Op::BrCallIntr
            | Op::BrCallRt
            | Op::MemCopy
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
    )
}

/// The state of one function's translation.
pub(super) struct Translator<'a, 'f, M> {
    pub(super) masm: M,
    pub(super) context: CodeGenContext<'a, Emission>,
    pub(super) source: Source<'f>,
    pub(super) body: &'f Function,
    pub(super) options: Options,
    vmctx: Reg,
    /// The register holding the frame's register 0.
    pub(super) registers: Reg,
    labels: &'f [Option<MachLabel>],
    stubs: &'f mut Vec<Stub>,
    /// The registers the instruction being translated holds, not those it
    /// has pushed on the value stack.
    live: SmallVec<[Reg; LIVE]>,
    /// The offset of the instruction being translated.
    pub(super) offset: usize,
}

impl<M: MacroAssembler> Translator<'_, '_, M> {
    /// The way in from Rust: takes the frame the context describes and goes
    /// to where it says.
    fn enter(&mut self, entries: &[u32], exit: MachLabel) -> Result<(), CompileError> {
        let from = self.field(offset_of!(Context, registers))?;
        self.mov(self.registers, from)?;
        self.free_all();

        let wanted = self.field(offset_of!(Context, entry))?;
        for &entry in entries.iter().filter(|&&entry| entry != 0) {
            let at = self.constant(u64::from(entry))?;
            let to = self.label(entry as usize)?;
            self.jump_if(IntCmpKind::Eq, wanted, at, to)?;
            self.free(at);
        }
        let zero = self.constant(0)?;
        let first = self.label(0)?;
        self.jump_if(IntCmpKind::Eq, wanted, zero, first)?;
        // Nowhere it can start: the interpreter goes on there.
        self.store32(offset_of!(Context, exit_offset), wanted)?;
        self.set_field32(offset_of!(Context, exit_reason), Exit::Unsupported as i32)?;
        self.masm.jmp(exit)?;
        self.free_all();
        Ok(())
    }

    /// The label of the instruction at `offset`.
    pub(super) fn label(&self, offset: usize) -> Result<MachLabel, CompileError> {
        self.labels
            .get(offset)
            .copied()
            .flatten()
            .ok_or(CompileError::BadTarget(self.offset))
    }

    /// A free integer register, held until the instruction ends.
    pub(super) fn reg(&mut self) -> Result<Reg, CompileError> {
        let reg = self.context.reg_for_class(RegClass::Int, &mut self.masm)?;
        self.live.push(reg);
        Ok(reg)
    }

    /// A free float register, held until the instruction ends.
    pub(super) fn float_reg(&mut self) -> Result<Reg, CompileError> {
        let reg = self
            .context
            .reg_for_class(RegClass::Float, &mut self.masm)?;
        self.live.push(reg);
        Ok(reg)
    }

    /// Frees `reg` before the instruction ends.
    pub(super) fn free(&mut self, reg: Reg) {
        if let Some(i) = self.live.iter().position(|&r| r == reg) {
            self.live.swap_remove(i);
            self.context.free_reg(reg);
        }
    }

    /// Frees every register the instruction holds. An operation of the
    /// code generation context may want particular ones, so this comes
    /// before its operands are pushed.
    pub(super) fn free_all(&mut self) {
        while let Some(reg) = self.live.pop() {
            self.context.free_reg(reg);
        }
    }

    /// Moves `reg` to the value stack, as an operand of an operation of the
    /// code generation context.
    pub(super) fn push(&mut self, value: TypedReg) {
        if let Some(i) = self.live.iter().position(|&r| r == value.reg) {
            self.live.swap_remove(i);
        }
        self.context.stack.push(Val::Reg(value));
    }

    /// Takes the value stack's top into a register.
    pub(super) fn pop(&mut self) -> Result<Reg, CompileError> {
        let value = self.context.pop_to_reg(&mut self.masm, None)?;
        self.live.push(value.reg);
        Ok(value.reg)
    }

    /// Takes the low and high halves a wide multiplication left.
    pub(super) fn pop_pair(&mut self) -> Result<(Reg, Reg), CompileError> {
        let high = self.pop()?;
        let low = self.pop()?;
        Ok((low, high))
    }

    /// Pushes `reg` as a 64-bit integer.
    pub(super) fn push_int(&mut self, reg: Reg) {
        self.push(TypedReg::new(WasmValType::I64, reg));
    }

    /// Where `reg` is written.
    pub(super) fn to(reg: Reg) -> Writable<Reg> {
        writable!(reg)
    }

    /// `dst = src`.
    pub(super) fn mov(&mut self, dst: Reg, src: Reg) -> Result<(), CompileError> {
        self.masm
            .mov(writable!(dst), RegImm::reg(src), OperandSize::S64)?;
        Ok(())
    }

    /// A register holding `value`.
    pub(super) fn constant(&mut self, value: u64) -> Result<Reg, CompileError> {
        let reg = self.reg()?;
        self.masm
            .mov(writable!(reg), RegImm::i64(value as i64), OperandSize::S64)?;
        Ok(reg)
    }

    /// Where the frame's register `slot` is.
    fn slot(&self, slot: u32) -> Result<M::Address, CompileError> {
        Ok(self.masm.address_at_reg(self.registers, slot * SLOT)?)
    }

    /// The frame's register `slot`, in a register.
    pub(super) fn read(&mut self, slot: u32) -> Result<Reg, CompileError> {
        let at = self.slot(slot)?;
        let reg = self.reg()?;
        self.masm.load(at, writable!(reg), OperandSize::S64)?;
        Ok(reg)
    }

    /// The frame's register `slot` as a float of `size`, in a float
    /// register: an `f32` is the register's low half.
    pub(super) fn read_float(&mut self, slot: u32, size: OperandSize) -> Result<Reg, CompileError> {
        let at = self.slot(slot)?;
        let reg = self.float_reg()?;
        self.masm.load(at, writable!(reg), size)?;
        Ok(reg)
    }

    /// Sets the frame's register `slot` to what `reg` holds.
    pub(super) fn write(&mut self, slot: u32, reg: Reg) -> Result<(), CompileError> {
        let at = self.slot(slot)?;
        self.masm.store(RegImm::reg(reg), at, OperandSize::S64)?;
        Ok(())
    }

    /// Sets the frame's register `slot` to the float in `reg`, an `f32`
    /// zero-extended as a register holds it.
    pub(super) fn write_float(
        &mut self,
        slot: u32,
        reg: Reg,
        size: OperandSize,
    ) -> Result<(), CompileError> {
        let bits = self.reg()?;
        self.masm
            .reinterpret_float_as_int(writable!(bits), reg, size)?;
        self.write(slot, bits)
    }

    /// The 64-bit field of the [`Context`] at byte `at`, in a register.
    pub(super) fn field(&mut self, at: usize) -> Result<Reg, CompileError> {
        let from = self.masm.address_at_reg(self.vmctx, at as u32)?;
        let reg = self.reg()?;
        self.masm.load(from, writable!(reg), OperandSize::S64)?;
        Ok(reg)
    }

    /// Sets the 64-bit field of the [`Context`] at byte `at`.
    pub(super) fn set_field(&mut self, at: usize, reg: Reg) -> Result<(), CompileError> {
        let to = self.masm.address_at_reg(self.vmctx, at as u32)?;
        self.masm.store(RegImm::reg(reg), to, OperandSize::S64)?;
        Ok(())
    }

    /// Sets the 32-bit field of the [`Context`] at byte `at` to the low
    /// half of `reg`.
    fn store32(&mut self, at: usize, reg: Reg) -> Result<(), CompileError> {
        let to = self.masm.address_at_reg(self.vmctx, at as u32)?;
        self.masm.store(RegImm::reg(reg), to, OperandSize::S32)?;
        Ok(())
    }

    /// Sets the 32-bit field of the [`Context`] at byte `at`.
    fn set_field32(&mut self, at: usize, value: i32) -> Result<(), CompileError> {
        let to = self.masm.address_at_reg(self.vmctx, at as u32)?;
        self.masm.store(RegImm::i32(value), to, OperandSize::S32)?;
        Ok(())
    }

    /// A label that leaves native code before this instruction.
    pub(super) fn exit(&mut self, why: Exit) -> Result<MachLabel, CompileError> {
        let offset = self.offset;
        if let Some(stub) = self
            .stubs
            .last()
            .filter(|s| s.offset == offset && s.why as u32 == why as u32)
        {
            return Ok(stub.label);
        }
        let label = self.masm.get_label()?;
        self.stubs.push(Stub { label, offset, why });
        Ok(label)
    }

    /// Leaves native code before this instruction.
    pub(super) fn leave(&mut self, why: Exit) -> Result<(), CompileError> {
        let label = self.exit(why)?;
        self.masm.jmp(label)?;
        Ok(())
    }

    /// Jumps to `to` if `lhs kind rhs`, on all 64 bits.
    pub(super) fn jump_if(
        &mut self,
        kind: IntCmpKind,
        lhs: Reg,
        rhs: Reg,
        to: MachLabel,
    ) -> Result<(), CompileError> {
        self.masm
            .branch(kind, lhs, RegImm::reg(rhs), to, OperandSize::S64)?;
        Ok(())
    }

    /// Leaves before this instruction, which then traps, if
    /// `lhs kind rhs`.
    pub(super) fn trap_if(
        &mut self,
        kind: IntCmpKind,
        lhs: Reg,
        rhs: Reg,
    ) -> Result<(), CompileError> {
        let label = self.exit(Exit::Trap)?;
        self.jump_if(kind, lhs, rhs, label)
    }
}
