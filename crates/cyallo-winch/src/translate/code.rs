//! Running translated code: the context it reads, the memory it lies in
//! and the way in.

use std::ffi::c_void;

use memmap2::{Mmap, MmapMut};

use super::{CompileError, Exit};

/// What native code knows of the frame it runs, and says when it leaves.
#[derive(Debug)]
#[repr(C)]
pub struct Context {
    /// The frame's register 0.
    pub registers: *mut u64,
    /// The address of the frame's area.
    pub frame_area: u64,
    /// The address of the frame block.
    pub block_start: u64,
    /// How many bytes the frame block has.
    pub block_len: u64,
    /// Where the frame's area ends, as an offset into the block.
    pub area_end: u64,
    /// The address of the module's read-only data.
    pub data_start: u64,
    /// How many bytes the data has.
    pub data_len: u64,
    /// The function's budget, which back edges charge.
    pub budget: i64,
    /// What a spent budget is filled with again.
    pub budget_full: i64,
    /// How many times a back edge may fill the budget and go on, not leave;
    /// what is left of them on leaving.
    pub refills: u64,
    /// Where to start: zero for the first instruction, or a loop's header
    /// ([`Code::enters_at`]).
    pub entry: u64,
    /// Set on leaving: the offset of the instruction left before.
    pub exit_offset: u32,
    /// Set on leaving: an [`Exit`].
    pub exit_reason: u32,
}

/// A function's native code.
pub struct Code {
    memory: Mmap,
    /// The offsets of the loop headers, in order.
    headers: Box<[u32]>,
}

impl Code {
    /// `bytes`, copied into memory that may be run, for a function whose
    /// loop headers are at `headers`.
    pub(super) fn new(bytes: &[u8], headers: Box<[u32]>) -> Result<Self, CompileError> {
        let mut memory = MmapMut::map_anon(bytes.len())?;
        memory.copy_from_slice(bytes);
        let memory = memory.make_exec()?;
        // SAFETY: the range is the mapping just made. The instruction cache
        // must see the bytes written through the data cache before anything
        // runs them, on this thread or another.
        unsafe { icache::clear_cache(memory.as_ptr().cast::<c_void>(), memory.len())? };
        icache::pipeline_flush_mt()?;
        Ok(Self { memory, headers })
    }

    /// How many bytes the native code takes.
    pub fn size(&self) -> usize {
        self.memory.len()
    }

    /// True if the code can start at the instruction at `offset`: the
    /// first, or one a back edge goes to.
    pub fn enters_at(&self, offset: u64) -> bool {
        offset == 0
            || u32::try_from(offset).is_ok_and(|offset| self.headers.binary_search(&offset).is_ok())
    }

    /// Runs the function from `context.entry` until it leaves, which
    /// `context` then says where; why is returned, `None` if it can't start
    /// there or wrote no reason it could.
    ///
    /// # Safety
    ///
    /// `context` must describe a frame of the function this code was made
    /// from: `registers` must be valid for all the function's registers,
    /// the block and the data for the lengths given, with `area_end` within
    /// the block, and nothing else may use them meanwhile. If the code was
    /// made to trust addresses outside the block, the bytecode's must be
    /// good ones, as a release build of the interpreter requires.
    pub unsafe fn run(&self, context: &mut Context) -> Option<Exit> {
        if !self.enters_at(context.entry) {
            return None;
        }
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
