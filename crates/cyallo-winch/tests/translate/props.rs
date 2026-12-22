//! Property tests over random programs: a loop around instructions on a few
//! registers, so that operands alias, with forward branches, loads and
//! stores in and around the frame area, and an instruction that isn't
//! translated. Each runs natively on its own, and tiered up in the VM,
//! against the plain interpreter.

use cyallo_bytecode::decode::instructions;
use cyallo_bytecode::encode::Label;
use proptest::collection::vec;
use proptest::prelude::{Just, Strategy, any, prop_assert, prop_assert_eq, proptest};
use proptest::prop_oneof;
use proptest::sample::select;

use super::*;

/// The registers instructions work on.
const DATA: u32 = 8;
/// The words of the frame area, copied out into the registers after those.
const WORDS: u32 = 4;
/// The frame area's address, then the loop's counter, step and limit, then a
/// branch's condition.
const ADDRESS: u32 = DATA + WORDS;
const COUNTER: u32 = ADDRESS + 1;
const ONE: u32 = ADDRESS + 2;
const LIMIT: u32 = ADDRESS + 3;
const MORE: u32 = ADDRESS + 4;
/// Where the callee's frame starts.
const WINDOW: u32 = MORE + 1;

/// The callee's registers: its result, its two parameters, others to work
/// on, its area's address, then three for the operands of what works on
/// memory.
const CALLEE_REGISTERS: u32 = 11;
const CALLEE_ADDRESS: u32 = 7;
const CALLEE_TEMPS: u32 = CALLEE_ADDRESS + 1;
/// The same three of the first function.
const TEMPS: u32 = WINDOW + CALLEE_REGISTERS;
/// The bytes before a counted value at which its count is.
const HEADER: i64 = 16;

/// Operations on two registers that rarely trap.
const PLAIN: [Op; 33] = {
    use Op::*;
    [
        BitsAnd, BitsOr, BitsXor, BitsShrU64, BitsShrI64, BitsShlU64, BitsShlI32, CmpEq, CmpNe,
        CmpLtI64, CmpLeI64, CmpLtU64, CmpLeU64, CmpLtF64, CmpEqF32, MathAddF64, MathSubF64,
        MathMulF64, MathDivF64, MathAddF32, MathSubF32, MathMulF32, MathDivF32, MathAddU64,
        MathSubI64, MathAddI64, MathMulU32, MathAddU8, MathSubI16, BitsShlU8, BitsShrI8,
        BitsShrU16, MathRemF64,
    ]
};

/// Operations that trap on much of what they are given.
const TRAPPING: [Op; 8] = {
    use Op::*;
    [
        MathDivI64, MathRemI64, MathDivU32, MathRemI8, MathMulI64, MathSubU64, MathAddI8,
        MathMulU16,
    ]
};

const UNARY_OPS: [Op; 13] = {
    use Op::*;
    [
        MoveReg,
        BitsNotI64,
        BitsNotU32,
        ConvWrapI8,
        ConvWrapU16,
        ConvWrapI32,
        ConvI64F64,
        ConvU64F32,
        ConvF64I64,
        ConvF64U8,
        ConvF32F64,
        ConvF64F32,
        MathNegF64,
    ]
};

const LOADS: [Op; 7] = {
    use Op::*;
    [
        MemLoadI8, MemLoadU8, MemLoadI16, MemLoadU16, MemLoadI32, MemLoadU32, MemLoadI64,
    ]
};

const STORES: [Op; 4] = {
    use Op::*;
    [MemStoreI8, MemStoreI16, MemStoreI32, MemStoreI64]
};

#[derive(Clone, Debug)]
enum Insn {
    Binary(Op, u32, u32, u32),
    Unary(Op, u32, u32),
    Imm(u32, i64),
    Load(Op, u32, i64),
    Store(Op, i64, u32),
    /// Jumps over the next instructions if the register isn't zero.
    Skip(u32, usize),
    /// Calls the other function on two registers.
    Call(u32, u32, u32),
    /// Copies bytes from one place in the area to another: to, from, how
    /// many.
    Copy(i64, i64, i64),
    /// Repeats bytes of the area: where, how long, how often.
    Fill(i64, i64, i64),
    /// Checks that a character starts at an index of the area: index, end.
    TrapChar(i64, i64),
    /// Counts an owner more or fewer of a value whose count is a word of
    /// the area: which of the four operations, its result, the word.
    Count(Op, u32, i64),
}

