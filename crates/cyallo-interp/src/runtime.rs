//! Runtime routines: the `#[native]` routines of built-in components other
//! than `core`, such as `debug::write`, which the host provides and
//! `br.call.rt` runs (Q43.2). Each is found by its path when a module is
//! loaded, as an intrinsic is, but in a table the host gives the VM, so
//! `cyallo run` and the playground can each send `debug`'s text where it
//! belongs.

use crate::Trap;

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

/// The memory a runtime routine may read: the module's read-only data and
/// the frame areas in use, as the code that called it sees them.
pub struct Memory<'a> {
    bytes: &'a [u8],
}

impl<'a> Memory<'a> {
    /// The memory of `bytes`, everything the running frame may reach.
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    /// The `len` bytes at `address`, or [`Trap::BadAddress`] if any of
    /// them is outside the memory in use.
    pub fn bytes(&self, address: u64, len: u64) -> Result<&'a [u8], Trap> {
        let start = usize::try_from(address).map_err(|_| Trap::BadAddress)?;
        let len = usize::try_from(len).map_err(|_| Trap::BadAddress)?;
        let end = start.checked_add(len).ok_or(Trap::BadAddress)?;
        self.bytes.get(start..end).ok_or(Trap::BadAddress)
    }
}
