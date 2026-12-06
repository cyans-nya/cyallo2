//! Checking bytecode once, when it is loaded, so the interpreter can read
//! operands without checking them (Q39.11): every opcode is known, every
//! register is in the frame, every index is in its table, every jump lands
//! on an instruction, every call's frame window fits, and no instruction
//! runs off the end.

use std::fmt;

use crate::decode::{DecodeError, Insn, instructions};
use crate::module::{Function, Module, TrapCode};
use crate::op::{Op, OperandKind};

/// A problem the verifier found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifyError {
    /// The function's index.
    pub function: u32,
    /// The instruction's offset.
    pub offset: u32,
    /// What is wrong.
    pub kind: VerifyErrorKind,
}

/// What the verifier found wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyErrorKind {
    /// The bytes aren't an instruction.
    Decode(DecodeError),
    /// A register beyond the frame.
    Register,
    /// A constant-pool index beyond the pool.
    Constant,
    /// A function index beyond the module.
    Function,
    /// An intrinsic index beyond the module's list.
    Intrinsic,
    /// A runtime routine's index beyond the module's list.
    Runtime,
    /// A switch-table index beyond the tables.
    Table,
    /// A trap code that names nothing.
    TrapCode,
    /// A jump that lands inside an instruction or outside the code.
    Target,
    /// A `br.loop` that doesn't jump back.
    LoopForward,
    /// A call whose callee's results and parameters run past the frame.
    CallWindow,
    /// The last instruction would go on past the end.
    FallsOff,
    /// The results and parameters take more registers than the frame has.
    Frame,
    /// A size, count or length that is negative.
    Negative,
    /// A vtable naming a function beyond the module; `function` is the
    /// vtable's index.
    Vtable,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "function {} at {:04}: ", self.function, self.offset)?;
        match self.kind {
            VerifyErrorKind::Decode(e) => write!(f, "{e}"),
            VerifyErrorKind::Register => f.write_str("a register beyond the frame"),
            VerifyErrorKind::Constant => f.write_str("a constant beyond the pool"),
            VerifyErrorKind::Function => f.write_str("a function beyond the module"),
            VerifyErrorKind::Intrinsic => f.write_str("an intrinsic beyond the module's list"),
            VerifyErrorKind::Runtime => f.write_str("a runtime routine beyond the module's list"),
            VerifyErrorKind::Table => f.write_str("a switch table that doesn't exist"),
            VerifyErrorKind::TrapCode => f.write_str("a trap code that names nothing"),
            VerifyErrorKind::Target => {
                f.write_str("a jump that lands inside an instruction or outside the code")
            }
            VerifyErrorKind::LoopForward => f.write_str("a `br.loop` that doesn't jump back"),
            VerifyErrorKind::CallWindow => {
                f.write_str("a call whose callee's results and parameters run past the frame")
            }
            VerifyErrorKind::FallsOff => f.write_str("the code runs off its end"),
            VerifyErrorKind::Frame => {
                f.write_str("the results and parameters take more registers than the frame has")
            }
            VerifyErrorKind::Negative => f.write_str("a size, count or length that is negative"),
            VerifyErrorKind::Vtable => f.write_str("a vtable naming a function beyond the module"),
        }
    }
}

/// Checks every function of `module`.
pub fn verify(module: &Module) -> Result<(), VerifyError> {
    for (index, vtable) in module.vtables.iter().enumerate() {
        if vtable.iter().any(|&f| f as usize >= module.functions.len()) {
            return Err(VerifyError {
                function: u32::try_from(index).unwrap_or(u32::MAX),
                offset: 0,
                kind: VerifyErrorKind::Vtable,
            });
        }
    }
    for (index, function) in module.functions.iter().enumerate() {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        verify_function(module, index, function)?;
    }
    Ok(())
}

