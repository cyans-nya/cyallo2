//! Lowered code: a module of functions, each with its bytecode and the
//! tables beside it.

use std::fmt;

/// The bytecode of a program, one function per instantiation that runs
/// (Q39.13).
#[derive(Clone, Debug, Default)]
pub struct Module {
    /// Every function, by the index `br.call` names.
    pub functions: Vec<Function>,
}

impl Module {
    /// The function named `name`, if one is.
    pub fn function(&self, name: &str) -> Option<u32> {
        self.functions
            .iter()
            .position(|f| f.name == name)
            .and_then(|i| u32::try_from(i).ok())
    }
}

/// One function's code. Its frame is `registers` scalar registers: the
/// results first, then the parameters, then the rest. The bytecode never
/// changes once built; what changes while running (feedback, the tier-up
/// budget) is kept apart (Q39.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    /// Its name, for people and tests.
    pub name: String,
    /// The instructions.
    pub code: Box<[u8]>,
    /// How many registers its frame has.
    pub registers: u32,
    /// How many registers the results take, from register 0.
    pub returns: u32,
    /// How many registers the parameters take, after the results.
    pub params: u32,
    /// Values too large for an immediate, as raw 64 bits.
    pub constants: Box<[u64]>,
    /// The tables `br.case` jumps through.
    pub tables: Box<[SwitchTable]>,
    /// How many feedback slots its dynamic operations use; none until
    /// those operations are lowered.
    pub feedback_slots: u32,
    /// Where the instructions came from, by offset (Q39, "bytecode offset
    /// → MIR location").
    pub locations: Box<[(u32, MirLocation)]>,
    /// Which registers hold each MIR local ("register → MIR local").
    pub locals: Box<[LocalRegs]>,
    /// The registers that hold references at each safepoint, for the
    /// collector (Q39.8); empty while no reference type is lowered.
    pub stack_maps: Box<[StackMap]>,
}

/// The cases of a `br.case`: each value and where it goes, sorted by value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchTable {
    /// Each value, as the register holds it, and the offset it jumps to.
    pub cases: Box<[(u64, u32)]>,
    /// The offset any other value jumps to.
    pub otherwise: u32,
}

/// A place in MIR: a block, and a statement in it or its terminator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirLocation {
    /// The basic block.
    pub block: u32,
    /// The statement's position; the number of statements for the
    /// terminator.
    pub statement: u32,
}

/// The registers a MIR local lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalRegs {
    /// The MIR local.
    pub local: u32,
    /// Its first register.
    pub first: u32,
    /// How many registers it takes: one per scalar it splits into.
    pub count: u32,
}

/// The registers holding references at one safepoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackMap {
    /// The offset of the instruction.
    pub offset: u32,
    /// The registers.
    pub registers: Box<[u32]>,
}

/// What a `trap` instruction reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TrapCode {
    /// Code MIR says can never be reached was reached.
    Unreachable,
    /// A call that never returns returned.
    NoReturn,
}

impl TrapCode {
    /// Every code, by its value.
    pub const ALL: [TrapCode; 2] = [TrapCode::Unreachable, TrapCode::NoReturn];

    /// The code a value encodes, if any.
    pub fn from_value(value: u32) -> Option<TrapCode> {
        Self::ALL.get(usize::try_from(value).ok()?).copied()
    }
}

impl fmt::Display for TrapCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable => "unreachable",
            Self::NoReturn => "no-return",
        })
    }
}
