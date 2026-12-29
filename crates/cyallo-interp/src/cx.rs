//! The state of a run: what every handler takes as its first argument.
//!
//! The two values that change on every instruction, where the code is and
//! where the frame is, are not here: they travel as the handlers' other
//! two arguments, [`Ip`] and [`Fp`], as V8 and LLInt keep them pinned in
//! machine registers. Everything else a handler may need is one load away.

use cyallo_bytecode::{AREA_ALIGN, Function, Module};

use crate::Trap;
use crate::area::Block;
use crate::collect::Collector;
use crate::exec;
use crate::heap::Heap;
use crate::intrinsic::Intrinsic;
use crate::jit::{self, Tier, Via};
use crate::runtime::{Memory, Runtime, RuntimeRoutine};
use crate::trace;

/// How many bytes before an `rc` value its counts are: the strong count,
/// then the weak one, as Rust's `RcBox` has them (Q44.7).
pub const RC_HEADER: u64 = 2 * size_of::<u64>() as u64;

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
/// not pointers, so the register stack and the frame block may move while
/// the callee runs.
///
/// Native code pushes and pops these too, so the layout is fixed.
#[repr(C)]
pub(crate) struct Frame {
    pub(crate) function: u32,
    /// The offset in the caller's code to go on at.
    pub(crate) ret: usize,
    /// The caller's register 0, as an index into the stack.
    pub(crate) base: usize,
    /// Where the caller's frame area starts, as an offset into the block.
    pub(crate) area: usize,
    /// Where in the caller's native code to return to, zero for a call the
    /// interpreter made.
    pub(crate) native: usize,
}

/// The state of a run. The stack, frames and budgets belong to the
/// [`crate::Vm`]; a run borrows them by moving them here, so a handler
/// reaches each without going through the VM.
pub(crate) struct Cx<'m> {
    pub(crate) module: &'m Module,
    /// The intrinsics the module invokes, by index.
    pub(crate) intrinsics: &'m [&'static Intrinsic],
    /// What the host provides for `br.call.rt`, taken while a routine of
    /// it runs.
    pub(crate) runtime: Option<&'m mut dyn Runtime>,
    /// The runtime routines the module calls, by index.
    pub(crate) runtime_routines: &'m [RuntimeRoutine],
    /// The tier this run tiers up to, if it may.
    jit: Option<&'m mut dyn Tier>,
    /// The function running.
    pub(crate) function: &'m Function,
    pub(crate) current: u32,
    /// The register stack. While running it is only reached through raw
    /// pointers from [`Vec::as_mut_ptr`], which makes no reference to the
    /// whole buffer, so the frame pointer stays valid beside it.
    pub(crate) stack: Vec<u64>,
    pub(crate) frames: Vec<Frame>,
    budgets: Box<[i64]>,
    limit: usize,
    /// The task's frame block, where the frame areas lie one above another
    /// as the frames are (Q39.7). An address into it is a host pointer, so
    /// when it grows and moves, what points into it is shifted (Q43.14).
    pub(crate) area: Block,
    /// Where the running function's frame area starts, as an offset into
    /// the block.
    pub(crate) area_base: usize,
    /// The task's heap (Q44.7).
    pub(crate) heap: Heap,
    /// What the collector keeps between cycles (Q60).
    pub(crate) collector: Collector,
    /// Text being changed to another encoding, refilled for each.
    pub(crate) text: String,
    /// How many bytes the frame areas may take.
    area_limit: usize,
    /// How much work the run may do, in bytes of code, as budgets count.
    work_limit: u64,
    /// How many times a budget ran out.
    pub(crate) interrupts: u64,
    /// How much work the budgets that ran out stood for, in bytes of code.
    pub(crate) work: u64,
    /// Q17.5's fuel, when the run counts as checking does.
    fuel: Option<Fuel>,
    /// Where the last trap an instruction raised was, innermost first:
    /// the function and the instruction's offset in its code, then each
    /// waiting caller and the offset of its call.
    pub(crate) trapped_at: Vec<(u32, u32)>,
}

