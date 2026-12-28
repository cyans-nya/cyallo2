//! Cyallo's bytecode: what the interpreter runs and the baseline JIT reads
//! (`docs/design_note.md`, "Bytecode"; Q39).
//!
//! - [`op`]: the instruction set, typed and three-operand, with no
//!   accumulator (Q39.2).
//! - [`encode`]: an assembler that picks each instruction's width; operands
//!   are one byte unless a `wide16` or `wide32` prefix widens them (Q39.3).
//! - [`module`]: functions and the tables beside their code: constants,
//!   switch tables, and the maps to MIR that tier-up and deoptimization
//!   need. The bytecode never changes once built (Q39.4).
//! - [`verify`]: checks code once, so the interpreter can read it
//!   unchecked (Q39.11).
//! - [`disasm`]: the text form.
//! - [`lower`]: from MIR, one function per instantiation that runs
//!   (Q39.13).

pub mod decode;
pub mod disasm;
pub mod encode;
mod interval;
mod liveness;
pub mod lower;
pub mod module;
pub mod op;
mod peephole;
pub mod verify;

pub use module::{
    AREA_ALIGN, Function, GC_COUNT, GC_HEADER, GcType, LocalArea, LocalRegs, MirLocation, Module,
    Owned, SLOT_BYTES, Site, StackMap, StackMaps, SwitchTable, Trace, TrapCode,
};
pub use op::{BorrowMode, Op};
pub use verify::{VerifyError, verify};
