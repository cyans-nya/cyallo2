//! Translated code against the interpreter: hand-assembled functions, run
//! by both, must give the same registers, or both stop at the same
//! instruction. Every case runs natively, so none passes by being
//! interpreted.
//!
//! The interpreter is a debug build here, which checks addresses outside
//! the frame block, so code is translated not to trust them.

#![warn(clippy::all)]

use cyallo_bytecode::decode::instructions;
use cyallo_bytecode::encode::{Arg, Assembler};
use cyallo_bytecode::{Function, Module, Op, StackMaps, TrapCode};
use cyallo_interp::{Compile, Vm};
use cyallo_winch::translate::{Code, Compiler, Context, Exit, Options};

use Arg::{Imm, Reg, Target};

#[path = "translate/props.rs"]
mod props;

/// The bytes of the native frame block: more than any function's area, so
/// an access past the area may still be inside the block.
const BLOCK_WORDS: usize = 4;

/// The shape of a function's frame.
#[derive(Clone, Copy)]
struct Shape {
    registers: u32,
    returns: u32,
    params: u32,
    area: u32,
}

/// `r0 = op(r1, r2)`.
const BINARY: Shape = Shape {
    registers: 3,
    returns: 1,
    params: 2,
    area: 0,
};

/// `r0 = op(r1)`.
const UNARY: Shape = Shape {
    registers: 2,
    returns: 1,
    params: 1,
    area: 0,
};

/// A module of one function of `shape`, with what `build` assembles.
fn module(shape: Shape, data: &[u8], build: impl FnOnce(&mut Assembler)) -> Module {
    let mut asm = Assembler::new();
    build(&mut asm);
    let code = asm.finish().expect("it lays out");
    Module {
        functions: vec![Function {
            name: "f".to_owned(),
            code: code.bytes.into_boxed_slice(),
            registers: shape.registers,
            returns: shape.returns,
            params: shape.params,
            area: shape.area,
            indirect_result: 0,
            constants: code.constants.into_boxed_slice(),
            tables: code.tables.into_boxed_slice(),
            feedback_slots: 0,
            locations: Box::new([]),
            locals: Box::new([]),
            area_locals: Box::new([]),
            stack_maps: StackMaps::default(),
        }],
        data: data.into(),
        ..Module::default()
    }
}

fn translated(module: &Module) -> Code {
    Compiler::new(module, Options::default())
        .expect("the bytecode verifies")
        .compile(0)
        .expect("it translates")
}

/// What a native run left.
struct Native {
    exit: Exit,
    offset: u32,
    registers: Vec<u64>,
    budget: i64,
}

fn run(module: &Module, code: &Code, args: &[u64], budget: i64) -> Native {
    let function = &module.functions[0];
    let mut registers = vec![0; function.registers as usize];
    let params = function.returns as usize;
    registers[params..params + args.len()].copy_from_slice(args);
    let mut block = [0u128; BLOCK_WORDS];
    let mut budgets = [budget];
    let mut context = context(module, &mut registers, &mut block, &mut budgets);
    // SAFETY: the context is of the one function, which calls nothing, and
    // outside addresses are not trusted.
    let exit = unsafe { code.run(&mut context) }.expect("it says why it left");
    Native {
        exit,
        offset: context.exit_offset,
        budget: budgets[0],
        registers,
    }
}

