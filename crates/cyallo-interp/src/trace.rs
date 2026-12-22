//! What the VM traces, with the `tracing` feature: one function for each
//! event, its target `<feature>:<what>`. Without the feature they do
//! nothing.

use cyallo_bytecode::decode::instructions;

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

/// The instruction at an offset of some code, decoded only when an event is
/// written.
pub(crate) struct At<'a>(pub(crate) &'a [u8], pub(crate) u32);

impl std::fmt::Display for At<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let found = instructions(self.0)
            .map_while(Result::ok)
            .find(|insn| insn.offset == self.1 as usize);
        match found {
            Some(insn) => f.write_str(insn.op.mnemonic()),
            None => f.write_str("?"),
        }
    }
}

events! {
    /// The interpreter calls a function, `depth` calls deep.
    interp_call(function: &str, depth: usize) = "interp:call";
    /// The interpreter returns from a function.
    interp_return(function: &str, depth: usize) = "interp:return";
    /// A function has run long enough to be translated.
    jit_requested(function: &str) = "jit:request";
    /// A function was translated to native code.
    jit_compiled(function: &str, bytecode_bytes: usize, code_bytes: usize, micros: u128) = "jit:compile";
    /// A function couldn't be, and stays interpreted.
    jit_failed(function: &str, error: &dyn std::fmt::Display) = "jit:compile";
    /// A function is translated ahead, for `caller`'s calls.
    jit_ahead(function: &str, caller: &str) = "jit:speculate";
    /// Calls of a function now run its native code.
    jit_installed(function: &str) = "jit:install";
    /// Native code is about to run a function from its start.
    jit_enter_call(function: &str) = "jit:enter:call";
    /// Native code is about to take over a running loop, at its header
    /// (on-stack replacement).
    jit_enter_osr(function: &str, offset: u64) = "jit:enter:osr";
    /// Native code is about to go on after a return, or after an
    /// instruction the interpreter ran.
    jit_enter_resume(function: &str, offset: u64) = "jit:enter:resume";
    /// Native code left, before the instruction at `offset`.
    jit_exit(function: &str, offset: u32, at: At<'_>, reason: &str, calls: u64) = "jit:exit";
    /// The collector ran a cycle.
    gc_collected(cycle: u64, kept_bytes: usize) = "gc:collect";
}
