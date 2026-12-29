//! Checking bytecode once, when it is loaded, so the interpreter can read
//! operands without checking them (Q39.11): every opcode is known, every
//! register is in the frame, every index is in its table, every jump lands
//! on an instruction, every call's frame window fits, and no instruction
//! runs off the end; every `addr.data` is in the data, and every stack map
//! traces slots in the frame.

use std::fmt;

use crate::decode::{DecodeError, Insn, instructions};
use crate::liveness::is_safepoint;
use crate::module::{Function, Module, Owned, SLOT_BYTES, Trace, TrapCode};
use crate::op::{BorrowMode, Op, OperandKind};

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
    /// An `addr.data` beyond the module's data.
    Data,
    /// A stack map tracing a slot beyond the frame, or a call's map that
    /// isn't after a call, in order.
    StackMap,
    /// A shadow instruction naming a mode that doesn't exist, or registers
    /// beyond the frame.
    Shadow,
    /// A list of owned memory naming one beyond the module's, or a vtable
    /// with none for its captures.
    Owned,
    /// A `gc.alloc` or `gc.resize` naming a `gc` type beyond the module's,
    /// or one that is, or isn't, a run; or a `gc` type tracing a slot beyond its payload; for the latter, `function` is
    /// the type's index.
    GcType,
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
            VerifyErrorKind::Data => f.write_str("an `addr.data` beyond the module's data"),
            VerifyErrorKind::StackMap => {
                f.write_str("a stack map tracing a slot beyond the frame, or not after a call")
            }
            VerifyErrorKind::Shadow => {
                f.write_str("a shadow instruction with a bad mode, size or registers")
            }
            VerifyErrorKind::Owned => f.write_str("a list of owned memory that doesn't exist"),
            VerifyErrorKind::GcType => {
                f.write_str("a `gc` type beyond the module's, or tracing beyond its payload")
            }
        }
    }
}

/// Checks every function of `module`.
pub fn verify(module: &Module) -> Result<(), VerifyError> {
    for (index, vtable) in module.vtables.iter().enumerate() {
        if vtable.iter().any(|&f| f as usize >= module.functions.len()) {
            return Err(VerifyError {
                function: cyallo_lexer::error::to_offset(index),
                offset: 0,
                kind: VerifyErrorKind::Vtable,
            });
        }
    }
    let list = |at: u32| module.owned.get(at as usize);
    let lists_exist = module.captures.iter().all(|&at| list(at).is_some())
        && module.owned.iter().all(|traces| {
            let mut ok = true;
            each_owned(traces, &mut |owned| {
                ok &= owned.list().is_none_or(|at| list(at).is_some())
            });
            ok
        });
    if !lists_exist || module.captures.len() != module.vtables.len() {
        return Err(VerifyError {
            function: 0,
            offset: 0,
            kind: VerifyErrorKind::Owned,
        });
    }
    for (index, ty) in module.gc_types.iter().enumerate() {
        let within = |traces: &[Trace]| {
            Trace::span(traces, SLOT_BYTES).is_some_and(|end| end <= u64::from(ty.size))
        };
        // A payload of no bytes would start where the next block does, and
        // be taken for it.
        if ty.size == 0 || !within(&ty.traces) || !list(ty.owned).is_some_and(|owned| within(owned))
        {
            return Err(VerifyError {
                function: cyallo_lexer::error::to_offset(index),
                offset: 0,
                kind: VerifyErrorKind::GcType,
            });
        }
    }
    for (index, function) in module.functions.iter().enumerate() {
        let index = cyallo_lexer::error::to_offset(index);
        verify_function(module, index, function)?;
    }
    Ok(())
}

/// Hands `f` each thing `traces` say is owned.
fn each_owned(traces: &[Trace], f: &mut impl FnMut(Owned)) {
    for trace in traces {
        match trace {
            Trace::Owned(_, owned) => f(*owned),
            Trace::Addr(_) | Trace::Weak(_) => {}
            Trace::Case { items, .. }
            | Trace::Within { items, .. }
            | Trace::Repeat { items, .. } => each_owned(items, f),
        }
    }
}

