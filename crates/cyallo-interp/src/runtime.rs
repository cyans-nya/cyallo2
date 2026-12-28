//! Runtime routines: the `#[cyallo::runtime]` routines of built-in components other
//! than `core`, such as `debug::write`, which the host provides and
//! `br.call.rt` runs (Q43.2). Each is found by its path when a module is
//! loaded, as an intrinsic is, but in a table the host gives the VM, so
//! `cyallo run` and the playground can each send `debug`'s text where it
//! belongs.

use crate::Trap;
use crate::heap::Heap;

/// A routine the host provides: what [`Runtime::call`] knows it by, and
/// its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeRoutine {
    /// What the host knows the routine by, given back to
    /// [`Runtime::call`].
    pub id: u32,
    /// How many registers its parameters take.
    pub params: u32,
    /// How many registers its result takes.
    pub returns: u32,
}

/// What a host gives the VM for `br.call.rt`.
pub trait Runtime {
    /// The routine at `path`, such as `debug::write`, if the host has it.
    fn find(&self, path: &str) -> Option<RuntimeRoutine>;

    /// Runs the routine `id` [`Runtime::find`] gave on the registers
    /// `args`, writing its result's registers to `out`. What its arguments
    /// point at is read through `memory`.
    fn call(
        &mut self,
        id: u32,
        memory: &Memory<'_>,
        args: &[u64],
        out: &mut [u64],
    ) -> Result<(), Trap>;
}

/// The memory a runtime routine may read, as the code that called it sees
/// it: the frame areas in use, the module's read-only data and the heap. An address
/// is a host pointer (Q43.14); this checks it on every read, in any build,
/// as it comes from the bytecode's values.
pub struct Memory<'a> {
    frames: &'a [u8],
    data: &'a [u8],
    heap: &'a Heap,
}

impl<'a> Memory<'a> {
    /// The memory of the frame areas `frames`, the module's `data` and
    /// the `heap`.
    pub(crate) fn new(frames: &'a [u8], data: &'a [u8], heap: &'a Heap) -> Self {
        Self { frames, data, heap }
    }

    /// The `len` bytes at `address`, or [`Trap::BadAddress`] if they
    /// aren't all in the frame areas in use, all in the data or all in
    /// one live heap block. No bytes may be anywhere: an empty `Vec` has
    /// no block.
    pub fn bytes(&self, address: u64, len: u64) -> Result<&'a [u8], Trap> {
        if len == 0 {
            return Ok(&[]);
        }
        let address = usize::try_from(address).map_err(|_| Trap::BadAddress)?;
        let len = usize::try_from(len).map_err(|_| Trap::BadAddress)?;
        [self.frames, self.data]
            .into_iter()
            .find_map(|region| {
                let start = address.wrapping_sub(region.as_ptr().addr());
                region.get(start..start.checked_add(len)?)
            })
            .or_else(|| self.heap.bytes_at(address, len))
            .ok_or(Trap::BadAddress)
    }
}