fn verify_function(module: &Module, index: u32, function: &Function) -> Result<(), VerifyError> {
    let fail = |offset: usize, kind| VerifyError {
        function: index,
        offset: u32::try_from(offset).unwrap_or(u32::MAX),
        kind,
    };
    if u64::from(function.returns) + u64::from(function.params) > u64::from(function.registers) {
        return Err(fail(0, VerifyErrorKind::Frame));
    }
    let mut insns = Vec::new();
    for insn in instructions(&function.code) {
        let insn = insn.map_err(|e| {
            let at = insns.last().map_or(0, |i: &Insn| i.offset + i.size);
            fail(at, VerifyErrorKind::Decode(e))
        })?;
        insns.push(insn);
    }
    let starts: std::collections::HashSet<i64> = insns
        .iter()
        .map(|i| i64::try_from(i.offset).unwrap_or(i64::MAX))
        .collect();
    let lands = |target: i64| starts.contains(&target);
    for insn in &insns {
        for (slot, &kind) in insn.op.operands().iter().enumerate() {
            let value = insn.operand(slot);
            let ok = match kind {
                OperandKind::Reg => value < i64::from(function.registers),
                OperandKind::Imm => true,
                OperandKind::Const => value < len(function.constants.len()),
                OperandKind::Func => value < len(module.functions.len()),
                OperandKind::Intrinsic => value < len(module.intrinsics.len()),
                OperandKind::Runtime => value < len(module.runtime.len()),
                OperandKind::Table => value < len(function.tables.len()),
                OperandKind::Trap => u32::try_from(value)
                    .ok()
                    .and_then(TrapCode::from_value)
                    .is_some(),
                OperandKind::Target => lands(insn.target(slot)),
            };
            if !ok {
                let error = match kind {
                    OperandKind::Reg => VerifyErrorKind::Register,
                    OperandKind::Imm | OperandKind::Target => VerifyErrorKind::Target,
                    OperandKind::Const => VerifyErrorKind::Constant,
                    OperandKind::Func => VerifyErrorKind::Function,
                    OperandKind::Intrinsic => VerifyErrorKind::Intrinsic,
                    OperandKind::Runtime => VerifyErrorKind::Runtime,
                    OperandKind::Table => VerifyErrorKind::Table,
                    OperandKind::Trap => VerifyErrorKind::TrapCode,
                };
                return Err(fail(insn.offset, error));
            }
        }
        match insn.op {
            Op::BrLoop if insn.operand(0) > 0 => {
                return Err(fail(insn.offset, VerifyErrorKind::LoopForward));
            }
            Op::BrCall => {
                let callee = &module.functions[insn.operand(0) as usize];
                let end = insn.operand(1) + i64::from(callee.returns) + i64::from(callee.params);
                if end > i64::from(function.registers) {
                    return Err(fail(insn.offset, VerifyErrorKind::CallWindow));
                }
            }
            Op::BrCallDyn => {
                let (slot, window, width) = (insn.operand(1), insn.operand(2), insn.operand(3));
                if slot < 0 || width < 0 {
                    return Err(fail(insn.offset, VerifyErrorKind::Negative));
                }
                if window + width > i64::from(function.registers) {
                    return Err(fail(insn.offset, VerifyErrorKind::CallWindow));
                }
            }
            Op::MemCopy | Op::MemFill | Op::AddrElemN | Op::AddrElem | Op::AddrStep => {
                // Their immediates are sizes, counts and lengths.
                let negative = insn
                    .op
                    .operands()
                    .iter()
                    .enumerate()
                    .any(|(slot, &kind)| kind == OperandKind::Imm && insn.operand(slot) < 0);
                if negative {
                    return Err(fail(insn.offset, VerifyErrorKind::Negative));
                }
            }
            Op::BrCase => {
                let table = &function.tables[insn.operand(1) as usize];
                let targets = table
                    .cases
                    .iter()
                    .map(|&(_, to)| to)
                    .chain(std::iter::once(table.otherwise));
                for to in targets {
                    if !lands(i64::from(to)) {
                        return Err(fail(insn.offset, VerifyErrorKind::Target));
                    }
                }
            }
            _ => {}
        }
    }
    match insns.last() {
        Some(last) if last.op.ends_block() => Ok(()),
        Some(last) => Err(fail(last.offset, VerifyErrorKind::FallsOff)),
        None => Err(fail(0, VerifyErrorKind::FallsOff)),
    }
}

/// A length as the `i64` operands are compared with.
fn len(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
