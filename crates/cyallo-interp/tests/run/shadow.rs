//! Shadow mode on the interpreter itself: the instructions it follows,
//! where it stops, and what it won't pass.

use cyallo_air::{MemoryLoader, Options, analyze, load_with_core};
use cyallo_bytecode::encode::{Arg, Assembler};
use cyallo_bytecode::lower::{Lowered, MirChecks, lower_shadow};
use cyallo_bytecode::op::BorrowMode;
use cyallo_bytecode::{Function, Module, Op, StackMaps};
use cyallo_interp::{Memory, Runtime, RuntimeRoutine, Trap, Unmodelled, Unsound, Vm};

/// Loads `source` as `main.ya` and lowers it for shadow mode, MIR's
/// problems let through.
fn shadow_lowered(source: &str) -> Lowered {
    let loader = MemoryLoader::new().file("main.ya", source);
    let (program, root) = load_with_core(&loader, "main.ya", Options::default());
    root.expect("the entry file loads");
    let analysis = analyze(&program).expect("a thread starts");
    let mir = cyallo_mir::build(&program, &analysis, std::alloc::Global).expect("a thread starts");
    let main = program
        .files
        .iter()
        .position(|f| f.path == "main.ya")
        .map(|i| cyallo_air::FileId(i as u32))
        .expect("main.ya is loaded");
    let lowered = lower_shadow(
        &program,
        &analysis,
        &mir,
        Some(&[main]),
        MirChecks::LetThrough,
    )
    .expect("nothing before MIR rejects it");
    assert!(lowered.errors.is_empty(), "everything lowers");
    lowered
}

#[test]
fn shadow_code_runs_the_same_on_the_plain_interpreter() {
    let source = "fn twice(x: &mut i64) { x.* = x.* * 2; }
                  fn main() -> i64 {
                      let mut a: i64 = 3;
                      twice(&mut a);
                      let r = &a;
                      r.* + a
                  }";
    let lowered = shadow_lowered(source);
    let main = lowered.module.function("main").expect("lowered");
    let plain = Vm::new(&lowered.module)
        .expect("it verifies")
        .call(main, &[]);
    let shadowed = Vm::new(&lowered.module)
        .expect("it verifies")
        .with_shadow()
        .call(main, &[]);
    assert_eq!(plain, Ok(vec![12]));
    assert_eq!(shadowed, plain);
}

#[test]
fn only_shadow_lowering_emits_the_shadow_instructions() {
    let source = "fn main() -> i64 { let mut a: i64 = 3; let r = &mut a; r.* = 4; a }";
    let shadow = cyallo_bytecode::disasm::module(&shadow_lowered(source).module);
    for mnemonic in ["shadow.borrow", "shadow.dead.reg"] {
        assert!(shadow.contains(mnemonic), "{mnemonic} in\n{shadow}");
    }
    let (_, plain) = super::lowered(source);
    let plain = cyallo_bytecode::disasm::module(&plain.module);
    assert!(!plain.contains("shadow."), "{plain}");
}

#[test]
fn shadow_lowering_keeps_what_the_peephole_would_fold() {
    // Inlined, `twice` is gone from `main`: its call is a `br.call` here.
    let source = "fn twice(x: i64) -> i64 { x + x } fn main() -> i64 { twice(4) }";
    let text = cyallo_bytecode::disasm::module(&shadow_lowered(source).module);
    assert!(text.contains("br.call"), "{text}");
    let (_, plain) = super::lowered(source);
    let plain = cyallo_bytecode::disasm::module(&plain.module);
    assert!(!plain.contains("br.call"), "{plain}");
}

#[test]
fn a_shadow_instruction_naming_registers_beyond_the_frame_does_not_verify() {
    let function = assembled(0, |asm| {
        asm.emit(Op::ShadowMoveReg, &[Arg::Reg(3), Arg::Imm(2)]);
    });
    let module = Module {
        functions: vec![function],
        ..Module::default()
    };
    assert!(Vm::new(&module).is_err());
}

