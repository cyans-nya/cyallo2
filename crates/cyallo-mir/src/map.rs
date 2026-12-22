//! Hash maps and sets in the heap of a [`Mir`](crate::Mir).
//!
//! `hashbrown` takes its allocator through `allocator-api2`'s trait, the
//! standard one's twin, so [`MapAlloc`] passes one on to the other. Its
//! `nightly` feature would use the standard trait, but features are shared
//! by the whole workspace, and other users of `hashbrown` need the twin.

use std::alloc::Layout;
use std::ptr::NonNull;

use allocator_api2::alloc::{AllocError, Allocator};
use hashbrown::DefaultHashBuilder;

use crate::mir::MirAlloc;

/// A [`MirAlloc`] as `hashbrown` takes it.
#[derive(Clone)]
pub struct MapAlloc<A>(A);

// SAFETY: every call is passed to `A`, which keeps the same contract: the
// two traits are one interface.
unsafe impl<A: MirAlloc> Allocator for MapAlloc<A> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        std::alloc::Allocator::allocate(&self.0, layout).map_err(|_| AllocError)
    }

    unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
        // SAFETY: the caller's promise is the one `A` asks for.
        unsafe { std::alloc::Allocator::deallocate(&self.0, ptr, layout) }
    }
}

/// A hash map allocated with `A`.
pub type Map<K, V, A> = hashbrown::HashMap<K, V, DefaultHashBuilder, MapAlloc<A>>;

/// A hash set allocated with `A`.
pub type Set<T, A> = hashbrown::HashSet<T, DefaultHashBuilder, MapAlloc<A>>;

/// An empty [`Map`].
pub fn map_in<K, V, A: MirAlloc>(alloc: A) -> Map<K, V, A> {
    Map::with_hasher_in(DefaultHashBuilder::default(), MapAlloc(alloc))
}

/// An empty [`Set`].
pub fn set_in<T, A: MirAlloc>(alloc: A) -> Set<T, A> {
    Set::with_hasher_in(DefaultHashBuilder::default(), MapAlloc(alloc))
}
