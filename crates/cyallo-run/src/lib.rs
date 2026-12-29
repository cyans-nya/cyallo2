//! Running a program: what `cyallo run` and the playground's Run button do.
//!
//! A program runs from `main`, which the host requires to be a plain `proc`
//! with no parameters, found in the component's root module, imports
//! included (the design note's "Entry points"). The program must check
//! first, MIR's checks included: MIR is built only from a checked program,
//! and one it rejects isn't run. Then `main`'s file is
//! lowered to bytecode with every instance it calls, and `main` is called
//! on the interpreter (Q39).
//!
//! A run shows what `main` returns: nothing for `()`, a primitive's value,
//! and the type of anything else, which isn't shown yet. What the program
//! prints through the built-in `debug` component goes to a sink the host
//! gives, as it runs (Q43.4): `cyallo run` gives standard error, and the
//! playground the Run tab.

use std::alloc::Global;
use std::io;

use cyallo_air::types::TyKind;
use cyallo_air::{Analysis, ComponentId, Program, Res, ThreadError};
use cyallo_bytecode::lower::{
    LowerError, MirChecks, Rejected, Scalar, Unlowered, gate, gate_earlier, lower, lower_shadow,
};
use cyallo_hir::hir::RoutineKind;
use cyallo_interp::{Compile, LoadError, Memory, Runtime, RuntimeRoutine, Trap, Vm};
pub use cyallo_interp::{
    DEFAULT_AREA_BYTES, DEFAULT_HEAP_BYTES, DEFAULT_STACK_REGISTERS, GcEvent, GcStress, JitStats,
};
use cyallo_mir::{BuildError, MirError, listed, to_fix};

/// The routine a program runs from.
pub const MAIN: &str = "main";

/// How far a run may go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How many registers the interpreter's stack may hold.
    pub stack_registers: usize,
    /// How many bytes the frame areas may take, where arrays and whatever
    /// has its address taken live ([`Vm::with_area_limit`]).
    pub area_bytes: usize,
    /// How much work a run may do, in bytes of code as the interpreter's
    /// budgets count them ([`Vm::with_work_limit`]).
    pub work: u64,
    /// True to run in shadow mode: lowered with the instructions that tell
    /// the interpreter of each borrow, move and end of storage, and run on
    /// the shadow interpreter, which stops with [`Trap::Unsound`] at what
    /// no accepted program may do (`docs/shadow_mode.md`). Much slower.
    pub shadow: bool,
    /// True to keep the frame block where it is when it grows
    /// ([`Vm::with_stable_frames`]), so a reference to a frame held in the
    /// heap stays good (Q58).
    pub stable_frames: bool,
    /// How much more often than it would the collector runs
    /// ([`Vm::with_gc_stress`]), which shows a `gc` pointer the stack maps
    /// miss, or a write with no barrier. Slow.
    pub gc_stress: GcStress,
    /// How many bytes the heap may take, if not the interpreter's default
    /// ([`Vm::with_heap_limit`]).
    pub heap: Option<usize>,
    /// True to translate hot functions to native code
    /// ([`Vm::with_baseline`]).
    pub jit: bool,
}

impl Default for Limits {
    /// The interpreter's stack limits, no work limit, and no shadow mode.
    fn default() -> Self {
        Self {
            stack_registers: DEFAULT_STACK_REGISTERS,
            area_bytes: DEFAULT_AREA_BYTES,
            work: u64::MAX,
            shadow: false,
            stable_frames: false,
            gc_stress: GcStress::Off,
            heap: None,
            jit: false,
        }
    }
}

/// A run that returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    /// What `main` returned.
    pub result: Returned,
    /// How many times a budget ran out: a measure of the work done.
    pub interrupts: u64,
    /// How many heap blocks were still live when `main` returned: what it
    /// leaked, as dropping everything it owned frees every block. With
    /// [`Limits::gc_stress`], garbage is collected first; without it, `gc`
    /// objects count until a cycle frees them.
    pub live_blocks: usize,
    /// How many times the collector ran.
    pub gc_cycles: u64,
    /// What the baseline JIT did, if the run had one.
    pub jit: Option<JitStats>,
}

/// What `main` returned, as a run shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Returned {
    /// `()`.
    Unit,
    /// A primitive's value, as Cyallo writes it: `42`, `true`, `'a'`.
    Value(String),
    /// A value of a type not shown yet, named.
    Unshown { ty: String },
}

