//! The collector (Q60): precise, non-moving mark-sweep, run while the task
//! waits.
//!
//! It runs only inside `gc.alloc`, the one place a `gc` object is made.
//! There the running frame is at that instruction and every other frame
//! waits at a call, which is what the stack maps describe: the frames'
//! registers and areas, each waiting call's arguments, and a result the
//! host passes by address. Every traced slot that points into a live `gc`
//! block marks it, and marking follows each object's type through its
//! header. A slot that points anywhere else (the frame block, the data,
//! an `rc` block) or into nothing is skipped, so a register holding a
//! dead value can only keep an object alive a cycle longer: nothing
//! moves, so that is safe.
//!
//! Weak slots are gathered as marking passes them and cleared afterwards
//! if their object wasn't reached. Then the unmarked `gc` blocks are
//! freed.

use cyallo_bytecode::{GC_HEADER, Module};

use crate::Trap;
use crate::cx::Cx;
use crate::heap::Heap;
use crate::slots::{Slots, Strength, walk};

/// How many `gc` bytes are allocated before the first cycle, and at
/// least between any two.
const FLOOR: usize = 1 << 20;

/// How much the `gc` memory may grow over what the last cycle kept before
/// the next one runs.
const GROWTH: usize = 2;

/// Where a weak slot is, to clear it once marking is done.
#[derive(Clone, Copy, Debug)]
enum WeakSlot {
    /// A register, by its index in the stack.
    Register(usize),
    /// A slot of the frame block, by its offset.
    Area(usize),
    /// A slot inside a `gc` object, by its address.
    Object(usize),
}

/// The collector's state, kept between runs with the heap.
#[derive(Debug)]
pub(crate) struct Collector {
    /// Objects marked whose fields aren't traced yet.
    gray: Vec<usize>,
    /// Weak slots seen in this cycle.
    weak: Vec<WeakSlot>,
    /// `gc` bytes allocated since the last cycle.
    since: usize,
    /// How many may be before the next.
    threshold: usize,
    /// Collect at every allocation, to find a missing root.
    pub(crate) stress: bool,
    /// How many cycles ran.
    pub(crate) cycles: u64,
}

impl Default for Collector {
    fn default() -> Self {
        Self {
            gray: Vec::new(),
            weak: Vec::new(),
            since: 0,
            threshold: FLOOR,
            stress: false,
            cycles: 0,
        }
    }
}

/// A `gc` object's payload, read and written through its address.
struct Payload {
    start: usize,
    len: usize,
}

impl Slots for Payload {
    fn get(&self, slot: usize) -> Option<u64> {
        if slot.checked_add(size_of::<u64>())? > self.len {
            return None;
        }
        let at: *const u64 = std::ptr::with_exposed_provenance(self.start + slot);
        // SAFETY: the slot lies in the payload of a live `gc` block, whose
        // page exposed its provenance when it was made; the verifier
        // checked that its type traces only slots inside the payload.
        Some(unsafe { at.read_unaligned() })
    }

    fn set(&mut self, slot: usize, value: u64) {
        if slot.saturating_add(size_of::<u64>()) > self.len {
            return;
        }
        let at: *mut u64 = std::ptr::with_exposed_provenance_mut(self.start + slot);
        // SAFETY: as in `get`; nothing else reaches the heap meanwhile.
        unsafe { at.write_unaligned(value) };
    }
}

/// Marks what a strong slot holding `value` points to, if it is a `gc`
/// object, queuing it to be traced.
fn mark(heap: &mut Heap, gray: &mut Vec<usize>, value: u64) {
    if let Some(start) = heap.gc_block(value)
        && heap.mark(start)
    {
        gray.push(start);
    }
}

/// The index of the `gc` type in the header of the block at `start`.
fn header(start: usize) -> usize {
    let at: *const u64 = std::ptr::with_exposed_provenance(start);
    // SAFETY: `start` begins a live `gc` block, whose first word
    // `gc.alloc` wrote.
    let index = unsafe { at.read_unaligned() };
    usize::try_from(index).unwrap_or(usize::MAX)
}

