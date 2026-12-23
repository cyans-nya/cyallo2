//! Cyallo bytecode to native code, one instruction at a time, with Winch's
//! macro assembler and register allocator. This module is ours, not
//! upstream's.
//!
//! At every instruction boundary a frame's state is all in memory, laid out
//! as the interpreter's: its registers, and its area in the frame block.
//! Machine registers hold values only inside one instruction, but for two
//! that are pinned for the whole function: the [`Context`] and the frame's
//! register 0. So leaving native code takes no conversion of values.
//!
//! Native code **leaves before** an instruction it won't finish: one it
//! doesn't translate, one that would trap, a return, or a back edge whose
//! budget ran out. It says where and why ([`Exit`]), and the interpreter
//! runs that instruction, so it traps, returns and charges as it always
//! does. Native code never calls Rust.
//!
//! A `br.call` to a function with native code, and a `br.ret` to a caller
//! with it, stay native: they push and pop the interpreter's own frame
//! records and jump, with no recursion on the machine's stack. So leaving
//! takes no unwinding, however deep it is.
//!
//! Operands are trusted to be values of their type, as
//! [`cyallo_bytecode::op`] says registers are kept: `math.add.i8` adds the
//! whole register and checks that the sum is an `i8`.

#![warn(clippy::all)]

mod alloc;
mod code;
mod emit;
mod ops;

use cranelift_codegen::MachLabel;
use cyallo_bytecode::decode::DecodeError;
use cyallo_bytecode::{Function, Module, VerifyError, verify};
use wasmtime_environ::{StaticModuleIndex, VMOffsets};

pub use alloc::GcHeap;
pub use code::{CallFrame, Code, Context};

use crate::codegen::{CodeGenContext, Emission};
use crate::isa::reg::Reg;

/// The bytes of a pointer on every target we translate for.
pub(crate) const POINTER_BYTES: u8 = 8;

/// The most bytes of bytecode a function may have to be translated. A
/// conditional branch reaches 1 MiB on aarch64 and every exit is at the
/// function's end, so this keeps the two well within reach of each other.
pub const MAX_CODE_BYTES: usize = 16 << 10;

/// Why native code left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Exit {
    /// At a `br.ret`.
    Return,
    /// At an instruction that isn't translated.
    Unsupported,
    /// At an instruction that traps, or that native code can't check.
    Trap,
    /// At a `br.loop` or `br.call` whose budget can't be filled here.
    Budget,
}

impl Exit {
    /// Every reason, by its value.
    const ALL: [Self; 4] = [Self::Return, Self::Unsupported, Self::Trap, Self::Budget];
}

/// How to translate.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Whether an address outside the frame block is trusted, as a release
    /// build of the interpreter trusts it. Otherwise native code reads only
    /// the module's data there, and leaves before any other access.
    pub trust_outside: bool,
    /// A function's full budget is its bytes of code times this.
    pub budget_factor: u32,
    /// The bytes before an `rc` value's address at which its strong count
    /// is.
    pub rc_header: u64,
    /// The heap `gc.alloc` takes small blocks from; without one, native
    /// code leaves before it.
    pub gc: Option<GcHeap>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            trust_outside: false,
            budget_factor: 8,
            rc_header: 16,
            gc: None,
        }
    }
}

/// Why a function can't be translated, or its code not run.
#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    /// The module's bytecode doesn't verify.
    #[error("the bytecode doesn't verify: {0}")]
    Verify(VerifyError),
    /// This machine has no back end.
    #[error("no native code for this machine")]
    Host,
    /// The module has no function of that index.
    #[error("no function {0}")]
    NoFunction(u32),
    /// The function has more than [`MAX_CODE_BYTES`] of bytecode.
    #[error("the function is too large")]
    TooLarge,
    /// The bytecode can't be read.
    #[error("the bytecode can't be read: {0}")]
    Decode(DecodeError),
    /// A jump goes to no instruction.
    #[error("a jump at {0} goes to no instruction")]
    BadTarget(usize),
    /// The assembler refused an instruction.
    #[error("the assembler failed: {0}")]
    Assembler(wasmtime_environ::error::Error),
    /// The code asks for relocations, which nothing applies.
    #[error("the code needs relocations")]
    Relocation,
    /// The code couldn't be made executable.
    #[error("the code couldn't be made executable: {0}")]
    Memory(#[from] std::io::Error),
}

