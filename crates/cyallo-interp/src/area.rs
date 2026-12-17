//! A task's frame block: the native memory its frame areas lie in, one
//! above another as the frames are (Q39.7). An address into it is a host
//! pointer, as in every tier (Q43.14), so when it grows it may move, and
//! what points into it is then shifted through the stack maps
//! ([`crate::relocate`]).

use cyallo_bytecode::AREA_ALIGN;

/// How many bytes a [`Chunk`] takes: the alignment of a frame area.
pub(crate) const CHUNK: usize = AREA_ALIGN as usize;

/// The unit a block is made of, so the block is aligned as each frame
/// area is, and what the lowering aligned in a frame is aligned in memory.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub(crate) struct Chunk(pub(crate) [u8; CHUNK]);

const _: () = assert!(align_of::<Chunk>() == CHUNK && size_of::<Chunk>() == CHUNK);

/// How a block moved when it grew: every address in `from..from + len`
/// moves by `by`, wrapping.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Moved {
    pub(crate) from: u64,
    pub(crate) len: u64,
    pub(crate) by: u64,
}

impl Moved {
    /// Where `address` is now, if it pointed into the block.
    pub(crate) fn shift(self, address: u64) -> u64 {
        if address.wrapping_sub(self.from) < self.len {
            address.wrapping_add(self.by)
        } else {
            address
        }
    }
}

/// A frame block. Its bytes are reached through raw pointers from
/// [`Vec::as_ptr`] and [`Vec::as_mut_ptr`], which make no reference to the
/// whole buffer, so pointers into it stay valid beside each other.
#[derive(Default)]
pub(crate) struct Block {
    chunks: Vec<Chunk>,
    /// True to grow in place, in room reserved for the whole limit, so
    /// that an address into the block stays good.
    in_place: bool,
}

impl Block {
    /// How many bytes it has.
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.chunks.len() * CHUNK
    }

    /// The address of its first byte.
    #[inline(always)]
    pub(crate) fn start(&self) -> usize {
        self.chunks.as_ptr().addr()
    }

    /// How far into the block `address` is, if it is in it.
    #[inline(always)]
    pub(crate) fn offset(&self, address: usize) -> Option<usize> {
        let offset = address.wrapping_sub(self.start());
        (offset < self.len()).then_some(offset)
    }

    /// A pointer to byte `offset`, to read through.
    #[inline(always)]
    pub(crate) fn ptr(&self, offset: usize) -> *const u8 {
        self.chunks.as_ptr().cast::<u8>().wrapping_add(offset)
    }

    /// A pointer to byte `offset`, to write through.
    #[inline(always)]
    pub(crate) fn ptr_mut(&mut self, offset: usize) -> *mut u8 {
        self.chunks.as_mut_ptr().cast::<u8>().wrapping_add(offset)
    }

    /// Makes it grow in place from now on: an address into it stays good
    /// while it fits the limit it first grows to.
    pub(crate) fn keep_in_place(&mut self) {
        self.in_place = true;
    }

    /// Its first `end` bytes, or all of them if it has fewer.
    pub(crate) fn bytes(&self, end: usize) -> &[u8] {
        let len = end.min(self.len());
        // SAFETY: a chunk is plain bytes with no padding, every one of
        // them initialized, and `len` is within the block.
        unsafe { std::slice::from_raw_parts(self.ptr(0), len) }
    }

    /// All its bytes, to change.
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        let len = self.len();
        // SAFETY: as for `bytes`; `&mut self` makes this the only
        // reference to them.
        unsafe { std::slice::from_raw_parts_mut(self.ptr_mut(0), len) }
    }

    /// Makes it at least `bytes` long, doubling it or more, up to `limit`
    /// (at least `bytes`); says how it moved, if it had bytes that did.
    /// It is copied to a new block, as Go copies a goroutine's stack, so a
    /// block that grows always moves and the stack maps are always used.
    #[cold]
    #[inline(never)]
    pub(crate) fn grow(&mut self, bytes: usize, limit: usize) -> Option<Moved> {
        let (from, len) = (self.start(), self.len());
        let chunks = bytes
            .max(len.saturating_mul(2))
            .min(limit.max(bytes))
            .div_ceil(CHUNK);
        if self.in_place {
            if self.chunks.capacity() == 0 {
                self.chunks.reserve_exact(limit.max(bytes).div_ceil(CHUNK));
            }
            if chunks <= self.chunks.capacity() {
                self.chunks.resize(chunks, Chunk([0; CHUNK]));
                return None;
            }
        }
        let mut bigger = Vec::with_capacity(chunks);
        bigger.extend_from_slice(&self.chunks);
        bigger.resize(chunks, Chunk([0; CHUNK]));
        self.chunks = bigger;
        let by = (self.start() as u64).wrapping_sub(from as u64);
        (len > 0 && by != 0).then_some(Moved {
            from: from as u64,
            len: len as u64,
            by,
        })
    }
}