/// The context of a run of the module's first function, with no callers, no
/// function to call and no budget to fill.
fn context(
    module: &Module,
    registers: &mut [u64],
    block: &mut [u128; BLOCK_WORDS],
    budgets: &mut [i64; 1],
) -> Context {
    let start = block.as_mut_ptr().expose_provenance() as u64;
    let stack = registers.as_mut_ptr().expose_provenance() as u64;
    Context {
        registers: registers.as_mut_ptr(),
        block_start: start,
        block_len: size_of_val(block) as u64,
        area_base: 0,
        data_start: module.data.as_ptr().expose_provenance() as u64,
        data_len: module.data.len() as u64,
        budgets: budgets.as_mut_ptr(),
        work_left: 0,
        interrupts: 0,
        calls: 0,
        entry: 0,
        function: 0,
        functions: [0].as_ptr(),
        stack_start: stack,
        stack_end: stack + size_of_val(registers) as u64,
        bottom: std::ptr::NonNull::dangling().as_ptr(),
        top: std::ptr::NonNull::dangling().as_ptr(),
        limit: std::ptr::NonNull::dangling().as_ptr(),
        gc_since: 0,
        gc_threshold: 0,
        gc_marking: 0,
        gc_born: 0,
        gc_free: std::ptr::null_mut(),
        gc_open: std::ptr::null_mut(),
        exit_offset: 0,
        exit_reason: 0,
    }
}

/// Both run the function on `args`; says why the native code left.
fn agree(module: &Module, code: &Code, args: &[u64]) -> Exit {
    let mut vm = Vm::new(module).expect("the bytecode verifies");
    let expected = vm.call(0, args);
    let native = run(module, code, args, i64::MAX);
    let op = module.functions[0]
        .code
        .first()
        .and_then(|&b| Op::from_byte(b));
    match expected {
        Ok(values) => {
            assert_eq!(native.exit, Exit::Return, "{op:?} {args:x?}");
            assert_eq!(
                &native.registers[..values.len()],
                values,
                "{op:?} {args:x?}"
            );
        }
        Err(trap) => {
            assert_eq!(native.exit, Exit::Trap, "{op:?} {args:x?}: {trap}");
            let at = vm.trap_location().map(|(_, offset)| offset);
            assert_eq!(Some(native.offset), at, "{op:?} {args:x?}: {trap}");
        }
    }
    native.exit
}

fn binary(op: Op, pairs: impl IntoIterator<Item = (u64, u64)>) {
    let module = module(BINARY, &[], |asm| {
        asm.emit(op, &[Reg(0), Reg(1), Reg(2)]);
        asm.emit(Op::BrRet, &[]);
    });
    let code = translated(&module);
    for (a, b) in pairs {
        agree(&module, &code, &[a, b]);
    }
}

fn unary(op: Op, values: impl IntoIterator<Item = u64>) {
    let module = module(UNARY, &[], |asm| {
        asm.emit(op, &[Reg(0), Reg(1)]);
        asm.emit(Op::BrRet, &[]);
    });
    let code = translated(&module);
    for a in values {
        agree(&module, &code, &[a]);
    }
}

fn pairs(values: &[u64]) -> impl Iterator<Item = (u64, u64)> + '_ {
    values
        .iter()
        .flat_map(move |&a| values.iter().map(move |&b| (a, b)))
}

/// The values at the edges of a signed type of `bits`, as registers.
fn signed_edges(bits: u32) -> Vec<u64> {
    let max = (u64::MAX >> (65 - bits)) as i64;
    let min = -max - 1;
    let width = i64::from(bits);
    [
        min,
        min + 1,
        -width,
        -2,
        -1,
        0,
        1,
        2,
        3,
        width - 1,
        width,
        max - 1,
        max,
    ]
    .map(|v| v as u64)
    .to_vec()
}

/// The values at the edges of an unsigned type of `bits`, as registers.
fn unsigned_edges(bits: u32) -> Vec<u64> {
    let max = u64::MAX >> (64 - bits);
    let width = u64::from(bits);
    vec![
        0,
        1,
        2,
        3,
        width - 1,
        width,
        max / 2,
        max / 2 + 1,
        max - 1,
        max,
    ]
}

