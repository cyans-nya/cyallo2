//! The baseline JIT tier (Q39.7, Q39.9): a function whose budget runs out
//! is translated to native code ([`cyallo_winch::translate`]), which later
//! calls of it enter. Native code keeps the frame as the interpreter does
//! and leaves before whatever it won't finish, where the interpreter goes
//! on. Calls and returns between translated functions stay native, on the
//! same frame records. So nothing is converted, and what a program does, traps included, is
//! the interpreter's.
//!
//! It exists on unix x86-64 and aarch64. Elsewhere there is no tier.

use std::fmt;

use cyallo_bytecode::Module;

use crate::collect::Pace;
use crate::cx::Frame;
use crate::heap::Heads;

/// What the baseline tier did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JitStats {
    /// Functions translated.
    pub compiled: u64,
    /// Those of them translated ahead, as small functions that translated
    /// code calls.
    pub ahead: u64,
    /// Functions that couldn't be, which stay interpreted.
    pub failed: u64,
    /// Times native code was entered.
    pub entries: u64,
    /// Calls it made to other native code.
    pub calls: u64,
    /// Times it left at a `br.ret`.
    pub returns: u64,
    /// Times it left at an instruction it doesn't translate.
    pub unsupported: u64,
    /// Times it left at an instruction that traps or that it can't check.
    pub traps: u64,
    /// Times it left at a back edge its budget didn't cover.
    pub budget: u64,
}

impl fmt::Display for JitStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} compiled ({} ahead), {} failed, {} native entries, {} native calls; left {} to return, \
             {} at what isn't translated, {} to trap, {} on budget",
            self.compiled,
            self.ahead,
            self.failed,
            self.entries,
            self.calls,
            self.returns,
            self.unsupported,
            self.traps,
            self.budget
        )
    }
}

/// When the baseline JIT translates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compile {
    /// While the run goes on interpreting.
    Background,
    /// Before the run goes on: what runs natively then depends on the
    /// program alone, as a test needs.
    Wait,
}

/// Why native code is being entered.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    /// A call: the function's start.
    Call,
    /// A running loop, at its header.
    Osr,
    /// Where the interpreter got to, after a return or an instruction of its
    /// own.
    Resume,
}

/// What native code is given of the run, and changes, as
/// `cyallo_winch::translate::Context` says.
#[cfg_attr(
    not(baseline_jit),
    expect(dead_code, reason = "only a back end reads what the run describes")
)]
pub(crate) struct Machine {
    pub(crate) registers: *mut u64,
    pub(crate) block_start: u64,
    pub(crate) block_len: u64,
    pub(crate) area_base: u64,
    pub(crate) budgets: *mut i64,
    pub(crate) work_left: u64,
    pub(crate) interrupts: u64,
    /// The offset of the instruction to start at.
    pub(crate) entry: u64,
    /// Why there, for the trace.
    pub(crate) via: Via,
    /// The function running.
    pub(crate) function: u32,
    pub(crate) stack_start: u64,
    pub(crate) stack_end: u64,
    pub(crate) frames: *mut Frame,
    pub(crate) depth: usize,
    pub(crate) max_depth: usize,
    /// The collector's and the heap's, for `gc.alloc`.
    pub(crate) pace: Pace,
    /// True while the collector is marking.
    pub(crate) marking: bool,
    pub(crate) heads: *mut Heads,
}

/// The tier a run tiers up to. A trait so that a run borrows it whatever
/// the machine, and however long its module lives.
pub(crate) trait Tier {
    /// Function `function`'s budget ran out: translates it, once.
    fn request(&mut self, function: u32);

    /// True if `function` has native code worth entering at `offset`:
    /// asked before a frame is described, which costs more than the
    /// question.
    fn ready(&self, function: u32, offset: usize) -> bool;

    /// Runs `machine.function`'s native code from `machine.entry`, if it
    /// has some that can start there, and says at which instruction of
    /// the function then running it left.
    ///
    /// # Safety
    ///
    /// `machine` must describe the run as it stands: the running frame's
    /// registers and area reserved, `budgets` holding one budget for each
    /// function, `frames` the callers waiting with room for `max_depth`,
    /// `heads` those of the run's heap,
    /// and nothing else using any of them; and the module must be
    /// verified.
    unsafe fn run(&mut self, machine: &mut Machine) -> Option<u32>;

