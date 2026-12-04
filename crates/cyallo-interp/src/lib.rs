//! Cyallo's interpreter, the first execution tier (Q39).
//!
//! It runs verified bytecode on a register stack of its own, not on Rust's
//! stack: a frame is a window of 64-bit registers, and a call's frame starts
//! at the caller's call window, so results and arguments never move twice.
//! Beside it is a byte stack of frame areas, where values that live in
//! memory are kept (Q39.7): those whose address is taken, and arrays. An
//! address is an offset into it, checked on every access to be in the
//! running frame's area or a caller's. Below the first area is the
//! module's read-only data, its text literals: loads read it, and a write
//! there traps.
//! Each function has a tier-up budget, as V8's: entering a function charges
//! its size and each `br.loop` the loop's, and when the budget runs out its
//! slow path is where the safepoint poll, the stack check and a request to
//! tier up go (Q39.9). There is no JIT yet, so a request only counts.
//!
//! **Shape** (after V8's Ignition and JavaScriptCore's LLInt, see the
//! [interpreter reference](../../docs/interpreter_reference.md)). Every
//! handler takes the same three things: the run's state ([`cx::Cx`]), a
//! pointer to the code past the opcode, and a pointer to the frame's
//! register 0. The two pointers are what changes on every instruction, so
//! they travel as arguments, which keeps them in machine registers, as
//! V8 and LLInt pin theirs. A jump is pointer arithmetic, a call moves the
//! frame pointer to the call window, and the stack is reached through the
//! frame pointer alone; positions are kept as indices only where the stack
//! may move: in a waiting caller's frame, and across a call that grows it.
//!
//! **Dispatch** (Q39.6). Each instruction's body is written once
//! ([`exec`]), generic over the operand width so it is generated per width
//! (Q39.3), and three backends run it ([`dispatch`]): a `match` loop, and a
//! table of handlers that tail-call each other, either trusting LLVM or
//! with `become`. Optimized builds for x86-64 and ARM64 take the table with
//! `become`, and every other build the loop, unless a feature names one.

#![cfg_attr(dispatch = "become", feature(explicit_tail_calls))]
#![cfg_attr(dispatch = "become", expect(incomplete_features))]

mod cx;
mod dispatch;
mod exec;
mod int;
mod intrinsic;

use std::fmt;

use cyallo_bytecode::decode::instructions;
use cyallo_bytecode::{Module, Op, VerifyError, verify};

use cx::{Cx, Limits, Parts, area_above, full_budget};
use intrinsic::Intrinsic;

pub use cx::BUDGET_FACTOR;

/// Why running stopped before returning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trap {
    /// Integer arithmetic overflowed (Q17.3).
    Overflow,
    /// An integer was divided by zero.
    DivideByZero,
    /// A shift by at least the width of its type.
    ShiftOverflow,
    /// Code MIR says can't be reached was reached.
    Unreachable,
    /// A call that never returns returned.
    NoReturn,
    /// The register stack or the frame areas would grow past their limit.
    StackOverflow,
    /// A call from the host with the wrong number of arguments.
    Arguments,
    /// A load, store or copy through an address outside the frame areas
    /// in use.
    BadAddress,
    /// An array's index was not below its length.
    OutOfBounds,
    /// Text was cut inside a character.
    CharBoundary,
    /// The run went past its work limit ([`Vm::with_work_limit`]).
    WorkLimit,
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Overflow => "integer arithmetic overflowed",
            Self::DivideByZero => "an integer was divided by zero",
            Self::ShiftOverflow => "a shift by at least the width of its type",
            Self::Unreachable => "unreachable code was reached",
            Self::NoReturn => "a call that never returns returned",
            Self::StackOverflow => "the stack overflowed",
            Self::Arguments => "the call was given the wrong number of arguments",
            Self::BadAddress => "a load or store went outside the stack",
            Self::OutOfBounds => "an index was out of bounds",
            Self::CharBoundary => "text was cut inside a character",
            Self::WorkLimit => "the run went past its work limit",
        })
    }
}

/// Why a module can't be loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// Its bytecode doesn't verify: a bug in lowering.
    Verify(VerifyError),
    /// It invokes an intrinsic the VM doesn't have (Q43.2).
    NoIntrinsic(Box<str>),
    /// A stub's results and parameters don't take the registers its
    /// intrinsic's do.
    IntrinsicFrame(Box<str>),
}

impl From<VerifyError> for LoadError {
    fn from(error: VerifyError) -> Self {
        Self::Verify(error)
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verify(error) => write!(f, "the bytecode doesn't verify: {error}"),
            Self::NoIntrinsic(path) => write!(f, "the VM has no intrinsic `{path}`"),
            Self::IntrinsicFrame(path) => {
                write!(f, "the stub of `{path}` doesn't take the registers it does")
            }
        }
    }
}

/// The most registers the stack holds by default: 8 MiB of them.
pub const DEFAULT_STACK_REGISTERS: usize = 1 << 20;