/// Each integer type's width and whether it is signed, with its operations
/// in the order add, sub, mul, div, rem, shl, shr.
const INTS: [(u32, bool, [Op; 7]); 8] = {
    use Op::*;
    [
        (
            8,
            true,
            [
                MathAddI8, MathSubI8, MathMulI8, MathDivI8, MathRemI8, BitsShlI8, BitsShrI8,
            ],
        ),
        (
            16,
            true,
            [
                MathAddI16, MathSubI16, MathMulI16, MathDivI16, MathRemI16, BitsShlI16, BitsShrI16,
            ],
        ),
        (
            32,
            true,
            [
                MathAddI32, MathSubI32, MathMulI32, MathDivI32, MathRemI32, BitsShlI32, BitsShrI32,
            ],
        ),
        (
            64,
            true,
            [
                MathAddI64, MathSubI64, MathMulI64, MathDivI64, MathRemI64, BitsShlI64, BitsShrI64,
            ],
        ),
        (
            8,
            false,
            [
                MathAddU8, MathSubU8, MathMulU8, MathDivU8, MathRemU8, BitsShlU8, BitsShrU8,
            ],
        ),
        (
            16,
            false,
            [
                MathAddU16, MathSubU16, MathMulU16, MathDivU16, MathRemU16, BitsShlU16, BitsShrU16,
            ],
        ),
        (
            32,
            false,
            [
                MathAddU32, MathSubU32, MathMulU32, MathDivU32, MathRemU32, BitsShlU32, BitsShrU32,
            ],
        ),
        (
            64,
            false,
            [
                MathAddU64, MathSubU64, MathMulU64, MathDivU64, MathRemU64, BitsShlU64, BitsShrU64,
            ],
        ),
    ]
};

fn edges(bits: u32, signed: bool) -> Vec<u64> {
    if signed {
        signed_edges(bits)
    } else {
        unsigned_edges(bits)
    }
}

#[test]
fn integer_arithmetic_and_shifts() {
    for (bits, signed, ops) in INTS {
        let values = edges(bits, signed);
        for op in ops {
            binary(op, pairs(&values));
        }
    }
}

#[test]
fn integer_negation() {
    for (op, bits) in [
        (Op::MathNegI8, 8),
        (Op::MathNegI16, 16),
        (Op::MathNegI32, 32),
        (Op::MathNegI64, 64),
    ] {
        unary(op, signed_edges(bits));
    }
}

#[test]
fn bitwise_and_integer_comparisons() {
    let values = [
        0,
        1,
        2,
        0x5555,
        u64::MAX / 2,
        1 << 63,
        u64::MAX - 1,
        u64::MAX,
    ];
    for op in [
        Op::BitsAnd,
        Op::BitsOr,
        Op::BitsXor,
        Op::MathWrapAdd,
        Op::MathWrapSub,
        Op::MathWrapMul,
        Op::CmpEq,
        Op::CmpNe,
        Op::CmpLtI64,
        Op::CmpLeI64,
        Op::CmpLtU64,
        Op::CmpLeU64,
    ] {
        binary(op, pairs(&values));
    }
    unary(Op::BitsNotI64, values);
    unary(Op::BitsNotU64, values);
    unary(Op::BitsNotU8, unsigned_edges(8));
    unary(Op::BitsNotU16, unsigned_edges(16));
    unary(Op::BitsNotU32, unsigned_edges(32));
    unary(Op::BitsNotBool, [0, 1]);
    for op in [
        Op::MoveReg,
        Op::ConvWrapI8,
        Op::ConvWrapI16,
        Op::ConvWrapI32,
        Op::ConvWrapU8,
        Op::ConvWrapU16,
        Op::ConvWrapU32,
    ] {
        unary(
            op,
            values.into_iter().chain([0x7F, 0x80, 0x7FFF, 0x8000_0000]),
        );
    }
}

const FLOATS: [f64; 16] = [
    0.0,
    -0.0,
    1.0,
    -1.5,
    127.9,
    -129.0,
    255.5,
    65536.0,
    2_147_483_648.0,
    -2_147_483_904.0,
    4_294_967_296.0,
    9.3e18,
    1.9e19,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NAN,
];

