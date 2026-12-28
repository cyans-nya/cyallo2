//! The bytecode format: widths, the verifier and the text form.

use cyallo_bytecode::decode::{decode, instructions};
use cyallo_bytecode::encode::{Arg, Assembler, Width};
use cyallo_bytecode::verify::VerifyErrorKind;
use cyallo_bytecode::{Function, Module, Op, StackMap, StackMaps, Trace, TrapCode, disasm, verify};

/// A function from assembled code, with `registers` registers.
fn function(asm: Assembler, registers: u32) -> Function {
    let code = asm.finish().expect("it lays out");
    Function {
        name: "f".to_owned(),
        code: code.bytes.into_boxed_slice(),
        registers,
        returns: 1,
        params: 0,
        area: 0,
        indirect_result: 0,
        constants: code.constants.into_boxed_slice(),
        tables: code.tables.into_boxed_slice(),
        feedback_slots: 0,
        locations: Box::new([]),
        locals: Box::new([]),
        area_locals: Box::new([]),
        stack_maps: StackMaps::default(),
    }
}

#[test]
fn operands_are_narrow_unless_one_does_not_fit() {
    let mut asm = Assembler::new();
    asm.emit(Op::MathAddI64, &[Arg::Reg(0), Arg::Reg(1), Arg::Reg(2)]);
    asm.emit(Op::MathAddI64, &[Arg::Reg(0), Arg::Reg(300), Arg::Reg(2)]);
    asm.load(0, 100_000);
    asm.load(0, u64::MAX >> 1);
    asm.emit(Op::BrRet, &[]);
    let f = function(asm, 301);
    let widths: Vec<(Op, Width)> = instructions(&f.code)
        .map(|i| i.map(|i| (i.op, i.width)).expect("it decodes"))
        .collect();
    assert_eq!(
        widths,
        [
            (Op::MathAddI64, Width::Narrow),
            (Op::MathAddI64, Width::Wide16),
            (Op::MoveImm, Width::Wide32),
            (Op::MoveConst, Width::Narrow),
            (Op::BrRet, Width::Narrow),
        ]
    );
    // A wide instruction keeps its operands' slots: register 300 reads back.
    let second = decode(&f.code, 4).expect("it decodes");
    assert_eq!(second.operand(1), 300);
    assert_eq!(f.constants.as_ref(), [u64::MAX >> 1]);
    verify(&Module {
        functions: vec![f],
        ..Module::default()
    })
    .expect("it verifies");
}

#[test]
fn a_long_jump_widens_until_it_fits() {
    let mut asm = Assembler::new();
    let end = asm.label();
    asm.emit(Op::Br, &[Arg::Target(end)]);
    // 100 four-byte instructions: more than a signed byte can jump.
    for _ in 0..100 {
        asm.emit(Op::MathAddI64, &[Arg::Reg(0), Arg::Reg(0), Arg::Reg(0)]);
    }
    asm.bind(end);
    asm.emit(Op::BrRet, &[]);
    let f = function(asm, 1);
    let jump = decode(&f.code, 0).expect("it decodes");
    assert_eq!(jump.width, Width::Wide16);
    assert_eq!(jump.target(0) as usize, f.code.len() - 1);
    verify(&Module {
        functions: vec![f],
        ..Module::default()
    })
    .expect("it verifies");
}

