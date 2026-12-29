//! Cyallo's interpreter, the first execution tier (Q39).
//!
//! It runs verified bytecode on a register stack of its own, not on Rust's
//! stack: a frame is a window of 64-bit registers, and a call's frame starts
//! at the caller's call window, so results and arguments never move twice.
//! Beside it is the task's frame block, native memory where the frame
//! areas lie one above another, and values that live in memory are kept
//! (Q39.7): those whose address is taken, and arrays. An address is a
//! host pointer, as in every tier (Q43.14). One into the frame block is
//! checked on every access to be in the running frame's area or a
//! caller's; any other, one into the module's read-only data (its text
//! literals) or into the task's heap ([`heap`], Q44.7), only in a debug
//! build. A write to the data traps in any build. When the block grows it may move, and
//! every reference into it is shifted through the stack maps lowering
//! builds ([`relocate`]), as Go moves a goroutine's stack.
//! Each function has a tier-up budget, as V8's: entering a function charges
//! its size and each `br.loop` the loop's, and when the budget runs out its
//! slow path is where the safepoint poll, the stack check and a request to
//! tier up go (Q39.9). A request reaches the baseline JIT ([`jit`]) if the
//! VM has one ([`Vm::with_baseline`]).
//!
//! **Shadow mode** ([`Vm::with_shadow`], `docs/shadow_mode.md`) runs the same
//! handlers from a loop of its own that first checks each instruction
//! against what it knows of every register and byte: whether it holds a
//! value, and which borrows may use it. It is how the borrow checker's word
//! is tested from what programs do.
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
//! (Q39.3), and two backends run it ([`dispatch`]): a `match` loop, and a
//! table of handlers that tail-call each other with `become`. Every build takes the table with `become`, debug builds
//! and the playground's WebAssembly included, unless a feature names
//! another.

// Enabled for the `match` loop too: the compiler rejects `become` without it
// even in code a `cfg` leaves out.
#![feature(explicit_tail_calls)]
#![expect(incomplete_features)]

mod area;
mod bigint;
mod collect;
mod cx;
mod dispatch;
mod exec;
mod heap;
mod int;
mod intrinsic;
mod jit;
mod release;
mod relocate;
mod runtime;
mod shadow;
mod slots;
mod trace;
#[cfg(baseline_jit)]
mod worker;

use std::fmt;

use cyallo_bytecode::decode::instructions;
use cyallo_bytecode::{Module, Op, VerifyError, verify};

use cx::{Calls, Cx, Fuel, Limits, Parts, area_above, full_budget};
use intrinsic::{Intrinsic, MAX_REGISTERS};

