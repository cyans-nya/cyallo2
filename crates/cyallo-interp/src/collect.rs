//! The collector (Q60): precise, non-moving, incremental mark-sweep, run
//! by the task itself between its own instructions.
//!
//! It runs only inside `gc.alloc` and `gc.resize`, where the `gc` blocks
//! are made. There the running frame is at that instruction and every
//! other frame waits at a call, which is what the stack maps describe:
//! what may still be read of the frames' registers and areas, each waiting
//! call's arguments, and a result the host passes by address. A slot that
//! points anywhere but into a live `gc` block (the frame block, the data,
//! an `rc` block) or into nothing is skipped, so a slot holding a stale
//! value can only keep an object alive a cycle longer: nothing moves, so
//! that is safe.
//!
//! **A cycle** starts by marking what the roots point to: the frames, once,
//! and the registered roots, each object a `pinned gc` holds and each slot
//! of the root table an `indirect gc` names (Q60.6). Every so many bytes
//! allocated after that, the allocation traces a slice of the marked
//! objects, following each one's type through its header. When none is
//! left, the weak slots whose object
//! wasn't reached are cleared, and the unmarked `gc` blocks are freed, and
//! before them the memory outside the `gc` heap they own (`release.rs`).
//!
//! The program runs between slices, so it can move a pointer from an
//! object not yet traced to where the cycle has looked already. What the
//! roots reached when the cycle started is kept by the write barrier
//! (`gc.barrier`, Go's hybrid one): while marking, a write to the heap
//! marks what it removes and what it adds. Objects made while marking are
//! born marked, and a weak pointer upgraded or a root registered marks its
//! object.
//!
//! A `gc` block may hold a run of values: a `Vec`'s items, where they must
//! be traced, or a `string`'s text. Its header says how many, and every
//! one is traced, those past the `Vec`'s length too, which are zero.

use std::collections::{HashMap, HashSet};

use cyallo_bytecode::{GC_COUNT, GC_HEADER, GcType, Module, Trace};

use crate::cx::{Cx, Frame};
use crate::heap::Heap;
use crate::slots::{Slots, Strength, walk};
use crate::trace;
use crate::{GcEvent, Trap};

/// How many bytes are allocated before the first cycle, and at least
/// between any two, unless the heap's limit is near.
const FLOOR: usize = 1 << 20;

/// How much the `gc` memory may grow over what the last cycle kept before
/// the next one runs.
const GROWTH: usize = 2;

/// How many bytes are allocated between the slices of a cycle. Native code
/// allocates them by itself.
const SLICE: usize = 16 << 10;

/// How many bytes of objects a slice traces for each byte allocated since
/// the slice before it, so that marking is done well before what was
/// allocated doubles.
const MARK_RATIO: usize = 2;

/// How the collector is made to run far more often than it would, to test
/// that nothing it should keep is freed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GcStress {
    /// When it is due.
    #[default]
    Off,
    /// A whole cycle at every allocation, to find a missing root.
    Full,
    /// A cycle always under way, tracing one object at each allocation, and
    /// each checked at its end against what the roots then reach, to find a
    /// missing write barrier.
    Incremental,
}

/// Where a cycle runs from: the running frame's registers start at stack
/// index `0`, and it is at the instruction before offset `1`.
pub(crate) type Running = (usize, usize);

/// When the next cycle is due. Translated code reads and counts here too.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pace {
    /// Bytes allocated since the last cycle: `gc` ones, and those of
    /// other blocks less those freed, which a dead object may own.
    pub(crate) since: usize,
    /// How many may be before the collector runs again: to start the next
    /// cycle, or, while one is marking, to trace its next slice. Zero when
    /// stressed, which every allocation then passes.
    pub(crate) threshold: usize,
}

/// The collector's state, kept between runs with the heap. A cycle may be
/// under way from one run to the next.
#[derive(Debug)]
pub(crate) struct Collector {
    /// Objects marked whose fields aren't traced yet.
    gray: Vec<usize>,
    /// True while a cycle is marking.
    marking: bool,
    /// While marking, what [`Pace::since`] was at the last slice.
    sliced: usize,
    /// While marking, what [`Pace::since`] may reach before the cycle is
    /// finished at once.
    deadline: usize,
    pub(crate) pace: Pace,
    stress: GcStress,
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
    /// The objects [`GcStress::Incremental`] has gone over, and those
    /// nothing held as its cycle started.
    checked: HashSet<usize>,
    unheld: HashSet<usize>,
    /// How many cycles ran.
    pub(crate) cycles: u64,
}