/// What makes a register an operand of `op`, if `op` is of a narrow integer
/// type: bytecode keeps such a value sign- or zero-extended, and only that
/// is promised to run the same.
fn narrowing(op: Op) -> Option<Op> {
    use Op::*;
    Some(match op {
        MathAddI8 | MathSubI8 | MathMulI8 | MathDivI8 | MathRemI8 | MathNegI8 | BitsShlI8
        | BitsShrI8 => ConvWrapI8,
        MathAddI16 | MathSubI16 | MathMulI16 | MathDivI16 | MathRemI16 | MathNegI16
        | BitsShlI16 | BitsShrI16 => ConvWrapI16,
        MathAddI32 | MathSubI32 | MathMulI32 | MathDivI32 | MathRemI32 | MathNegI32
        | BitsShlI32 | BitsShrI32 => ConvWrapI32,
        MathAddU8 | MathSubU8 | MathMulU8 | MathDivU8 | MathRemU8 | BitsNotU8 | BitsShlU8
        | BitsShrU8 => ConvWrapU8,
        MathAddU16 | MathSubU16 | MathMulU16 | MathDivU16 | MathRemU16 | BitsNotU16
        | BitsShlU16 | BitsShrU16 => ConvWrapU16,
        MathAddU32 | MathSubU32 | MathMulU32 | MathDivU32 | MathRemU32 | BitsNotU32
        | BitsShlU32 | BitsShrU32 => ConvWrapU32,
        _ => return None,
    })
}

/// A register's value: mostly small, so that arithmetic doesn't trap at
/// once.
fn value() -> impl Strategy<Value = u64> {
    prop_oneof![
        6 => 0..100u64,
        1 => select(&[0, 1, u64::MAX, 1 << 63, i64::MAX as u64, 0x7F, 0x8000_0000][..]),
        1 => any::<u64>(),
    ]
}

fn instruction() -> impl Strategy<Value = Insn> {
    let reg = 0..DATA;
    // Mostly in the area, sometimes past it or before it.
    let offset = prop_oneof![8 => 0..i64::from(WORDS) * 8 - 7, 1 => -8..48i64];
    prop_oneof![
        12 => (select(&PLAIN[..]), reg.clone(), reg.clone(), reg.clone())
            .prop_map(|(op, d, a, b)| Insn::Binary(op, d, a, b)),
        1 => (select(&TRAPPING[..]), reg.clone(), reg.clone(), reg.clone())
            .prop_map(|(op, d, a, b)| Insn::Binary(op, d, a, b)),
        4 => (select(&UNARY_OPS[..]), reg.clone(), reg.clone())
            .prop_map(|(op, d, a)| Insn::Unary(op, d, a)),
        1 => (reg.clone(), -100..100i64).prop_map(|(d, v)| Insn::Imm(d, v)),
        3 => (select(&LOADS[..]), reg.clone(), offset.clone())
            .prop_map(|(op, d, at)| Insn::Load(op, d, at)),
        3 => (select(&STORES[..]), offset, reg.clone())
            .prop_map(|(op, at, s)| Insn::Store(op, at, s)),
        1 => (reg.clone(), 1..4usize).prop_map(|(r, n)| Insn::Skip(r, n)),
        2 => (reg.clone(), reg.clone(), reg.clone()).prop_map(|(d, a, b)| Insn::Call(d, a, b)),
        1 => (0..24i64, 0..24i64, 0..20i64).prop_map(|(to, from, n)| Insn::Copy(to, from, n)),
        1 => (0..16i64, 1..10i64, 0..5i64).prop_map(|(at, size, n)| Insn::Fill(at, size, n)),
        1 => (0..34i64, 0..34i64).prop_map(|(at, end)| Insn::TrapChar(at, end)),
        1 => (select(&[Op::RcRetain, Op::RcRelease, Op::IntRetain, Op::IntRelease][..]), reg, 0..4i64)
            .prop_map(|(op, d, word)| Insn::Count(op, d, word * 8)),
    ]
}

