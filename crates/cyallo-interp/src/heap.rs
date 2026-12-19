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
//! mark bit the collector sets. Sweeping frees the `gc` blocks it didn't
//! mark and leaves every other block alone. Pages never move, so an
//! address anywhere inside a block finds the block.

use std::collections::BTreeMap;

use crate::Trap;
use crate::area::{CHUNK, Chunk};

/// How many bytes a page of small blocks has.
const PAGE: usize = 1 << 16;

/// The sizes of small blocks, each a multiple of [`CHUNK`], so every block
/// is aligned as a frame area is. A request takes the first that fits.
const CLASSES: [usize; 16] = [
    16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096,
];

const _: () = {
    let mut i = 0;
    while i < CLASSES.len() {
        assert!(CLASSES[i].is_multiple_of(CHUNK) && CLASSES[i] <= PAGE);
        i += 1;
    }
};

/// How many bits a word of a page's live set holds.
const BITS: usize = u64::BITS as usize;

/// The most bytes the heap takes by default: 64 MiB.
pub const DEFAULT_HEAP_BYTES: usize = 64 << 20;

/// One page: its bytes, which never move, and its blocks.
struct Page {
    chunks: Vec<Chunk>,
    /// Its size class, or `None` for a large block's own page.
    class: Option<usize>,
    /// How many bytes from its start have been handed out at least once.
    used: usize,
    /// Which blocks are live, one bit each.
    live: Vec<u64>,
    /// Which blocks are `gc` objects.
    gc: Vec<u64>,
    /// Which `gc` objects the collector reached in this cycle.
    marked: Vec<u64>,
}

impl Page {
    fn new(bytes: usize, class: Option<usize>) -> Self {
        let chunks = vec![Chunk([0; CHUNK]); bytes.div_ceil(CHUNK)];
        let blocks = class.map_or(1, |c| chunks.len() * CHUNK / CLASSES[c]);
        let words = blocks.div_ceil(BITS);
        Self {
            chunks,
            class,
            used: 0,
            live: vec![0; words],
            gc: vec![0; words],
            marked: vec![0; words],
        }
    }

    fn start(&self) -> usize {
        self.chunks.as_ptr().addr()
    }

    fn len(&self) -> usize {
        self.chunks.len() * CHUNK
    }

    /// How many bytes each of its blocks has.
    fn block(&self) -> usize {
        self.class.map_or(self.len(), |c| CLASSES[c])
    }

    fn is_live(&self, block: usize) -> bool {
        bit(&self.live, block)
    }

    fn set_live(&mut self, block: usize, live: bool) {
        set_bit(&mut self.live, block, live);
        if !live {
            set_bit(&mut self.gc, block, false);
            set_bit(&mut self.marked, block, false);
        }
    }

    /// How many blocks it has room for.
    fn blocks(&self) -> usize {
        self.len() / self.block()
    }

    /// A pointer to byte `offset`, to write through.
    fn ptr_mut(&mut self, offset: usize) -> *mut u8 {
        self.chunks.as_mut_ptr().cast::<u8>().wrapping_add(offset)
    }
}

/// Bit `i` of a page's set.
fn bit(set: &[u64], i: usize) -> bool {
    set[i / BITS] & (1 << (i % BITS)) != 0
}

fn set_bit(set: &mut [u64], i: usize, value: bool) {
    let mask = 1 << (i % BITS);
    if value {
        set[i / BITS] |= mask;
    } else {
        set[i / BITS] &= !mask;
    }
}

