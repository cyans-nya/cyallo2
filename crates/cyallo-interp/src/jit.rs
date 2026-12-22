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

use crate::cx::Frame;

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
    /// and nothing else using any of them; and the module must be
    /// verified.
    unsafe fn run(&mut self, machine: &mut Machine) -> Option<u32>;

    /// What it did.
    fn stats(&self) -> JitStats;
}

/// The tier for `module`, where this machine has one.
#[cfg(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(crate) fn baseline<'m>(module: &'m Module) -> Option<Box<dyn Tier + 'm>> {
    let tier = native::Baseline::new(module)?;
    Some(Box::new(tier))
}

/// No machine but those above has one.
#[cfg(not(all(unix, any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub(crate) fn baseline<'m>(_: &'m Module) -> Option<Box<dyn Tier + 'm>> {
    None
}

#[cfg(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod native {
    use std::mem::{offset_of, size_of};
    use std::time::Instant;

    use cyallo_bytecode::decode::instructions;
    use cyallo_bytecode::{Module, Op};
    use cyallo_winch::translate::{CallFrame, Code, Compiler, Context, Exit, Options};

    use super::{JitStats, Machine, Tier, Via};
    use crate::cx::Frame;
    use crate::cx::{BUDGET_FACTOR, RC_HEADER};
    use crate::trace;

    // Native code pushes and pops the interpreter's frame records.
    const _: () = assert!(
        size_of::<Frame>() == size_of::<CallFrame>()
            && offset_of!(Frame, function) == offset_of!(CallFrame, function)
            && offset_of!(Frame, ret) == offset_of!(CallFrame, ret)
            && offset_of!(Frame, base) == offset_of!(CallFrame, base)
            && offset_of!(Frame, area) == offset_of!(CallFrame, area)
            && offset_of!(Frame, native) == offset_of!(CallFrame, native)
    );

    /// The most bytes of bytecode a function may have to be translated
    /// before it has run long, because translated code calls it.
    const SMALL: usize = 512;

    /// The most functions one request translates ahead.
    const AHEAD: usize = 32;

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
        compiler: Compiler<'m>,
        /// Each function's, by its index.
        functions: Box<[State]>,
        /// Where native code jumps to run each, zero for one without code.
        addresses: Box<[usize]>,
        /// The functions whose callees are still to be looked at, reused by
        /// each request.
        pending: Vec<u32>,
        stats: JitStats,
    }

    impl<'m> Baseline<'m> {
        /// The tier for `module`, `None` if it doesn't verify, which the VM
        /// has checked already.
        pub(super) fn new(module: &'m Module) -> Option<Self> {
            // Native code trusts an address outside the frame block as far
            // as this build's interpreter does.
            let options = Options {
                trust_outside: !cfg!(debug_assertions),
                budget_factor: BUDGET_FACTOR.unsigned_abs() as u32,
                rc_header: RC_HEADER,
            };
            Some(Self {
                module,
                compiler: Compiler::new(module, options).ok()?,
                functions: module.functions.iter().map(|_| State::Cold).collect(),
                addresses: module.functions.iter().map(|_| 0).collect(),
                pending: Vec::new(),
                stats: JitStats::default(),
            })
        }
    }

    impl Baseline<'_> {
        /// True if `function` hasn't been asked for.
        fn cold(&self, function: u32) -> bool {
            matches!(self.functions.get(function as usize), Some(State::Cold))
        }

        /// Translates `function`, which is cold.
        fn translate(&mut self, function: u32) {
            let of = &self.module.functions[function as usize];
            let started = Instant::now();
            self.functions[function as usize] = match self.compiler.compile(function) {
                Ok(code) => {
                    self.stats.compiled += 1;
                    let micros = started.elapsed().as_micros();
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

        /// Translates the small functions `function` calls, and those they
        /// call: they are likely to run, and a call to one stays native
        /// only once it is translated.
        fn translate_callees(&mut self, function: u32) {
            let module = self.module;
            self.pending.clear();
            self.pending.push(function);
            let (mut next, mut ahead) = (0, 0);
            while let Some(&caller) = self.pending.get(next) {
                next += 1;
                let of = &module.functions[caller as usize];
                // Verified code decodes, and its calls name functions.
                for insn in instructions(&of.code).flatten() {
                    if insn.op != Op::BrCall {
                        continue;
                    }
                    let callee = insn.operand(0) as u32;
                    let to = &module.functions[callee as usize];
                    if ahead == AHEAD || to.code.len() > SMALL || !self.cold(callee) {
                        continue;
                    }
                    ahead += 1;
                    self.stats.ahead += 1;
                    trace::jit_ahead(&to.name, &of.name);
                    self.translate(callee);
                    self.pending.push(callee);
                }
            }
        }
    }

    impl Tier for Baseline<'_> {
        fn request(&mut self, function: u32) {
            if !self.cold(function) {
                return;
            }
            trace::jit_requested(&self.module.functions[function as usize].name);
            self.translate(function);
            self.translate_callees(function);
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
                // A call, or a budget filled again, is a long run.
                let brief = context.calls == 0
                    && context.interrupts == 0
                    && context.top == top
                    && looped + straight.max(0) <= SHORT;
                short[from] = if brief {
                    short[from].saturating_add(1)
                } else {
                    short[from].saturating_sub(1)
                };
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