fn f64_bits() -> impl Iterator<Item = u64> {
    FLOATS.into_iter().map(f64::to_bits)
}

fn f32_bits() -> impl Iterator<Item = u64> {
    FLOATS.into_iter().map(|v| u64::from((v as f32).to_bits()))
}

#[test]
fn float_arithmetic_and_comparisons() {
    let narrow: Vec<u64> = f32_bits().collect();
    let wide: Vec<u64> = f64_bits().collect();
    for op in [
        Op::MathAddF32,
        Op::MathSubF32,
        Op::MathMulF32,
        Op::MathDivF32,
        Op::CmpEqF32,
        Op::CmpNeF32,
        Op::CmpLtF32,
        Op::CmpLeF32,
    ] {
        binary(op, pairs(&narrow));
    }
    for op in [
        Op::MathAddF64,
        Op::MathSubF64,
        Op::MathMulF64,
        Op::MathDivF64,
        Op::CmpEqF64,
        Op::CmpNeF64,
        Op::CmpLtF64,
        Op::CmpLeF64,
    ] {
        binary(op, pairs(&wide));
    }
    unary(Op::MathNegF32, narrow.iter().copied());
    unary(Op::MathNegF64, wide.iter().copied());
}

#[test]
fn conversions_to_and_from_floats() {
    let ints = [
        0,
        1,
        (1 << 24) + 1,
        (1 << 53) + 1,
        i64::MAX as u64,
        1 << 63,
        u64::MAX - 1,
        u64::MAX,
    ];
    for op in [
        Op::ConvI64F32,
        Op::ConvU64F32,
        Op::ConvI64F64,
        Op::ConvU64F64,
    ] {
        unary(op, ints);
    }
    unary(Op::ConvF32F64, f32_bits());
    unary(Op::ConvF64F32, f64_bits());
    for op in [
        Op::ConvF64I8,
        Op::ConvF64I16,
        Op::ConvF64I32,
        Op::ConvF64I64,
        Op::ConvF64U8,
        Op::ConvF64U16,
        Op::ConvF64U32,
        Op::ConvF64U64,
    ] {
        unary(op, f64_bits());
    }
}

#[test]
fn immediates_constants_and_wide_operands() {
    let shape = Shape {
        registers: 400,
        returns: 4,
        params: 0,
        area: 0,
    };
    let module = module(shape, &[], |asm| {
        asm.emit(Op::MoveImm, &[Reg(0), Imm(-5)]);
        asm.load(1, 0x1234_5678_9ABC_DEF0);
        asm.emit(Op::MoveImm, &[Reg(399), Imm(70_000)]);
        asm.emit(Op::MoveReg, &[Reg(2), Reg(399)]);
        asm.emit(Op::MathAddI64, &[Reg(3), Reg(0), Reg(399)]);
        asm.emit(Op::BrRet, &[]);
    });
    assert_eq!(agree(&module, &translated(&module), &[]), Exit::Return);
}

