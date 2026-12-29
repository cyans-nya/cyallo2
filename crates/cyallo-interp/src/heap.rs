//! A task's heap (Q44.7): where `rc` values and big `Int`s live.
//!
//! It is the interpreter's own arena. Memory comes in pages that never
//! move once made, since an address is a host pointer (Q43.14). A page of
//! small blocks holds blocks of one size class, handed out from its start
//! and then from the class's free list, which is threaded through the free
//! blocks themselves, as Go's spans and mimalloc's pages are. A block too
//! large for any class has a page of its own, given back when it is freed.
//! Every page counts toward the heap's limit.
//!
//! Each page knows which of its blocks are live, so freeing checks that a
//! block is, in any build, and a debug build checks every access outside
//! the frame block against the live blocks.
//!
//! A `gc` object is a block too, marked as one in its page (Q60.1), with a
//! mark the collector sets. Sweeping frees the `gc` blocks it didn't
//! mark and leaves every other block alone. Pages never move, so an
//! address anywhere inside a block finds the block.
//!
//! Translated code allocates small `gc` blocks itself (`cyallo-winch`,
//! `translate/alloc.rs`), from the same lists: [`Heads`] is what it reads
//! and changes, and what a page knows of its blocks lies right past them,
//! where the page's alignment lets it be found from a block's address
//! alone. A change to either layout is a change there.

use std::alloc::{Layout, alloc_zeroed, dealloc, handle_alloc_error};
use std::collections::BTreeMap;
use std::ops::Deref;
use std::ptr::NonNull;

use rustc_hash::FxHashMap;

use crate::Trap;
use crate::area::CHUNK;

/// How many bytes a page of small blocks has, and what its start is a
/// multiple of.
pub(crate) const PAGE: usize = 1 << 16;

/// The sizes of small blocks, each a multiple of [`CHUNK`], so every block
/// is aligned as a frame area is. A request takes the first that fits.
pub(crate) const CLASSES: [usize; 16] = [
    16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096,
];

const _: () = {
    let mut i = 0;
    while i < CLASSES.len() {
        assert!(CLASSES[i].is_multiple_of(CHUNK) && CLASSES[i] <= PAGE);
        i += 1;
    }
};

/// Where a page's state bytes start, past its blocks. The word at the
/// blocks' end says how many bytes have been handed out at least once.
pub(crate) const STATES: usize = CHUNK;

/// The state of a block, in the byte for its first chunk: a live block...
pub(crate) const LIVE: u8 = 1;
/// ...that is a `gc` object...
pub(crate) const GC: u8 = 1 << 1;
/// ...that the collector reached in this cycle.
const MARKED: u8 = 1 << 2;
/// ...or that it didn't, and is about to free.
const DEAD: u8 = 1 << 3;

/// The state of a new `gc` block, marked if it is made while the collector
/// marks.
pub(crate) fn born(marked: bool) -> u8 {
    if marked {
        LIVE | GC | MARKED
    } else {
        LIVE | GC
    }
}

/// The most bytes the heap takes by default: 64 MiB.
pub const DEFAULT_HEAP_BYTES: usize = 64 << 20;

/// One page: its blocks, which never move, then how many bytes of them
/// were handed out ([`Page::used`]), then a state byte for each chunk a
/// block may start at. It is reached through its address alone, since
/// translated code changes it too, so all that changes about it lies in
/// that memory, and this is a handle to copy.
#[derive(Clone, Copy)]
struct Page {
    memory: NonNull<u8>,
    /// How many bytes its blocks take.
    len: usize,
    /// Its size class, or `None` for a large block's own page.
    class: Option<usize>,
}

/// A page's memory, given back when this is dropped.
struct PageMemory {
    page: Page,
    layout: Layout,
}

impl Deref for PageMemory {
    type Target = Page;

    fn deref(&self) -> &Page {
        &self.page
    }
}