/// Assembles `body`, whose loads and stores go by the address in register
/// `address`, using the three registers from `temps` for operands.
fn emit(asm: &mut Assembler, body: &[Insn], address: u32, temps: u32) {
    let (a, b, c) = (temps, temps + 1, temps + 2);
    // The labels still to bind, and after which instruction.
    let mut pending: Vec<(usize, Label)> = Vec::new();
    for (at, insn) in body.iter().enumerate() {
        match *insn {
            Insn::Binary(op, d, a, b) => {
                if let Some(wrap) = narrowing(op) {
                    asm.emit(wrap, &[Reg(a), Reg(a)]);
                    asm.emit(wrap, &[Reg(b), Reg(b)]);
                }
                asm.emit(op, &[Reg(d), Reg(a), Reg(b)]);
            }
            Insn::Unary(op, d, a) => {
                if let Some(wrap) = narrowing(op) {
                    asm.emit(wrap, &[Reg(a), Reg(a)]);
                }
                asm.emit(op, &[Reg(d), Reg(a)]);
            }
            Insn::Imm(d, value) => asm.emit(Op::MoveImm, &[Reg(d), Imm(value)]),
            Insn::Load(op, d, offset) => {
                asm.emit(op, &[Reg(d), Reg(address), Imm(offset)]);
            }
            Insn::Store(op, offset, s) => {
                asm.emit(op, &[Reg(address), Imm(offset), Reg(s)]);
            }
            Insn::Skip(condition, over) => {
                let label = asm.label();
                asm.emit(Op::BrIf, &[Reg(condition), Target(label)]);
                pending.push((at + over, label));
            }
            Insn::Copy(to, from, len) => {
                asm.emit(Op::AddrOffset, &[Reg(a), Reg(address), Imm(to)]);
                asm.emit(Op::AddrOffset, &[Reg(b), Reg(address), Imm(from)]);
                asm.emit(Op::MemCopy, &[Reg(a), Reg(b), Imm(len)]);
            }
            Insn::Fill(at, size, count) => {
                asm.emit(Op::AddrOffset, &[Reg(a), Reg(address), Imm(at)]);
                asm.emit(Op::MemFill, &[Reg(a), Imm(size), Imm(count)]);
            }
            Insn::TrapChar(index, end) => {
                asm.emit(Op::MoveImm, &[Reg(b), Imm(index)]);
                asm.emit(Op::MoveImm, &[Reg(c), Imm(end)]);
                asm.emit(Op::TrapChar, &[Reg(address), Reg(b), Reg(c)]);
            }
            Insn::Count(op, d, word) => {
                asm.emit(Op::AddrOffset, &[Reg(a), Reg(address), Imm(word + HEADER)]);
                if op == Op::RcRelease {
                    asm.emit(op, &[Reg(d), Reg(a)]);
                } else {
                    asm.emit(op, &[Reg(a)]);
                }
            }
            Insn::Call(d, a, b) => {
                asm.emit(Op::MoveReg, &[Reg(WINDOW + 1), Reg(a)]);
                asm.emit(Op::MoveReg, &[Reg(WINDOW + 2), Reg(b)]);
                asm.emit(Op::BrCall, &[Arg::Func(1), Reg(WINDOW)]);
                asm.emit(Op::MoveReg, &[Reg(d), Reg(WINDOW)]);
            }
        }
        pending.retain(|&(after, label)| {
            let due = after <= at;
            if due {
                asm.bind(label);
            }
            !due
        });
    }
    for (_, label) in pending {
        asm.bind(label);
    }
}