/// A value stored in the frame area and loaded back at each offset, in and
/// out of the area, with each size.
#[test]
fn loads_and_stores_in_the_frame_block() {
    let shape = Shape {
        registers: 3,
        returns: 1,
        params: 1,
        area: 32,
    };
    let loads = [
        Op::MemLoadI8,
        Op::MemLoadU8,
        Op::MemLoadI16,
        Op::MemLoadU16,
        Op::MemLoadI32,
        Op::MemLoadU32,
        Op::MemLoadI64,
    ];
    let offsets = [-16, -1, 0, 1, 8, 24, 25, 28, 31, 32, 40, 100];
    for load in loads {
        for offset in offsets {
            let module = module(shape, &[], |asm| {
                asm.emit(Op::AddrFrame, &[Reg(2), Imm(0)]);
                asm.emit(Op::MemStoreI64, &[Reg(2), Imm(0), Reg(1)]);
                asm.emit(Op::MemStoreI64, &[Reg(2), Imm(8), Reg(1)]);
                asm.emit(load, &[Reg(0), Reg(2), Imm(offset)]);
                asm.emit(Op::BrRet, &[]);
            });
            agree(&module, &translated(&module), &[0x8899_AABB_CCDD_EEFF]);
        }
    }
    let stores = [
        Op::MemStoreI8,
        Op::MemStoreI16,
        Op::MemStoreI32,
        Op::MemStoreI64,
    ];
    for store in stores {
        for offset in offsets {
            let module = module(shape, &[], |asm| {
                asm.emit(Op::AddrFrame, &[Reg(2), Imm(0)]);
                asm.emit(store, &[Reg(2), Imm(offset), Reg(1)]);
                asm.emit(Op::MemLoadI64, &[Reg(0), Reg(2), Imm(0)]);
                asm.emit(Op::BrRet, &[]);
            });
            agree(&module, &translated(&module), &[0x8899_AABB_CCDD_EEFF]);
        }
    }
}

#[test]
fn the_data_is_read_and_never_written() {
    let data = b"cyallo data";
    for offset in [0, 3, 4, 10, 11] {
        for load in [Op::MemLoadU8, Op::MemLoadI64] {
            let module = module(UNARY, data, |asm| {
                asm.emit(Op::AddrData, &[Reg(1), Imm(0)]);
                asm.emit(load, &[Reg(0), Reg(1), Imm(offset)]);
                asm.emit(Op::BrRet, &[]);
            });
            agree(&module, &translated(&module), &[0]);
        }
    }
    let module = module(UNARY, data, |asm| {
        asm.emit(Op::AddrData, &[Reg(0), Imm(0)]);
        asm.emit(Op::MemStoreI8, &[Reg(0), Imm(0), Reg(1)]);
        asm.emit(Op::BrRet, &[]);
    });
    assert_eq!(agree(&module, &translated(&module), &[1]), Exit::Trap);
}

#[test]
fn element_addresses_and_ranges() {
    let shape = Shape {
        registers: 4,
        returns: 1,
        params: 3,
        area: 0,
    };
    let values = [0, 1, 9, 10, 11, u64::MAX];
    for op in [Op::AddrElemN, Op::AddrElem, Op::AddrStep] {
        let module = module(shape, &[], |asm| {
            let args: &[Arg] = match op {
                Op::AddrElemN => &[Reg(0), Reg(1), Reg(2), Imm(12), Imm(10)],
                Op::AddrElem => &[Reg(0), Reg(1), Reg(2), Reg(3), Imm(12)],
                _ => &[Reg(0), Reg(1), Reg(2), Imm(12)],
            };
            asm.emit(op, args);
            asm.emit(Op::BrRet, &[]);
        });
        let code = translated(&module);
        for index in values {
            for len in values {
                agree(&module, &code, &[1000, index, len]);
            }
        }
    }
    let module = module(shape, &[], |asm| {
        asm.emit(Op::TrapRange, &[Reg(1), Reg(2), Reg(3)]);
        asm.emit(Op::MoveImm, &[Reg(0), Imm(1)]);
        asm.emit(Op::BrRet, &[]);
    });
    let code = translated(&module);
    for start in values {
        for end in values {
            for len in values {
                agree(&module, &code, &[start, end, len]);
            }
        }
    }
}