impl PageMemory {
    /// A page of `len` zero bytes, a multiple of [`CHUNK`]; `None` if a
    /// page can't be that long.
    fn new(len: usize, class: Option<usize>) -> Option<Self> {
        // A large page is one block, so it has one state.
        let states = class.map_or(1, |_| len / CHUNK);
        let align = class.map_or(CHUNK, |_| PAGE);
        let bytes = len.checked_add(STATES + states)?;
        let layout = Layout::from_size_align(bytes, align).ok()?;
        // SAFETY: the layout is at least `STATES` bytes long.
        let memory = unsafe { alloc_zeroed(layout) };
        let Some(memory) = NonNull::new(memory) else {
            handle_alloc_error(layout);
        };
        // The heap is read and written through addresses alone, as the
        // data is (Q43.14).
        let _ = memory.as_ptr().expose_provenance();
        let page = Page { memory, len, class };
        Some(Self { page, layout })
    }
}

impl Page {
    fn start(&self) -> usize {
        self.memory.addr().get()
    }

    /// How many bytes each of its blocks has.
    fn block(&self) -> usize {
        self.class.map_or(self.len, |c| CLASSES[c])
    }

    /// How many bytes from its start have been handed out at least once.
    fn used(&self) -> usize {
        // SAFETY: the page has `STATES` bytes past its blocks, aligned as
        // its length is, whose first word is this.
        unsafe { self.memory.as_ptr().add(self.len).cast::<usize>().read() }
    }

    fn set_used(&self, used: usize) {
        // SAFETY: as in `used`.
        unsafe {
            self.memory
                .as_ptr()
                .add(self.len)
                .cast::<usize>()
                .write(used)
        };
    }

    /// Where the state of block `block` is.
    fn state_at(&self, block: usize) -> *mut u8 {
        let chunk = block * self.block() / CHUNK;
        self.memory.as_ptr().wrapping_add(self.len + STATES + chunk)
    }

    /// The state of block `block`, one of [`Self::blocks`].
    fn state(&self, block: usize) -> u8 {
        debug_assert!(block < self.blocks());
        // SAFETY: a block of the page starts at a chunk of it, and the page
        // has a state byte for each.
        unsafe { self.state_at(block).read() }
    }

    fn set_state(&self, block: usize, state: u8) {
        debug_assert!(block < self.blocks());
        // SAFETY: as in `state`.
        unsafe { self.state_at(block).write(state) };
    }

    fn is_live(&self, block: usize) -> bool {
        self.state(block) & LIVE != 0
    }

    /// How many blocks it has room for.
    fn blocks(&self) -> usize {
        self.len / self.block()
    }

    /// A pointer to byte `offset`, to write through.
    fn ptr_mut(&self, offset: usize) -> *mut u8 {
        self.memory.as_ptr().wrapping_add(offset)
    }

    /// Frees live block `block` of a class's page, putting it ahead of
    /// `head`, the first free block of the class.
    fn push_free(&self, block: usize, head: &mut usize) {
        debug_assert!(self.is_live(block), "only a live block is freed");
        let offset = block * self.block();
        self.set_state(block, 0);
        let next = *head as u64;
        // SAFETY: the block is this page's, at least a word long.
        unsafe { self.ptr_mut(offset).cast::<u64>().write_unaligned(next) };
        *head = self.start() + offset;
    }
}

impl Drop for PageMemory {
    fn drop(&mut self) {
        // SAFETY: the memory was allocated with this layout, and is given
        // back once. The heap forgets its handles as it drops it.
        unsafe { dealloc(self.page.memory.as_ptr(), self.layout) };
    }
}

/// How many bytes of blocks a cycle found in use.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Kept {
    /// In `gc` blocks it marked.
    pub(crate) gc: usize,
    /// In other blocks, those of what dead objects own included.
    pub(crate) other: usize,
    /// In `gc` blocks it did not mark, which the sweep frees.
    pub(crate) freed: usize,
}

/// Where the next block of each class comes from.
#[derive(Default)]
pub(crate) struct Heads {
    /// The first free block of each class, threaded through the free
    /// blocks' first words; 0 when there is none.
    pub(crate) free: [usize; CLASSES.len()],
    /// The start of the page of each class that still has room past what
    /// it handed out; 0 when there is none.
    pub(crate) open: [usize; CLASSES.len()],
}