impl Cx<'_> {
    /// `gc.alloc`: a new object of the module's `gc` type `ty`, its
    /// payload zero, from the running frame, whose registers start at
    /// stack index `base`. Gives the payload's address.
    pub(crate) fn gc_alloc(&mut self, ty: usize, base: usize) -> Result<u64, Trap> {
        let module = self.module;
        // The verifier checked the index.
        let size = GC_HEADER as usize + module.gc_types[ty].size as usize;
        let gc = &self.collector;
        if gc.stress || gc.since.saturating_add(size) > gc.threshold {
            self.collect(base);
        }
        let (start, bytes) = match self.heap.alloc_gc(size) {
            Err(Trap::OutOfMemory) => {
                self.collect(base);
                self.heap.alloc_gc(size)?
            }
            other => other?,
        };
        self.collector.since += bytes;
        let at: *mut u64 = std::ptr::with_exposed_provenance_mut(start);
        // SAFETY: `start` begins a new block of at least `GC_HEADER` bytes.
        unsafe { at.write_unaligned(ty as u64) };
        Ok((start + GC_HEADER as usize) as u64)
    }

    /// Runs a cycle, the running frame's registers starting at stack index
    /// `base`.
    #[cold]
    #[inline(never)]
    pub(crate) fn collect(&mut self, base: usize) {
        let module = self.module;
        let Self {
            stack,
            area,
            heap,
            collector,
            frames,
            ..
        } = self;
        let Collector { gray, weak, .. } = collector;
        gray.clear();
        weak.clear();
        let bytes = area.bytes_mut();
        let waiting = frames
            .iter()
            .map(|f| (f.function, f.base, f.area, Some(f.ret)));
        let running = std::iter::once((self.current, base, self.area_base, None));
        for (function, base, area_at, ret) in waiting.chain(running) {
            let f = &module.functions[function as usize];
            let maps = &f.stack_maps;
            if let Some(registers) = stack.get_mut(base..) {
                walk(
                    &maps.registers,
                    0,
                    registers,
                    &mut |slots, slot, strength| {
                        let Some(value) = Slots::get(slots, slot) else {
                            return;
                        };
                        match strength {
                            Strength::Strong => mark(heap, gray, value),
                            Strength::Weak => weak.push(WeakSlot::Register(base + slot)),
                        }
                    },
                );
            }
            let Some(frame_area) = bytes.get_mut(area_at..area_at + f.area as usize) else {
                continue;
            };
            let call = ret
                .and_then(|ret| u32::try_from(ret).ok())
                .and_then(|ret| maps.at_call(ret));
            let traces = std::iter::once(&maps.area).chain(call.map(|c| &c.area));
            for traces in traces {
                walk(traces, 0, frame_area, &mut |slots, slot, strength| {
                    let Some(value) = Slots::get(slots, slot) else {
                        return;
                    };
                    match strength {
                        Strength::Strong => mark(heap, gray, value),
                        Strength::Weak => weak.push(WeakSlot::Area(area_at + slot)),
                    }
                });
            }
        }
        let outermost = frames.first().map_or(self.current, |f| f.function);
        let f = &module.functions[outermost as usize];
        if let Some(result) = bytes.get_mut(..f.indirect_result as usize) {
            walk(
                &f.stack_maps.result,
                0,
                result,
                &mut |slots, slot, strength| {
                    let Some(value) = Slots::get(slots, slot) else {
                        return;
                    };
                    match strength {
                        Strength::Strong => mark(heap, gray, value),
                        Strength::Weak => weak.push(WeakSlot::Area(slot)),
                    }
                },
            );
        }
        trace_objects(module, heap, gray, weak);
        for &slot in weak.iter() {
            clear_weak(heap, stack, bytes, slot);
        }
        let kept = heap.sweep();
        collector.since = 0;
        collector.threshold = kept.saturating_mul(GROWTH).max(FLOOR);
        collector.cycles += 1;
    }
}

/// Traces the fields of every object marked, until none is left.
fn trace_objects(
    module: &Module,
    heap: &mut Heap,
    gray: &mut Vec<usize>,
    weak: &mut Vec<WeakSlot>,
) {
    while let Some(start) = gray.pop() {
        let Some(ty) = module.gc_types.get(header(start)) else {
            debug_assert!(false, "a `gc` block's header names a `gc` type");
            continue;
        };
        let mut payload = Payload {
            start: start + GC_HEADER as usize,
            len: ty.size as usize,
        };
        walk(&ty.traces, 0, &mut payload, &mut |slots, slot, strength| {
            let Some(value) = Slots::get(slots, slot) else {
                return;
            };
            match strength {
                Strength::Strong => mark(heap, gray, value),
                Strength::Weak => weak.push(WeakSlot::Object(slots.start + slot)),
            }
        });
    }
}

/// Sets a weak slot to zero if what it points to wasn't marked.
fn clear_weak(heap: &Heap, stack: &mut [u64], area: &mut [u8], slot: WeakSlot) {
    let dead = |value: u64| heap.gc_block(value).is_some_and(|b| !heap.is_marked(b));
    match slot {
        WeakSlot::Register(i) => {
            if Slots::get(stack, i).is_some_and(dead) {
                Slots::set(stack, i, 0);
            }
        }
        WeakSlot::Area(at) => {
            if Slots::get(area, at).is_some_and(dead) {
                Slots::set(area, at, 0);
            }
        }
        WeakSlot::Object(at) => {
            let mut word = Payload {
                start: at,
                len: size_of::<u64>(),
            };
            if word.get(0).is_some_and(dead) {
                word.set(0, 0);
            }
        }
    }
}
