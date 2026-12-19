//! Walking what a [`Trace`] names: the slots of a frame's registers, of
//! its area, or of a `gc` object's payload that hold references. Moving
//! the frame block shifts them (`relocate.rs`); the collector marks
//! through them and clears the weak ones (`collect.rs`).

use cyallo_bytecode::{SLOT_BYTES, Trace};

/// Slots a trace names: registers, or bytes of memory.
pub(crate) trait Slots {
    fn get(&self, slot: usize) -> Option<u64>;
    fn set(&mut self, slot: usize, value: u64);
}

/// A frame's registers.
impl Slots for [u64] {
    fn get(&self, slot: usize) -> Option<u64> {
        <[u64]>::get(self, slot).copied()
    }

    fn set(&mut self, slot: usize, value: u64) {
        if let Some(r) = self.get_mut(slot) {
            *r = value;
        }
    }
}

/// Bytes of the frame block, a slot's 8 bytes little-endian, as
/// `mem.store.i64` writes them.
impl Slots for [u8] {
    fn get(&self, slot: usize) -> Option<u64> {
        let bytes = self.get(slot..slot.checked_add(SLOT_BYTES as usize)?)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }

    fn set(&mut self, slot: usize, value: u64) {
        let end = slot.saturating_add(SLOT_BYTES as usize);
        if let Some(bytes) = self.get_mut(slot..end) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
    }
}

/// Whether a traced slot keeps what it points to alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strength {
    /// A reference or a `gc` pointer.
    Strong,
    /// A `weak gc` pointer.
    Weak,
}

/// Calls `f` with each slot `traces` names from slot `at`, and how
/// strongly it holds, reading an enum's tag to pick its variant's case.
pub(crate) fn walk<S: Slots + ?Sized>(
    traces: &[Trace],
    at: usize,
    slots: &mut S,
    f: &mut impl FnMut(&mut S, usize, Strength),
) {
    for trace in traces {
        match trace {
            Trace::Addr(slot) => f(slots, at + *slot as usize, Strength::Strong),
            Trace::Weak(slot) => f(slots, at + *slot as usize, Strength::Weak),
            Trace::Case { tag, value, items } => {
                if slots.get(at + *tag as usize) == Some(*value) {
                    walk(items, at, slots, f);
                }
            }
            Trace::Repeat {
                count,
                stride,
                items,
            } => {
                for i in 0..*count as usize {
                    walk(items, at + i * *stride as usize, slots, f);
                }
            }
        }
    }
}