#[test]
fn the_verifier_rejects_what_the_interpreter_would_trust() {
    let check = |build: &dyn Fn(&mut Assembler), registers: u32| {
        let mut asm = Assembler::new();
        build(&mut asm);
        let f = function(asm, registers);
        verify(&Module {
            functions: vec![f],
            ..Module::default()
        })
        .map_err(|e| e.kind)
    };
    // A register beyond the frame.
    assert_eq!(
        check(
            &|a| {
                a.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(5)]);
                a.emit(Op::BrRet, &[]);
            },
            2
        ),
        Err(VerifyErrorKind::Register)
    );
    // The code runs off its end.
    assert_eq!(
        check(&|a| a.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(0)]), 1),
        Err(VerifyErrorKind::FallsOff)
    );
    // A `loop` that jumps forward.
    assert_eq!(
        check(
            &|a| {
                let end = a.label();
                a.emit(Op::BrLoop, &[Arg::Target(end)]);
                a.bind(end);
                a.emit(Op::BrRet, &[]);
            },
            1
        ),
        Err(VerifyErrorKind::LoopForward)
    );
    // A call of a function the module doesn't have.
    assert_eq!(
        check(
            &|a| {
                a.emit(Op::BrCall, &[Arg::Func(3), Arg::Reg(0)]);
                a.emit(Op::BrRet, &[]);
            },
            1
        ),
        Err(VerifyErrorKind::Function)
    );
    // A jump into the middle of an instruction.
    let mut f = function(
        {
            let mut a = Assembler::new();
            let end = a.label();
            a.emit(Op::Br, &[Arg::Target(end)]);
            a.bind(end);
            a.emit(Op::Trap, &[Arg::Trap(TrapCode::Unreachable)]);
            a
        },
        1,
    );
    let mut code = f.code.to_vec();
    code[1] = 1;
    f.code = code.into_boxed_slice();
    assert_eq!(
        verify(&Module {
            functions: vec![f],
            ..Module::default()
        })
        .map_err(|e| e.kind),
        Err(VerifyErrorKind::Target)
    );
}

#[test]
fn the_text_form() {
    let mut asm = Assembler::new();
    let done = asm.label();
    asm.load(2, 0);
    asm.emit(Op::CmpLtI64, &[Arg::Reg(2), Arg::Reg(1), Arg::Reg(2)]);
    asm.emit(Op::BrIf, &[Arg::Reg(2), Arg::Target(done)]);
    asm.emit(Op::MathNegI64, &[Arg::Reg(1), Arg::Reg(1)]);
    asm.bind(done);
    asm.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(1)]);
    asm.emit(Op::BrRet, &[]);
    let mut f = function(asm, 3);
    f.name = "abs".to_owned();
    f.params = 1;
    let module = Module {
        functions: vec![f],
        ..Module::default()
    };
    assert_eq!(
        disasm::module(&module),
        "fn abs (registers 3, returns 1, params 1)
  0000  move.imm        r2, 0
  0003  cmp.lt.i64      r2, r1, r2
  0007  br.if           r2, -> 0013
  0010  math.neg.i64    r1, r1
  0013  move.reg        r0, r1
  0016  br.ret
"
    );
}

#[test]
fn sizes_and_lengths_are_not_negative() {
    let check = |size: i64| {
        let mut asm = Assembler::new();
        asm.emit(Op::AddrFrame, &[Arg::Reg(0), Arg::Imm(0)]);
        asm.emit(Op::MemCopy, &[Arg::Reg(0), Arg::Reg(0), Arg::Imm(size)]);
        asm.emit(Op::BrRet, &[]);
        let module = Module {
            functions: vec![function(asm, 1)],
            ..Module::default()
        };
        verify(&module).map_err(|e| e.kind)
    };
    assert_eq!(check(8), Ok(()));
    assert_eq!(check(-8), Err(VerifyErrorKind::Negative));
}

#[test]
fn every_name_fits_its_column() {
    for op in Op::ALL {
        let name = op.mnemonic();
        assert!(name.len() < disasm::NAME_COLUMN, "{name}");
    }
}

