//! The collector (Q60): precise, non-moving mark-sweep, run while the task
//! waits.
//!
//! It runs only inside `gc.alloc`, the one place a `gc` object is made.
//! There the running frame is at that instruction and every other frame
//! waits at a call, which is what the stack maps describe: what may still
//! be read of the frames' registers and areas, each waiting call's
//! arguments, and a result the host passes by address. Every traced slot that points into a live `gc`
//! block marks it, and marking follows each object's type through its
//! header. A slot that points anywhere else (the frame block, the data,
//! an `rc` block) or into nothing is skipped, so a slot holding a
//! stale value can only keep an object alive a cycle longer: nothing
//! moves, so that is safe.
//!
//! The registered roots are marked too: each object a `pinned gc` holds,
//! and each slot of the root table an `indirect gc` names (Q60.6).
//!
//! Weak slots are gathered as marking passes them and cleared afterwards
//! if their object wasn't reached. Then the unmarked `gc` blocks are
//! freed, and before them the memory outside the `gc` heap they own
//! (`release.rs`).
//!
//! A `gc` block may hold a run of values: a `Vec`'s items, where they must
//! be traced, or a `string`'s text. Its header says how many, and every
//! one is traced, those past the `Vec`'s length too, which are zero.

use std::collections::HashMap;

use cyallo_bytecode::{GC_COUNT, GC_HEADER, GcType, Module};

use crate::Trap;
use crate::cx::Cx;
use crate::heap::Heap;
use crate::slots::{Slots, Strength, walk};
use crate::trace;

/// How many bytes are allocated before the first cycle, and at least
/// between any two, unless the heap's limit is near.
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

/// When the next cycle is due. Translated code reads and counts here too.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pace {
    /// Bytes allocated since the last cycle: `gc` ones, and those of
    /// other blocks less those freed, which a dead object may own.
    pub(crate) since: usize,
    /// How many may be before the next. Zero when collecting at every
    /// allocation, which then always passes it.
    pub(crate) threshold: usize,
}

/// The collector's state, kept between runs with the heap.
#[derive(Debug)]
pub(crate) struct Collector {
    /// Objects marked whose fields aren't traced yet.
    gray: Vec<usize>,
    /// Weak slots seen in this cycle.
    weak: Vec<WeakSlot>,
    pub(crate) pace: Pace,
    /// Collect at every allocation, to find a missing root.
    stress: bool,
    /// How many times each object is pinned, by its block's start.
    pub(crate) pins: HashMap<usize, u32>,
    /// The root table: the `gc` pointer of each `indirect gc`, by its
    /// place less one, so that no index is zero; zero for a free slot.
    pub(crate) roots: Vec<u64>,
    /// The free slots of the root table.
    pub(crate) free_roots: Vec<usize>,
    /// What dead objects own that is yet to be looked into: where a value
    /// is, and the module's list of what it owns.
    pub(crate) owned: Vec<(usize, u32)>,
    /// The starts of the blocks freed by the cycles the last `gc.alloc`
    /// ran, `gc` blocks and what they owned, for shadow mode to mark dead.
    pub(crate) swept: Vec<usize>,
    /// How many cycles ran.
    pub(crate) cycles: u64,
}

impl Default for Collector {
    fn default() -> Self {
        Self {
            gray: Vec::new(),
            weak: Vec::new(),
            pace: Pace {
                since: 0,
                threshold: FLOOR,
            },
            stress: false,
            pins: HashMap::new(),
            roots: Vec::new(),
            free_roots: Vec::new(),
            owned: Vec::new(),
            swept: Vec::new(),
            cycles: 0,
        }
    }
}

impl Collector {
    /// Collects before a heap of `limit` bytes is full.
    pub(crate) fn fit(&mut self, limit: usize) {
        self.pace.threshold = self.pace.threshold.min(limit / 2);
    }

    /// Collects at every allocation from now on.
    pub(crate) fn stress(&mut self) {
        self.stress = true;
        self.pace.threshold = 0;
    }
}

/// A value on the heap, read and written through its address: a `gc`
/// object's payload, an item of it, or what a dead object owns.
pub(crate) struct Payload {
    pub(crate) start: usize,
    pub(crate) len: usize,
}