/// A task's heap.
pub(crate) struct Heap {
    /// Every page, by its first byte's address.
    pages: BTreeMap<usize, Page>,
    /// The first free block of each class, threaded through the free
    /// blocks' first words; 0 when there is none.
    free: [usize; CLASSES.len()],
    /// The page of each class that still has room past what it handed out.
    open: [Option<usize>; CLASSES.len()],
    /// How many bytes its pages take.
    bytes: usize,
    /// How many bytes they may take.
    limit: usize,
    /// The `gc` blocks a sweep frees, gathered first since freeing a large
    /// one removes its page; kept to be refilled.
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
            free: [0; CLASSES.len()],
            open: [None; CLASSES.len()],
            bytes: 0,
            limit,
            dead: Vec::new(),
        }
    }

    /// Sets how many bytes its pages may take.
    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
    }

    /// How many bytes its pages take.
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many more bytes its pages may take.
    pub(crate) fn room(&self) -> usize {
        self.limit.saturating_sub(self.bytes)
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
        let head = self.free[class];
        if head != 0 {
            let (page, block) = self.find(head).ok_or(Trap::BadAddress)?;
            let page = self.pages.get_mut(&page).ok_or(Trap::BadAddress)?;
            let offset = head - page.start();
            let at = page.ptr_mut(offset);
            // SAFETY: `head` is the start of a free block of this page,
            // `size` bytes, whose first word holds the next free block.
            let next = unsafe { at.cast::<u64>().read_unaligned() };
            // SAFETY: as above; the block is the page's, `size` bytes.
            unsafe { at.write_bytes(0, size) };
            page.set_live(block, true);
            self.free[class] = next as usize;
            return Ok(head);
        }
        let start = match self.open[class] {
            Some(start) => start,
            None => {
                let page = self.grow(PAGE, Some(class))?;
                self.open[class] = Some(page);
                page
            }
        };
        let page = self.pages.get_mut(&start).ok_or(Trap::BadAddress)?;
        let offset = page.used;
        page.used += size;
        page.set_live(offset / size, true);
        if page.used + size > page.len() {
            self.open[class] = None;
        }
        Ok(start + offset)
    }

    fn alloc_large(&mut self, size: usize) -> Result<usize, Trap> {
        let start = self.grow(size, None)?;
        if let Some(page) = self.pages.get_mut(&start) {
            page.used = page.len();
            page.set_live(0, true);
        }
        Ok(start)
    }

    /// Makes a page of `bytes` bytes, within the limit; gives its start.
    fn grow(&mut self, bytes: usize, class: Option<usize>) -> Result<usize, Trap> {
        let bytes = bytes.max(CHUNK).next_multiple_of(CHUNK);
        if self.bytes.saturating_add(bytes) > self.limit {
            return Err(Trap::OutOfMemory);
        }
        let page = Page::new(bytes, class);
        let start = page.start();
        // A release build reads and writes the heap through addresses
        // alone, as it does the data (Q43.14).
        let _ = page.chunks.as_ptr().expose_provenance();
        self.bytes += bytes;
        self.pages.insert(start, page);
        Ok(start)
    }

    /// Frees the block at `address`, which [`Self::alloc`] gave;
    /// [`Trap::BadAddress`] if it isn't the start of a live block.
    pub(crate) fn free(&mut self, address: u64) -> Result<(), Trap> {
        let at = usize::try_from(address).map_err(|_| Trap::BadAddress)?;
        let (start, block) = self.find(at).ok_or(Trap::BadAddress)?;
        let page = self.pages.get_mut(&start).ok_or(Trap::BadAddress)?;
        let offset = at - start;
        if !offset.is_multiple_of(page.block()) || !page.is_live(block) {
            return Err(Trap::BadAddress);
        }
        let Some(class) = page.class else {
            self.bytes -= page.len();
            self.pages.remove(&start);
            return Ok(());
        };
        page.set_live(block, false);
        let next = self.free[class] as u64;
        // SAFETY: the block is this page's, at least a word long.
        unsafe { page.ptr_mut(offset).cast::<u64>().write_unaligned(next) };
        self.free[class] = at;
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
    fn block_len(&self, address: u64) -> Option<usize> {
        let at = usize::try_from(address).ok()?;
        let (start, block) = self.find(at)?;
        let page = self.pages.get(&start)?;
        ((at - start).is_multiple_of(page.block()) && page.is_live(block)).then(|| page.block())
    }

    /// The page holding `at` and the index of the block there.
    fn find(&self, at: usize) -> Option<(usize, usize)> {
        let (&start, page) = self.pages.range(..=at).next_back()?;
        let offset = at - start;
        (offset < page.used).then(|| (start, offset / page.block()))
    }

    /// True if the `bytes` bytes at `at` are all in one live block.
    pub(crate) fn contains(&self, at: usize, bytes: usize) -> bool {
        let Some((start, block)) = self.find(at) else {
            return false;
        };
        let Some(page) = self.pages.get(&start) else {
            return false;
        };
        let end = (block + 1) * page.block();
        page.is_live(block) && (at - start).checked_add(bytes).is_some_and(|e| e <= end)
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
    pub(crate) fn alloc_gc(&mut self, size: usize) -> Result<(usize, usize), Trap> {
        let at = usize::try_from(self.alloc(size)?).map_err(|_| Trap::BadAddress)?;
        let (start, block) = self.find(at).ok_or(Trap::BadAddress)?;
        let page = self.pages.get_mut(&start).ok_or(Trap::BadAddress)?;
        set_bit(&mut page.gc, block, true);
        Ok((at, page.block()))
    }

    /// The start of the live `gc` block that `at` points into, if it
    /// points into one: anything else, such as an address in the frame
    /// block, the data or an `rc` block, or a stale value, is none.
    pub(crate) fn gc_block(&self, at: u64) -> Option<usize> {
        let at = usize::try_from(at).ok()?;
        let (start, block) = self.find(at)?;
        let page = self.pages.get(&start)?;
        (page.is_live(block) && bit(&page.gc, block)).then(|| start + block * page.block())
    }

    /// Marks the `gc` block starting at `start`, which [`Self::gc_block`]
    /// gave; true if it wasn't marked yet.
    pub(crate) fn mark(&mut self, start: usize) -> bool {
        let Some((page_start, block)) = self.find(start) else {
            return false;
        };
        let Some(page) = self.pages.get_mut(&page_start) else {
            return false;
        };
        let new = !bit(&page.marked, block);
        set_bit(&mut page.marked, block, true);
        new
    }

    /// True if the `gc` block starting at `start` is marked.
    pub(crate) fn is_marked(&self, start: usize) -> bool {
        self.find(start)
            .and_then(|(page_start, block)| Some(bit(&self.pages.get(&page_start)?.marked, block)))
            .unwrap_or(false)
    }

    /// Frees every `gc` block not marked, handing each one's start to
    /// `freed`, and unmarks the rest; gives how many bytes the kept ones
    /// take.
    pub(crate) fn sweep(&mut self, freed: &mut impl Extend<usize>) -> usize {
        let mut kept = 0;
        self.dead.clear();
        for (&start, page) in &mut self.pages {
            let size = page.block();
            for block in 0..page.blocks() {
                if !bit(&page.gc, block) {
                    continue;
                }
                if bit(&page.marked, block) {
                    kept += size;
                    set_bit(&mut page.marked, block, false);
                } else {
                    self.dead.push(start + block * size);
                }
            }
        }
        let mut dead = std::mem::take(&mut self.dead);
        freed.extend(dead.iter().copied());
        for &at in &dead {
            let freed = self.free(at as u64);
            debug_assert!(freed.is_ok(), "a swept block is the start of a live one");
        }
        dead.clear();
        self.dead = dead;
        kept
    }

    /// How many blocks are live: what a test counts to find a leak.
    pub(crate) fn live_blocks(&self) -> usize {
        self.pages
            .values()
            .map(|p| {
                p.live
                    .iter()
                    .map(|w| w.count_ones() as usize)
                    .sum::<usize>()
            })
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
    fn a_large_block_has_a_page_of_its_own() {
        let mut heap = Heap::default();
        let a = heap.alloc(PAGE * 2).unwrap();
        assert!(heap.contains(a as usize, PAGE * 2));
        assert!(!heap.contains(a as usize, PAGE * 2 + 1));
        heap.free(a).unwrap();
        assert_eq!(heap.bytes(), 0);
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
}
