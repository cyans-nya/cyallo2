//! Shifting what points into a task's frame block after it moved, as Go
//! does when it copies a goroutine's stack (Q43.14, "Task stacks move").
//!
//! The block grows only when a call enters a function, so every frame is
//! then waiting at a call except the callee, which is at its entry. Each
//! frame's stack maps say where it holds references: in its registers
//! below the call window and in its locals in the area, at every call;
//! in the arguments a call copied into the area for its callee, at that
//! call; and, for the outermost frame, in a result the host passes by
//! address. Each slot traced that points into where the block was is
//! shifted by the distance it moved; one that points elsewhere, as into
//! the module's data, is left as it is.

use cyallo_bytecode::{SLOT_BYTES, Trace};

use crate::area::Moved;
use crate::cx::Cx;

/// Slots a trace names: registers, or bytes of a frame area.
trait Slots {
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

/// Shifts each address `traces` name, from slot `at`.
fn shift<S: Slots + ?Sized>(traces: &[Trace], at: usize, slots: &mut S, moved: Moved) {
    for trace in traces {
        match trace {
            Trace::Addr(slot) => {
                let slot = at + *slot as usize;
                if let Some(address) = slots.get(slot) {
                    slots.set(slot, moved.shift(address));
                }
            }
            Trace::Case { tag, value, items } => {
                if slots.get(at + *tag as usize) == Some(*value) {
                    shift(items, at, slots, moved);
                }
            }
            Trace::Repeat {
                count,
                stride,
                items,
            } => {
                for i in 0..*count as usize {
                    shift(items, at + i * *stride as usize, slots, moved);
                }
            }
        }
    }
}

impl Cx<'_> {
    /// Shifts every reference into the frame block after it `moved`: in
    /// each frame waiting at a call, in the function entered, whose
    /// registers start at stack index `entered`, and in a result the host
    /// passes by address, at the bottom of the block. The verifier checked
    /// that the maps name only slots in their frames.
    #[cold]
    #[inline(never)]
    pub(crate) fn relocate(&mut self, moved: Moved, entered: usize) {
        let module = self.module;
        let bytes = self.area.bytes_mut();
        let stack = self.stack.as_mut_slice();
        let waiting = self
            .frames
            .iter()
            .map(|f| (f.function, f.base, Some((f.area, f.ret))));
        let current = std::iter::once((self.current, entered, None));
        for (function, base, waits) in waiting.chain(current) {
            let f = &module.functions[function as usize];
            let maps = &f.stack_maps;
            if let Some(registers) = stack.get_mut(base..) {
                shift(&maps.registers, 0, registers, moved);
            }
            // The function entered has nothing in its area yet.
            let Some((area, ret)) = waits else { continue };
            let Some(area) = bytes.get_mut(area..area + f.area as usize) else {
                continue;
            };
            shift(&maps.area, 0, area, moved);
            let call = u32::try_from(ret).ok().and_then(|ret| maps.at_call(ret));
            if let Some(call) = call {
                shift(&call.area, 0, area, moved);
            }
        }
        let outermost = self.frames.first().map_or(self.current, |f| f.function);
        let f = &module.functions[outermost as usize];
        if let Some(result) = bytes.get_mut(..f.indirect_result as usize) {
            shift(&f.stack_maps.result, 0, result, moved);
        }
    }
}
