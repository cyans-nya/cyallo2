//! WebAssembly entry points for the playground.
//!
//! The page and this module share one input buffer and one output buffer,
//! both owned here, so no Rust code reads through a raw pointer:
//!
//! 1. the page calls [`input_buffer`] with the source length and writes the
//!    UTF-8 source into the returned memory;
//! 2. it calls [`analyze`], which lexes and parses the source and writes a
//!    JSON report;
//! 3. it reads [`output_len`] bytes of JSON from [`output_ptr`].
//!
//! The JSON shape is described in `playground/README.md`. Offsets are byte
//! offsets into the UTF-8 source.

mod air;
mod bytecode;
mod hir_tree;
mod json;
mod mir;
mod report;
mod run;
mod tree;

use std::sync::{Mutex, MutexGuard, PoisonError};

use cyallo_run::{GcEvent, GcStress, Limits};

/// The buffers shared with the page.
struct Buffers {
    input: Vec<u8>,
    output: Vec<u8>,
}

static BUFFERS: Mutex<Buffers> = Mutex::new(Buffers {
    input: Vec::new(),
    output: Vec::new(),
});

fn buffers() -> MutexGuard<'static, Buffers> {
    // A panic while holding the lock leaves plain byte buffers behind, which
    // are still safe to reuse.
    BUFFERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Resizes the input buffer to `len` bytes and returns its address, for the
/// page to write the source into. The address is valid until the next call.
#[unsafe(no_mangle)]
pub extern "C" fn input_buffer(len: usize) -> *mut u8 {
    let mut b = buffers();
    b.input.clear();
    b.input.resize(len, 0);
    b.input.as_mut_ptr()
}

/// Analyzes the source in the input buffer and stores the JSON report in
/// the output buffer. `entry` says what to parse the source as: 0 lexes
/// only, 1 is an expression, 2 a type, 3 a pattern, 4 a block body
/// (statements) and 5 a whole file.
#[unsafe(no_mangle)]
pub extern "C" fn analyze(entry: u32) {
    let mut b = buffers();
    let input = std::mem::take(&mut b.input);
    b.output = report::analyze(&input, report::Entry::from_code(entry)).into_bytes();
    b.input = input;
}

/// Runs `main` from the whole-file source in the input buffer and stores
/// the outcome, as JSON, in the output buffer (see `run.rs`). It does at
/// most `work` (`u64::MAX` for no limit), in a heap of at most `heap`
/// bytes, with at most `stack` bytes of registers and `area` of frame
/// areas; `stress` makes the collector run far more often: 0 not at all,
/// 1 a whole cycle at every allocation, 2 a cycle always being marked.
/// What the program prints through `debug` is handed to the page's
/// `debug_write` as it runs, and what the collector does to its `gc_event`.
#[unsafe(no_mangle)]
pub extern "C" fn run(work: u64, heap: u32, stack: u32, area: u32, stress: u32) {
    let limits = Limits {
        work,
        heap: Some(heap as usize),
        stack_registers: stack as usize / size_of::<u64>(),
        area_bytes: area as usize,
        gc_stress: match stress {
            0 => GcStress::Off,
            1 => GcStress::Full,
            2 => GcStress::Incremental,
            _ => unreachable!("the page sends 0, 1 or 2"),
        },
        ..Limits::default()
    };
    let input = std::mem::take(&mut buffers().input);
    // The lock isn't held while running: `debug_write` hands control to
    // the page, which may read the output buffer.
    let output = run::run_source(&input, limits, &mut Printed, &mut collected).into_bytes();
    let mut b = buffers();
    b.output = output;
    b.input = input;
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
unsafe extern "C" {
    /// Provided by the page: shows the `len` bytes of UTF-8 at `ptr`,
    /// which stay valid only during the call.
    safe fn debug_write(ptr: *const u8, len: usize);

    /// Provided by the page: notes what the collector does, and when.
    /// `kind` is 0 as a pause starts, 1 as a cycle ends in it, with its
    /// sizes in bytes, and 2 as the program goes on.
    safe fn gc_event(kind: u32, kept: u32, freed: u32, reserved: u32);
}

/// Hands the page what the collector did.
fn collected(event: GcEvent) {
    // A size past `u32` is more than WebAssembly's memory holds.
    let bytes = |size: usize| u32::try_from(size).unwrap_or(u32::MAX);
    let (kind, kept, freed, reserved) = match event {
        GcEvent::Pause => (0, 0, 0, 0),
        GcEvent::Swept {
            kept,
            freed,
            reserved,
        } => (1, bytes(kept), bytes(freed), bytes(reserved)),
        GcEvent::Resume => (2, 0, 0, 0),
    };
    #[cfg(target_arch = "wasm32")]
    gc_event(kind, kept, freed, reserved);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (kind, kept, freed, reserved);
}

/// What `debug` prints: handed to the page as it comes.
struct Printed;

impl std::io::Write for Printed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        #[cfg(target_arch = "wasm32")]
        debug_write(bytes.as_ptr(), bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Address of the JSON output from the last [`analyze`] or [`run`].
#[unsafe(no_mangle)]
pub extern "C" fn output_ptr() -> *const u8 {
    buffers().output.as_ptr()
}

/// Length in bytes of the JSON output from the last [`analyze`] or [`run`].
#[unsafe(no_mangle)]
pub extern "C" fn output_len() -> usize {
    buffers().output.len()
}