/// A task's heap.
pub(crate) struct Heap {
    /// Every page, by its first byte's address: the order the sweep walks
    /// them in.
    pages: BTreeMap<usize, PageMemory>,
    /// The pages of small blocks, each by which multiple of [`PAGE`] it
    /// starts at. Its blocks end at the next, so an address in one finds
    /// it at once.
    small: FxHashMap<usize, Page>,
    /// The large blocks' pages, by their first byte's address: they end
    /// anywhere, so an address in no small page is searched for here.
    large: BTreeMap<usize, Page>,
    heads: Heads,
    /// How many bytes its pages take.
    bytes: usize,
    /// How many bytes they may take.
    limit: usize,
    /// The `gc` blocks the cycle didn't reach, gathered first since what
    /// they own is freed before them, and freeing a large one removes its
    /// page; kept to be refilled.
    dead: Vec<usize>,
}

impl Default for Heap {
    fn default() -> Self {
        Self::new(DEFAULT_HEAP_BYTES)
    }
}

impl Heap {
    /// An empty heap whose pages may take `limit` bytes.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            pages: BTreeMap::new(),
            small: FxHashMap::default(),
            large: BTreeMap::new(),
            heads: Heads::default(),
            bytes: 0,
            limit,
            dead: Vec::new(),
        }
    }

    /// Sets how many bytes its pages may take.
    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
    }

    /// Where the next block of each class comes from, for translated code
    /// to allocate from as [`Self::alloc_gc`] does.
    pub(crate) fn heads(&mut self) -> &mut Heads {
        &mut self.heads
    }

    /// How many bytes its pages take.
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many more bytes its pages may take.
    pub(crate) fn room(&self) -> usize {
        self.limit.saturating_sub(self.bytes)
    }

    /// How many bytes its pages may take.
    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    /// The address of `size` new bytes, all zero, aligned as a frame area
    /// is; [`Trap::OutOfMemory`] past the limit.
    pub(crate) fn alloc(&mut self, size: usize) -> Result<u64, Trap> {
        let at = match CLASSES.iter().position(|&c| c >= size) {
            Some(class) => self.alloc_small(class)?,
            None => self.alloc_large(size)?,
        };
        Ok(at as u64)
    }

    fn alloc_small(&mut self, class: usize) -> Result<usize, Trap> {
        let size = CLASSES[class];
        let head = self.heads.free[class];
        if head != 0 {
            let (page, block) = self.find(head).ok_or(Trap::BadAddress)?;
            let offset = head - page.start();
            let at = page.ptr_mut(offset);
            // SAFETY: `head` is the start of a free block of this page,
            // `size` bytes, whose first word holds the next free block.
            let next = unsafe { at.cast::<u64>().read_unaligned() };
            // SAFETY: as above; the block is the page's, `size` bytes.
            unsafe { at.write_bytes(0, size) };
            page.set_state(block, LIVE);
            self.heads.free[class] = next as usize;
            return Ok(head);
        }
        if self.heads.open[class] == 0 {
            self.heads.open[class] = self.grow(PAGE, Some(class))?.start();
        }
        let start = self.heads.open[class];
        let page = self.small.get(&(start / PAGE)).ok_or(Trap::BadAddress)?;
        let offset = page.used();
        let used = offset + size;
        page.set_used(used);
        page.set_state(offset / size, LIVE);
        if used + size > page.len {
            self.heads.open[class] = 0;
        }
        Ok(start + offset)
    }

    fn alloc_large(&mut self, size: usize) -> Result<usize, Trap> {
        let page = self.grow(size, None)?;
        page.set_used(page.len);
        page.set_state(0, LIVE);
        Ok(page.start())
    }

    /// Makes a page of `bytes` bytes, within the limit.
    fn grow(&mut self, bytes: usize, class: Option<usize>) -> Result<Page, Trap> {
        let bytes = bytes
            .max(CHUNK)
            .checked_next_multiple_of(CHUNK)
            .ok_or(Trap::OutOfMemory)?;
        if self.bytes.saturating_add(bytes) > self.limit {
            return Err(Trap::OutOfMemory);
        }
        let memory = PageMemory::new(bytes, class).ok_or(Trap::OutOfMemory)?;
        let page = memory.page;
        let start = page.start();
        self.bytes += bytes;
        self.pages.insert(start, memory);
        match class {
            Some(_) => self.small.insert(start / PAGE, page),
            None => self.large.insert(start, page),
        };
        Ok(page)
    }

    /// Frees the block at `address`, which [`Self::alloc`] gave;
    /// [`Trap::BadAddress`] if it isn't the start of a live block.
    pub(crate) fn free(&mut self, address: u64) -> Result<(), Trap> {
        let at = usize::try_from(address).map_err(|_| Trap::BadAddress)?;
        let (page, block) = self.find(at).ok_or(Trap::BadAddress)?;
        let start = page.start();
        let offset = at - start;
        if !offset.is_multiple_of(page.block()) || !page.is_live(block) {
            return Err(Trap::BadAddress);
        }
        let Some(class) = page.class else {
            self.bytes -= page.len;
            self.large.remove(&start);
            self.pages.remove(&start);
            return Ok(());
        };
        page.push_free(block, &mut self.heads.free[class]);
        Ok(())
    }

    /// The address of a new block of `size` bytes holding the bytes of
    /// the block at `address`, as many as fit, the rest zero; that block
    /// is then freed. An `address` of zero is no block, and only
    /// allocates.
    pub(crate) fn resize(&mut self, address: u64, size: usize) -> Result<u64, Trap> {
        if address == 0 {
            return self.alloc(size);
        }
        let old = self.block_len(address).ok_or(Trap::BadAddress)?;
        let new = self.alloc(size)?;
        let keep = old.min(size);
        let (from, to) = (
            usize::try_from(address).map_err(|_| Trap::BadAddress)?,
            usize::try_from(new).map_err(|_| Trap::BadAddress)?,
        );
        // SAFETY: `from` starts a live block of at least `old` bytes, and
        // `to` a new one of at least `size`; they are different blocks.
        unsafe {
            std::ptr::copy_nonoverlapping(
                std::ptr::with_exposed_provenance::<u8>(from),
                std::ptr::with_exposed_provenance_mut::<u8>(to),
                keep,
            );
        }
        self.free(address)?;
        Ok(new)
    }

    /// How many bytes the live block starting at `address` has.
    pub(crate) fn block_len(&self, address: u64) -> Option<usize> {
        let at = usize::try_from(address).ok()?;
        let (page, block) = self.find(at)?;
        let at_start = (at - page.start()).is_multiple_of(page.block());
        (at_start && page.is_live(block)).then(|| page.block())
    }

    /// The page holding `at` and the index of the block there.
    fn find(&self, at: usize) -> Option<(Page, usize)> {
        let page = match self.small.get(&(at / PAGE)) {
            Some(&page) => page,
            None => *self.large.range(..=at).next_back()?.1,
        };
        let offset = at - page.start();
        (offset < page.used()).then(|| (page, offset / page.block()))
    }

    /// True if the `bytes` bytes at `at` are all in one live block.
    pub(crate) fn contains(&self, at: usize, bytes: usize) -> bool {
        let Some((page, block)) = self.find(at) else {
            return false;
        };
        let end = (block + 1) * page.block();
        let offset = at - page.start();
        page.is_live(block) && offset.checked_add(bytes).is_some_and(|e| e <= end)
    }

    /// The `len` bytes at `at`, if they are all in one live block.
    pub(crate) fn bytes_at(&self, at: usize, len: usize) -> Option<&[u8]> {
        if !self.contains(at, len) {
            return None;
        }
        // SAFETY: the bytes are in a live block of a page, all
        // initialized, and nothing writes them while `self` is borrowed.
        Some(unsafe { std::slice::from_raw_parts(std::ptr::with_exposed_provenance(at), len) })
    }

    /// The start of a new `gc` block of at least `size` bytes, all zero,
    /// and how many bytes it has; [`Trap::OutOfMemory`] past the limit.
    /// One made while the collector marks is born marked.
    pub(crate) fn alloc_gc(&mut self, size: usize, marked: bool) -> Result<(usize, usize), Trap> {
        let at = usize::try_from(self.alloc(size)?).map_err(|_| Trap::BadAddress)?;
        let (page, block) = self.find(at).ok_or(Trap::BadAddress)?;
        page.set_state(block, born(marked));
        Ok((at, page.block()))
    }

    /// The start of the live `gc` block that `at` points into, if it
    /// points into one: anything else, such as an address in the frame
    /// block, the data or an `rc` block, or a stale value, is none.
    pub(crate) fn gc_block(&self, at: u64) -> Option<usize> {
        let at = usize::try_from(at).ok()?;
        let (page, block) = self.find(at)?;
        (page.state(block) & GC != 0).then(|| page.start() + block * page.block())
    }

    /// Marks the `gc` block starting at `start`, which [`Self::gc_block`]
    /// gave; true if it wasn't marked yet.
    pub(crate) fn mark(&mut self, start: usize) -> bool {
        let Some((page, block)) = self.find(start) else {
            return false;
        };
        let state = page.state(block);
        page.set_state(block, state | MARKED);
        state & MARKED == 0
    }

    /// True if the `gc` block starting at `start` is marked.
    pub(crate) fn is_marked(&self, start: usize) -> bool {
        self.find(start)
            .is_some_and(|(page, block)| page.state(block) & MARKED != 0)
    }

    /// The start of every marked `gc` block.
    pub(crate) fn marked(&self) -> impl Iterator<Item = usize> + '_ {
        self.with_state(MARKED)
    }

    /// The start of every `gc` block.
    pub(crate) fn gc_blocks(&self) -> impl Iterator<Item = usize> + '_ {
        self.with_state(GC)
    }

    /// The start of every block whose state has `bit`.
    fn with_state(&self, bit: u8) -> impl Iterator<Item = usize> + '_ {
        self.pages.iter().flat_map(move |(&start, page)| {
            (0..page.blocks())
                .filter(move |&block| page.state(block) & bit != 0)
                .map(move |block| start + block * page.block())
        })
    }

    /// Gathers every `gc` block not marked, for [`Self::dead`] and then
    /// [`Self::free_dead`], and unmarks the rest.
    pub(crate) fn find_dead(&mut self) -> Kept {
        let mut kept = Kept::default();
        self.dead.clear();
        for (&start, page) in &mut self.pages {
            let size = page.block();
            for block in 0..page.blocks() {
                let state = page.state(block);
                if state & GC == 0 {
                    if state & LIVE != 0 {
                        kept.other += size;
                    }
                    continue;
                }
                if state & MARKED != 0 {
                    kept.gc += size;
                    page.set_state(block, state & !MARKED);
                } else {
                    kept.freed += size;
                    page.set_state(block, state | DEAD);
                    self.dead.push(start + block * size);
                }
            }
        }
        kept
    }

    /// The starts of the blocks [`Self::find_dead`] gathered.
    pub(crate) fn dead(&self) -> &[usize] {
        &self.dead
    }

    /// True if the `gc` block starting at `start` is one of those.
    pub(crate) fn is_dead(&self, start: usize) -> bool {
        self.find(start)
            .is_some_and(|(page, block)| page.state(block) & DEAD != 0)
    }

    /// Frees those, handing each one's start to `freed`.
    pub(crate) fn free_dead(&mut self, freed: &mut impl Extend<usize>) {
        freed.extend(self.dead.iter().copied());
        // The pages and the dead blocks are both in address order, so one
        // pass over the pages frees them all, searching for none, which
        // [`Self::free`] would do for each.
        let mut dead = self.dead.as_slice();
        self.pages.retain(|&start, page| {
            let Some(class) = page.class else {
                // A large block's page goes with it.
                let Some(rest) = dead.strip_prefix(&[start]) else {
                    return true;
                };
                dead = rest;
                self.bytes -= page.len;
                self.large.remove(&start);
                return false;
            };
            let end = start + page.len;
            while let Some((&at, rest)) = dead.split_first()
                && at < end
            {
                dead = rest;
                page.push_free((at - start) / page.block(), &mut self.heads.free[class]);
            }
            true
        });
        debug_assert!(dead.is_empty(), "each dead block is in a page");
        self.dead.clear();
    }

    /// How many blocks are live: what a test counts to find a leak.
    pub(crate) fn live_blocks(&self) -> usize {
        self.pages
            .values()
            .map(|p| (0..p.blocks()).filter(|&b| p.is_live(b)).count())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_freed_block_is_handed_out_again() {
        let mut heap = Heap::default();
        let a = heap.alloc(24).unwrap();
        let b = heap.alloc(24).unwrap();
        assert_ne!(a, b);
        assert_eq!(a % CHUNK as u64, 0);
        heap.free(a).unwrap();
        assert_eq!(heap.free(a), Err(Trap::BadAddress));
        assert_eq!(heap.alloc(20).unwrap(), a);
        assert_eq!(heap.live_blocks(), 2);
    }

    #[test]
    fn a_block_of_any_size_is_given_whole_or_not_at_all() {
        let mut heap = Heap::default();
        for size in [
            usize::MAX,
            usize::MAX - CHUNK / 2,
            usize::MAX - CHUNK,
            isize::MAX as usize,
        ] {
            assert_eq!(heap.alloc(size), Err(Trap::OutOfMemory), "{size}");
        }
        assert_eq!(heap.bytes(), 0);
    }

    #[test]
    fn a_large_block_has_a_page_of_its_own() {
        let mut heap = Heap::default();
        let a = heap.alloc(PAGE * 2).unwrap();
        assert!(heap.contains(a as usize, PAGE * 2));
        assert!(!heap.contains(a as usize, PAGE * 2 + 1));
        heap.free(a).unwrap();
        assert_eq!(heap.bytes(), 0);
    }

    /// Blocks of two classes on several pages each, among large blocks and
    /// ones the collector doesn't own: the sweep frees the unmarked `gc`
    /// ones alone, and they are handed out again, the highest first.
    #[test]
    fn the_sweep_frees_dead_blocks_on_every_page() {
        const KEEP_EVERY: usize = 3;
        let classes = [CLASSES[1], CLASSES[CLASSES.len() - 1]];
        let large = PAGE * 2;
        let mut heap = Heap::default();
        let plain = heap.alloc(classes[0]).unwrap();
        let mut live = 1;
        let mut keep = |heap: &mut Heap, size: usize, kept: bool| {
            let (at, _) = heap.alloc_gc(size, false).unwrap();
            if kept {
                heap.mark(at);
                live += 1;
            }
            at
        };
        let kept_large = keep(&mut heap, large, true);
        let dead_large = keep(&mut heap, large, false);
        for size in classes {
            for i in 0..2 * PAGE / size + 1 {
                keep(&mut heap, size, i % KEEP_EVERY == 0);
            }
        }
        heap.find_dead();
        let dead: Vec<_> = heap
            .dead()
            .iter()
            .map(|&at| (at, heap.block_len(at as u64).unwrap()))
            .collect();
        let bytes = heap.bytes();
        let mut freed = Vec::new();
        heap.free_dead(&mut freed);

        assert!(freed.iter().copied().eq(dead.iter().map(|&(at, _)| at)));
        assert!(freed.contains(&dead_large));
        assert_eq!(heap.bytes(), bytes - large);
        assert_eq!(heap.large.len(), 1, "the dead block's page is forgotten");
        assert!(heap.contains(kept_large, large));
        assert!(heap.contains(plain as usize, classes[0]));
        assert_eq!(heap.live_blocks(), live);
        for size in classes {
            for &(at, _) in dead.iter().rev().filter(|&&(_, len)| len == size) {
                assert_eq!(heap.alloc(size), Ok(at as u64));
            }
        }
    }

    /// An address anywhere in a block finds it, in a page of small blocks
    /// or in a large block's, and one in no block finds nothing, as one in
    /// a large block freed since.
    #[test]
    fn an_address_finds_the_block_it_is_in() {
        const SMALL: usize = CLASSES[2];
        const LARGE: usize = PAGE * 2 + CHUNK;
        let mut heap = Heap::default();
        let (small, _) = heap.alloc_gc(SMALL, false).unwrap();
        let (large, _) = heap.alloc_gc(LARGE, false).unwrap();
        assert_eq!(heap.gc_block((small + SMALL - 1) as u64), Some(small));
        for offset in [0, PAGE, LARGE - 1] {
            assert_eq!(heap.gc_block((large + offset) as u64), Some(large));
        }
        // Past what a page handed out, past a large block, and outside the
        // heap altogether.
        let local = 0_u8;
        let outside = std::ptr::from_ref(&local).addr();
        for at in [small + SMALL, large + LARGE, outside, 0] {
            assert_eq!(heap.gc_block(at as u64), None, "{at:#x}");
        }
        heap.free(large as u64).unwrap();
        assert_eq!(heap.gc_block(large as u64), None);
        assert_eq!(heap.gc_block((large + PAGE) as u64), None);
        assert_eq!(heap.gc_block(small as u64), Some(small));
    }

    #[test]
    fn the_limit_holds() {
        let mut heap = Heap::new(PAGE);
        assert!(heap.alloc(16).is_ok());
        assert_eq!(heap.alloc(32), Err(Trap::OutOfMemory));
    }

    #[test]
    fn a_new_block_is_zero() {
        let mut heap = Heap::default();
        let a = heap.alloc(16).unwrap();
        let ptr: *mut u64 = std::ptr::with_exposed_provenance_mut(a as usize);
        // SAFETY: the block is live and 16 bytes.
        unsafe { ptr.write(u64::MAX) };
        heap.free(a).unwrap();
        let b = heap.alloc(16).unwrap();
        assert_eq!(heap.bytes_at(b as usize, 16), Some(&[0; 16][..]));
    }

    #[test]
    fn resizing_keeps_the_bytes_and_frees_the_old_block() {
        let mut heap = Heap::default();
        let a = heap.resize(0, 16).unwrap();
        let ptr: *mut u8 = std::ptr::with_exposed_provenance_mut(a as usize);
        // SAFETY: the block is live and 16 bytes.
        unsafe { ptr.copy_from_nonoverlapping([7u8; 16].as_ptr(), 16) };
        let b = heap.resize(a, PAGE * 2).unwrap();
        assert_eq!(heap.bytes_at(b as usize, 16), Some(&[7; 16][..]));
        assert_eq!(heap.bytes_at(b as usize + 16, 16), Some(&[0; 16][..]));
        assert_eq!(heap.free(a), Err(Trap::BadAddress));
        let c = heap.resize(b, 8).unwrap();
        assert_eq!(heap.bytes_at(c as usize, 8), Some(&[7; 8][..]));
        assert_eq!(heap.live_blocks(), 1);
    }

    /// A page of a class's blocks, with what differs between two runs, its
    /// address, taken out.
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct Shape {
        class: usize,
        used: usize,
        states: Vec<u8>,
        /// The blocks' bytes, but for the links in the free ones.
        blocks: Vec<u8>,
        /// The free list, as offsets into the page.
        free: Vec<usize>,
        open: bool,
    }

    /// The pages of a heap with one for each class it uses.
    fn shape(heap: &Heap) -> Vec<Shape> {
        let mut pages: Vec<_> = heap
            .pages
            .values()
            .map(|page| {
                let start = page.start();
                let states = (0..page.blocks()).map(|b| page.state(b)).collect();
                // SAFETY: the page is `len` initialized bytes.
                let blocks = unsafe { std::slice::from_raw_parts(page.memory.as_ptr(), page.len) };
                let mut blocks = blocks.to_vec();
                let mut free = Vec::new();
                let class = page.class.expect("only small blocks");
                let mut at = heap.heads.free[class];
                while at != 0 {
                    let offset = at - start;
                    free.push(offset);
                    let link = &mut blocks[offset..offset + size_of::<usize>()];
                    at = usize::from_ne_bytes((&*link).try_into().expect("a word"));
                    link.fill(0);
                }
                let open = heap.heads.open[class] == start;
                Shape {
                    class,
                    used: page.used(),
                    states,
                    blocks,
                    free,
                    open,
                }
            })
            .collect();
        pages.sort();
        pages
    }

    /// Translated code leaves the heap and the collector's count as the
    /// interpreter does, taking blocks from an open page and then, once
    /// some were freed, from the free lists. One page of each class, so
    /// that a free list's order doesn't depend on where pages lie.
    #[test]
    fn native_allocations_are_the_interpreters() {
        use cyallo_bytecode::encode::{Arg, Assembler};
        use cyallo_bytecode::{Function, GC_HEADER, GcType, Module, Op, StackMaps};

        // One of a few words, and one cleared in a loop.
        let sizes = [40, 600];
        const PASSES: i64 = 100;
        let mut asm = Assembler::new();
        let top = asm.label();
        asm.emit(Op::MoveImm, &[Arg::Reg(0), Arg::Imm(0)]);
        asm.emit(Op::MoveImm, &[Arg::Reg(1), Arg::Imm(1)]);
        asm.emit(Op::MoveImm, &[Arg::Reg(2), Arg::Imm(PASSES)]);
        asm.bind(top);
        asm.emit(Op::GcAlloc, &[Arg::Reg(3), Arg::Imm(0)]);
        asm.emit(Op::GcAlloc, &[Arg::Reg(4), Arg::Imm(1)]);
        asm.emit(Op::MathAddU64, &[Arg::Reg(0), Arg::Reg(0), Arg::Reg(1)]);
        asm.emit(Op::CmpLtU64, &[Arg::Reg(5), Arg::Reg(0), Arg::Reg(2)]);
        let (again, end) = (asm.label(), asm.label());
        asm.emit(Op::BrIf, &[Arg::Reg(5), Arg::Target(again)]);
        asm.emit(Op::Br, &[Arg::Target(end)]);
        asm.bind(again);
        asm.emit(Op::BrLoop, &[Arg::Target(top)]);
        asm.bind(end);
        asm.emit(Op::BrRet, &[]);
        let code = asm.finish().expect("it lays out");
        let module = Module {
            functions: vec![Function {
                name: "f".to_owned(),
                code: code.bytes.into_boxed_slice(),
                registers: 6,
                returns: 1,
                params: 0,
                area: 0,
                indirect_result: 0,
                constants: code.constants.into_boxed_slice(),
                tables: code.tables.into_boxed_slice(),
                feedback_slots: 0,
                locations: Box::new([]),
                locals: Box::new([]),
                area_locals: Box::new([]),
                stack_maps: StackMaps::default(),
            }],
            gc_types: sizes
                .map(|size| GcType {
                    size,
                    run: false,
                    traces: Box::new([]),
                    owned: 0,
                })
                .into(),
            owned: Box::new([Box::default()]),
            ..Module::default()
        };
        assert_eq!(GC_HEADER as usize, CHUNK);
        let mut plain = crate::Vm::new(&module).expect("the bytecode verifies");
        let mut native = crate::Vm::new(&module)
            .expect("the bytecode verifies")
            .with_baseline(crate::Compile::Wait);
        // Collects partway through the first call, before any page is full.
        for vm in [&mut plain, &mut native] {
            vm.parts.collector.pace.threshold = 40_000;
        }
        for call in 0..2 {
            assert_eq!(native.call(0, &[]), plain.call(0, &[]), "call {call}");
            assert!(
                shape(&native.parts.heap) == shape(&plain.parts.heap),
                "the heaps differ after call {call}"
            );
            let count = |vm: &crate::Vm<'_>| (vm.parts.collector.pace.since, vm.gc_cycles());
            assert_eq!(count(&native), count(&plain), "call {call}");
        }
        assert!(plain.gc_cycles() > 0);
        if let Some(stats) = native.jit_stats() {
            assert!(stats.entries > 0, "{stats}");
            // To collect once, and to make pages before it is translated.
            assert!(stats.unsupported < 10, "{stats}");
        }
    }
}