/// The function called: `body` on its parameters, with an area of its own.
/// It makes no call, and keeps clear of its area's address.
fn callee(body: &[Insn]) -> Function {
    let shape = Shape {
        registers: CALLEE_REGISTERS,
        returns: 1,
        params: 2,
        area: WORDS * 8,
    };
    let keep = |register: u32| register % CALLEE_ADDRESS;
    let body: Vec<Insn> = body
        .iter()
        .filter_map(|insn| match *insn {
            Insn::Binary(op, d, a, b) => Some(Insn::Binary(op, keep(d), keep(a), keep(b))),
            Insn::Unary(op, d, a) => Some(Insn::Unary(op, keep(d), keep(a))),
            Insn::Imm(d, value) => Some(Insn::Imm(keep(d), value)),
            Insn::Load(op, d, offset) => Some(Insn::Load(op, keep(d), offset)),
            Insn::Store(op, offset, s) => Some(Insn::Store(op, offset, keep(s))),
            Insn::Skip(r, over) => Some(Insn::Skip(keep(r), over)),
            Insn::Call(..) => None,
            Insn::Count(op, d, word) => Some(Insn::Count(op, keep(d), word)),
            ref other => Some(other.clone()),
        })
        .collect();
    let mut module = module(shape, &[], |asm| {
        for register in [0].into_iter().chain(3..CALLEE_ADDRESS) {
            asm.emit(Op::MoveImm, &[Reg(register), Imm(0)]);
        }
        asm.emit(Op::AddrFrame, &[Reg(CALLEE_ADDRESS), Imm(0)]);
        for word in 0..WORDS {
            let at = i64::from(word) * 8;
            asm.emit(Op::MemStoreI64, &[Reg(CALLEE_ADDRESS), Imm(at), Reg(1)]);
        }
        emit(asm, &body, CALLEE_ADDRESS, CALLEE_TEMPS);
        asm.emit(Op::BrRet, &[]);
    });
    module.functions.remove(0)
}

/// A module whose first function runs `body` `times` times on `values`,
/// calling its second, and returns the registers and the area.
fn program(values: &[u64], body: &[Insn], called: &[Insn], times: i64) -> Module {
    let shape = Shape {
        registers: TEMPS + 3,
        returns: ADDRESS,
        params: 0,
        area: WORDS * 8,
    };
    let mut module = module(shape, &[], |asm| {
        for (register, &value) in (0..).zip(values) {
            asm.load(register, value);
        }
        asm.emit(Op::AddrFrame, &[Reg(ADDRESS), Imm(0)]);
        for word in 0..WORDS {
            let at = i64::from(word) * 8;
            asm.emit(Op::MemStoreI64, &[Reg(ADDRESS), Imm(at), Reg(word)]);
        }
        asm.emit(Op::MoveImm, &[Reg(COUNTER), Imm(0)]);
        asm.emit(Op::MoveImm, &[Reg(ONE), Imm(1)]);
        asm.emit(Op::MoveImm, &[Reg(LIMIT), Imm(times)]);
        let (top, again, end) = (asm.label(), asm.label(), asm.label());
        asm.bind(top);
        asm.emit(Op::CmpLtU64, &[Reg(MORE), Reg(COUNTER), Reg(LIMIT)]);
        asm.emit(Op::BrIf, &[Reg(MORE), Target(again)]);
        asm.emit(Op::Br, &[Target(end)]);
        asm.bind(again);
        emit(asm, body, ADDRESS, TEMPS);
        asm.emit(Op::MathAddU64, &[Reg(COUNTER), Reg(COUNTER), Reg(ONE)]);
        asm.emit(Op::BrLoop, &[Target(top)]);
        asm.bind(end);
        for word in 0..WORDS {
            let at = i64::from(word) * 8;
            asm.emit(Op::MemLoadI64, &[Reg(DATA + word), Reg(ADDRESS), Imm(at)]);
        }
        asm.emit(Op::BrRet, &[]);
    });
    module.functions.push(callee(called));
    module
}

/// Native code alone, up to where it leaves, against the interpreter.
fn natively(module: &Module) -> Result<(), proptest::test_runner::TestCaseError> {
    let mut vm = Vm::new(module).expect("the bytecode verifies");
    let expected = vm.call(0, &[]);
    let native = run(module, &translated(module), &[], i64::MAX);
    match (native.exit, expected) {
        (Exit::Return, Ok(values)) => {
            prop_assert_eq!(&native.registers[..values.len()], &values[..]);
        }
        (Exit::Trap, Err(_)) => {
            let at = vm.trap_location().map(|(_, offset)| offset);
            prop_assert_eq!(Some(native.offset), at);
        }
        // It leaves at what it doesn't translate, having got that far, and
        // at a call, with no code for the callee here.
        (Exit::Unsupported, _) => {
            let at = module.functions[0].code[native.offset as usize];
            prop_assert!(matches!(
                Op::from_byte(at),
                Some(Op::MathRemF64 | Op::BrCall | Op::IntRelease)
            ));
        }
        (exit, expected) => prop_assert_eq!(format!("{exit:?}"), format!("{expected:?}")),
    }
    Ok(())
}

