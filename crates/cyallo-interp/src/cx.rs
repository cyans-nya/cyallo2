//! The state of a run: what every handler takes as its first argument.
//!
//! The two values that change on every instruction, where the code is and
//! where the frame is, are not here: they travel as the handlers' other
//! two arguments, [`Ip`] and [`Fp`], as V8 and LLInt keep them pinned in
//! machine registers. Everything else a handler may need is one load away.

use cyallo_bytecode::{Function, Module};

use crate::Trap;

/// Where the code is: the next byte to read.
pub(crate) type Ip = *const u8;

/// Where the frame is: its register 0.
pub(crate) type Fp = *mut u64;

/// What a handler asks of the dispatch: go on at an instruction with a
/// frame, or stop.
pub(crate) enum Step {
    /// The next instruction's first byte, and its frame.
    Go(Ip, Fp),
    /// Stop: the outermost function returned, or a trap.
    Done(Result<(), Trap>),
}

/// A caller waiting for a call to return. Positions are kept as indices,
/// not pointers, so the stack may move while the callee runs.
pub(crate) struct Frame {
    function: u32,
    /// The offset in the caller's code to go on at.
    ret: usize,
    /// The caller's register 0, as an index into the stack.
    base: usize,
}

/// The state of a run. The stack, frames and budgets belong to the
/// [`crate::Vm`]; a run borrows them by moving them here, so a handler
/// reaches each without going through the VM.
pub(crate) struct Cx<'m> {
    module: &'m Module,
    /// The function running.
    pub(crate) function: &'m Function,
    current: u32,
    /// The register stack. While running it is only reached through raw
    /// pointers from [`Vec::as_mut_ptr`], which makes no reference to the
    /// whole buffer, so the frame pointer stays valid beside it.
    pub(crate) stack: Vec<u64>,
    frames: Vec<Frame>,
    budgets: Box<[i64]>,
    limit: usize,
    /// How many interrupts the run may take.
    work_limit: u64,
    /// How many times a budget ran out.
    pub(crate) interrupts: u64,
}

/// How many times its size a function runs before its budget runs out;
/// V8's first threshold is 8 (Q39.9). A placeholder until there is a JIT
/// to tier up to.
pub const BUDGET_FACTOR: i64 = 8;

/// A function's budget when full: its size times [`BUDGET_FACTOR`].
pub(crate) fn full_budget(f: &Function) -> i64 {
    i64::try_from(f.code.len()).unwrap_or(i64::MAX) * BUDGET_FACTOR
}

/// What a [`Cx`] is made from and gives back.
#[derive(Default)]
pub(crate) struct Parts {
    pub(crate) stack: Vec<u64>,
    /// Kept between runs so it is allocated once; empty between them.
    pub(crate) frames: Vec<Frame>,
    pub(crate) budgets: Box<[i64]>,
}

impl<'m> Cx<'m> {
    /// The state for running `function` of `module`, from the VM's parts.
    pub(crate) fn new(
        module: &'m Module,
        function: u32,
        parts: Parts,
        limit: usize,
        work_limit: u64,
    ) -> Self {
        let Parts {
            stack,
            mut frames,
            budgets,
        } = parts;
        frames.clear();
        Self {
            module,
            function: &module.functions[function as usize],
            current: function,
            stack,
            frames,
            budgets,
            limit,
            work_limit,
            interrupts: 0,
        }
    }

    /// Gives the parts back to the VM.
    pub(crate) fn into_parts(self) -> Parts {
        Parts {
            stack: self.stack,
            frames: self.frames,
            budgets: self.budgets,
        }
    }

    /// Makes the stack at least `registers` long, within the limit. It may
    /// move, so a caller rebuilds its frame pointer from an index after.
    pub(crate) fn reserve(&mut self, registers: usize) -> Result<(), Trap> {
        if registers <= self.stack.len() {
            return Ok(());
        }
        if registers > self.limit {
            return Err(Trap::StackOverflow);
        }
        self.grow(registers);
        Ok(())
    }

    /// Doubles the stack, or more, up to the limit.
    #[cold]
    #[inline(never)]
    fn grow(&mut self, registers: usize) {
        let len = registers.max(self.stack.len() * 2).min(self.limit);
        self.stack.resize(len, 0);
    }

