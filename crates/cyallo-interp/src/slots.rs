//! Walking what a [`Trace`] names: the slots of a frame's registers, of
//! its area, or of a `gc` object's payload that hold references. Moving
//! the frame block shifts them (`relocate.rs`); the collector marks
//! through them and clears the weak ones (`collect.rs`).

use cyallo_bytecode::{Owned, SLOT_BYTES, Trace};

/// Slots a trace names: registers, or bytes of memory.
pub(crate) trait Slots {
    fn get(&self, slot: usize) -> Option<u64>;
    /// A slot that takes only `bytes` bytes in memory, at most 8.
    fn get_narrow(&self, slot: usize, bytes: usize) -> Option<u64>;
    fn set(&mut self, slot: usize, value: u64);
}

/// A frame's registers.
impl Slots for [u64] {
    fn get(&self, slot: usize) -> Option<u64> {
        <[u64]>::get(self, slot).copied()
    }

    fn get_narrow(&self, slot: usize, _bytes: usize) -> Option<u64> {
        Slots::get(self, slot)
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

    fn get_narrow(&self, slot: usize, bytes: usize) -> Option<u64> {
        let from = self.get(slot..slot.checked_add(bytes)?)?;
        let mut word = [0; size_of::<u64>()];
        word.get_mut(..bytes)?.copy_from_slice(from);
        Some(u64::from_le_bytes(word))
    }

    fn set(&mut self, slot: usize, value: u64) {
        let end = slot.saturating_add(SLOT_BYTES as usize);
        if let Some(bytes) = self.get_mut(slot..end) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
    }
}

/// How a traced slot holds what it points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strength {
    /// A reference or a `gc` pointer.
    Strong,
    /// A `weak gc` pointer.
    Weak,
    /// Memory outside the `gc` heap the value owns. Only the lists the
    /// collector frees dead objects' memory by have these.
    Owned(Owned),
}

/// Calls `f` with each slot `traces` names from slot `at`, and how
/// strongly it holds, reading an enum's tag to pick its variant's case.
pub(crate) fn walk<'t, S: Slots + ?Sized>(
    traces: impl IntoIterator<Item = &'t Trace>,
    at: usize,
    slots: &mut S,
    f: &mut impl FnMut(&mut S, usize, Strength),
) {
    for trace in traces {
        match trace {
            Trace::Addr(slot) => f(slots, at + *slot as usize, Strength::Strong),
            Trace::Weak(slot) => f(slots, at + *slot as usize, Strength::Weak),
            Trace::Owned(slot, owned) => f(slots, at + *slot as usize, Strength::Owned(*owned)),
            Trace::Case { tag, value, items } => {
                if slots.get(at + *tag as usize) == Some(*value) {
                    walk(&**items, at, slots, f);
                }
            }
            Trace::Within {
                tag,
                bytes,
                low,
                span,
                items,
            } => {
                let held = slots.get_narrow(at + *tag as usize, *bytes as usize);
                // Compared in the tag's own width, so a signed `low`
                // counts up through zero.
                let past = |value: u64| value.wrapping_sub(*low) & (u64::MAX >> (64 - 8 * bytes));
                if held.is_some_and(|value| past(value) <= *span) {
                    walk(items, at, slots, f);
                }
            }
            Trace::Repeat {
                count,
                stride,
                items,
            } => {
                for i in 0..*count as usize {
                    walk(&**items, at + i * *stride as usize, slots, f);
                }
            }
        }
    }
}