    /// What it did.
    fn stats(&self) -> JitStats;
}

/// The tier for `module`, where this machine has one.
#[cfg(baseline_jit)]
pub(crate) fn baseline<'m>(module: &'m Module, compile: Compile) -> Option<Box<dyn Tier + 'm>> {
    Some(Box::new(native::Baseline::new(module, compile)))
}

/// No machine but those above has one.
#[cfg(not(baseline_jit))]
pub(crate) fn baseline<'m>(_: &'m Module, _: Compile) -> Option<Box<dyn Tier + 'm>> {
    None
}

#[cfg(baseline_jit)]
mod native {
    use std::mem::{offset_of, size_of};
    use std::sync::Arc;
    use std::sync::mpsc::TryRecvError;

    use cyallo_bytecode::decode::instructions;
    use cyallo_bytecode::{Module, Op};
    use cyallo_winch::translate::{CallFrame, Code, CompileError, Context, Exit, GcHeap, Options};

    use super::{Compile, JitStats, Machine, Tier, Via};
    use crate::area::CHUNK;
    use crate::cx::Frame;
    use crate::cx::{BUDGET_FACTOR, RC_HEADER};
    use crate::heap::{CLASSES, PAGE, STATES, born};
    use crate::trace;
    use crate::worker::{Message, Worker};

    // Native code pushes and pops the interpreter's frame records.
    const _: () = assert!(
        size_of::<Frame>() == size_of::<CallFrame>()
            && offset_of!(Frame, function) == offset_of!(CallFrame, function)
            && offset_of!(Frame, ret) == offset_of!(CallFrame, ret)
            && offset_of!(Frame, base) == offset_of!(CallFrame, base)
            && offset_of!(Frame, area) == offset_of!(CallFrame, area)
            && offset_of!(Frame, native) == offset_of!(CallFrame, native)
    );

    /// How the heap lays out its pages of small blocks.
    const GC_HEAP: GcHeap = GcHeap {
        page: PAGE as u32,
        chunk: CHUNK as u32,
        states: STATES as u32,
        classes: &CLASSES,
    };

    /// Native code entered at an instruction that leaves at one it doesn't
    /// translate, having run at most this many bytes of bytecode, loop
    /// passes counted, cost more than it saved.
    const SHORT: i64 = 64;

    /// How many such runs from one instruction, less the longer ones from
    /// it, it takes to stop entering there.
    const PENALTY: u8 = 32;

    /// What a function has been translated to.
    enum State {
        /// Not asked for yet.
        Cold,
        /// Asked for, and not back yet.
        Asked,
        Ready {
            code: Code,
            /// For each instruction, the short runs entered at it, less the
            /// longer ones.
            short: Box<[u8]>,
        },
        /// Asked for, and it couldn't be.
        Failed,
    }