#[test]
fn stack_maps_trace_only_their_frame() {
    // f calls itself with its window at register 2, and has 16 bytes of
    // area.
    let calling = || {
        let mut asm = Assembler::new();
        asm.emit(Op::BrCall, &[Arg::Func(0), Arg::Reg(2)]);
        asm.mark();
        asm.emit(Op::BrRet, &[]);
        let mut f = function(asm, 4);
        f.area = 16;
        // The call is 3 bytes: its opcode and two operands.
        (f, 3)
    };
    let check = |maps: StackMaps| {
        let (mut f, _) = calling();
        f.stack_maps = maps;
        verify(&Module {
            functions: vec![f],
            ..Module::default()
        })
        .map_err(|e| e.kind)
    };
    let (_, after_call) = calling();
    let at_call = |area: Vec<Trace>| StackMap {
        offset: after_call,
        area: area.into_boxed_slice(),
    };
    let fine = StackMaps {
        registers: Box::new([Trace::Addr(1)]),
        area: Box::new([Trace::Case {
            tag: 0,
            value: 1,
            items: Box::new([Trace::Addr(8)]),
        }]),
        sites: Box::new([at_call(vec![Trace::Repeat {
            count: 2,
            stride: 8,
            items: Box::new([Trace::Addr(0)]),
        }])]),
        live: Box::new([0b10]),
        result: Box::new([]),
    };
    // At the call, the area's reference is live and the register's isn't.
    let site = fine.at(Some(after_call as usize));
    assert_eq!(site.registers().count(), 0);
    assert!(site.area().eq(&fine.area));
    assert_eq!(site.arguments.len(), 1);
    // At entry, everything is traced.
    assert!(fine.at(None).registers().eq(&fine.registers));
    // Every site says what is live there.
    let unsaid = StackMaps {
        live: Box::new([]),
        ..fine.clone()
    };
    assert_eq!(check(fine), Ok(()));
    assert_eq!(check(unsaid), Err(VerifyErrorKind::StackMap));
    // A register in the callee's window, which its own maps trace.
    let window = StackMaps {
        registers: Box::new([Trace::Addr(2)]),
        ..StackMaps::default()
    };
    assert_eq!(check(window), Err(VerifyErrorKind::StackMap));
    // An address whose 8 bytes run past the area.
    let past = StackMaps {
        area: Box::new([Trace::Addr(9)]),
        ..StackMaps::default()
    };
    assert_eq!(check(past), Err(VerifyErrorKind::StackMap));
    // An array whose last element runs past it.
    let repeat = StackMaps {
        sites: Box::new([at_call(vec![Trace::Repeat {
            count: 3,
            stride: 8,
            items: Box::new([Trace::Addr(0)]),
        }])]),
        ..StackMaps::default()
    };
    assert_eq!(check(repeat), Err(VerifyErrorKind::StackMap));
    // A call's map that doesn't follow a call.
    let nowhere = StackMaps {
        sites: Box::new([StackMap {
            offset: 0,
            area: Box::new([]),
        }]),
        ..StackMaps::default()
    };
    assert_eq!(check(nowhere), Err(VerifyErrorKind::StackMap));
    // A result traced with none passed by address.
    let result = StackMaps {
        result: Box::new([Trace::Addr(0)]),
        ..StackMaps::default()
    };
    assert_eq!(check(result), Err(VerifyErrorKind::StackMap));
}

#[test]
fn a_mark_gives_the_offset_after_its_instruction() {
    let mut asm = Assembler::new();
    asm.load(0, 1);
    asm.emit(Op::BrCall, &[Arg::Func(0), Arg::Reg(300)]);
    asm.mark();
    asm.emit(Op::BrRet, &[]);
    let code = asm.finish().expect("it lays out");
    // `move.imm` takes 3 bytes, the wide call 1 + 1 + 2 + 2.
    assert_eq!(code.marks, [9]);
}

#[test]
fn addr_data_stays_in_the_data() {
    let check = |offset: i64| {
        let mut asm = Assembler::new();
        asm.emit(Op::AddrData, &[Arg::Reg(0), Arg::Imm(offset)]);
        asm.emit(Op::BrRet, &[]);
        verify(&Module {
            functions: vec![function(asm, 1)],
            data: Box::new([1, 2]),
            ..Module::default()
        })
        .map_err(|e| e.kind)
    };
    // Its end is an address too, as a slice's end is.
    assert_eq!(check(2), Ok(()));
    assert_eq!(check(3), Err(VerifyErrorKind::Data));
    assert_eq!(check(-1), Err(VerifyErrorKind::Data));
}
