//! Lowered code: a module of functions, each with its bytecode and the
//! tables beside it.

use std::fmt;

/// The bytecode of a program, one function per instantiation that runs
/// (Q39.13).
#[derive(Clone, Debug, Default)]
pub struct Module {
    /// Every function, by the index `br.call` names.
    pub functions: Vec<Function>,
    /// Read-only bytes: text literals. `addr.data` gives an address in
    /// them; a load reads them, and a store there traps (Q43.14).
    pub data: Box<[u8]>,
    /// The intrinsics `br.call.intr` names, by index: each the
    /// path of a `#[cyallo::runtime]` routine of `core`, which the VM looks up when
    /// it loads the module (Q43.2).
    pub intrinsics: Box<[Box<str>]>,
    /// The runtime routines `br.call.rt` names, by index: each the path
    /// of a `#[cyallo::runtime]` routine of another built-in component, such as
    /// `debug::write`, which the host provides (Q43.2).
    pub runtime: Box<[Box<str>]>,
    /// The vtables `br.call.dyn` calls through, by the index a reference
    /// to a trait object holds beside its address: one for each concrete
    /// type and trait object a value of it was seen as. Each lists a
    /// function for each of the object's methods, in the order of its
    /// traits, each trait's supertraits after it.
    pub vtables: Box<[Box<[u32]>]>,
    /// The types of `gc` objects, by the index `gc.alloc` names and an
    /// object's header holds (Q60.2).
    pub gc_types: Box<[GcType]>,
}

/// A type of `gc` object: what the collector reads through an object's
/// header (Q60.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcType {
    /// How many bytes its payload has.
    pub size: u32,
    /// Where the payload holds `gc` pointers, strong and weak, by offset
    /// from its start.
    pub traces: Box<[Trace]>,
}

/// How many bytes come before a `gc` object's payload: the index of its
/// [`GcType`], then a word kept free, so the payload is aligned as a
/// frame area is (Q60.2).
pub const GC_HEADER: u32 = 16;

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
    /// Where its frame holds references, so a task's frame block can
    /// move (Q43.14) and, later, for the collector (Q39.8).
    pub stack_maps: StackMaps,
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

/// Where a function's frame holds references, every one and not only
/// `gc` pointers, so that when a task's frame block moves each address
/// into it can be shifted by the distance it moved (Q43.14, "Task stacks
/// move"). The block moves only when a call enters a function: every
/// other frame is then waiting at a call, and the callee has only its
/// registers. Each slot is traced by one frame: a call window's registers
/// are the callee's, not the caller's.
///
/// A slot holding a dead value may be shifted too. That is harmless, as
/// lowering gives each traced slot one type for the whole function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StackMaps {
    /// The references in the registers below the call window: its locals,
    /// the frame area's address, and the address of each result or
    /// parameter passed by address. They hold at every call and at entry.
    pub registers: Box<[Trace]>,
    /// The references in its locals in the frame area, by offset from the
    /// area's start. They hold at every call.
    pub area: Box<[Trace]>,
    /// More references at particular calls, sorted by offset.
    pub calls: Box<[StackMap]>,
    /// The references in its result when it is passed by address, by
    /// offset from the result's start: for a host's call, which has no
    /// frame to trace it.
    pub result: Box<[Trace]>,
}

impl StackMaps {
    /// The map of the call that returns to `offset`, if it has one.
    pub fn at_call(&self, offset: u32) -> Option<&StackMap> {
        let i = self
            .calls
            .binary_search_by_key(&offset, |m| m.offset)
            .ok()?;
        self.calls.get(i)
    }
}

/// The references in a frame area at one call, beside its locals'.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackMap {
    /// The offset the call returns to: the instruction after it.
    pub offset: u32,
    /// The references in the arguments the call copied into the frame
    /// area's scratch for the callee, by offset from the area's start.
    pub area: Box<[Trace]>,
}

/// Where a value holds references. A slot is a register, or a byte offset
/// in memory, counted from where the trace applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trace {
    /// An address: a reference, a `gc` pointer, or the address half of
    /// one to a slice, text or a trait object.
    Addr(u32),
    /// A `weak gc` pointer: the collector sets it to zero once what it
    /// points to is gone (Q60.5). It never points into the frame block.
    Weak(u32),
    /// What `items` trace, where the enum tag in slot `tag` is `value`:
    /// the payload of that variant. A tag in memory takes 8 bytes.
    Case {
        tag: u32,
        value: u64,
        items: Box<[Trace]>,
    },
    /// What `items` trace, where slot `tag` holds one of the values an
    /// enum's payload may have there: `low`, or up to `span` past it. An
    /// enum without a tag of its own is another variant at any other
    /// value (Q61.7). In memory it takes `bytes` bytes, and in a register
    /// that many of the low ones.
    Within {
        tag: u32,
        bytes: u32,
        low: u64,
        span: u64,
        items: Box<[Trace]>,
    },
    /// What `items` trace, `count` times, each `stride` bytes on from the
    /// last: an array's elements, in memory only.
    Repeat {
        count: u32,
        stride: u32,
        items: Box<[Trace]>,
    },
}

/// How many bytes an address or an enum's tag takes in memory.
pub const SLOT_BYTES: u32 = 8;

impl Trace {
    /// One past the last slot it touches: a register index, or a byte
    /// offset with `slot` bytes for each slot. `None` if it overflows.
    pub fn end(&self, slot: u32) -> Option<u64> {
        match self {
            Self::Addr(at) | Self::Weak(at) => u64::from(*at).checked_add(u64::from(slot)),
            Self::Case { tag, items, .. } => {
                let tag_end = u64::from(*tag).checked_add(u64::from(slot))?;
                Some(tag_end.max(Self::span(items, slot)?))
            }
            Self::Within {
                tag, bytes, items, ..
            } => {
                let tag_end = u64::from(*tag).checked_add(u64::from(slot.min(*bytes)))?;
                Some(tag_end.max(Self::span(items, slot)?))
            }
            Self::Repeat {
                count,
                stride,
                items,
            } => {
                if *count == 0 {
                    return Some(0);
                }
                let last = u64::from(*count - 1).checked_mul(u64::from(*stride))?;
                last.checked_add(Self::span(items, slot)?)
            }
        }
    }

    /// One past the last slot any of `traces` touches.
    pub fn span(traces: &[Trace], slot: u32) -> Option<u64> {
        traces
            .iter()
            .try_fold(0, |end, t| Some(end.max(t.end(slot)?)))
    }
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