    pub(super) struct Baseline<'m> {
        module: &'m Module,
        compile: Compile,
        /// The translating thread, started when a function is first asked
        /// for.
        worker: Option<Worker>,
        /// The requests it hasn't finished.
        outstanding: u32,
        /// Each function's, by its index.
        functions: Box<[State]>,
        /// Where native code jumps to run each, zero for one without code.
        addresses: Box<[usize]>,
        stats: JitStats,
    }

    impl<'m> Baseline<'m> {
        /// The tier for `module`, which the VM has verified.
        pub(super) fn new(module: &'m Module, compile: Compile) -> Self {
            Self {
                module,
                compile,
                worker: None,
                outstanding: 0,
                functions: module.functions.iter().map(|_| State::Cold).collect(),
                addresses: module.functions.iter().map(|_| 0).collect(),
                stats: JitStats::default(),
            }
        }
    }

    impl Baseline<'_> {
        /// Asks the thread for `function`, starting it if need be; false if
        /// it can't be asked.
        fn ask(&mut self, function: u32) -> bool {
            if self.worker.is_none() {
                // Native code trusts an address outside the frame block as
                // far as this build's interpreter does.
                let options = Options {
                    trust_outside: !cfg!(debug_assertions),
                    budget_factor: BUDGET_FACTOR.unsigned_abs() as u32,
                    rc_header: RC_HEADER,
                    gc: Some(GC_HEAP),
                };
                // Once a run, and only one with a function hot enough.
                match Worker::start(Arc::new(self.module.clone()), options) {
                    Ok(worker) => self.worker = Some(worker),
                    Err(error) => {
                        let of = &self.module.functions[function as usize];
                        trace::jit_failed(&of.name, &error);
                        return false;
                    }
                }
            }
            (self.worker.as_ref()).is_some_and(|w| w.requests.send(function).is_ok())
        }

        /// Installs what the thread has sent; waits for all it was asked
        /// for if `wait`.
        fn receive(&mut self, wait: bool) {
            while self.outstanding > 0 {
                let Some(worker) = &self.worker else {
                    return;
                };
                let message = if wait {
                    worker.results.recv().ok()
                } else {
                    match worker.results.try_recv() {
                        Ok(message) => Some(message),
                        Err(TryRecvError::Empty) => return,
                        Err(TryRecvError::Disconnected) => None,
                    }
                };
                match message {
                    Some(Message::Built {
                        function,
                        ahead_of,
                        code,
                        micros,
                    }) => {
                        if let Some(caller) = ahead_of {
                            self.stats.ahead += 1;
                            let functions = &self.module.functions;
                            let (to, of) =
                                (&functions[function as usize], &functions[caller as usize]);
                            trace::jit_ahead(&to.name, &of.name);
                        }
                        self.install(function, code, micros);
                    }
                    Some(Message::Done) => self.outstanding -= 1,
                    // The thread is gone: what it didn't send stays
                    // interpreted.
                    None => self.outstanding = 0,
                }
            }
        }

        /// Takes in what `function` was translated to.
        fn install(&mut self, function: u32, code: Result<Code, CompileError>, micros: u128) {
            let of = &self.module.functions[function as usize];
            self.functions[function as usize] = match code {
                Ok(code) => {
                    self.stats.compiled += 1;
                    trace::jit_compiled(&of.name, of.code.len(), code.size(), micros);
                    self.addresses[function as usize] = code.address();
                    trace::jit_installed(&of.name);
                    let short = vec![0; code.instructions()].into_boxed_slice();
                    State::Ready { code, short }
                }
                Err(error) => {
                    self.stats.failed += 1;
                    trace::jit_failed(&of.name, &error);
                    State::Failed
                }
            };
        }
    }

    impl Tier for Baseline<'_> {
        fn request(&mut self, function: u32) {
            self.receive(false);
            let Some(state @ State::Cold) = self.functions.get_mut(function as usize) else {
                return;
            };
            *state = State::Asked;
            trace::jit_requested(&self.module.functions[function as usize].name);
            if self.ask(function) {
                self.outstanding += 1;
                self.receive(self.compile == Compile::Wait);
            } else {
                self.stats.failed += 1;
                self.functions[function as usize] = State::Failed;
            }
        }

        fn ready(&self, function: u32, offset: usize) -> bool {
            let Some(State::Ready { code, short }) = self.functions.get(function as usize) else {
                return false;
            };
            code.index_of(offset as u64)
                .is_some_and(|at| short[at] < PENALTY)
        }

        unsafe fn run(&mut self, machine: &mut Machine) -> Option<u32> {
            let function = machine.function;
            let Some(State::Ready { code, short }) = self.functions.get_mut(function as usize)
            else {
                return None;
            };
            let from = code.index_of(machine.entry)?;
            let data = &self.module.data;
            let frames = machine.frames.cast::<CallFrame>();
            // SAFETY: the caller promises they are the heap's.
            let (free, open) = unsafe {
                let heads = machine.heads;
                (&raw mut (*heads).free, &raw mut (*heads).open)
            };
            let mut context = Context {
                registers: machine.registers,
                block_start: machine.block_start,
                block_len: machine.block_len,
                area_base: machine.area_base,
                data_start: data.as_ptr().expose_provenance() as u64,
                data_len: data.len() as u64,
                budgets: machine.budgets,
                work_left: machine.work_left,
                interrupts: 0,
                calls: 0,
                entry: machine.entry,
                function: u64::from(function),
                functions: self.addresses.as_ptr(),
                stack_start: machine.stack_start,
                stack_end: machine.stack_end,
                bottom: frames,
                top: frames.wrapping_add(machine.depth),
                limit: frames.wrapping_add(machine.max_depth),
                gc_since: machine.pace.since as u64,
                gc_threshold: machine.pace.threshold as u64,
                gc_marking: u64::from(machine.marking),
                gc_born: u64::from(born(machine.marking)),
                gc_free: free.cast(),
                gc_open: open.cast(),
                exit_offset: 0,
                exit_reason: 0,
            };
            let name = &self.module.functions[function as usize].name;
            match machine.via {
                Via::Call => trace::jit_enter_call(name),
                Via::Osr => trace::jit_enter_osr(name, machine.entry),
                Via::Resume => trace::jit_enter_resume(name, machine.entry),
            }
            // SAFETY: the caller promises a budget for each function.
            let budget = unsafe { machine.budgets.add(function as usize).read() };
            let top = context.top;
            // SAFETY: the caller's promise about the run. The addresses
            // are of this module's functions, each from this compiler and
            // kept as long as `self`, and the data is the module's. An
            // address outside them is trusted only as the interpreter
            // trusts it.
            let exit = unsafe { code.run(&mut context) };
            // Translated code always says why it left; if it didn't, where
            // it left isn't known and nothing can go on.
            let exit = exit.expect("native code says why it left");
            machine.registers = context.registers;
            machine.area_base = context.area_base;
            machine.work_left = context.work_left;
            machine.interrupts = context.interrupts;
            machine.pace.since = context.gc_since as usize;
            // An index of the module's functions, as the address it was
            // jumped to was.
            machine.function = context.function as u32;
            // Native code moves it by whole records, from `bottom` up.
            machine.depth = (context.top.addr() - frames.addr()) / size_of::<CallFrame>();
            if matches!(exit, Exit::Unsupported) {
                // What it ran: straight on from where it started, and what
                // its back edges charged the function's budget for.
                // SAFETY: as above; native code is done with the budgets.
                let looped = budget - unsafe { machine.budgets.add(function as usize).read() };
                let straight = i64::from(context.exit_offset) - machine.entry as i64;
                // Leaving at a call says nothing: the callee's code may be
                // on its way.
                let at = context.exit_offset as usize;
                let code_at = self.module.functions[function as usize].code.get(at..);
                let at_call = instructions(code_at.unwrap_or_default())
                    .next()
                    .is_some_and(|insn| insn.is_ok_and(|insn| insn.op == Op::BrCall));
                // A call, or a budget filled again, is a long run.
                let brief = context.calls == 0
                    && context.interrupts == 0
                    && context.top == top
                    && looped + straight.max(0) <= SHORT;
                // Nor does leaving while the collector marks, which makes
                // barriers the interpreter's for a while.
                if !at_call && !machine.marking {
                    short[from] = if brief {
                        short[from].saturating_add(1)
                    } else {
                        short[from].saturating_sub(1)
                    };
                }
            }
            self.stats.entries += 1;
            self.stats.calls += context.calls;
            let (count, reason) = match exit {
                Exit::Return => (&mut self.stats.returns, "return"),
                Exit::Unsupported => (&mut self.stats.unsupported, "unsupported"),
                Exit::Trap => (&mut self.stats.traps, "trap"),
                Exit::Budget => (&mut self.stats.budget, "budget"),
            };
            *count += 1;
            let left = &self.module.functions[machine.function as usize];
            let offset = context.exit_offset;
            let at = trace::At(&left.code, offset);
            trace::jit_exit(&left.name, offset, at, reason, context.calls);
            Some(context.exit_offset)
        }

        fn stats(&self) -> JitStats {
            self.stats
        }
    }
}
