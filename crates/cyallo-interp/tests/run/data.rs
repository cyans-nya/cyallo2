//! Read-only data, address checks, and the instructions on arrays and slices.

use super::*;

#[test]
fn the_data_is_read_but_never_written() {
    // r1 = the address of the data's byte 1.
    let read = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(1)]);
        asm.emit(Op::MemLoadU8, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
    });
    let store = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(1)]);
        asm.emit(Op::MemStoreI8, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(1)]);
    });
    // Copies its area's first byte over the data's.
    let copy = assembled(16, |asm| {
        asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
        asm.emit(Op::AddrData, &[Arg::Reg(2), Arg::Imm(0)]);
        asm.emit(Op::MemCopy, &[Arg::Reg(2), Arg::Reg(1), Arg::Imm(1)]);
    });
    // Fills from the data's last byte to past its end.
    let fill = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(2)]);
        asm.emit(Op::MemFill, &[Arg::Reg(1), Arg::Imm(1), Arg::Imm(4)]);
    });
    let module = Module {
        functions: vec![read, store, copy, fill],
        data: Box::new([7, 8, 9]),
        ..Module::default()
    };
    let mut vm = Vm::new(&module).expect("the bytecode verifies");
    assert_eq!(vm.call(0, &[]), Ok(vec![8]));
    // A write into the data traps in every build, release included.
    assert_eq!(vm.call(1, &[]), Err(Trap::BadAddress));
    assert_eq!(vm.call(2, &[]), Err(Trap::BadAddress));
    assert_eq!(vm.call(3, &[]), Err(Trap::BadAddress));
}

#[test]
fn an_addr_data_beyond_the_data_does_not_verify() {
    let past = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(4)]);
    });
    let module = Module {
        functions: vec![past],
        data: Box::new([7, 8, 9]),
        ..Module::default()
    };
    assert!(matches!(Vm::new(&module), Err(LoadError::Verify(_))));
}

/// An address outside the frame block is checked only in a debug build
/// (Q43.14): with no heap yet, it must be in the data.
#[cfg(debug_assertions)]
#[test]
fn outside_the_frame_block_a_debug_build_checks_the_data() {
    // Reads 8 bytes from the data's byte 1, past its end.
    let past = assembled(0, |asm| {
        asm.emit(Op::AddrData, &[Arg::Reg(1), Arg::Imm(1)]);
        asm.emit(Op::MemLoadI64, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
    });
    // Reads from an address nothing gave: 8.
    let nowhere = assembled(0, |asm| {
        asm.load(1, 8);
        asm.emit(Op::MemLoadU8, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
    });
    // Writes there.
    let write = assembled(0, |asm| {
        asm.load(1, 8);
        asm.emit(Op::MemStoreI8, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(1)]);
    });
    let module = Module {
        functions: vec![past, nowhere, write],
        data: Box::new([7, 8, 9]),
        ..Module::default()
    };
    let mut vm = Vm::new(&module).expect("the bytecode verifies");
    for f in 0..3 {
        assert_eq!(vm.call(f, &[]), Err(Trap::BadAddress));
    }
}

#[test]
fn loads_and_stores_check_their_address() {
    // r1 = the area; store 7 there and load it back; then the same past
    // the area's end.
    let at = |offset: i64| {
        assembled(16, move |asm| {
            asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
            asm.load(3, 7);
            asm.emit(
                Op::MemStoreI64,
                &[Arg::Reg(1), Arg::Imm(offset), Arg::Reg(3)],
            );
            asm.emit(
                Op::MemLoadI64,
                &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(offset)],
            );
        })
    };
    assert_eq!(
        results(vec![at(8), at(9)]),
        vec![Ok(vec![7]), Err(Trap::BadAddress)]
    );
}

#[test]
fn narrow_loads_extend_as_registers_hold_them() {
    // Store 0x1ff's low byte, then load it unsigned and signed.
    let load = |op: Op| {
        assembled(8, move |asm| {
            asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
            asm.load(2, 0x1ff);
            asm.emit(Op::MemStoreI8, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(2)]);
            asm.emit(op, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
        })
    };
    assert_eq!(
        results(vec![load(Op::MemLoadU8), load(Op::MemLoadI8)]),
        vec![Ok(vec![0xff]), Ok(vec![u64::MAX])]
    );
}