#[test]
fn a_range_check_stops_where_the_interpreter_does() {
    let (min, max) = (i64::MIN.cast_unsigned(), i64::MAX.cast_unsigned());
    let minus = |n: i64| (-n).cast_unsigned();
    // `u8 in 0..=9`, `u64 in 1..`, `i8 in -3..=4`, `i64 in ..=0`, `i64 in 5..`.
    for (low, high) in [
        (0, 9),
        (1, u64::MAX),
        (minus(3), 4),
        (min, 0),
        (5, max),
        (7, 7),
    ] {
        let module = module(UNARY, &[], |asm| {
            let (first, last) = (asm.constant(low), asm.constant(high));
            asm.emit(
                Op::TrapOutside,
                &[Reg(1), Arg::Const(first), Arg::Const(last)],
            );
            asm.emit(Op::MoveReg, &[Reg(0), Reg(1)]);
            asm.emit(Op::BrRet, &[]);
        });
        let code = translated(&module);
        for end in [low, high, 0, min] {
            for value in [end.wrapping_sub(1), end, end.wrapping_add(1)] {
                agree(&module, &code, &[value]);
            }
        }
    }
}

/// The sum of the numbers below `r1`, by a loop.
fn sum() -> Module {
    let shape = Shape {
        registers: 5,
        returns: 1,
        params: 1,
        area: 0,
    };
    module(shape, &[], |asm| {
        let (top, body, end) = (asm.label(), asm.label(), asm.label());
        asm.emit(Op::MoveImm, &[Reg(0), Imm(0)]);
        asm.emit(Op::MoveImm, &[Reg(2), Imm(0)]);
        asm.emit(Op::MoveImm, &[Reg(3), Imm(1)]);
        asm.bind(top);
        asm.emit(Op::CmpLtU64, &[Reg(4), Reg(2), Reg(1)]);
        asm.emit(Op::BrIf, &[Reg(4), Target(body)]);
        asm.emit(Op::Br, &[Target(end)]);
        asm.bind(body);
        asm.emit(Op::MathAddU64, &[Reg(0), Reg(0), Reg(2)]);
        asm.emit(Op::MathAddU64, &[Reg(2), Reg(2), Reg(3)]);
        asm.emit(Op::BrLoop, &[Target(top)]);
        asm.bind(end);
        asm.emit(Op::BrRet, &[]);
    })
}

#[test]
fn a_loop_runs_natively() {
    let module = sum();
    let code = translated(&module);
    for n in [0, 1, 2, 1000] {
        assert_eq!(agree(&module, &code, &[n]), Exit::Return);
    }
}

#[test]
fn a_back_edge_leaves_when_the_budget_runs_out() {
    let module = sum();
    let code = translated(&module);
    let native = run(&module, &code, &[1000], 1);
    assert_eq!(native.exit, Exit::Budget);
    // One time round, then nothing charged: the interpreter does that.
    assert_eq!(native.registers[2], 1);
    assert_eq!(native.budget, 1);
    let at = module.functions[0].code[native.offset as usize];
    assert_eq!(Op::from_byte(at), Some(Op::BrLoop));
    // A budget for some times round and no more.
    let native = run(&module, &code, &[1000], 100);
    assert_eq!(native.exit, Exit::Budget);
    assert!(native.registers[2] > 1 && native.registers[2] < 1000);
    assert!(native.budget > 0);
}

#[test]
fn a_loop_is_entered_at_its_header_and_fills_its_budget() {
    let module = sum();
    let code = translated(&module);
    // Left at the back edge, part way.
    let part = run(&module, &code, &[1000], 100);
    assert_eq!(part.exit, Exit::Budget);
    let back = instructions(&module.functions[0].code)
        .map(|insn| insn.expect("it decodes"))
        .find(|insn| insn.op == Op::BrLoop)
        .expect("there is a loop");
    let header = back.target(0) as u64;
    assert!(code.index_of(header).is_some());
    assert!(code.index_of(header + 1).is_none());

    // From the header with the registers as they stood, once the back edge
    // is taken, and with budgets to spare.
    let mut registers = part.registers;
    let mut block = [0u128; BLOCK_WORDS];
    let mut budgets = [100];
    let mut context = context(&module, &mut registers, &mut block, &mut budgets);
    context.work_left = 1 << 20;
    context.entry = header;
    // SAFETY: the registers and block are the function's, sized as said.
    let exit = unsafe { code.run(&mut context) };
    assert_eq!(exit, Some(Exit::Return));
    assert!(context.interrupts > 0, "{context:?}");
    let full = module.functions[0].code.len() as u64 * 8;
    assert_eq!(context.work_left, (1 << 20) - context.interrupts * full);
    assert_eq!(registers[0], 1000 * 999 / 2);
}

