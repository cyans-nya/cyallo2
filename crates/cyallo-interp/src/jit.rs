//! The baseline JIT tier (Q39.7, Q39.9): a function whose budget runs out
//! is translated to native code ([`cyallo_winch::translate`]), which later
//! calls of it enter. Native code keeps the frame as the interpreter does
//! and leaves before whatever it won't finish, where the interpreter goes
//! on. So nothing is converted, and what a program does, traps included, is
//! the interpreter's.
//!
//! It exists on unix x86-64 and aarch64. Elsewhere there is no tier.

use std::fmt;

use cyallo_bytecode::Module;

/// What the baseline tier did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JitStats {
    /// Functions translated.
    pub compiled: u64,
    /// Functions that couldn't be, which stay interpreted.
    pub failed: u64,
    /// Times native code was entered.
    pub entries: u64,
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
            "{} compiled, {} failed, {} native entries; left {} to return, {} at what isn't \
             translated, {} to trap, {} on budget",
            self.compiled,
            self.failed,
            self.entries,
            self.returns,
            self.unsupported,
            self.traps,
            self.budget
        )
    }
}

/// What native code is given of the frame it runs, as
/// `cyallo_winch::translate::Context` says.
pub(crate) struct Frame {
    pub(crate) registers: *mut u64,
    pub(crate) frame_area: u64,
    pub(crate) block_start: u64,
    pub(crate) block_len: u64,
    pub(crate) area_end: u64,
    pub(crate) budget: i64,
    pub(crate) budget_full: i64,
    pub(crate) refills: u64,
    /// The offset of the instruction to start at.
    pub(crate) entry: u64,
}

/// The tier a run tiers up to. A trait so that a run borrows it whatever
/// the machine, and however long its module lives.
pub(crate) trait Tier {
    /// Function `function`'s budget ran out: translates it, once.
    fn request(&mut self, function: u32);

    /// True if `function` has native code: asked before a frame is
    /// described, which costs more than the question.
    fn ready(&self, function: u32) -> bool;

    /// Runs `function`'s native code on `frame` from `frame.entry`, if it
    /// has some that can start there, and says at which instruction it
    /// left.
    ///
    /// # Safety
    ///
    /// `frame` must describe the running frame of `function`, its registers
    /// and area reserved, and the function must be verified.
    unsafe fn run(&mut self, function: u32, frame: &mut Frame) -> Option<u32>;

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
    use cyallo_bytecode::decode::instructions;
    use cyallo_bytecode::{Function, Module, Op};
    use cyallo_winch::translate::{Code, Compiler, Context, Exit, Options};

    use super::{Frame, JitStats, Tier};
    use crate::trace;

    /// What a function has been translated to.
    enum State {
        /// Not asked for yet.
        Cold,
        Ready(Code),
        /// Asked for, and it couldn't be.
        Failed,
        /// Asked for, and it isn't worth it ([`worth_translating`]).
        Interpreted,
    }

    /// False for a function that calls and never loops: its native code
    /// would be entered at every call only to leave at the first `br.call`,
    /// which costs more than it saves.
    fn worth_translating(body: &Function) -> bool {
        let mut calls = false;
        // Verified code decodes.
        for insn in instructions(&body.code).flatten() {
            match insn.op {
                Op::BrLoop => return true,
                Op::BrCall | Op::BrCallDyn | Op::BrCallIntr | Op::BrCallRt => calls = true,
                _ => {}
            }
        }
        !calls
    }

    pub(super) struct Baseline<'m> {
        module: &'m Module,
        compiler: Compiler<'m>,
        /// Each function's, by its index.
        functions: Box<[State]>,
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
            };
            Some(Self {
                module,
                compiler: Compiler::new(module, options).ok()?,
                functions: module.functions.iter().map(|_| State::Cold).collect(),
                stats: JitStats::default(),
            })
        }
    }

    impl Tier for Baseline<'_> {
        fn request(&mut self, function: u32) {
            let Some(state) = self.functions.get_mut(function as usize) else {
                return;
            };
            if !matches!(state, State::Cold) {
                return;
            }
            let of = &self.module.functions[function as usize];
            if !worth_translating(of) {
                trace::jit_skipped(&of.name);
                *state = State::Interpreted;
                return;
            }
            *state = match self.compiler.compile(function) {
                Ok(code) => {
                    self.stats.compiled += 1;
                    trace::jit_compiled(&of.name, of.code.len(), code.size());
                    State::Ready(code)
                }
                Err(error) => {
                    self.stats.failed += 1;
                    trace::jit_failed(&of.name, &error);
                    State::Failed
                }
            };
        }

        fn ready(&self, function: u32) -> bool {
            matches!(self.functions.get(function as usize), Some(State::Ready(_)))
        }

        unsafe fn run(&mut self, function: u32, frame: &mut Frame) -> Option<u32> {
            let Some(State::Ready(code)) = self.functions.get(function as usize) else {
                return None;
            };
            if !code.enters_at(frame.entry) {
                return None;
            }
            let data = &self.module.data;
            let mut context = Context {
                registers: frame.registers,
                frame_area: frame.frame_area,
                block_start: frame.block_start,
                block_len: frame.block_len,
                area_end: frame.area_end,
                data_start: data.as_ptr().expose_provenance() as u64,
                data_len: data.len() as u64,
                budget: frame.budget,
                budget_full: frame.budget_full,
                refills: frame.refills,
                entry: frame.entry,
                exit_offset: 0,
                exit_reason: 0,
            };
            // A state other than cold is only ever a function's of the
            // module.
            let name = &self.module.functions[function as usize].name;
            trace::jit_enter(name);
            // SAFETY: the caller's promise about the frame, and the data is
            // the module's. An address outside them is trusted only as the
            // interpreter trusts it.
            let exit = unsafe { code.run(&mut context) };
            // Translated code always says why it left; if it didn't, where
            // it left isn't known and nothing can go on.
            let exit = exit.expect("native code says why it left");
            frame.budget = context.budget;
            frame.refills = context.refills;
            self.stats.entries += 1;
            let (count, reason) = match exit {
                Exit::Return => (&mut self.stats.returns, "return"),
                Exit::Unsupported => (&mut self.stats.unsupported, "unsupported"),
                Exit::Trap => (&mut self.stats.traps, "trap"),
                Exit::Budget => (&mut self.stats.budget, "budget"),
            };
            *count += 1;
            trace::jit_exit(name, context.exit_offset, reason);
            Some(context.exit_offset)
        }

        fn stats(&self) -> JitStats {
            self.stats
        }
    }
}
