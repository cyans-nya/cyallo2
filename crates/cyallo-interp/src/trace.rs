//! What the VM traces, with the `tracing` feature: one function for each
//! event, its target `<feature>:<what>`. Without the feature they do
//! nothing.

/// Declares the events, each an event at `TRACE` with its arguments as
/// fields.
macro_rules! events {
    ($($(#[$doc:meta])* $name:ident($($arg:ident: $ty:ty),*) = $target:literal;)*) => {$(
        $(#[$doc])*
        #[inline(always)]
        pub(crate) fn $name($($arg: $ty),*) {
            #[cfg(feature = "tracing")]
            tracing::trace!(target: $target, $($arg = %$arg),*);
            #[cfg(not(feature = "tracing"))]
            let _ = ($($arg,)*);
        }
    )*};
}

events! {
    /// A function was translated to native code.
    jit_compiled(function: &str, bytecode_bytes: usize, code_bytes: usize) = "jit:compile";
    /// A function couldn't be, and stays interpreted.
    jit_failed(function: &str, error: &dyn std::fmt::Display) = "jit:compile";
    /// A function is left interpreted, as native code wouldn't pay.
    jit_skipped(function: &str) = "jit:compile";
    /// Native code is about to run.
    jit_enter(function: &str) = "jit:enter";
    /// Native code left, before the instruction at `offset`.
    jit_exit(function: &str, offset: u32, reason: &str) = "jit:exit";
    /// The collector ran a cycle.
    gc_collected(cycle: u64, kept_bytes: usize) = "gc:collect";
}
