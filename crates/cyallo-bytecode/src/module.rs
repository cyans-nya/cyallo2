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
    /// Lists of [`Trace::Owned`]: what a value of some type in memory owns
    /// outside the `gc` heap, by offset from its start, for the collector
    /// to free with a dead object (Q60.10). [`GcType::owned`] and
    /// [`Owned`] name them by index.
    pub owned: Box<[Box<[Trace]>]>,
    /// For each vtable, the list in `owned` of what a routine value called
    /// through it captured; an empty list's for a trait object's.
    pub captures: Box<[u32]>,
}

/// A type of `gc` object: what the collector reads through an object's
/// header (Q60.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcType {
    /// How many bytes its payload has, or one item of it if it is a run.
    pub size: u32,
    /// True for a run of items of this type: a `Vec`'s buffer, or a
    /// `string`'s units. The object's header says how many.
    pub run: bool,
    /// Where the payload holds `gc` pointers, strong and weak, by offset
    /// from its start; in each item, for a run.
    pub traces: Box<[Trace]>,
    /// The list in [`Module::owned`] of what the payload, or each item,
    /// owns outside the `gc` heap.
    pub owned: u32,
}

/// How many bytes come before a `gc` object's payload: the index of its
/// [`GcType`], then how many items a run has, so the payload is aligned as
/// a frame area is (Q60.2).
pub const GC_HEADER: u32 = 16;

/// Where in the header, from the payload's start, a run's count is.
pub const GC_COUNT: i64 = -(size_of::<u64>() as i64);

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
/// move"), and so that the collector finds each object still in use (Q60).
///
/// The block moves only when a call enters a function: every other frame
/// is then waiting at a call, and the callee has only its registers. The
/// collector runs only in `gc.alloc`, where the running frame is. So what
/// may be read again is known for each call and `gc.alloc`, and only that
/// is traced there ([`Self::at`]). Each slot is traced by one frame: a call
/// window's registers are the callee's, not the caller's.
///
/// A slot not traced is left as it is, and may point to where the block
/// was or to an object since freed. Nothing reads it before it is written
/// again. One traced may still hold such a value, where only some paths
/// wrote it: shifting it, or marking through it, is harmless, as lowering
/// gives each slot one type for the whole function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StackMaps {
    /// The references in the registers below the call window: its locals,
    /// the frame area's address, and the address of each result or
    /// parameter passed by address. They all hold at entry.
    pub registers: Box<[Trace]>,
    /// The references in its locals in the frame area, by offset from the
    /// area's start.
    pub area: Box<[Trace]>,
    /// The calls and `gc.alloc`s, sorted by offset. At one not listed, all
    /// of `registers` and `area` is traced.
    pub sites: Box<[StackMap]>,
    /// Which traces are live at each of `sites`, in turn: a run of words,
    /// one bit for each of `registers` and then of `area`.
    pub live: Box<[u64]>,
    /// The references in its result when it is passed by address, by
    /// offset from the result's start: for a host's call, which has no
    /// frame to trace it.
    pub result: Box<[Trace]>,
}

/// How many words hold a bit for each of `traces` traces.
pub(crate) fn live_words(traces: usize) -> usize {
    traces.div_ceil(u64::BITS as usize)
}

/// Sets the bit of trace `index`.
pub(crate) fn set_live(words: &mut [u64], index: usize) {
    words[index / u64::BITS as usize] |= 1 << (index % u64::BITS as usize);
}

fn is_live(words: &[u64], index: usize) -> bool {
    words[index / u64::BITS as usize] & (1 << (index % u64::BITS as usize)) != 0
}

impl StackMaps {
    /// What to trace where the frame goes on at `offset`: after the call it
    /// waits at, or after the `gc.alloc` it runs. With no offset, as at
    /// entry, or one that isn't listed, everything.
    pub fn at(&self, offset: Option<usize>) -> Site<'_> {
        let site = offset
            .and_then(|offset| u32::try_from(offset).ok())
            .and_then(|offset| self.sites.binary_search_by_key(&offset, |m| m.offset).ok());
        let words = self.words();
        Site {
            maps: self,
            live: site.map(|i| &self.live[i * words..(i + 1) * words]),
            arguments: site.map_or(&[], |i| &self.sites[i].area),
        }
    }

    /// How many words of `live` each site has.
    pub(crate) fn words(&self) -> usize {
        live_words(self.registers.len() + self.area.len())
    }
}