#[test]
fn a_switch_goes_to_its_case() {
    let module = module(UNARY, &[], |asm| {
        let labels = [asm.label(), asm.label(), asm.label(), asm.label()];
        let cases = vec![(1, labels[0]), (5, labels[1]), (u64::MAX, labels[2])];
        let table = asm.table(cases, labels[3]);
        asm.emit(Op::BrCase, &[Reg(1), Arg::Table(table)]);
        for (value, label) in (10..).zip(labels) {
            asm.bind(label);
            asm.emit(Op::MoveImm, &[Reg(0), Imm(value)]);
            asm.emit(Op::BrRet, &[]);
        }
    });
    let code = translated(&module);
    for value in [0, 1, 2, 5, 6, u64::MAX - 1, u64::MAX] {
        assert_eq!(agree(&module, &code, &[value]), Exit::Return);
    }
}

#[test]
fn a_trap_instruction_leaves_at_itself() {
    let module = module(UNARY, &[], |asm| {
        asm.emit(Op::MoveImm, &[Reg(0), Imm(1)]);
        asm.emit(Op::Trap, &[Arg::Trap(TrapCode::Unreachable)]);
    });
    assert_eq!(agree(&module, &translated(&module), &[0]), Exit::Trap);
}

#[test]
fn an_untranslated_instruction_leaves_before_it() {
    let module = module(UNARY, &[], |asm| {
        asm.emit(Op::MoveImm, &[Reg(0), Imm(7)]);
        asm.emit(Op::HeapAlloc, &[Reg(1), Imm(8)]);
        asm.emit(Op::BrRet, &[]);
    });
    let native = run(&module, &translated(&module), &[3], i64::MAX);
    assert_eq!(native.exit, Exit::Unsupported);
    assert_eq!(native.registers, [7, 3]);
    let at = module.functions[0].code[native.offset as usize];
    assert_eq!(Op::from_byte(at), Some(Op::HeapAlloc));
}

/// Code translated as a release build of the interpreter runs: it reads
/// and writes memory outside the frame block, but still never the data.
#[test]
fn trusted_addresses_outside_the_block() {
    let module = module(UNARY, b"data", |asm| {
        asm.emit(Op::MemLoadI64, &[Reg(0), Reg(1), Imm(0)]);
        asm.emit(Op::MemStoreI64, &[Reg(1), Imm(8), Reg(0)]);
        asm.emit(Op::BrRet, &[]);
    });
    let options = Options {
        trust_outside: true,
        ..Options::default()
    };
    let code = Compiler::new(&module, options)
        .expect("the bytecode verifies")
        .compile(0)
        .expect("it translates");
    let mut outside = [42u64, 0];
    let at = outside.as_mut_ptr().expose_provenance() as u64;
    let native = run(&module, &code, &[at], i64::MAX);
    assert_eq!(native.exit, Exit::Return);
    assert_eq!((native.registers[0], outside), (42, [42, 42]));
}

#[test]
fn a_trusted_store_never_reaches_the_data() {
    let module = module(UNARY, b"data", |asm| {
        asm.emit(Op::AddrData, &[Reg(0), Imm(0)]);
        asm.emit(Op::MemStoreI8, &[Reg(0), Imm(0), Reg(1)]);
        asm.emit(Op::BrRet, &[]);
    });
    let options = Options {
        trust_outside: true,
        ..Options::default()
    };
    let code = Compiler::new(&module, options)
        .expect("the bytecode verifies")
        .compile(0)
        .expect("it translates");
    assert_eq!(run(&module, &code, &[1], i64::MAX).exit, Exit::Trap);
}