impl From<wasmtime_environ::error::Error> for CompileError {
    fn from(error: wasmtime_environ::error::Error) -> Self {
        Self::Assembler(error)
    }
}

/// What one target's translator is made of.
pub(crate) struct Host<'a, M> {
    pub(crate) masm: M,
    pub(crate) context: CodeGenContext<'a, Emission>,
    /// The register holding the [`Context`]; the allocator never gives it.
    pub(crate) vmctx: Reg,
    /// Where the [`Context`] arrives.
    pub(crate) argument: Reg,
    /// The register holding the frame's register 0 for the whole function.
    pub(crate) registers: Reg,
}

/// The function being translated, and the module it calls into.
#[derive(Clone, Copy)]
struct Source<'m> {
    module: &'m Module,
    function: u32,
    body: &'m Function,
}

/// An exit written after the function's code, to where `label` is bound.
struct Stub {
    label: MachLabel,
    /// The offset of the instruction left before.
    offset: usize,
    why: Exit,
}

/// Translates a module's functions.
pub struct Compiler<'m> {
    module: &'m Module,
    options: Options,
    /// A label for each offset of the function being translated that starts
    /// an instruction.
    labels: Vec<Option<MachLabel>>,
    /// The exits of the function being translated.
    stubs: Vec<Stub>,
    /// The offset of each instruction of the function being translated,
    /// where its code can be started.
    entries: Vec<u32>,
    /// The labels at those offsets, then one for any other: the table the
    /// way in jumps through.
    table: Vec<MachLabel>,
}

impl<'m> Compiler<'m> {
    /// A compiler for `module`, once its bytecode is verified: translated
    /// code reads registers and jumps without checking either.
    pub fn new(module: &'m Module, options: Options) -> Result<Self, CompileError> {
        verify(module).map_err(CompileError::Verify)?;
        Ok(Self {
            module,
            options,
            labels: Vec::new(),
            stubs: Vec::new(),
            entries: Vec::new(),
            table: Vec::new(),
        })
    }

    /// Function `function`'s native code.
    pub fn compile(&mut self, function: u32) -> Result<Code, CompileError> {
        let module = self.module;
        let body = usize::try_from(function)
            .ok()
            .and_then(|f| module.functions.get(f))
            .ok_or(CompileError::NoFunction(function))?;
        if body.code.len() > MAX_CODE_BYTES {
            return Err(CompileError::TooLarge);
        }
        // The frame's registers are addressed by a 32-bit offset.
        if body
            .registers
            .checked_mul(u32::from(POINTER_BYTES))
            .is_none()
        {
            return Err(CompileError::TooLarge);
        }
        let index = StaticModuleIndex::from_u32(0);
        let empty = wasmtime_environ::Module::new(index);
        let vmoffsets = VMOffsets::new(POINTER_BYTES, &empty);
        #[cfg(all(unix, target_arch = "aarch64"))]
        {
            let host = crate::isa::aarch64::translation_host(&vmoffsets)?;
            emit::translate(
                host,
                Source {
                    module,
                    function,
                    body,
                },
                self.options,
                &mut self.labels,
                &mut self.stubs,
                &mut self.entries,
                &mut self.table,
            )
        }
        #[cfg(all(unix, target_arch = "x86_64"))]
        {
            let host = crate::isa::x64::translation_host(&vmoffsets)?;
            emit::translate(
                host,
                Source {
                    module,
                    function,
                    body,
                },
                self.options,
                &mut self.labels,
                &mut self.stubs,
                &mut self.entries,
                &mut self.table,
            )
        }
        #[cfg(not(all(unix, any(target_arch = "aarch64", target_arch = "x86_64"))))]
        {
            let _ = vmoffsets;
            Err(CompileError::Host)
        }
    }
}