#[test]
fn a_violation_is_located_at_its_instruction() {
    let source = "fn main() -> i64 { let r; { let x: i64 = 5; r = &x; } r.* }";
    let lowered = shadow_lowered(source);
    let main = lowered.module.function("main").expect("lowered");
    // Run plainly, the dangling read finds the value still there.
    assert_eq!(
        Vm::new(&lowered.module)
            .expect("it verifies")
            .call(main, &[]),
        Ok(vec![5])
    );
    let mut vm = Vm::new(&lowered.module).expect("it verifies").with_shadow();
    assert_eq!(
        vm.call(main, &[]),
        Err(Trap::Unsound(Unsound::UseAfterStorageEnd))
    );
    let (function, offset) = vm.trap_location().expect("an instruction raised it");
    assert_eq!(function, main);
    let code = &lowered.module.functions[function as usize].code;
    let insn = cyallo_bytecode::decode::decode(code, offset as usize).expect("it decodes");
    assert!(
        insn.op.mnemonic().starts_with("mem.load"),
        "stopped at {}",
        insn.op.mnemonic()
    );
}

/// A function of `registers` registers, one returned, and `area` bytes,
/// from what `build` assembles.
fn assembled(area: u32, build: impl Fn(&mut Assembler)) -> Function {
    let mut asm = Assembler::new();
    build(&mut asm);
    asm.emit(Op::BrRet, &[]);
    let code = asm.finish().expect("it lays out");
    Function {
        name: "f".to_owned(),
        code: code.bytes.into_boxed_slice(),
        registers: 4,
        returns: 1,
        params: 0,
        area,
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

/// What a function that borrows an 8-byte local as `mode` and then stores
/// through the reference gives, run in shadow mode.
fn stores_through(mode: BorrowMode) -> Result<Vec<u64>, Trap> {
    let function = assembled(8, |asm| {
        asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
        asm.emit(
            Op::ShadowBorrow,
            &[Arg::Reg(1), Arg::Imm(8), Arg::Imm(mode.value())],
        );
        asm.emit(Op::MoveImm, &[Arg::Reg(2), Arg::Imm(7)]);
        asm.emit(Op::MemStoreI64, &[Arg::Reg(1), Arg::Imm(0), Arg::Reg(2)]);
        asm.emit(Op::MemLoadI64, &[Arg::Reg(0), Arg::Reg(1), Arg::Imm(0)]);
    });
    let module = Module {
        functions: vec![function],
        ..Module::default()
    };
    Vm::new(&module)
        .expect("it verifies")
        .with_shadow()
        .call(0, &[])
}

#[test]
fn only_a_shared_borrow_is_read_only() {
    assert_eq!(
        stores_through(BorrowMode::Shared),
        Err(Trap::Unsound(Unsound::WriteThroughShared))
    );
    assert_eq!(stores_through(BorrowMode::Mutable), Ok(vec![7]));
    // A two-phase borrow's first write starts it.
    assert_eq!(stores_through(BorrowMode::TwoPhase), Ok(vec![7]));
}

#[test]
fn shadow_instructions_with_a_bad_mode_do_not_verify() {
    let function = assembled(8, |asm| {
        asm.emit(Op::AddrFrame, &[Arg::Reg(1), Arg::Imm(0)]);
        asm.emit(Op::ShadowBorrow, &[Arg::Reg(1), Arg::Imm(8), Arg::Imm(9)]);
    });
    let module = Module {
        functions: vec![function],
        ..Module::default()
    };
    assert!(Vm::new(&module).is_err());
}

/// A host with one routine the shadow interpreter doesn't follow.
struct Opaque;

impl Runtime for Opaque {
    fn find(&self, path: &str) -> Option<RuntimeRoutine> {
        (path == "host::opaque").then_some(RuntimeRoutine {
            id: 0,
            params: 0,
            returns: 1,
        })
    }

    fn call(
        &mut self,
        _id: u32,
        _memory: &Memory<'_>,
        _args: &[u64],
        out: &mut [u64],
    ) -> Result<(), Trap> {
        out[0] = 1;
        Ok(())
    }
}

#[test]
fn a_routine_the_shadow_cannot_follow_is_an_error_not_a_pass() {
    let mut stub = assembled(0, |asm| asm.emit(Op::BrCallRt, &[Arg::Runtime(0)]));
    stub.registers = 1;
    let module = Module {
        functions: vec![stub],
        runtime: Box::new(["host::opaque".into()]),
        ..Module::default()
    };
    let mut host = Opaque;
    let plain = Vm::with_runtime(&module, &mut host)
        .expect("it loads")
        .call(0, &[]);
    assert_eq!(plain, Ok(vec![1]));
    let mut host = Opaque;
    let shadowed = Vm::with_runtime(&module, &mut host)
        .expect("it loads")
        .with_shadow()
        .call(0, &[]);
    assert_eq!(
        shadowed,
        Err(Trap::Unsound(Unsound::Unmodelled(Unmodelled::Runtime(0))))
    );
}