/// What code run while checking may do (Q17.5): units of fuel, one per
/// call and per loop back edge, and how deeply calls may nest.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fuel {
    /// The units left.
    pub(crate) units: u64,
    /// How many frames may be under the running one.
    pub(crate) depth: usize,
}

/// The most work, in bytes of code, budgets are filled with in native code
/// before it comes back.
const NATIVE_WORK: u64 = 1 << 30;

/// Room made for frame records before native code first runs: it pushes
/// them only where there is room, and the interpreter makes more.
const NATIVE_FRAMES: usize = 1024;

/// How many times its size a function runs before its budget runs out;
/// V8's first threshold is 8 (Q39.9).
pub const BUDGET_FACTOR: i64 = 8;

/// How many times its length the register stack grows each time it fills.
const STACK_GROWTH: usize = 2;

/// A function's budget when full: its size times [`BUDGET_FACTOR`].
pub(crate) fn full_budget(f: &Function) -> i64 {
    i64::try_from(f.code.len()).unwrap_or(i64::MAX) * BUDGET_FACTOR
}

/// How far a run may go.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// How many registers the stack may hold.
    pub(crate) registers: usize,
    /// How many bytes the frame areas may take.
    pub(crate) area: usize,
    /// How much work a call may do, in bytes of code, as budgets count.
    pub(crate) work: u64,
    /// Q17.5's fuel, in place of the budgets, for code run while checking.
    pub(crate) fuel: Option<Fuel>,
}

/// Where a frame area above one that ends at `end` starts: aligned, so
/// what the lowering aligned in a frame is aligned in memory.
pub(crate) fn area_above(end: usize) -> usize {
    end.next_multiple_of(AREA_ALIGN as usize)
}

/// What a run calls outside its bytecode: the VM's intrinsics and the
/// host's runtime routines.
pub(crate) struct Calls<'m> {
    pub(crate) intrinsics: &'m [&'static Intrinsic],
    pub(crate) runtime: Option<&'m mut dyn Runtime>,
    pub(crate) runtime_routines: &'m [RuntimeRoutine],
    pub(crate) jit: Option<&'m mut dyn Tier>,
}

/// What a [`Cx`] is made from and gives back.
#[derive(Default)]
pub(crate) struct Parts {
    pub(crate) stack: Vec<u64>,
    pub(crate) area: Block,
    pub(crate) heap: Heap,
    pub(crate) collector: Collector,
    /// Kept between runs so it is allocated once; empty between them.
    pub(crate) frames: Vec<Frame>,
    pub(crate) budgets: Box<[i64]>,
}

impl<'m> Cx<'m> {
    /// The state for running `function` of `module`, from the VM's parts.
    pub(crate) fn new(
        module: &'m Module,
        calls: Calls<'m>,
        function: u32,
        parts: Parts,
        limits: Limits,
    ) -> Self {
        let Parts {
            stack,
            area,
            heap,
            collector,
            mut frames,
            budgets,
        } = parts;
        frames.clear();
        if calls.jit.is_some() {
            frames.reserve(NATIVE_FRAMES);
        }
        // An address outside the frame block is the data's, and in a
        // release build is not checked, so it is made into a pointer by
        // its address alone (Q43.14).
        let _ = module.data.as_ptr().expose_provenance();
        Self {
            module,
            intrinsics: calls.intrinsics,
            runtime: calls.runtime,
            runtime_routines: calls.runtime_routines,
            jit: calls.jit,
            function: &module.functions[function as usize],
            current: function,
            stack,
            frames,
            budgets,
            limit: limits.registers,
            area,
            area_base: 0,
            heap,
            collector,
            text: String::new(),
            area_limit: limits.area,
            work_limit: limits.work,
            interrupts: 0,
            work: 0,
            fuel: limits.fuel,
            trapped_at: Vec::new(),
        }
    }