fn verify_function(module: &Module, index: u32, function: &Function) -> Result<(), VerifyError> {
    let fail = |offset: usize, kind| VerifyError {
        function: index,
        offset: cyallo_lexer::error::to_offset(offset),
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
                // Where a callee's frame starts, which is the end of this
                // one if the callee takes and gives nothing. That it fits
                // is checked below.
                OperandKind::Reg if call_window(insn) == Some(value) => {
                    value <= i64::from(function.registers)
                }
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
            Op::AddrData if !(0..=len(module.data.len())).contains(&insn.operand(1)) => {
                return Err(fail(insn.offset, VerifyErrorKind::Data));
            }
            Op::GcAlloc | Op::GcResize => {
                let run = insn.op == Op::GcResize;
                let ty = usize::try_from(insn.operand(if run { 2 } else { 1 }));
                let ty = ty.ok().and_then(|ty| module.gc_types.get(ty));
                if ty.is_none_or(|ty| ty.run != run) {
                    return Err(fail(insn.offset, VerifyErrorKind::GcType));
                }
            }
            Op::GcBarrier => {
                let ty = usize::try_from(insn.operand(1));
                let ty = ty.ok().and_then(|ty| module.gc_types.get(ty));
                if ty.is_none_or(|ty| ty.run) {
                    return Err(fail(insn.offset, VerifyErrorKind::GcType));
                }
            }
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
            Op::MemCopy
            | Op::MemFill
            | Op::AddrElemN
            | Op::AddrElem
            | Op::AddrStep
            | Op::HeapAlloc => {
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
            Op::ShadowBorrow | Op::ShadowBorrowN => {
                let slots = insn.op.operands().len();
                let bad_mode = BorrowMode::from_value(insn.operand(slots - 1)).is_none();
                // The size, or the stride, can't be negative.
                if bad_mode || insn.operand(slots - 2) < 0 {
                    return Err(fail(insn.offset, VerifyErrorKind::Shadow));
                }
            }
            Op::ShadowMove | Op::ShadowDead if insn.operand(2) < 0 => {
                return Err(fail(insn.offset, VerifyErrorKind::Shadow));
            }
            Op::ShadowMoveReg | Op::ShadowDeadReg => {
                let end = insn.operand(0) + insn.operand(1);
                if insn.operand(1) < 0 || end > i64::from(function.registers) {
                    return Err(fail(insn.offset, VerifyErrorKind::Shadow));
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
        Some(last) if last.op.ends_block() => {}
        Some(last) => return Err(fail(last.offset, VerifyErrorKind::FallsOff)),
        None => return Err(fail(0, VerifyErrorKind::FallsOff)),
    }
    verify_stack_maps(function, &insns).map_err(|offset| fail(offset, VerifyErrorKind::StackMap))
}

/// Checks that `function`'s stack maps trace only slots in its frame, the
/// registers below every call window included, and that each site follows
/// a call or `gc.alloc`, in order, and says what is live there; gives the offending offset if not. The
/// interpreter then moves a frame block by them without checking.
fn verify_stack_maps(function: &Function, insns: &[Insn]) -> Result<(), usize> {
    let maps = &function.stack_maps;
    let within = |traces: &[Trace], slot: u32, limit: u32| {
        Trace::span(traces, slot).is_some_and(|end| end <= u64::from(limit))
    };
    let window = insns
        .iter()
        .filter_map(call_window)
        .min()
        .and_then(|w| u32::try_from(w).ok())
        .unwrap_or(function.registers);
    if !within(&maps.registers, 1, window)
        || !within(&maps.area, SLOT_BYTES, function.area)
        || !within(&maps.result, SLOT_BYTES, function.indirect_result)
        || maps.live.len() != maps.sites.len() * maps.words()
    {
        return Err(0);
    }
    let mut last = None;
    for map in &maps.sites {
        let after_site = insns
            .iter()
            .any(|insn| is_safepoint(insn.op) && insn.offset + insn.size == map.offset as usize);
        if !after_site || last >= Some(map.offset) || !within(&map.area, SLOT_BYTES, function.area)
        {
            return Err(map.offset as usize);
        }
        last = Some(map.offset);
    }
    Ok(())
}

/// The register the callee's frame starts at, for a call.
fn call_window(insn: &Insn) -> Option<i64> {
    match insn.op {
        Op::BrCall => Some(insn.operand(1)),
        Op::BrCallDyn => Some(insn.operand(2)),
        _ => None,
    }
}

/// A length as the `i64` operands are compared with.
fn len(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