impl Slots for Payload {
    fn get(&self, slot: usize) -> Option<u64> {
        if slot.checked_add(size_of::<u64>())? > self.len {
            return None;
        }
        let at: *const u64 = std::ptr::with_exposed_provenance(self.start + slot);
        // SAFETY: the slot lies in a value in a live block, whose page
        // exposed its provenance when it was made; the verifier checked
        // that a `gc` type traces only slots inside its size, and lowering
        // made the lists of what a value owns from its layout.
        Some(unsafe { at.read_unaligned() })
    }

    fn get_narrow(&self, slot: usize, bytes: usize) -> Option<u64> {
        let mut word = [0; size_of::<u64>()];
        let into = word.get_mut(..bytes)?;
        if slot.checked_add(bytes)? > self.len {
            return None;
        }
        let at: *const u8 = std::ptr::with_exposed_provenance(self.start + slot);
        // SAFETY: as in `get`, for `bytes` bytes, which `word` has.
        unsafe { at.copy_to_nonoverlapping(into.as_mut_ptr(), bytes) };
        Some(u64::from_le_bytes(word))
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
pub(crate) fn header(start: usize) -> usize {
    let at: *const u64 = std::ptr::with_exposed_provenance(start);
    // SAFETY: `start` begins a live `gc` block, whose first word
    // `gc.alloc` wrote.
    let index = unsafe { at.read_unaligned() };
    usize::try_from(index).unwrap_or(usize::MAX)
}

/// Where in the root table index `index` is.
fn root_place(index: u64) -> Result<usize, Trap> {
    let place = index.checked_sub(1).ok_or(Trap::BadAddress)?;
    usize::try_from(place).map_err(|_| Trap::BadAddress)
}

/// How many values the payload of the `gc` block at `start`, of type `ty`,
/// holds.
pub(crate) fn count(start: usize, ty: &GcType) -> usize {
    if !ty.run {
        return 1;
    }
    let at = (start + GC_HEADER as usize).wrapping_add_signed(GC_COUNT as isize);
    let at: *const u64 = std::ptr::with_exposed_provenance(at);
    // SAFETY: as in `header`: the header's second word.
    let count = unsafe { at.read_unaligned() };
    usize::try_from(count).unwrap_or(0)
}

impl Cx<'_> {
    /// `gc.alloc`: a new object of the module's `gc` type `ty`, its
    /// payload zero, from the running frame, whose registers start at
    /// stack index `base` and which goes on at `offset`. Gives the
    /// payload's address.
    pub(crate) fn gc_alloc(&mut self, ty: usize, base: usize, offset: usize) -> Result<u64, Trap> {
        // The verifier checked the index.
        let size = self.module.gc_types[ty].size as usize;
        self.gc_block(ty, size, 0, base, offset)
    }

    /// `gc.resize`: a new run of `count` items of the module's `gc` type
    /// `ty`, holding what the run at `ptr` held, as many items as fit, and
    /// the rest zero; that run is then freed. Zero is no run.
    pub(crate) fn gc_resize(
        &mut self,
        ptr: u64,
        ty: usize,
        count: u64,
        base: usize,
        offset: usize,
    ) -> Result<u64, Trap> {
        let stride = self.module.gc_types[ty].size as usize;
        let bytes = |count: u64| usize::try_from(count).ok()?.checked_mul(stride);
        let size = bytes(count).ok_or(Trap::OutOfMemory)?;
        // The old run is reached through the `Vec` that has it, so a
        // collection here keeps it.
        let new = self.gc_block(ty, size, count, base, offset)?;
        if ptr == 0 {
            return Ok(new);
        }
        let start = self.heap.gc_block(ptr).ok_or(Trap::BadAddress)?;
        let held = self::count(start, &self.module.gc_types[ty]) as u64;
        let kept = bytes(held.min(count)).ok_or(Trap::BadAddress)?;
        self.copy(new, ptr, kept)?;
        self.gc_free(ptr)?;
        Ok(new)
    }

    /// `gc.free`: frees the `gc` block whose payload starts at `ptr`.
    pub(crate) fn gc_free(&mut self, ptr: u64) -> Result<(), Trap> {
        let start = self.heap.gc_block(ptr).ok_or(Trap::BadAddress)?;
        if start as u64 + u64::from(GC_HEADER) != ptr {
            return Err(Trap::BadAddress);
        }
        self.heap.free(start as u64)
    }

    /// A new `gc` block of type `ty` with a payload of `size` zero bytes,
    /// a run of `count` items if the type is one; gives the payload's
    /// address.
    fn gc_block(
        &mut self,
        ty: usize,
        size: usize,
        count: u64,
        base: usize,
        offset: usize,
    ) -> Result<u64, Trap> {
        // A payload of no bytes would start where the next block does, and
        // be taken for it.
        let size = size
            .max(1)
            .checked_add(GC_HEADER as usize)
            .ok_or(Trap::OutOfMemory)?;
        self.collector.swept.clear();
        let pace = self.collector.pace;
        if pace.since.saturating_add(size) > pace.threshold {
            self.collect(Some((base, offset)));
        }
        let (start, bytes) = match self.heap.alloc_gc(size) {
            Err(Trap::OutOfMemory) => {
                self.collect(Some((base, offset)));
                self.heap.alloc_gc(size)?
            }
            other => other?,
        };
        self.collector.pace.since += bytes;
        let at: *mut u64 = std::ptr::with_exposed_provenance_mut(start);
        // SAFETY: `start` begins a new block of at least `GC_HEADER` bytes,
        // two words.
        unsafe {
            at.write_unaligned(ty as u64);
            at.add(1).write_unaligned(count);
        }
        Ok((start + GC_HEADER as usize) as u64)
    }

    /// `heap.alloc` and `heap.resize`: a block outside the `gc` heap, which
    /// a `gc` object may come to own, so it counts towards the next cycle.
    pub(crate) fn heap_resize(&mut self, ptr: u64, size: usize) -> Result<u64, Trap> {
        let old = self.heap.block_len(ptr).unwrap_or(0);
        let new = self.heap.resize(ptr, size)?;
        // What the block takes, not what was asked for: freeing it takes
        // that off again.
        let made = self.heap.block_len(new).unwrap_or(size);
        let pace = &mut self.collector.pace;
        pace.since = pace.since.saturating_sub(old).saturating_add(made);
        Ok(new)
    }

    /// `heap.free`.
    pub(crate) fn heap_free(&mut self, ptr: u64) -> Result<(), Trap> {
        let old = self.heap.block_len(ptr).unwrap_or(0);
        self.heap.free(ptr)?;
        let pace = &mut self.collector.pace;
        pace.since = pace.since.saturating_sub(old);
        Ok(())
    }

    /// `gc.pin`: registers the object `ptr` points to once more.
    pub(crate) fn gc_pin(&mut self, ptr: u64) -> Result<(), Trap> {
        let start = self.heap.gc_block(ptr).ok_or(Trap::BadAddress)?;
        *self.collector.pins.entry(start).or_default() += 1;
        Ok(())
    }

    /// `gc.unpin`: takes back one registration of the object `ptr` points
    /// to; [`Trap::BadAddress`] if it has none.
    pub(crate) fn gc_unpin(&mut self, ptr: u64) -> Result<(), Trap> {
        let start = self.heap.gc_block(ptr).ok_or(Trap::BadAddress)?;
        let pins = &mut self.collector.pins;
        let count = pins.get_mut(&start).ok_or(Trap::BadAddress)?;
        *count -= 1;
        if *count == 0 {
            pins.remove(&start);
        }
        Ok(())
    }

    /// `gc.root.new`: a slot of the root table holding `ptr`, a `gc`
    /// pointer; gives its index, which is never zero.
    pub(crate) fn gc_root_new(&mut self, ptr: u64) -> Result<u64, Trap> {
        self.heap.gc_block(ptr).ok_or(Trap::BadAddress)?;
        let gc = &mut self.collector;
        let place = match gc.free_roots.pop() {
            Some(place) => {
                gc.roots[place] = ptr;
                place
            }
            None => {
                gc.roots.push(ptr);
                gc.roots.len() - 1
            }
        };
        Ok(place as u64 + 1)
    }

    /// `gc.root.get`: the `gc` pointer root table slot `index` holds.
    pub(crate) fn gc_root_get(&self, index: u64) -> Result<u64, Trap> {
        let place = root_place(index)?;
        match self.collector.roots.get(place) {
            Some(&ptr) if ptr != 0 => Ok(ptr),
            _ => Err(Trap::BadAddress),
        }
    }

    /// `gc.root.free`: frees root table slot `index`.
    pub(crate) fn gc_root_free(&mut self, index: u64) -> Result<(), Trap> {
        self.gc_root_get(index)?;
        let place = root_place(index)?;
        self.collector.roots[place] = 0;
        self.collector.free_roots.push(place);
        Ok(())
    }

    /// Runs a cycle, the running frame's registers starting at stack index
    /// `base`, at the instruction before `offset`; with neither, no frame
    /// holds anything.
    #[cold]
    #[inline(never)]
    pub(crate) fn collect(&mut self, running: Option<(usize, usize)>) {
        let module = self.module;
        let Self {
            stack,
            area,
            heap,
            collector,
            frames,
            ..
        } = self;
        let Collector {
            gray,
            weak,
            pins,
            roots,
            ..
        } = collector;
        gray.clear();
        weak.clear();
        for &start in pins.keys() {
            mark(heap, gray, start as u64);
        }
        for &ptr in roots.iter() {
            mark(heap, gray, ptr);
        }
        let bytes = area.bytes_mut();
        let waiting = frames.iter().map(|f| (f.function, f.base, f.area, f.ret));
        let now = running.map(|(base, offset)| (self.current, base, self.area_base, offset));
        for (function, base, area_at, offset) in waiting.chain(now) {
            let f = &module.functions[function as usize];
            let site = f.stack_maps.at(Some(offset));
            let Some(registers) = stack.get_mut(base..) else {
                unreachable!("a frame's registers are on the stack");
            };
            walk(site.registers(), 0, registers, &mut |slots, slot, held| {
                root(heap, gray, weak, slots, slot, held, || {
                    WeakSlot::Register(base + slot)
                });
            });
            let Some(frame_area) = bytes.get_mut(area_at..area_at + f.area as usize) else {
                unreachable!("a frame's area was made when it was entered");
            };
            let traces = site.area().chain(site.arguments);
            walk(traces, 0, frame_area, &mut |slots, slot, held| {
                root(heap, gray, weak, slots, slot, held, || {
                    WeakSlot::Area(area_at + slot)
                });
            });
        }
        let outermost = frames.first().map_or(self.current, |f| f.function);
        let f = &module.functions[outermost as usize];
        if running.is_some()
            && let Some(result) = bytes.get_mut(..f.indirect_result as usize)
        {
            walk(&f.stack_maps.result, 0, result, &mut |slots, slot, held| {
                root(heap, gray, weak, slots, slot, held, || WeakSlot::Area(slot));
            });
        }
        trace_objects(module, heap, gray, weak);
        for &slot in weak.iter() {
            clear_weak(heap, stack, bytes, slot);
        }
        let kept = heap.find_dead();
        self.release_dead();
        let Self {
            heap, collector, ..
        } = self;
        heap.free_dead(&mut collector.swept);
        collector.pace = Pace {
            since: 0,
            threshold: if collector.stress {
                0
            } else {
                // No more than half of what is left: blocks outside the
                // `gc` heap are made without collecting first.
                let left = heap.limit().saturating_sub(kept.gc + kept.other);
                kept.gc.saturating_mul(GROWTH).max(FLOOR).min(left / 2)
            },
        };
        collector.cycles += 1;
        trace::gc_collected(collector.cycles, kept.gc);
    }
}

/// Marks what a slot holds strongly, or keeps a weak one, as `weak_slot`
/// names it, to clear once marking is done.
fn root<S: Slots + ?Sized>(
    heap: &mut Heap,
    gray: &mut Vec<usize>,
    weak: &mut impl Extend<WeakSlot>,
    slots: &S,
    slot: usize,
    held: Strength,
    weak_slot: impl FnOnce() -> WeakSlot,
) {
    let Some(value) = slots.get(slot) else {
        return;
    };
    match held {
        Strength::Strong => mark(heap, gray, value),
        Strength::Weak => weak.extend([weak_slot()]),
        // No stack map or type's traces have these.
        Strength::Owned(_) => {}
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
            unreachable!("a `gc` block's header names a `gc` type");
        };
        if ty.traces.is_empty() {
            continue;
        }
        let size = ty.size as usize;
        for i in 0..count(start, ty) {
            let mut item = Payload {
                start: start + GC_HEADER as usize + i * size,
                len: size,
            };
            walk(&ty.traces, 0, &mut item, &mut |slots, slot, held| {
                let at = slots.start + slot;
                root(heap, gray, weak, slots, slot, held, || WeakSlot::Object(at));
            });
        }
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