    /// Gives the parts back to the VM.
    pub(crate) fn into_parts(self) -> Parts {
        Parts {
            stack: self.stack,
            area: self.area,
            heap: self.heap,
            collector: self.collector,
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

    /// Grows the stack by [`STACK_GROWTH`], or more, up to the limit.
    #[cold]
    #[inline(never)]
    fn grow(&mut self, registers: usize) {
        let len = registers
            .max(self.stack.len() * STACK_GROWTH)
            .min(self.limit);
        let (from, start) = (self.stack.len(), self.stack.as_ptr().addr());
        self.stack.resize(len, 0);
        let moved = from > 0 && self.stack.as_ptr().addr() != start;
        let (from, to) = (from * size_of::<u64>(), len * size_of::<u64>());
        trace::stack_grew("registers", from, to, self.frames.len(), moved);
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

    /// Makes the frame block at least `bytes` long, within the limit. If
    /// it moves, every reference into it is shifted, through the stack
    /// maps of each frame waiting at a call and of the function entered,
    /// whose registers start at stack index `base` (Q43.14).
    pub(crate) fn reserve_area(&mut self, bytes: usize, base: usize) -> Result<(), Trap> {
        if bytes <= self.area.len() {
            return Ok(());
        }
        if bytes > self.area_limit {
            return Err(Trap::StackOverflow);
        }
        let from = self.area.len();
        let moved = self.area.grow(bytes, self.area_limit);
        let (to, depth) = (self.area.len(), self.frames.len());
        trace::stack_grew("frames", from, to, depth, moved.is_some());
        if let Some(moved) = moved {
            self.relocate(moved, base);
        }
        Ok(())
    }

    /// Where the running function's frame area ends, as an offset into the
    /// block: every address below it is in its area or a caller's.
    #[inline(always)]
    fn area_end(&self) -> usize {
        self.area_base + self.function.area as usize
    }

    /// The address of byte `offset` of the running function's frame area.
    #[inline(always)]
    pub(crate) fn frame_address(&self, offset: i64) -> u64 {
        ((self.area.start() + self.area_base) as u64).wrapping_add_signed(offset)
    }

    /// The address of byte `offset` of the module's read-only data.
    #[inline(always)]
    pub(crate) fn data_address(&self, offset: i64) -> u64 {
        (self.module.data.as_ptr().addr() as u64).wrapping_add_signed(offset)
    }

    /// Where `pointer + offset` is, if `bytes` bytes from it may be read.
    /// One in the task's frame block is checked on every access, whatever
    /// the build, to be in this frame's area or one below it; any other is
    /// checked only in a debug build (Q43.14).
    #[inline(always)]
    pub(crate) fn address(&self, pointer: u64, offset: i64, bytes: usize) -> Option<*const u8> {
        let at = usize::try_from(pointer.checked_add_signed(offset)?).ok()?;
        match self.area.offset(at) {
            Some(o) => (o.checked_add(bytes)? <= self.area_end()).then(|| self.area.ptr(o)),
            None => self.elsewhere(at, bytes),
        }
    }

    /// As [`Self::address`], for a write, which never touches the module's
    /// read-only data, in any build.
    #[inline(always)]
    pub(crate) fn address_mut(
        &mut self,
        pointer: u64,
        offset: i64,
        bytes: usize,
    ) -> Option<*mut u8> {
        let at = usize::try_from(pointer.checked_add_signed(offset)?).ok()?;
        match self.area.offset(at) {
            Some(o) => (o.checked_add(bytes)? <= self.area_end()).then(|| self.area.ptr_mut(o)),
            None => self.elsewhere_mut(at, bytes),
        }
    }

    /// An address outside the frame block, to read through: in the
    /// module's data or the heap. A debug build checks that `bytes` bytes
    /// from it are all in the data or all in one live heap block; a
    /// release build trusts the verifier and the borrow checker, as Rust
    /// does.
    #[cold]
    fn elsewhere(&self, at: usize, bytes: usize) -> Option<*const u8> {
        if cfg!(debug_assertions) && !self.in_data(at, bytes) && !self.heap.contains(at, bytes) {
            return None;
        }
        Some(std::ptr::with_exposed_provenance(at))
    }

    /// An address outside the frame block, to write through: never in the
    /// data, and, in a debug build, only in a live heap block.
    #[cold]
    fn elsewhere_mut(&self, at: usize, bytes: usize) -> Option<*mut u8> {
        let data = &self.module.data;
        let start = data.as_ptr().addr();
        let touches_data = bytes > 0 && at < start + data.len() && at.saturating_add(bytes) > start;
        if touches_data || cfg!(debug_assertions) && !self.heap.contains(at, bytes) {
            return None;
        }
        Some(std::ptr::with_exposed_provenance_mut(at))
    }

    /// True if the `bytes` bytes at `at` are all in the module's data.
    pub(crate) fn in_data(&self, at: usize, bytes: usize) -> bool {
        let data = &self.module.data;
        let offset = at.wrapping_sub(data.as_ptr().addr());
        data.len()
            .checked_sub(offset)
            .is_some_and(|left| left >= bytes)
    }

    /// The strong count of the `rc` value at `pointer`: the word
    /// [`RC_HEADER`] bytes before it, as an address to read and write.
    fn strong(&mut self, pointer: u64) -> Result<*mut u8, Trap> {
        let at = pointer.wrapping_sub(RC_HEADER);
        self.address_mut(at, 0, size_of::<u64>())
            .ok_or(Trap::BadAddress)
    }

    /// Counts one more owner of the `rc` value at `pointer`.
    pub(crate) fn retain(&mut self, pointer: u64) -> Result<(), Trap> {
        let at = self.strong(pointer)?;
        let count = u64::from_le_bytes(self.read(at));
        let count = count.checked_add(1).ok_or(Trap::Overflow)?;
        self.write(at, count.to_le_bytes());
        Ok(())
    }

    /// Counts one owner fewer of the `rc` value at `pointer`; true if
    /// none is left.
    pub(crate) fn release(&mut self, pointer: u64) -> Result<bool, Trap> {
        let at = self.strong(pointer)?;
        let count = u64::from_le_bytes(self.read(at));
        let count = count.checked_sub(1).ok_or(Trap::BadAddress)?;
        self.write(at, count.to_le_bytes());
        Ok(count == 0)
    }

    /// The `N` bytes at `at`, which [`Self::address`] gave.
    #[inline(always)]
    pub(crate) fn read<const N: usize>(&self, at: *const u8) -> [u8; N] {
        // SAFETY: `address` gave `at` for `N` bytes: in the frame block,
        // within the area reserved for this frame or one below it; or
        // elsewhere, where the bytecode is trusted (Q43.14).
        unsafe { at.cast::<[u8; N]>().read_unaligned() }
    }

    /// Writes `bytes` at `at`, which [`Self::address_mut`] gave.
    #[inline(always)]
    pub(crate) fn write<const N: usize>(&mut self, at: *mut u8, bytes: [u8; N]) {
        // SAFETY: as for `read`, and never in the read-only data.
        unsafe { at.cast::<[u8; N]>().write_unaligned(bytes) }
    }

    /// The `len` bytes at `pointer`, checked as [`Self::address`] checks.
    /// No bytes may be anywhere: an empty `Vec` has no block.
    pub(crate) fn bytes(&self, pointer: u64, len: u64) -> Result<&[u8], Trap> {
        if len == 0 {
            return Ok(&[]);
        }
        let len = usize::try_from(len).map_err(|_| Trap::BadAddress)?;
        let at = self.address(pointer, 0, len).ok_or(Trap::BadAddress)?;
        // SAFETY: as for `read`; nothing writes there while the slice
        // borrows `self`.
        Ok(unsafe { std::slice::from_raw_parts(at, len) })
    }

    /// The `len` bytes at `pointer`, to write, checked as
    /// [`Self::address_mut`] checks.
    pub(crate) fn bytes_mut(&mut self, pointer: u64, len: usize) -> Result<&mut [u8], Trap> {
        let at = self.address_mut(pointer, 0, len).ok_or(Trap::BadAddress)?;
        // SAFETY: as for `write`; the slice borrows `self` mutably.
        Ok(unsafe { std::slice::from_raw_parts_mut(at, len) })
    }

    /// The memory a runtime routine may read: the frame areas up to the
    /// end of this frame's, the module's data and the heap.
    pub(crate) fn memory(&self) -> Memory<'_> {
        Memory::new(
            self.area.bytes(self.area_end()),
            &self.module.data,
            &self.heap,
        )
    }

    /// The module running.
    pub(crate) fn module(&self) -> &'m Module {
        self.module
    }

    /// Copies `size` bytes from `src` to `dst`, checked as [`Self::address`]
    /// and [`Self::address_mut`] check; the two may overlap. No bytes may
    /// be anywhere.
    pub(crate) fn copy(&mut self, dst: u64, src: u64, size: usize) -> Result<(), Trap> {
        if size == 0 {
            return Ok(());
        }
        let from = self.address(src, 0, size).ok_or(Trap::BadAddress)?;
        let to = self.address_mut(dst, 0, size).ok_or(Trap::BadAddress)?;
        // SAFETY: both were given for `size` bytes, as for `read` and
        // `write`; `copy` allows them to overlap.
        unsafe { std::ptr::copy(from, to, size) };
        Ok(())
    }

    /// Repeats the first `size` bytes at `ptr` until `count` copies of them
    /// lie in a row, doubling what is copied each time.
    pub(crate) fn splat(&mut self, ptr: u64, size: usize, count: usize) -> Result<(), Trap> {
        let total = size.checked_mul(count).ok_or(Trap::BadAddress)?;
        let at = self.address_mut(ptr, 0, total).ok_or(Trap::BadAddress)?;
        let mut done = size.min(total);
        while done < total {
            let more = done.min(total - done);
            // SAFETY: `at` was given for `total` bytes; the first `done`
            // and the `more` after them lie within it and don't overlap.
            unsafe { std::ptr::copy_nonoverlapping(at, at.add(done), more) };
            done += more;
        }
        Ok(())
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
        let area = area_above(self.area_end());
        self.frames.push(Frame {
            function: self.current,
            ret: ret.addr() - self.function.code.as_ptr().addr(),
            base: caller,
            area: self.area_base,
            native: 0,
        });
        self.area_base = area;
        self.current = u32::try_from(func).unwrap_or(u32::MAX);
        self.function = callee;
        // Growing here, with the caller waiting at its call and the callee
        // at its entry, is what the stack maps describe.
        if callee.area > 0
            && let Err(trap) = self.reserve_area(area + callee.area as usize, base)
        {
            return Step::Done(Err(trap));
        }
        if let Err(trap) = self.charge(callee.code.len()) {
            return Step::Done(Err(trap));
        }
        trace::interp_call(&callee.name, self.frames.len());
        let fp = self.frame(base);
        self.start(fp)
    }

    /// Where to go on after a back edge to `target` that cost `cost`: there,
    /// or wherever native code entered at it left off.
    #[inline(always)]
    pub(crate) fn back_edge(&mut self, cost: usize, target: Ip, fp: Fp) -> Result<Step, Trap> {
        if self.fuel.is_some() {
            self.burn()?;
            return Ok(Step::Go(target, fp));
        }
        let budget = &mut self.budgets[self.current as usize];
        *budget -= i64::try_from(cost).unwrap_or(i64::MAX);
        if *budget > 0 {
            return Ok(Step::Go(target, fp));
        }
        self.interrupt()?;
        Ok(self.resume(target, fp, Via::Osr))
    }

    /// Where to go on in the function just entered, whose frame is at `fp`:
    /// its first instruction, or wherever native code left off.
    #[inline(always)]
    pub(crate) fn start(&mut self, fp: Fp) -> Step {
        self.resume(self.function.code.as_ptr(), fp, Via::Call)
    }

    /// Goes on at `ip` in the running function, whose frame is at `fp`:
    /// natively, if it has code that can start there.
    #[inline(always)]
    fn resume(&mut self, ip: Ip, fp: Fp, via: Via) -> Step {
        match &self.jit {
            Some(jit) if jit.ready(self.current, self.offset_of(ip)) => {
                self.run_native(ip, fp, via)
            }
            _ => Step::Go(ip, fp),
        }
    }

    /// Where in the running function's code `ip` is, at or after its start.
    #[inline(always)]
    pub(crate) fn offset_of(&self, ip: Ip) -> usize {
        ip.addr() - self.function.code.as_ptr().addr()
    }

    /// Runs native code from `ip` in the running function, whose frame is at
    /// `fp`, and says where the interpreter goes on. Where native code left
    /// at one instruction it can't do, that one is run here and native code
    /// entered again after it, so that the rest isn't interpreted.
    #[inline(never)]
    fn run_native(&mut self, mut ip: Ip, mut fp: Fp, mut via: Via) -> Step {
        loop {
            let entry = self.offset_of(ip);
            let worth = via != Via::Resume
                || (self.jit.as_ref()).is_some_and(|jit| jit.ready(self.current, entry));
            let Some(left) = worth.then(|| self.run_machine(entry, fp, via)).flatten() else {
                return Step::Go(ip, fp);
            };
            (ip, fp) = left;
            via = Via::Resume;
            match exec::step(self, ip, fp) {
                Some(Step::Go(next, frame)) => (ip, fp) = (next, frame),
                Some(done) => return done,
                None => return Step::Go(ip, fp),
            }
        }
    }

    /// Runs native code from the instruction at `entry` of the running
    /// function and says where it left: maybe in another function, having
    /// called or returned. `None` if there is none that can start there.
    fn run_machine(&mut self, entry: usize, fp: Fp, via: Via) -> Option<(Ip, Fp)> {
        // The work whose budgets may run out without the run stopping,
        // which native code then counts for itself. Bounded, so that a long
        // run still comes back now and then.
        let allowed = if self.frames.len() >= self.limit {
            0
        } else {
            self.work_limit.saturating_sub(self.work).min(NATIVE_WORK)
        };
        // A frame that the interpreter's stack check would refuse is left
        // for it to push.
        let max_depth = self.frames.capacity().min(self.limit.saturating_sub(1));
        let stack_start = self.stack.as_mut_ptr().expose_provenance() as u64;
        let mut machine = jit::Machine {
            registers: fp,
            block_start: self.area.ptr_mut(0).expose_provenance() as u64,
            block_len: self.area.len() as u64,
            area_base: self.area_base as u64,
            budgets: self.budgets.as_mut_ptr(),
            work_left: allowed,
            interrupts: 0,
            entry: entry as u64,
            via,
            function: self.current,
            stack_start,
            stack_end: stack_start + (self.stack.len() * size_of::<u64>()) as u64,
            frames: self.frames.as_mut_ptr(),
            depth: self.frames.len(),
            max_depth,
            pace: self.collector.pace,
            marking: self.collector.marking(),
            heads: self.heap.heads(),
        };
        let jit = self.jit.as_mut()?;
        // SAFETY: the function is running, its frame at `fp` and its area
        // reserved; the budgets are one for each function, and the frames
        // are the callers waiting, with `max_depth` within their capacity.
        // The VM verified the module when it was made.
        let offset = unsafe { jit.run(&mut machine) }?;
        // SAFETY: native code leaves `depth` records, within the capacity:
        // those that were there, or ones it wrote each field of.
        unsafe { self.frames.set_len(machine.depth) };
        self.interrupts += machine.interrupts;
        self.collector.pace.since = machine.pace.since;
        self.work = self.work.saturating_add(allowed - machine.work_left);
        self.current = machine.function;
        self.function = &self.module.functions[machine.function as usize];
        self.area_base = machine.area_base as usize;
        let ip = self.function.code.as_ptr().wrapping_add(offset as usize);
        Some((ip, machine.registers))
    }

    /// Returns to the caller, or stops if the outermost function returned.
    #[inline(always)]
    pub(crate) fn leave(&mut self) -> Step {
        match self.pop_frame() {
            Step::Go(ip, fp) => self.resume(ip, fp, Via::Resume),
            done => done,
        }
    }

    /// Takes the caller's frame back.
    #[inline(always)]
    pub(crate) fn pop_frame(&mut self) -> Step {
        trace::interp_return(&self.function.name, self.frames.len());
        let Some(caller) = self.frames.pop() else {
            return Step::Done(Ok(()));
        };
        self.current = caller.function;
        self.function = &self.module.functions[caller.function as usize];
        self.area_base = caller.area;
        let ip = self.function.code.as_ptr().wrapping_add(caller.ret);
        Step::Go(ip, self.frame(caller.base))
    }

    /// Charges `cost` to the running function's budget, taking the slow
    /// path when it runs out (Q39.9).
    #[inline(always)]
    pub(crate) fn charge(&mut self, cost: usize) -> Result<(), Trap> {
        if self.fuel.is_some() {
            return self.burn();
        }
        let budget = &mut self.budgets[self.current as usize];
        *budget -= i64::try_from(cost).unwrap_or(i64::MAX);
        if *budget <= 0 {
            return self.interrupt();
        }
        Ok(())
    }

    /// Notes that the instruction at `at`, in the running function, trapped.
    #[cold]
    pub(crate) fn note_trap(&mut self, at: Ip) {
        let offset_at = at.addr().wrapping_sub(self.function.code.as_ptr().addr());
        let offset = |at: usize| u32::try_from(at).unwrap_or(u32::MAX);
        self.trapped_at = std::iter::once((self.current, offset(offset_at)))
            .chain(
                self.frames
                    .iter()
                    .rev()
                    // The call is the instruction before where it goes on.
                    .map(|f| (f.function, offset(f.ret.saturating_sub(1)))),
            )
            .collect();
    }

    /// Charges one unit of fuel for a call or a back edge, and checks how
    /// deeply calls nest (Q17.5).
    #[cold]
    #[inline(never)]
    fn burn(&mut self) -> Result<(), Trap> {
        let Some(fuel) = &mut self.fuel else {
            return Ok(());
        };
        if self.frames.len() > fuel.depth {
            return Err(Trap::TooDeep);
        }
        fuel.units = fuel.units.checked_sub(1).ok_or(Trap::Fuel)?;
        Ok(())
    }

    /// The budget's slow path, as V8's: the stack check, a request to tier
    /// up, and later the safepoint poll. It counts and refills. Frames are checked here, not on every call: a call
    /// whose callee takes no registers grows no stack, only frames. So is
    /// the work limit, which is how a host stops a run that goes on. It
    /// counts the budget that ran out, not the interrupt: a budget is the
    /// function's size times [`BUDGET_FACTOR`], so a large function does
    /// far more between two interrupts than a small one.
    #[cold]
    #[inline(never)]
    fn interrupt(&mut self) -> Result<(), Trap> {
        self.interrupts += 1;
        let full = full_budget(self.function);
        self.work = self.work.saturating_add(full.unsigned_abs());
        self.budgets[self.current as usize] = full;
        if self.frames.len() >= self.limit {
            return Err(Trap::StackOverflow);
        }
        if self.work > self.work_limit {
            return Err(Trap::WorkLimit);
        }
        if let Some(jit) = &mut self.jit {
            jit.request(self.current);
        }
        Ok(())
    }
}
