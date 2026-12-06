//! Lowered code: a module of functions, each with its bytecode and the
//! tables beside it.

use std::fmt;

/// The bytecode of a program, one function per instantiation that runs
/// (Q39.13).
#[derive(Clone, Debug, Default)]
pub struct Module {
    /// Every function, by the index `br.call` names.
    pub functions: Vec<Function>,
    /// Read-only bytes at the bottom of memory, below every frame area:
    /// text literals. An address below its length reads them, and a
    /// write there traps.
    pub data: Box<[u8]>,
    /// The intrinsics `br.call.intr` names, by index: each the
    /// path of a `#[native]` routine of `core`, which the VM looks up when
    /// it loads the module (Q43.2).
    pub intrinsics: Box<[Box<str>]>,
    /// The runtime routines `br.call.rt` names, by index: each the path
    /// of a `#[native]` routine of another built-in component, such as
    /// `debug::write`, which the host provides (Q43.2).
    pub runtime: Box<[Box<str>]>,
    /// The vtables `br.call.dyn` calls through, by the index a reference
    /// to a trait object holds beside its address: one for each concrete
    /// type and trait object a value of it was seen as. Each lists a
    /// function for each of the object's methods, in the order of its
    /// traits, each trait's supertraits after it.
    pub vtables: Box<[Box<[u32]>]>,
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

/// How a frame's area is aligned: every frame's area starts at a multiple
/// of this many bytes, so an offset in it aligned to this is aligned in
/// memory.
pub const AREA_ALIGN: u32 = 16;

/// One function's code. Its frame is `registers` scalar registers: the
/// results first, then the parameters, then the rest; and an area of
/// `area` bytes for values that live in memory, those whose address is
/// taken or that don't fit in registers, as arrays (Q39.7). A result or
/// parameter that lives in memory is passed by address: the caller makes
/// the room and passes where it is. The bytecode never changes once built;
/// what changes while running (feedback, the tier-up budget) is kept apart
/// (Q39.4).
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
    /// How many bytes its frame area takes.
    pub area: u32,
    /// If its result lives in memory, how many bytes the caller makes room
    /// for; register 0 holds their address. Zero for a result in registers.
    pub indirect_result: u32,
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
    /// Which registers hold each MIR local ("register → MIR local"); for
    /// one passed by address, the register holding it.
    pub locals: Box<[LocalRegs]>,
    /// Where in the frame area each MIR local that lives there is.
    pub area_locals: Box<[LocalArea]>,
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

/// Where a MIR local that lives in the frame area is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalArea {
    /// The MIR local.
    pub local: u32,
    /// Its first byte, from the start of the area.
    pub offset: u32,
    /// How many bytes it takes.
    pub size: u32,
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