#[test]
fn splat_copy_and_index_work_on_arrays() {
    // [5; 4] at 0, copied to 32; r0 = the element at index r2 of the copy.
    let element = |index: u64| {
        assembled(64, move |asm| {
            asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
            asm.load(2, 5);
            asm.emit(Op::MemStoreI64, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(2)]);
            asm.emit(Op::MemFill, &[Arg::Reg(1), Arg::Imm(8), Arg::Imm(4)]);
            asm.emit(Op::AddrFrame, &[Arg::Reg(3), Arg::Imm(32)]);
            asm.emit(Op::MemCopy, &[Arg::Reg(3), Arg::Reg(1), Arg::Imm(32)]);
            asm.load(2, index);
            asm.emit(
                Op::AddrElemN,
                &[
                    Arg::Reg(3),
                    Arg::Reg(3),
                    Arg::Reg(2),
                    Arg::Imm(8),
                    Arg::Imm(4),
                ],
            );
            asm.emit(Op::MemLoadI64, &[Arg::Reg(0), Arg::Reg(3), Arg::Imm(0)]);
        })
    };
    assert_eq!(
        results(vec![element(3), element(4)]),
        vec![Ok(vec![5]), Err(Trap::OutOfBounds)]
    );
}

#[test]
fn bounds_and_advance_cut_a_slice() {
    // r0 = 16 + r1 * 8, once `r1 <= r2 <= 3` is checked.
    let cut = |start: u64, end: u64| {
        assembled(0, move |asm| {
            asm.load(1, start);
            asm.load(2, end);
            asm.load(3, 3);
            asm.emit(Op::TrapRange, &[Arg::Reg(1), Arg::Reg(2), Arg::Reg(3)]);
            asm.load(3, 16);
            asm.emit(
                Op::AddrStep,
                &[Arg::Reg(0), Arg::Reg(3), Arg::Reg(1), Arg::Imm(8)],
            );
        })
    };
    assert_eq!(
        results(vec![cut(1, 3), cut(3, 3), cut(2, 4), cut(2, 1)]),
        vec![
            Ok(vec![24]),
            Ok(vec![40]),
            Err(Trap::OutOfBounds),
            Err(Trap::OutOfBounds)
        ]
    );
}

#[test]
fn index_len_checks_a_length_in_a_register() {
    // r0 = the address of element r2 of a 3-element slice at 16.
    let element = |index: u64| {
        assembled(0, move |asm| {
            asm.load(1, 16);
            asm.load(2, index);
            asm.load(3, 3);
            asm.emit(
                Op::AddrElem,
                &[
                    Arg::Reg(0),
                    Arg::Reg(1),
                    Arg::Reg(2),
                    Arg::Reg(3),
                    Arg::Imm(4),
                ],
            );
        })
    };
    assert_eq!(
        results(vec![element(2), element(3)]),
        vec![Ok(vec![24]), Err(Trap::OutOfBounds)]
    );
}

#[test]
fn br_call_rt_runs_what_the_host_provides() {
    // `add`'s stub, and `main`, which calls it.
    let mut stub = assembled(0, |asm| {
        asm.emit(Op::BrCallRt, &[Arg::Runtime(0)]);
    });
    stub.params = 2;
    stub.registers = 3;
    let main = assembled(0, |asm| {
        asm.emit(Op::MoveImm, &[Arg::Reg(2), Arg::Imm(40)]);
        asm.emit(Op::MoveImm, &[Arg::Reg(3), Arg::Imm(2)]);
        asm.emit(Op::BrCall, &[Arg::Func(1), Arg::Reg(1)]);
        asm.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(1)]);
    });
    let module = Module {
        functions: vec![main, stub],
        runtime: Box::new(["host::add".into()]),
        ..Module::default()
    };
    let mut host = Adder::default();
    {
        let mut vm = Vm::with_runtime(&module, &mut host).expect("it loads");
        assert_eq!(vm.call(0, &[]), Ok(vec![42]));
    }
    assert_eq!(host.calls, 1);
    // No runtime, or one without the routine, is a load error.
    assert!(matches!(Vm::new(&module), Err(LoadError::NoRuntime(p)) if &*p == "host::add"));
    let module = Module {
        runtime: Box::new(["host::nowhere".into()]),
        ..module
    };
    let mut host = Adder::default();
    assert!(matches!(
        Vm::with_runtime(&module, &mut host),
        Err(LoadError::NoRuntime(_))
    ));
}