pub use bigint::int_value;
pub use collect::GcStress;
pub use cx::{BUDGET_FACTOR, RC_HEADER};
pub use heap::DEFAULT_HEAP_BYTES;
pub use jit::{Compile, JitStats};
pub use runtime::{Memory, Runtime, RuntimeRoutine};
pub use shadow::{Unmodelled, Unsound};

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
    /// A routine the host provides failed ([`Runtime::call`]).
    Host,
    /// A call through a trait object found no function with its frame:
    /// a bad vtable index or slot.
    BadVtable,
    /// Code run while checking used up its fuel (Q17.5, [`Vm::with_fuel`]).
    Fuel,
    /// Calls run while checking nested too deeply ([`Vm::with_fuel`]).
    TooDeep,
    /// The heap would grow past its limit ([`Vm::with_heap_limit`]).
    OutOfMemory,
    /// Code run while checking had to decide something it can't yet, as
    /// whether a type with a generic parameter in it is `u8` (Q44.8): a
    /// host routine says so.
    Undecided,
    /// A routine the host provides refused what it was given, for the
    /// reason given: an error in the program, reported where it called.
    Refused(&'static str),
    /// Shadow mode ([`Vm::with_shadow`]) saw the program do what no
    /// accepted program may.
    Unsound(Unsound),
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match *self {
            Self::Refused(why) => why,
            Self::Unsound(unsound) => return write!(f, "{unsound}"),
            Self::Overflow => "integer arithmetic overflowed",
            Self::DivideByZero => "an integer was divided by zero",
            Self::ShiftOverflow => "a shift by at least the width of its type",
            Self::Unreachable => "unreachable code was reached",
            Self::NoReturn => "a call that never returns returned",
            Self::StackOverflow => "the stack overflowed",
            Self::Arguments => "the call was given the wrong number of arguments",
            Self::BadAddress => "a load or store went outside the memory it may reach",
            Self::OutOfBounds => "an index was out of bounds",
            Self::CharBoundary => "text was cut inside a character",
            Self::WorkLimit => "the run went past its work limit",
            Self::Host => "a routine the host provides failed",
            Self::BadVtable => "a call through a trait object found no function",
            Self::Fuel => "the run used up its fuel",
            Self::TooDeep => "calls nested too deeply",
            Self::OutOfMemory => "the heap ran out of memory",
            Self::Undecided => "the run needed what isn't known yet",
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
    /// It calls a runtime routine the host doesn't provide (Q43.2).
    NoRuntime(Box<str>),
    /// A stub's results and parameters don't take the registers its
    /// runtime routine's do, or the routine takes more than the VM passes.
    RuntimeFrame(Box<str>),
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
            Self::IntrinsicFrame(path) | Self::RuntimeFrame(path) => {
                write!(f, "the stub of `{path}` doesn't take the registers it does")
            }
            Self::NoRuntime(path) => write!(f, "the host doesn't provide `{path}`"),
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
    /// How much work the budgets that ran out stood for, in bytes of code:
    /// what [`Vm::with_work_limit`] bounds.
    pub work: u64,
}

/// Runs a module's bytecode.
pub struct Vm<'m> {
    module: &'m Module,
    /// Each intrinsic the module invokes, by its index there.
    intrinsics: Box<[&'static Intrinsic]>,
    /// What the host provides for `br.call.rt`, if it gave anything.
    runtime: Option<&'m mut dyn Runtime>,
    /// Each runtime routine the module calls, by its index there.
    runtime_routines: Box<[RuntimeRoutine]>,
    /// The register stack, the frames and the budgets, lent to each run.
    parts: Parts,
    limits: Limits,
    /// What it counted.
    pub stats: Stats,
    /// Where the last call's trap was raised, if an instruction raised it,
    /// and the calls it was raised under.
    trapped_at: Vec<(u32, u32)>,
    /// True if calls run in shadow mode.
    shadow: bool,
    /// The baseline JIT, if asked for and this machine has one.
    jit: Option<Box<dyn jit::Tier + 'm>>,
}

impl<'m> Vm<'m> {
    /// A VM for `module`, once its bytecode is verified and every
    /// intrinsic it invokes is found. A module that calls a runtime routine
    /// needs [`Vm::with_runtime`].
    pub fn new(module: &'m Module) -> Result<Self, LoadError> {
        Self::load(module, None)
    }

    /// As [`Vm::new`], with `runtime` providing the routines `br.call.rt`
    /// calls, each found when the module loads.
    pub fn with_runtime(
        module: &'m Module,
        runtime: &'m mut dyn Runtime,
    ) -> Result<Self, LoadError> {
        Self::load(module, Some(runtime))
    }

    fn load(module: &'m Module, runtime: Option<&'m mut dyn Runtime>) -> Result<Self, LoadError> {
        verify(module)?;
        let intrinsics = module
            .intrinsics
            .iter()
            .map(|path| intrinsic::find(path).ok_or_else(|| LoadError::NoIntrinsic(path.clone())))
            .collect::<Result<Box<[_]>, _>>()?;
        let runtime_routines = module
            .runtime
            .iter()
            .map(|path| {
                let routine = runtime
                    .as_deref()
                    .and_then(|r| r.find(path))
                    .ok_or_else(|| LoadError::NoRuntime(path.clone()))?;
                let fits = |n: u32| usize::try_from(n).is_ok_and(|n| n <= MAX_REGISTERS);
                if fits(routine.params) && fits(routine.returns) {
                    Ok(routine)
                } else {
                    Err(LoadError::RuntimeFrame(path.clone()))
                }
            })
            .collect::<Result<Box<[_]>, _>>()?;
        check_stubs(module, &intrinsics, &runtime_routines)?;
        Ok(Self {
            module,
            intrinsics,
            runtime,
            runtime_routines,
            parts: Parts {
                stack: Vec::new(),
                area: area::Block::default(),
                heap: heap::Heap::default(),
                collector: collect::Collector::default(),
                frames: Vec::new(),
                budgets: module.functions.iter().map(full_budget).collect(),
            },
            limits: Limits {
                registers: DEFAULT_STACK_REGISTERS,
                area: DEFAULT_AREA_BYTES,
                work: u64::MAX,
                fuel: None,
            },
            stats: Stats::default(),
            trapped_at: Vec::new(),
            shadow: false,
            jit: None,
        })
    }

    /// Translates a function to native code once its budget runs out, and
    /// enters that when the function is called again (Q39.9). It changes
    /// nothing a program can see. Not in shadow mode or with fuel, and
    /// nothing on a machine it has no code for.
    pub fn with_baseline(mut self, compile: Compile) -> Self {
        self.jit = jit::baseline(self.module, compile);
        self
    }

    /// What the baseline JIT did over every call, if the VM has one.
    pub fn jit_stats(&self) -> Option<JitStats> {
        self.jit.as_deref().map(|jit| jit.stats())
    }

    /// Runs in shadow mode: every instruction is checked against what the
    /// run knows of each register and byte, and a program doing what no
    /// accepted program may, such as using a value after it moved or a
    /// reference after its storage ended, stops with [`Trap::Unsound`].
    /// Meant for modules lowered for it, which carry the `shadow.*`
    /// instructions it follows; it is slow.
    pub fn with_shadow(mut self) -> Self {
        self.shadow = true;
        self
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

    /// Keeps the frame block where it is when it grows, in room reserved for
    /// the area limit, so an address into it stays good. By default it is
    /// copied to a bigger block, as Go copies a goroutine's stack, and the
    /// stack maps shift what points into it, which they don't reach in the
    /// heap: a reference to a frame held in a `Vec` is left behind.
    pub fn with_stable_frames(mut self) -> Self {
        self.parts.area.keep_in_place();
        self
    }

    /// Sets how many bytes the heap's pages may take; past it, an
    /// allocation traps with [`Trap::OutOfMemory`].
    pub fn with_heap_limit(mut self, bytes: usize) -> Self {
        self.parts.heap.set_limit(bytes);
        self.parts.collector.fit(bytes);
        self
    }

    /// Collects as `stress` says: slow, and meant for tests, where it shows
    /// a `gc` pointer the stack maps miss, or a write with no barrier.
    pub fn with_gc_stress(mut self, stress: GcStress) -> Self {
        self.parts.collector.stress(stress);
        self
    }

    /// How many times the collector has run.
    pub fn gc_cycles(&self) -> u64 {
        self.parts.collector.cycles
    }

    /// Collects between calls, when no frame holds anything, until nothing
    /// more is freed, as what a dead object had pinned dies a cycle later.
    /// What is left is held by a pin or a root, or leaked. The results of
    /// the last call are gone.
    pub fn collect_garbage(&mut self) {
        // Any function will do: none runs.
        if self.module.functions.is_empty() {
            return;
        }
        let parts = std::mem::take(&mut self.parts);
        let calls = Calls {
            intrinsics: &self.intrinsics,
            runtime: None,
            runtime_routines: &self.runtime_routines,
            jit: None,
        };
        let mut cx = Cx::new(self.module, calls, 0, parts, self.limits);
        let mut live = cx.heap.live_blocks();
        loop {
            cx.collect(None);
            let left = cx.heap.live_blocks();
            if left == live {
                break;
            }
            live = left;
        }
        self.parts = cx.into_parts();
    }

    /// How many blocks on the heap are live: what is left once a run
    /// dropped everything it owned is a leak.
    pub fn live_blocks(&self) -> usize {
        self.parts.heap.live_blocks()
    }

    /// Stops each call with [`Trap::WorkLimit`] once it has done more than
    /// `work`, in bytes of code run as the budgets count them: each time a
    /// function's budget runs out, its size times [`BUDGET_FACTOR`] is
    /// counted. So the limit bounds the work a call does, whatever the size
    /// of the functions it runs, checked on the slow path only, where V8
    /// checks for a request to stop.
    pub fn with_work_limit(mut self, work: u64) -> Self {
        self.limits.work = work;
        self
    }

    /// Where the last call's trap was raised, when an instruction raised
    /// it: the function's index and the instruction's offset in its code,
    /// which the function's `locations` map to MIR.
    pub fn trap_location(&self) -> Option<(u32, u32)> {
        self.trapped_at.first().copied()
    }

    /// [`Vm::trap_location`], then where each function waiting at a call
    /// made it, innermost first: the caller's index and its call's offset.
    pub fn trap_trace(&self) -> &[(u32, u32)] {
        &self.trapped_at
    }

    /// Counts as code run while checking does (Q17.5), as Zig counts
    /// `comptime` code: each call and each loop back edge costs one unit
    /// of `fuel`, and calls nest at most `depth` deep, with [`Trap::Fuel`]
    /// and [`Trap::TooDeep`] past them. Tier-up budgets aren't kept then,
    /// so the count never depends on how large the code is.
    pub fn with_fuel(mut self, fuel: u64, depth: usize) -> Self {
        self.limits.fuel = Some(Fuel { units: fuel, depth });
        self
    }

    /// Calls function `function` with `args`, one value per parameter
    /// register, and gives its result registers. A result that lives in
    /// memory is left at the bottom of the frame block, and the one result
    /// register is its address, which [`Vm::memory`] reads until the next
    /// call.
    pub fn call(&mut self, function: u32, args: &[u64]) -> Result<Vec<u64>, Trap> {
        let f = &self.module.functions[function as usize];
        if args.len() != f.params as usize {
            return Err(Trap::Arguments);
        }
        let returns = f.returns as usize;
        let parts = std::mem::take(&mut self.parts);
        let calls = Calls {
            intrinsics: &self.intrinsics,
            runtime: self.runtime.as_deref_mut().map(|r| r as &mut dyn Runtime),
            runtime_routines: &self.runtime_routines,
            // Shadow mode watches each instruction, and fuel counts each
            // call and back edge: both need the interpreter.
            jit: match self.jit.as_deref_mut() {
                Some(jit) if !self.shadow && self.limits.fuel.is_none() => Some(jit),
                _ => None,
            },
        };
        let mut cx = Cx::new(self.module, calls, function, parts, self.limits);
        let result = run(&mut cx, args, self.shadow);
        // Only a run that returned has them: one refused its first frame
        // never made the stack.
        let out = result.map(|()| cx.stack[..returns].to_vec());
        self.trapped_at = std::mem::take(&mut cx.trapped_at);
        self.stats.interrupts += cx.interrupts;
        self.stats.work += cx.work;
        self.parts = cx.into_parts();
        out
    }

    /// The memory the last call left: its frame block, a result in memory
    /// at the bottom, and the module's data.
    pub fn memory(&self) -> Memory<'_> {
        Memory::new(
            self.parts.area.bytes(usize::MAX),
            &self.module.data,
            &self.parts.heap,
        )
    }
}

/// Checks that each function invoking an intrinsic or a runtime routine
/// has the frame it reads and writes: as many result and parameter
/// registers.
fn check_stubs(
    module: &Module,
    intrinsics: &[&'static Intrinsic],
    runtime: &[RuntimeRoutine],
) -> Result<(), LoadError> {
    for function in &module.functions {
        let frame = (function.params, function.returns);
        for insn in instructions(&function.code).flatten() {
            let Ok(k) = usize::try_from(insn.operand(0)) else {
                continue;
            };
            match insn.op {
                Op::BrCallIntr => match intrinsics.get(k) {
                    Some(i) if frame != (i.params, i.returns) => {
                        return Err(LoadError::IntrinsicFrame(i.path.into()));
                    }
                    _ => {}
                },
                Op::BrCallRt => match runtime.get(k) {
                    Some(r) if frame != (r.params, r.returns) => {
                        return Err(LoadError::RuntimeFrame(module.runtime[k].clone()));
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    Ok(())
}

/// Runs the function `cx` starts in, with `args`, in a frame at the
/// bottom of the stack.
fn run(cx: &mut Cx<'_>, args: &[u64], shadow: bool) -> Result<(), Trap> {
    let f = cx.function;
    cx.reserve(f.registers as usize)?;
    // The room for a result in memory comes first in the frame block, then
    // the frame's area. The block is reserved before the arguments go in,
    // so a host's value is never shifted.
    let result = f.indirect_result as usize;
    cx.area_base = area_above(result);
    cx.reserve_area(cx.area_base + f.area as usize, 0)?;
    let returns = f.returns as usize;
    cx.stack[returns..returns + args.len()].copy_from_slice(args);
    if result > 0 {
        cx.stack[0] = cx.frame_address(0) - cx.area_base as u64;
    }
    cx.charge(f.code.len())?;
    trace::interp_call(&f.name, 0);
    let fp = cx.frame(0);
    if shadow {
        shadow::run(cx, f.code.as_ptr(), fp)
    } else {
        match cx.start(fp) {
            cx::Step::Go(ip, fp) => dispatch::run(cx, ip, fp),
            cx::Step::Done(result) => result,
        }
    }
}