impl Default for Collector {
    fn default() -> Self {
        Self {
            gray: Vec::new(),
            marking: false,
            sliced: 0,
            deadline: 0,
            pace: Pace {
                since: 0,
                threshold: FLOOR,
            },
            stress: GcStress::Off,
            pins: HashMap::new(),
            roots: Vec::new(),
            free_roots: Vec::new(),
            owned: Vec::new(),
            swept: Vec::new(),
            checked: HashSet::new(),
            unheld: HashSet::new(),
            cycles: 0,
        }
    }
}

impl Collector {
    /// Collects before a heap of `limit` bytes is full.
    pub(crate) fn fit(&mut self, limit: usize) {
        self.pace.threshold = self.pace.threshold.min(limit / 2);
    }

    /// Collects as `stress` says from now on.
    pub(crate) fn stress(&mut self, stress: GcStress) {
        self.stress = stress;
        if stress != GcStress::Off {
            self.pace.threshold = 0;
        }
    }

    /// True while a cycle is marking, when writes need their barriers.
    pub(crate) fn marking(&self) -> bool {
        self.marking
    }

    /// Puts the next slice [`SLICE`] bytes on, or, stressed, at the next
    /// allocation.
    fn next_slice(&mut self) {
        self.pace.threshold = match self.stress {
            GcStress::Incremental => 0,
            GcStress::Off | GcStress::Full => self.pace.since.saturating_add(SLICE),
        };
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

/// True if `value` points into a `gc` object the cycle didn't reach.
fn unreached(heap: &Heap, value: u64) -> bool {
    heap.gc_block(value).is_some_and(|b| !heap.is_marked(b))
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
        // What was moved out of it may have no other barrier, and is not
        // traced from it once it is gone.
        if self.collector.marking {
            let Self {
                module,
                heap,
                collector,
                ..
            } = self;
            children(module, start, |value| {
                mark(heap, &mut collector.gray, value);
            });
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
        let running = (base, offset);
        let pace = self.collector.pace;
        if pace.since.saturating_add(size) > pace.threshold {
            self.tell(GcEvent::Pause);
            if self.collector.marking {
                self.mark_slice(size, running);
            } else {
                self.start_cycle(Some(running));
                if self.collector.stress == GcStress::Full {
                    self.finish_cycle(Some(running));
                }
            }
            self.tell(GcEvent::Resume);
        }
        let born_marked = self.collector.marking;
        let (start, bytes) = match self.heap.alloc_gc(size, born_marked) {
            Err(Trap::OutOfMemory) => {
                self.tell(GcEvent::Pause);
                self.collect(Some(running));
                self.tell(GcEvent::Resume);
                self.heap.alloc_gc(size, false)?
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
        self.shade(ptr);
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
        self.shade(ptr);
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

    /// `gc.barrier`: while marking, marks what each strong pointer in the
    /// value of the module's `gc` type `ty` at `ptr` points to.
    pub(crate) fn gc_barrier(&mut self, ptr: u64, ty: usize) -> Result<(), Trap> {
        if !self.collector.marking {
            return Ok(());
        }
        // The verifier checked the index.
        let ty = &self.module.gc_types[ty];
        let len = ty.size as usize;
        self.address(ptr, 0, len).ok_or(Trap::BadAddress)?;
        let start = usize::try_from(ptr).map_err(|_| Trap::BadAddress)?;
        let Self {
            heap, collector, ..
        } = self;
        let mut value = Payload { start, len };
        walk(&ty.traces, 0, &mut value, &mut |slots, slot, held| {
            if held == Strength::Strong
                && let Some(value) = slots.get(slot)
            {
                mark(heap, &mut collector.gray, value);
            }
        });
        Ok(())
    }

    /// Tells the host, if there is one, what the collector does.
    fn tell(&mut self, event: GcEvent) {
        if let Some(runtime) = &mut self.runtime {
            runtime.collector(event);
        }
    }

    /// Marks the object `ptr` points to, if a cycle is marking.
    fn shade(&mut self, ptr: u64) {
        if self.collector.marking {
            mark(&mut self.heap, &mut self.collector.gray, ptr);
        }
    }

    /// Finishes the cycle under way, if one is, and runs a whole one, so
    /// that nothing unreachable is left; with `running`, the running
    /// frame's registers and where it is, and without, no frame holds
    /// anything.
    #[cold]
    #[inline(never)]
    pub(crate) fn collect(&mut self, running: Option<Running>) {
        if self.collector.marking {
            self.finish_cycle(running);
        }
        self.start_cycle(running);
        self.finish_cycle(running);
    }

    /// Hands each slot of the frames that may be read, and of a result the
    /// host passes by address, to `visit`, with what it holds and how
    /// strongly; a value it gives back is written to the slot.
    fn frame_slots(
        &mut self,
        running: Option<Running>,
        visit: &mut impl FnMut(&mut Heap, &mut Collector, u64, Strength) -> Option<u64>,
    ) {
        let module = self.module;
        let Self {
            stack,
            area,
            heap,
            collector,
            frames,
            current,
            area_base,
            ..
        } = self;
        let now = running.map(|(base, offset)| (*current, base, *area_base, offset));
        let outermost = frames.first().map_or(*current, |f: &Frame| f.function);
        let waiting = frames.iter().map(|f| (f.function, f.base, f.area, f.ret));
        let bytes = area.bytes_mut();
        for (function, base, area_at, offset) in waiting.chain(now) {
            let f = &module.functions[function as usize];
            let site = f.stack_maps.at(Some(offset));
            let Some(registers) = stack.get_mut(base..) else {
                unreachable!("a frame's registers are on the stack");
            };
            walk(site.registers(), 0, registers, &mut |slots, slot, held| {
                visit_slot(slots, slot, held, |value, held| {
                    visit(heap, collector, value, held)
                });
            });
            let Some(frame_area) = bytes.get_mut(area_at..area_at + f.area as usize) else {
                unreachable!("a frame's area was made when it was entered");
            };
            let traces = site.area().chain(site.arguments);
            walk(traces, 0, frame_area, &mut |slots, slot, held| {
                visit_slot(slots, slot, held, |value, held| {
                    visit(heap, collector, value, held)
                });
            });
        }
        let f = &module.functions[outermost as usize];
        if running.is_some()
            && let Some(result) = bytes.get_mut(..f.indirect_result as usize)
        {
            walk(&f.stack_maps.result, 0, result, &mut |slots, slot, held| {
                visit_slot(slots, slot, held, |value, held| {
                    visit(heap, collector, value, held)
                });
            });
        }
    }

    /// Hands what each strong root points to to `reach`.
    fn roots(
        &mut self,
        running: Option<Running>,
        reach: &mut impl FnMut(&mut Heap, &mut Collector, u64, Strength),
    ) {
        let Self {
            heap, collector, ..
        } = self;
        // Taken and put back, as `reach` changes the rest of the collector.
        let pins = std::mem::take(&mut collector.pins);
        for &start in pins.keys() {
            reach(heap, collector, start as u64, Strength::Strong);
        }
        collector.pins = pins;
        for i in 0..collector.roots.len() {
            let ptr = collector.roots[i];
            reach(heap, collector, ptr, Strength::Strong);
        }
        self.frame_slots(running, &mut |heap, collector, value, held| {
            reach(heap, collector, value, held);
            None
        });
    }

    /// Marks what the roots point to, and from here on marks what writes
    /// remove and add.
    fn start_cycle(&mut self, running: Option<Running>) {
        let collector = &mut self.collector;
        trace::gc_started(collector.cycles + 1);
        collector.gray.clear();
        collector.marking = true;
        let pace = collector.pace;
        collector.sliced = pace.since;
        collector.deadline = match collector.stress {
            GcStress::Incremental => usize::MAX,
            GcStress::Off | GcStress::Full => pace.since.saturating_add(pace.threshold),
        };
        collector.next_slice();
        if collector.stress == GcStress::Incremental {
            self.find_unheld(running);
        }
        self.roots(running, &mut |heap, collector, value, held| {
            if held == Strength::Strong {
                mark(heap, &mut collector.gray, value);
            }
        });
    }

    /// Goes on marking before an allocation of `size` bytes, and finishes
    /// the cycle once nothing is left to trace.
    fn mark_slice(&mut self, size: usize, running: Running) {
        let collector = &mut self.collector;
        let since = collector.pace.since.saturating_add(size);
        let budget = match collector.stress {
            GcStress::Incremental => 0,
            GcStress::Off | GcStress::Full => {
                if since > collector.deadline {
                    usize::MAX
                } else {
                    since
                        .saturating_sub(collector.sliced)
                        .saturating_mul(MARK_RATIO)
                }
            }
        };
        collector.sliced = since;
        let traced = self.trace_gray(budget);
        trace::gc_marked(self.collector.cycles + 1, traced);
        if self.collector.gray.is_empty() {
            self.finish_cycle(Some(running));
        } else {
            self.collector.next_slice();
        }
    }

    /// Traces marked objects, one at least, until `budget` bytes of them
    /// are traced or none is left; gives how many bytes it traced.
    fn trace_gray(&mut self, budget: usize) -> usize {
        let module = self.module;
        let Self {
            heap, collector, ..
        } = self;
        let mut traced = 0_usize;
        while let Some(start) = collector.gray.pop() {
            // Freed since it was queued: `gc.free` marked what it held.
            if !is_marked_block(heap, start) {
                continue;
            }
            let Some(ty) = module.gc_types.get(header(start)) else {
                unreachable!("a `gc` block's header names a `gc` type");
            };
            children(module, start, |value| {
                mark(heap, &mut collector.gray, value);
            });
            let bytes = count(start, ty).saturating_mul(ty.size as usize);
            traced = traced.saturating_add(bytes.saturating_add(GC_HEADER as usize));
            if traced >= budget {
                break;
            }
        }
        traced
    }

    /// Traces what is left, clears the weak slots of what wasn't reached,
    /// and frees it.
    fn finish_cycle(&mut self, running: Option<Running>) {
        self.trace_gray(usize::MAX);
        if self.collector.stress == GcStress::Incremental {
            self.check_marked(running);
        }
        self.clear_weak(running);
        self.collector.marking = false;
        let kept = self.heap.find_dead();
        self.release_dead();
        let Self {
            heap, collector, ..
        } = self;
        heap.free_dead(&mut collector.swept);
        collector.pace = Pace {
            since: 0,
            threshold: match collector.stress {
                GcStress::Full | GcStress::Incremental => 0,
                GcStress::Off => {
                    // No more than half of what is left: blocks outside the
                    // `gc` heap are made without collecting first.
                    let left = heap.limit().saturating_sub(kept.gc + kept.other);
                    kept.gc.saturating_mul(GROWTH).max(FLOOR).min(left / 2)
                }
            },
        };
        collector.cycles += 1;
        let reserved = heap.bytes();
        trace::gc_collected(collector.cycles, kept.gc, kept.freed, reserved);
        self.tell(GcEvent::Swept {
            kept: kept.gc,
            freed: kept.freed,
            reserved,
        });
    }

    /// Sets to zero each weak slot, in the frames and in the objects kept,
    /// whose object wasn't reached.
    fn clear_weak(&mut self, running: Option<Running>) {
        self.frame_slots(running, &mut |heap, _, value, held| {
            (held == Strength::Weak && unreached(heap, value)).then_some(0)
        });
        let module = self.module;
        let heap = &self.heap;
        for start in heap.marked() {
            let ty = &module.gc_types[header(start)];
            if !holds_weak(&ty.traces) {
                continue;
            }
            let size = ty.size as usize;
            for i in 0..count(start, ty) {
                let mut item = Payload {
                    start: start + GC_HEADER as usize + i * size,
                    len: size,
                };
                walk(&ty.traces, 0, &mut item, &mut |slots, slot, held| {
                    if held == Strength::Weak
                        && slots.get(slot).is_some_and(|value| unreached(heap, value))
                    {
                        slots.set(slot, 0);
                    }
                });
            }
        }
    }

    /// Goes over everything the roots reach, and panics at an object the
    /// As a cycle of [`GcStress::Incremental`] starts, notes the objects
    /// nothing holds, not even weakly. A stack map may list a slot with no
    /// value yet, as a call's destination before the callee writes it, so
    /// such an object showing up when the cycle ends says nothing of the
    /// barriers.
    fn find_unheld(&mut self, running: Option<Running>) {
        let module = self.module;
        let mut held = std::mem::take(&mut self.collector.checked);
        held.clear();
        let mut hold = |heap: &mut Heap, collector: &mut Collector, value: u64| {
            if let Some(start) = heap.gc_block(value)
                && held.insert(start)
            {
                collector.gray.push(start);
            }
        };
        self.roots(running, &mut |heap, collector, value, _| {
            hold(heap, collector, value);
        });
        let Self {
            heap, collector, ..
        } = self;
        while let Some(start) = collector.gray.pop() {
            pointers(module, start, |value, _| hold(heap, collector, value));
        }
        collector.unheld.clear();
        let unheld = heap.gc_blocks().filter(|start| !held.contains(start));
        collector.unheld.extend(unheld);
        collector.checked = held;
    }

    /// cycle didn't mark: a write to the heap went without its barrier.
    fn check_marked(&mut self, running: Option<Running>) {
        let module = self.module;
        let mut checked = std::mem::take(&mut self.collector.checked);
        checked.clear();
        let mut check = |heap: &mut Heap, collector: &mut Collector, value: u64| {
            if let Some(start) = heap.gc_block(value)
                && checked.insert(start)
            {
                if heap.is_marked(start) {
                    collector.gray.push(start);
                } else {
                    assert!(
                        collector.unheld.contains(&start),
                        "a reachable object is unmarked: a write barrier is missing"
                    );
                }
            }
        };
        self.roots(running, &mut |heap, collector, value, held| {
            if held == Strength::Strong {
                check(heap, collector, value);
            }
        });
        let Self {
            heap, collector, ..
        } = self;
        while let Some(start) = collector.gray.pop() {
            children(module, start, |value| check(heap, collector, value));
        }
        collector.checked = checked;
    }
}

/// Hands what `slot` holds to `visit`, and writes back what that gives.
fn visit_slot<S: Slots + ?Sized>(
    slots: &mut S,
    slot: usize,
    held: Strength,
    visit: impl FnOnce(u64, Strength) -> Option<u64>,
) {
    if let Some(value) = slots.get(slot)
        && let Some(new) = visit(value, held)
    {
        slots.set(slot, new);
    }
}

/// True if a live, marked `gc` block starts at `start`.
fn is_marked_block(heap: &Heap, start: usize) -> bool {
    heap.gc_block(start as u64) == Some(start) && heap.is_marked(start)
}

/// True if `traces` name a weak slot.
fn holds_weak(traces: &[Trace]) -> bool {
    traces.iter().any(|trace| match trace {
        Trace::Weak(_) => true,
        Trace::Addr(_) | Trace::Owned(..) => false,
        Trace::Case { items, .. } | Trace::Within { items, .. } | Trace::Repeat { items, .. } => {
            holds_weak(items)
        }
    })
}

/// Hands what each strong pointer in the `gc` block at `start` points to
/// to `reach`.
fn children(module: &Module, start: usize, mut reach: impl FnMut(u64)) {
    pointers(module, start, |value, held| {
        if held == Strength::Strong {
            reach(value);
        }
    });
}

/// Hands `reach` each pointer in the object at `start`, and how it holds
/// its target.
fn pointers(module: &Module, start: usize, mut reach: impl FnMut(u64, Strength)) {
    let Some(ty) = module.gc_types.get(header(start)) else {
        unreachable!("a `gc` block's header names a `gc` type");
    };
    if ty.traces.is_empty() {
        return;
    }
    let size = ty.size as usize;
    for i in 0..count(start, ty) {
        let mut item = Payload {
            start: start + GC_HEADER as usize + i * size,
            len: size,
        };
        walk(&ty.traces, 0, &mut item, &mut |slots, slot, held| {
            if let Some(value) = slots.get(slot) {
                reach(value, held);
            }
        });
    }
}
