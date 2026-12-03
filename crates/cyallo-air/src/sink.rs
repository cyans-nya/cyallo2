//! Small adapters for output sinks: places that take items as
//! `&mut impl Extend<T>` (`docs/code_quality_enforcements.md`, "Allocation
//! and generic outputs").

/// Turns each item with `f` before handing it to `inner`, so a producer of
/// `T` can feed a collection of `U` without a list in between.
pub(crate) struct Map<'a, C, F> {
    inner: &'a mut C,
    f: F,
}

impl<'a, C, F> Map<'a, C, F> {
    /// Feeds `inner`, turning each item with `f`.
    pub(crate) fn new(inner: &'a mut C, f: F) -> Self {
        Self { inner, f }
    }
}

impl<T, U, C: Extend<U>, F: FnMut(T) -> U> Extend<T> for Map<'_, C, F> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, items: I) {
        self.inner.extend(items.into_iter().map(&mut self.f));
    }
}