/// Why a program didn't run, or stopped.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RunError {
    /// The program has errors to fix first.
    #[error("not run: {}", to_fix(*.errors))]
    Unchecked { errors: usize },
    /// MIR's checks found problems, such as a use after a move.
    #[error("not run: the program has problems to fix first{}", listed(.0))]
    Mir(Vec<MirError>),
    /// A thread to build MIR on couldn't be started.
    #[error(transparent)]
    Thread(ThreadError),
    /// The root module has no `main`, or two `*` imports give it.
    #[error("nothing to run: the root module has no `{MAIN}`")]
    NoMain,
    /// `main` is something other than a plain `proc` with no parameters.
    #[error("`{MAIN}` can't be run: it must be a `proc` with no parameters")]
    BadMain,
    /// `main`, or what it calls, isn't lowered to bytecode yet. Each error
    /// is one step from `main` down to what stopped it.
    #[error("`{MAIN}` can't be run yet{}", listed(.0))]
    NotLowered(Vec<LowerError>),
    /// The module doesn't load: its bytecode doesn't verify, a bug in
    /// lowering, or it invokes an intrinsic the VM doesn't have.
    #[error(transparent)]
    Load(LoadError),
    /// The run stopped.
    #[error("program terminated: {0}")]
    Trap(Trap),
}

impl From<Rejected> for RunError {
    fn from(rejected: Rejected) -> Self {
        match rejected {
            Rejected::Earlier { errors } => Self::Unchecked { errors },
            Rejected::Mir(errors) => Self::Mir(errors),
        }
    }
}

impl From<BuildError> for RunError {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::Unchecked { errors } => Self::Unchecked { errors },
            BuildError::Thread(error) => Self::Thread(error),
        }
    }
}

/// How a run is lowered and what stops it before it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Plain bytecode, on the plain interpreter.
    Plain,
    /// Shadow mode, with MIR's problems stopping the run or not.
    Shadow(MirChecks),
}

/// Runs `main` from `component` of `program` within `limits`. What it
/// prints through `debug` is written to `debug` as it runs.
pub fn run(
    program: &Program,
    analysis: &Analysis,
    component: ComponentId,
    limits: Limits,
    debug: &mut dyn io::Write,
) -> Result<Ran, RunError> {
    run_watched(program, analysis, component, limits, debug, &mut |_| {})
}

/// As [`run`], telling `collector` what the collector does while `main`
/// runs, so a host can time its pauses and show what it freed.
pub fn run_watched(
    program: &Program,
    analysis: &Analysis,
    component: ComponentId,
    limits: Limits,
    debug: &mut dyn io::Write,
    collector: &mut dyn FnMut(GcEvent),
) -> Result<Ran, RunError> {
    let mode = if limits.shadow {
        Mode::Shadow(MirChecks::Enforce)
    } else {
        Mode::Plain
    };
    let host = Host {
        out: debug,
        collector,
    };
    run_in(program, analysis, component, limits, host, mode)
}

/// As [`run`] in shadow mode, but a program MIR's borrow and move checks
/// reject is run all the same, to see what it does: this is how the
/// checker is tested, by the programs it should have stopped. An error
/// before MIR still stops it. Not for running a program: what MIR rejected
/// may be unsound, and the shadow interpreter is what says so.
pub fn run_rejected(
    program: &Program,
    analysis: &Analysis,
    component: ComponentId,
    limits: Limits,
    debug: &mut dyn io::Write,
) -> Result<Ran, RunError> {
    let mode = Mode::Shadow(MirChecks::LetThrough);
    let host = Host {
        out: debug,
        collector: &mut |_| {},
    };
    run_in(program, analysis, component, limits, host, mode)
}