/// The most bytes the frame areas take by default: 8 MiB.
pub const DEFAULT_AREA_BYTES: usize = 8 << 20;

/// What the VM counted while running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// How many times a function's budget ran out: each a request to tier
    /// up, a safepoint poll and a stack check.
    pub interrupts: u64,
}

/// Runs a module's bytecode.
pub struct Vm<'m> {
    module: &'m Module,
    /// Each intrinsic the module invokes, by its index there.
    intrinsics: Box<[&'static Intrinsic]>,
    /// The register stack, the frames and the budgets, lent to each run.
    parts: Parts,
    limits: Limits,
    /// What it counted.
    pub stats: Stats,
}

impl<'m> Vm<'m> {
    /// A VM for `module`, once its bytecode is verified and every
    /// intrinsic it invokes is found.
    pub fn new(module: &'m Module) -> Result<Self, LoadError> {
        verify(module)?;
        let intrinsics = module
            .intrinsics
            .iter()
            .map(|path| intrinsic::find(path).ok_or_else(|| LoadError::NoIntrinsic(path.clone())))
            .collect::<Result<Box<[_]>, _>>()?;
        check_stubs(module, &intrinsics)?;
        Ok(Self {
            module,
            intrinsics,
            parts: Parts {
                stack: Vec::new(),
                area: Vec::new(),
                frames: Vec::new(),
                budgets: module.functions.iter().map(full_budget).collect(),
            },
            limits: Limits {
                registers: DEFAULT_STACK_REGISTERS,
                area: DEFAULT_AREA_BYTES,
                work: u64::MAX,
            },
            stats: Stats::default(),
        })
    }

    /// Sets how many registers the stack may hold.
    pub fn with_stack_limit(mut self, registers: usize) -> Self {
        self.limits.registers = registers;
        self
    }

    /// Sets how many bytes the frame areas may take.
    pub fn with_area_limit(mut self, bytes: usize) -> Self {
        self.limits.area = bytes;
        self
    }

    /// Stops each call with [`Trap::WorkLimit`] once budgets have run out
    /// `interrupts` times in it. A budget is a function's size times
    /// [`BUDGET_FACTOR`], so this bounds the work a call does, checked on
    /// the slow path only, where V8 checks for a request to stop.
    pub fn with_work_limit(mut self, interrupts: u64) -> Self {
        self.limits.work = interrupts;
        self
    }

    /// Calls function `function` with `args`, one value per parameter
    /// register, and gives its result registers. A result that lives in
    /// memory is left just above the module's data, and the one result
    /// register is its address.
    pub fn call(&mut self, function: u32, args: &[u64]) -> Result<Vec<u64>, Trap> {
        let f = &self.module.functions[function as usize];
        if args.len() != f.params as usize {
            return Err(Trap::Arguments);
        }
        let returns = f.returns as usize;
        let parts = std::mem::take(&mut self.parts);
        let mut cx = Cx::new(self.module, &self.intrinsics, function, parts, self.limits);
        let result = run(&mut cx, args);
        let out = cx.stack[..returns].to_vec();
        self.stats.interrupts += cx.interrupts;
        self.parts = cx.into_parts();
        result.map(|()| out)
    }
}

/// Checks that each function invoking an intrinsic has the frame the
/// intrinsic reads and writes: as many result and parameter registers.
fn check_stubs(module: &Module, intrinsics: &[&'static Intrinsic]) -> Result<(), LoadError> {
    for function in &module.functions {
        for insn in instructions(&function.code).flatten() {
            if insn.op != Op::BrCallIntr {
                continue;
            }
            let Some(intrinsic) = usize::try_from(insn.operand(0))
                .ok()
                .and_then(|k| intrinsics.get(k))
            else {
                continue;
            };
            if function.params != intrinsic.params || function.returns != intrinsic.returns {
                return Err(LoadError::IntrinsicFrame(intrinsic.path.into()));
            }
        }
    }
    Ok(())
}

/// Runs the function `cx` starts in, with `args`, in a frame at the
/// bottom of the stack.
fn run(cx: &mut Cx<'_>, args: &[u64]) -> Result<(), Trap> {
    let f = cx.function;
    cx.reserve(f.registers as usize)?;
    let returns = f.returns as usize;
    cx.stack[returns..returns + args.len()].copy_from_slice(args);
    // The module's read-only data comes first, then the room for a result
    // in memory, then the frame's area.
    let data = &cx.module().data;
    cx.reserve_area(data.len())?;
    cx.area[..data.len()].copy_from_slice(data);
    cx.data_end = data.len();
    let result_at = area_above(cx.data_end);
    let result = f.indirect_result as usize;
    if result > 0 {
        cx.stack[0] = result_at as u64;
    }
    cx.area_base = area_above(result_at + result);
    cx.reserve_area(cx.area_base + f.area as usize)?;
    cx.charge(f.code.len())?;
    let fp = cx.frame(0);
    dispatch::run(cx, f.code.as_ptr(), fp)
}