/// What a frame's stack maps trace at one place in its code.
#[derive(Clone, Copy, Debug)]
pub struct Site<'m> {
    maps: &'m StackMaps,
    /// A bit for each trace, or `None` for all of them.
    live: Option<&'m [u64]>,
    /// The references in the arguments the call copied into the area.
    pub arguments: &'m [Trace],
}

impl<'m> Site<'m> {
    /// The references in the frame's registers.
    pub fn registers(self) -> impl Iterator<Item = &'m Trace> {
        self.live_of(&self.maps.registers, 0)
    }

    /// The references in the frame's area, its arguments aside.
    pub fn area(self) -> impl Iterator<Item = &'m Trace> {
        self.live_of(&self.maps.area, self.maps.registers.len())
    }

    /// Those of `traces` that are live, the first having bit `from`.
    fn live_of(self, traces: &'m [Trace], from: usize) -> impl Iterator<Item = &'m Trace> {
        traces
            .iter()
            .enumerate()
            .filter(move |&(i, _)| self.live.is_none_or(|live| is_live(live, from + i)))
            .map(|(_, trace)| trace)
    }
}

/// A call or `gc.alloc`, and the references its arguments hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackMap {
    /// The offset of the instruction after it, where a call returns to.
    pub offset: u32,
    /// The references in the arguments the call copied into the frame
    /// area's scratch for the callee, by offset from the area's start. They
    /// are the callee's, so they hold for the whole call.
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
    /// Memory outside the `gc` heap that the value owns through this slot.
    /// Only the lists of [`Module::owned`] have it, and they have no
    /// address of their own.
    Owned(u32, Owned),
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

/// What a value owns outside the `gc` heap through a slot. A slot of zero
/// owns nothing: an item moved out of a `Vec`. A list is one of
/// [`Module::owned`], by index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owned {
    /// A `core::Int`: one count of a big one.
    Int,
    /// A `Box`'s block, holding what the list says.
    Box { held: u32 },
    /// A `Vec`'s block, if its capacity isn't zero; the length and the
    /// capacity are the two words after. Each item, `stride` bytes from the
    /// last, holds what the list says.
    Vec { stride: u32, items: u32 },
    /// One count of an `rc` value, holding what the list says. If `traced`,
    /// its block is a `gc` one, which the collector frees by itself.
    Rc { held: u32, traced: bool },
    /// One registration of a `pinned gc` object.
    Pin,
    /// An `indirect gc`'s slot of the root table.
    Root,
    /// What a routine value captured; its vtable is the word after.
    Routine,
}

impl Owned {
    /// How many words from its slot it reads.
    fn words(self) -> u32 {
        match self {
            Self::Int | Self::Box { .. } | Self::Rc { .. } | Self::Pin | Self::Root => 1,
            Self::Routine => 2,
            Self::Vec { .. } => 3,
        }
    }

    /// The list it names, if it names one.
    pub(crate) fn list(self) -> Option<u32> {
        match self {
            Self::Box { held } | Self::Rc { held, .. } => Some(held),
            Self::Vec { items, .. } => Some(items),
            Self::Int | Self::Pin | Self::Root | Self::Routine => None,
        }
    }
}

/// How many bytes an address or an enum's tag takes in memory.
pub const SLOT_BYTES: u32 = 8;

impl Trace {
    /// One past the last slot it touches: a register index, or a byte
    /// offset with `slot` bytes for each slot. `None` if it overflows.
    pub fn end(&self, slot: u32) -> Option<u64> {
        match self {
            Self::Addr(at) | Self::Weak(at) => u64::from(*at).checked_add(u64::from(slot)),
            Self::Owned(at, owned) => {
                let words = u64::from(owned.words()) * u64::from(slot);
                u64::from(*at).checked_add(words)
            }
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