    /// The frame pointer for the frame at stack index `base`.
    #[inline(always)]
    pub(crate) fn frame(&mut self, base: usize) -> Fp {
        self.stack.as_mut_ptr().wrapping_add(base)
    }

    /// The stack index of `fp`.
    #[inline(always)]
    pub(crate) fn index_of(&self, fp: Fp) -> usize {
        (fp.addr() - self.stack.as_ptr().addr()) / size_of::<u64>()
    }

    /// The stack index `pointer + offset` names, if it is in this frame or
    /// below it. Addresses are checked on every access, whatever the
    /// build: they come from values, not from verified operands.
    #[inline(always)]
    pub(crate) fn address(&self, fp: Fp, pointer: u64, offset: i64) -> Option<usize> {
        let at = usize::try_from(pointer.checked_add_signed(offset)?).ok()?;
        let end = self.index_of(fp) + self.function.registers as usize;
        (at < end).then_some(at)
    }

    /// The register at stack index `at`, which [`Self::address`] gave.
    #[inline(always)]
    pub(crate) fn load(&self, at: usize) -> u64 {
        debug_assert!(at < self.stack.len());
        // SAFETY: `address` only gives indices below the current frame's
        // end, and the frame was reserved, so `at` is inside the stack.
        unsafe { *self.stack.as_ptr().add(at) }
    }

    /// Sets the register at stack index `at`, which [`Self::address`]
    /// gave.
    #[inline(always)]
    pub(crate) fn store(&mut self, at: usize, value: u64) {
        debug_assert!(at < self.stack.len());
        // SAFETY: as for `load`.
        unsafe { *self.stack.as_mut_ptr().add(at) = value }
    }

    /// Calls function `func`, whose frame starts `window` registers into
    /// the frame at `fp`, to come back to `ret`.
    #[inline(always)]
    pub(crate) fn enter(&mut self, func: usize, window: usize, ret: Ip, fp: Fp) -> Step {
        let module = self.module;
        let callee = &module.functions[func];
        let caller = self.index_of(fp);
        let base = caller + window;
        if let Err(trap) = self.reserve(base + callee.registers as usize) {
            return Step::Done(Err(trap));
        }
        self.frames.push(Frame {
            function: self.current,
            ret: ret.addr() - self.function.code.as_ptr().addr(),
            base: caller,
        });
        self.current = u32::try_from(func).unwrap_or(u32::MAX);
        self.function = callee;
        if let Err(trap) = self.charge(callee.code.len()) {
            return Step::Done(Err(trap));
        }
        Step::Go(callee.code.as_ptr(), self.frame(base))
    }

    /// Returns to the caller, or stops if the outermost function returned.
    #[inline(always)]
    pub(crate) fn leave(&mut self) -> Step {
        let Some(caller) = self.frames.pop() else {
            return Step::Done(Ok(()));
        };
        self.current = caller.function;
        self.function = &self.module.functions[caller.function as usize];
        let ip = self.function.code.as_ptr().wrapping_add(caller.ret);
        Step::Go(ip, self.frame(caller.base))
    }

    /// Charges `cost` to the running function's budget, taking the slow
    /// path when it runs out (Q39.9).
    #[inline(always)]
    pub(crate) fn charge(&mut self, cost: usize) -> Result<(), Trap> {
        let budget = &mut self.budgets[self.current as usize];
        *budget -= i64::try_from(cost).unwrap_or(i64::MAX);
        if *budget <= 0 {
            return self.interrupt();
        }
        Ok(())
    }

    /// The budget's slow path, as V8's: the stack check, and later the
    /// safepoint poll and a request to tier up. With no JIT yet, it counts
    /// and refills. Frames are checked here, not on every call: a call
    /// whose callee takes no registers grows no stack, only frames. So is
    /// the work limit, which is how a host stops a run that goes on.
    #[cold]
    #[inline(never)]
    fn interrupt(&mut self) -> Result<(), Trap> {
        self.interrupts += 1;
        self.budgets[self.current as usize] = full_budget(self.function);
        if self.frames.len() >= self.limit {
            return Err(Trap::StackOverflow);
        }
        if self.interrupts > self.work_limit {
            return Err(Trap::WorkLimit);
        }
        Ok(())
    }
}
