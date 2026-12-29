//! Running translated code: the context it reads, the memory it lies in
//! and the way in.

use std::ffi::c_void;

use memmap2::{Mmap, MmapMut};

use super::{CompileError, Exit};

/// What native code knows of the run it is part of, and says when it
/// leaves. A `br.call` or `br.ret` done natively changes which frame it
/// describes, so on leaving it describes the frame left in.
#[derive(Debug)]
#[repr(C)]
pub struct Context {
    /// The frame's register 0: where to start, and on leaving where it
    /// was.
    pub registers: *mut u64,
    /// The address of the frame block.
    pub block_start: u64,
    /// How many bytes the frame block has.
    pub block_len: u64,
    /// Where the frame's area starts, as an offset into the block.
    pub area_base: u64,
    /// The address of the module's read-only data.
    pub data_start: u64,
    /// How many bytes the data has.
    pub data_len: u64,
    /// Each function's budget, by index, which back edges and calls charge.
    pub budgets: *mut i64,
    /// How much work, in bytes of code, budgets may still be filled with
    /// here before leaving; what is left of it on leaving.
    pub work_left: u64,
    /// How many budgets were filled here.
    pub interrupts: u64,
    /// How many calls were made here.
    pub calls: u64,
    /// Where to start in the function: zero for its first instruction, or
    /// an offset [`Code::enters_at`] allows.
    pub entry: u64,
    /// The index of the function running.
    pub function: u64,
    /// Each function's [`Code::address`], by index, zero for one without
    /// native code.
    pub functions: *const usize,
    /// The address of the register stack's first register.
    pub stack_start: u64,
    /// The address past its last.
    pub stack_end: u64,
    /// The record of the outermost caller waiting.
    pub bottom: *mut CallFrame,
    /// Where the next record goes; the callers waiting lie below it.
    pub top: *mut CallFrame,
    /// Where native code pushes no further.
    pub limit: *mut CallFrame,
    /// How many `gc` bytes were allocated since the last collection.
    pub gc_since: u64,
    /// How many may be before the collector runs again, which is the
    /// interpreter's to do.
    pub gc_threshold: u64,
    /// Not zero while a cycle is marking, when a `gc.barrier` is the
    /// interpreter's to run.
    pub gc_marking: u64,
    /// The state of a new `gc` block, in its low byte.
    pub gc_born: u64,
    /// The first free block of each size class of [`super::GcHeap`], each
    /// holding the address of the next; zero for none.
    pub gc_free: *mut usize,
    /// The page of each size class with room it never handed out; zero
    /// for none.
    pub gc_open: *mut usize,
    /// Set on leaving: the offset of the instruction left before.
    pub exit_offset: u32,
    /// Set on leaving: an [`Exit`].
    pub exit_reason: u32,
}

/// A caller waiting for a call to return, laid out as the interpreter's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct CallFrame {
    /// The caller's index.
    pub function: u32,
    /// The offset in its code to go on at.
    pub ret: u64,
    /// Its register 0, as an index into the register stack.
    pub base: u64,
    /// Where its frame area starts, as an offset into the block.
    pub area: u64,
    /// The address in the caller's native code to return to, zero if the
    /// call wasn't made natively.
    pub native: u64,
}

/// A function's native code.
pub struct Code {
    memory: Mmap,
    /// The offset of each instruction, in order: the code can be started
    /// at any.
    entries: Box<[u32]>,
    /// Where in the memory a native call jumps in: at the first
    /// instruction, past the machine frame's set-up, which all functions
    /// lay out alike.
    body: usize,
}

impl Code {
    /// `bytes`, copied into memory that may be run, for a function whose
    /// instructions are at `entries` and which is jumped to at byte `body`.
    pub(super) fn new(
        bytes: &[u8],
        entries: Box<[u32]>,
        body: usize,
    ) -> Result<Self, CompileError> {
        let mut memory = MmapMut::map_anon(bytes.len())?;
        memory.copy_from_slice(bytes);
        let memory = memory.make_exec()?;
        // SAFETY: the range is the mapping just made. The instruction cache
        // must see the bytes written through the data cache before anything
        // runs them, on this thread or another.
        unsafe { icache::clear_cache(memory.as_ptr().cast::<c_void>(), memory.len())? };
        icache::pipeline_flush_mt()?;
        Ok(Self {
            memory,
            entries,
            body,
        })
    }