fn run_in(
    program: &Program,
    analysis: &Analysis,
    component: ComponentId,
    limits: Limits,
    mut host: Host<'_>,
    mode: Mode,
) -> Result<Ran, RunError> {
    // First whether the program checks, which says more than a missing
    // `main` when both are so.
    let mir = cyallo_mir::build(program, analysis, Global)?;
    match mode {
        Mode::Shadow(MirChecks::LetThrough) => gate_earlier(program, analysis)?,
        Mode::Plain | Mode::Shadow(MirChecks::Enforce) => gate(program, analysis, &mir)?,
    }
    let root = analysis.scopes.module(program.component(component).root);
    let main = match program.intern(MAIN).and_then(|name| root.get(name)) {
        Some(Res::Def(def)) => def,
        Some(_) => return Err(RunError::BadMain),
        None => return Err(RunError::NoMain),
    };
    let sig = analysis
        .types
        .routines
        .get(&main)
        .ok_or(RunError::BadMain)?;
    if sig.kind != RoutineKind::Proc || !sig.params.is_empty() || !sig.generics.is_empty() {
        return Err(RunError::BadMain);
    }
    let files = Some(&[main.file][..]);
    let lowered = match mode {
        Mode::Plain => lower(program, analysis, &mir, files)?,
        Mode::Shadow(checks) => lower_shadow(program, analysis, &mir, files, checks)?,
    };
    let Some(function) = lowered.routines.iter().position(|&def| def == main) else {
        return Err(RunError::NotLowered(why_not_lowered(&lowered.errors, MAIN)));
    };
    let function = u32::try_from(function).unwrap_or(u32::MAX);
    let mut vm = Vm::with_runtime(&lowered.module, &mut host)
        .map_err(RunError::Load)?
        .with_stack_limit(limits.stack_registers)
        .with_area_limit(limits.area_bytes)
        .with_work_limit(limits.work);
    if mode != Mode::Plain {
        vm = vm.with_shadow();
    }
    if limits.stable_frames {
        vm = vm.with_stable_frames();
    }
    if limits.gc_stress != GcStress::Off {
        vm = vm.with_gc_stress(limits.gc_stress);
    }
    if let Some(bytes) = limits.heap {
        vm = vm.with_heap_limit(bytes);
    }
    if limits.jit {
        vm = vm.with_baseline(Compile::Background);
    }
    let registers = vm.call(function, &[]).map_err(RunError::Trap)?;
    let result = match analysis.types.kind(analysis.types.named(sig.ret)) {
        TyKind::Tuple(items) if items.is_empty() => Returned::Unit,
        TyKind::Prim(prim) => match (Scalar::of(*prim), registers.first()) {
            (Some(scalar), Some(&bits)) => Returned::Value(show(scalar, bits)),
            _ => unshown(program, analysis, sig.ret),
        },
        TyKind::Ranged(range) => match (Scalar::of(range.base()), registers.first()) {
            (Some(scalar), Some(&bits)) => Returned::Value(show(scalar, bits)),
            _ => unshown(program, analysis, sig.ret),
        },
        _ => unshown(program, analysis, sig.ret),
    };
    let gc_cycles = vm.gc_cycles();
    if limits.gc_stress != GcStress::Off {
        vm.collect_garbage();
    }
    Ok(Ran {
        result,
        interrupts: vm.stats.interrupts,
        live_blocks: vm.live_blocks(),
        gc_cycles,
        jit: vm.jit_stats(),
    })
}

/// The path of `debug`'s one native routine, which hands text to the host.
const DEBUG_WRITE: &str = "debug::write";

/// `debug::write(text: &utf8)` takes an address and a length, and gives
/// nothing.
const DEBUG_WRITE_PARAMS: u32 = 2;

/// What a run gives the VM: `debug`'s routines, writing to `out`, and who
/// is told of what the collector does.
struct Host<'w> {
    out: &'w mut dyn io::Write,
    collector: &'w mut dyn FnMut(GcEvent),
}

impl Runtime for Host<'_> {
    fn find(&self, path: &str) -> Option<RuntimeRoutine> {
        (path == DEBUG_WRITE).then_some(RuntimeRoutine {
            id: 0,
            params: DEBUG_WRITE_PARAMS,
            returns: 0,
        })
    }

    fn call(
        &mut self,
        _id: u32,
        memory: &Memory<'_>,
        args: &[u64],
        _out: &mut [u64],
    ) -> Result<(), Trap> {
        let [address, len] = [args[0], args[1]];
        let text = memory.bytes(address, len)?;
        self.out.write_all(text).map_err(|_| Trap::Host)
    }

    fn collector(&mut self, event: GcEvent) {
        (self.collector)(event);
    }
}

/// The errors from `routine` down to what stopped it: an instance that
/// isn't lowered because one it calls isn't is followed to that one.
fn why_not_lowered(errors: &[LowerError], routine: &str) -> Vec<LowerError> {
    let mut chain: Vec<LowerError> = Vec::new();
    let mut name = routine;
    // The closures of one routine share a name, so one in the chain
    // already, told apart by its place, isn't the one called.
    while let Some(error) = errors.iter().find(|e| {
        let same = |c: &LowerError| (c.file, c.span) == (e.file, e.span);
        e.routine == name && !chain.iter().any(|c| c.routine == name && same(c))
    }) {
        chain.push(error.clone());
        match &error.what {
            Unlowered::Call(callee) => name = callee,
            _ => break,
        }
    }
    chain
}

/// A result of type `ty` that isn't shown yet.
fn unshown(program: &Program, analysis: &Analysis, ty: cyallo_air::types::TyId) -> Returned {
    Returned::Unshown {
        ty: analysis.types.display(program, ty),
    }
}

/// A register holding a `scalar`, as Cyallo writes the value.
fn show(scalar: Scalar, bits: u64) -> String {
    let bits = scalar.normalize(bits);
    match scalar {
        Scalar::Bool => (bits != 0).to_string(),
        Scalar::Char => match u32::try_from(bits).ok().and_then(char::from_u32) {
            Some(c) => format!("{c:?}"),
            None => format!("{bits:#x}"),
        },
        // A float is shown with its point, `2.0`, as Rust's `Debug` does.
        Scalar::F32 => format!("{:?}", f32::from_bits(bits as u32)),
        Scalar::F64 => format!("{:?}", f64::from_bits(bits)),
        s if s.signed() => (bits.cast_signed()).to_string(),
        _ => bits.to_string(),
    }
}
