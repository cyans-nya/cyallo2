//! Shifting what points into a task's frame block after it moved, as Go
//! does when it copies a goroutine's stack (Q43.14, "Task stacks move").
//!
//! The block grows only when a call enters a function, so every frame is
//! then waiting at a call except the callee, which is at its entry. Each
//! frame's stack maps say where it holds references that may be read
//! again after that call: in its registers below the call window, in its
//! locals in the area, and in the arguments the call copied into the area
//! for its callee; and, for the outermost frame, in a result the host passes by
//! address. Each slot traced that points into where the block was is
//! shifted by the distance it moved; one that points elsewhere, as into
//! the module's data, is left as it is.

use cyallo_bytecode::Trace;

use crate::area::Moved;
use crate::cx::Cx;
use crate::slots::{Slots, Strength, walk};

/// Shifts each address `traces` name. A weak `gc` pointer
/// never points into the frame block.
fn shift<'t, S: Slots + ?Sized>(
    traces: impl IntoIterator<Item = &'t Trace>,
    slots: &mut S,
    moved: Moved,
) {
    walk(traces, 0, slots, &mut |slots, slot, strength| {
        if strength == Strength::Strong
            && let Some(address) = slots.get(slot)
        {
            slots.set(slot, moved.shift(address));
        }
    });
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
            let site = f.stack_maps.at(waits.map(|(_, ret)| ret));
            if let Some(registers) = stack.get_mut(base..) {
                shift(site.registers(), registers, moved);
            }
            // The function entered has nothing in its area yet.
            let Some((area, _)) = waits else { continue };
            let Some(area) = bytes.get_mut(area..area + f.area as usize) else {
                continue;
            };
            shift(site.area(), area, moved);
            shift(site.arguments, area, moved);
        }
        let outermost = self.frames.first().map_or(self.current, |f| f.function);
        let f = &module.functions[outermost as usize];
        if let Some(result) = bytes.get_mut(..f.indirect_result as usize) {
            shift(&f.stack_maps.result, result, moved);
        }
    }
}