/// The VM that tiers up, call after call, against the one that doesn't:
/// every exit goes on in the interpreter.
fn tiered(module: &Module) -> Result<(), proptest::test_runner::TestCaseError> {
    let mut plain = Vm::new(module).expect("the bytecode verifies");
    let mut tiered = Vm::new(module)
        .expect("the bytecode verifies")
        .with_baseline(Compile::Wait);
    for call in 0..12 {
        prop_assert_eq!(tiered.call(0, &[]), plain.call(0, &[]), "call {}", call);
        prop_assert_eq!(tiered.trap_trace(), plain.trap_trace(), "call {}", call);
    }
    prop_assert_eq!(tiered.stats, plain.stats);
    Ok(())
}

/// Native code entered at any instruction, on the state it left there,
/// does what it does run from the start: how a higher tier would hand a
/// function back.
fn entered_anywhere(module: &Module) -> Result<(), proptest::test_runner::TestCaseError> {
    let full = translated(module);
    let code = &module.functions[0].code;
    let mut registers = vec![0u64; module.functions[0].registers as usize];
    let mut block = [0u128; BLOCK_WORDS];
    let mut go = |code: &Code, entry: usize, fresh: bool| {
        if fresh {
            registers.fill(0);
            block.fill(0);
        }
        let mut budgets = [i64::MAX];
        let mut context = context(module, &mut registers, &mut block, &mut budgets);
        context.entry = entry as u64;
        // SAFETY: the context is of the one function, with no other to
        // call, and outside addresses are not trusted.
        let exit = unsafe { code.run(&mut context) }.expect("it says why it left");
        let offset = context.exit_offset;
        (exit, offset, registers.clone(), block)
    };
    let whole = go(&full, 0, true);
    for insn in instructions(code) {
        let at = insn.expect("it decodes").offset;
        if at > whole.1 as usize {
            break;
        }
        // The same code up to there, then a return.
        let mut stopped = module.clone();
        let mut bytes = code[..at].to_vec();
        bytes.push(Op::BrRet as u8);
        stopped.functions[0].code = bytes.into_boxed_slice();
        let state = go(&translated(&stopped), 0, true);
        prop_assert_eq!((state.0, state.1 as usize), (Exit::Return, at));
        prop_assert_eq!(&go(&full, at, false), &whole, "entered at {}", at);
    }
    Ok(())
}

/// `body` once, with no jump in it.
fn straight(values: &[u64], body: &[Insn]) -> Module {
    let body: Vec<Insn> = body
        .iter()
        .filter(|insn| !matches!(insn, Insn::Skip(..) | Insn::Call(..)))
        .cloned()
        .collect();
    let shape = Shape {
        registers: TEMPS + 3,
        returns: ADDRESS,
        params: 0,
        area: WORDS * 8,
    };
    module(shape, &[], |asm| {
        for (register, &value) in (0..).zip(values) {
            asm.load(register, value);
        }
        asm.emit(Op::AddrFrame, &[Reg(ADDRESS), Imm(0)]);
        for word in 0..WORDS {
            let at = i64::from(word) * 8;
            asm.emit(Op::MemStoreI64, &[Reg(ADDRESS), Imm(at), Reg(word)]);
        }
        emit(asm, &body, ADDRESS, TEMPS);
        asm.emit(Op::BrRet, &[]);
    })
}

proptest! {
    #[test]
    fn native_code_is_entered_at_every_instruction(
        values in vec(value(), DATA as usize),
        body in vec(instruction(), 0..12),
    ) {
        entered_anywhere(&straight(&values, &body))?;
    }

    #[test]
    fn random_programs_run_the_same(
        values in vec(value(), DATA as usize),
        body in vec(instruction(), 0..24),
        called in vec(instruction(), 0..12),
        times in prop_oneof![3 => Just(1i64), 2 => 0..6i64, 1 => 20..400i64],
    ) {
        let module = program(&values, &body, &called, times);
        natively(&module)?;
        tiered(&module)?;
    }
}