    /// Where a native `br.call` jumps to run this function, for
    /// [`Context::functions`].
    pub fn address(&self) -> usize {
        self.memory.as_ptr().expose_provenance() + self.body
    }

    /// How many bytes the native code takes.
    pub fn size(&self) -> usize {
        self.memory.len()
    }

    /// The place of the instruction at `offset` among the function's, where
    /// the code can be started; `None` if no instruction starts there.
    pub fn index_of(&self, offset: u64) -> Option<usize> {
        let offset = u32::try_from(offset).ok()?;
        self.entries.binary_search(&offset).ok()
    }

    /// How many instructions the function has.
    pub fn instructions(&self) -> usize {
        self.entries.len()
    }

    /// Runs the function from the instruction at `context.entry` until it
    /// leaves, which `context` then says where; why is returned, `None` if
    /// no instruction starts there or it wrote no reason it could. Leaves
    /// `context.entry` holding the instruction's place.
    ///
    /// # Safety
    ///
    /// `context` must describe a frame of the function this code was made
    /// from, with `function` its index: `registers` must be valid for all
    /// the function's registers, the block and the data for the lengths
    /// given, with the function's area within the block; `budgets` and
    /// `functions` must have an element for every function of the module,
    /// each nonzero address in `functions` being that of code translated
    /// for that function by the same [`super::Compiler`] and still alive;
    /// the register stack must span `stack_start` to `stack_end` and hold
    /// `registers`; `bottom`, `top` and `limit` must lie in one allocation,
    /// in that order or with `limit` below `top`, the records below `top`
    /// each a caller's frame as a call left it; and nothing else may use
    /// any of these meanwhile. If the code was made for a
    /// [`super::GcHeap`], `gc_free` and `gc_open` must have an element for
    /// each of its classes, every block and page they lead to being one of
    /// that heap, laid out as it says. If the code was
    /// made to trust addresses outside the block, the bytecode's must be
    /// good ones, as a release build of the interpreter requires.
    pub unsafe fn run(&self, context: &mut Context) -> Option<Exit> {
        context.entry = self.index_of(context.entry)? as u64;
        context.exit_reason = u32::MAX;
        // SAFETY: the mapping holds a whole function that takes a context
        // and returns, and the caller promises the context is good.
        unsafe { enter(context, self.memory.as_ptr()) };
        Exit::ALL
            .into_iter()
            .find(|&why| why as u32 == context.exit_reason)
    }
}

/// Calls translated code, which uses any register, keeping every one the
/// caller expects to keep: x19 to x28, the frame pointer, the link register
/// and the low halves of v8 to v15.
///
/// # Safety
///
/// As for [`Code::run`].
#[cfg(all(unix, target_arch = "aarch64"))]
#[unsafe(naked)]
unsafe extern "C" fn enter(context: *mut Context, code: *const u8) {
    core::arch::naked_asm!(
        "stp x29, x30, [sp, #-160]!",
        "mov x29, sp",
        "stp x19, x20, [sp, #16]",
        "stp x21, x22, [sp, #32]",
        "stp x23, x24, [sp, #48]",
        "stp x25, x26, [sp, #64]",
        "stp x27, x28, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "blr x1",
        "ldp x19, x20, [sp, #16]",
        "ldp x21, x22, [sp, #32]",
        "ldp x23, x24, [sp, #48]",
        "ldp x25, x26, [sp, #64]",
        "ldp x27, x28, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldp x29, x30, [sp], #160",
        "ret",
    )
}

/// Calls translated code, which uses any register, keeping every one the
/// caller expects to keep: rbx, rbp and r12 to r15. The stack is aligned
/// to 16 bytes at the call, as the System V ABI has it.
///
/// # Safety
///
/// As for [`Code::run`].
#[cfg(all(unix, target_arch = "x86_64"))]
#[unsafe(naked)]
unsafe extern "C" fn enter(context: *mut Context, code: *const u8) {
    core::arch::naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "sub rsp, 8",
        "call rsi",
        "add rsp, 8",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// No machine but those above has code to run, and none is made there.
///
/// # Safety
///
/// Never called.
#[cfg(not(all(unix, any(target_arch = "aarch64", target_arch = "x86_64"))))]
unsafe extern "C" fn enter(_context: *mut Context, _code: *const u8) {}
