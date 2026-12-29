//! What the VM traces, with the `tracing` feature: one function for each
//! event, its target `<feature>:<what>`. Without the feature they do
//! nothing.

#[cfg(baseline_jit)]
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
#[cfg(baseline_jit)]
pub(crate) struct At<'a>(pub(crate) &'a [u8], pub(crate) u32);

#[cfg(baseline_jit)]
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
    #[cfg(baseline_jit)]
    jit_requested(function: &str) = "jit:request";
    /// A function was translated to native code.
    #[cfg(baseline_jit)]
    jit_compiled(function: &str, bytecode_bytes: usize, code_bytes: usize, micros: u128) = "jit:compile";
    /// A function couldn't be, and stays interpreted.
    #[cfg(baseline_jit)]
    jit_failed(function: &str, error: &dyn std::fmt::Display) = "jit:compile";
    /// A function is translated ahead, for `caller`'s calls.
    #[cfg(baseline_jit)]
    jit_ahead(function: &str, caller: &str) = "jit:speculate";
    /// Calls of a function now run its native code.
    #[cfg(baseline_jit)]
    jit_installed(function: &str) = "jit:install";
    /// Native code is about to run a function from its start.
    #[cfg(baseline_jit)]
    jit_enter_call(function: &str) = "jit:enter:call";
    /// Native code is about to take over a running loop, at its header
    /// (on-stack replacement).
    #[cfg(baseline_jit)]
    jit_enter_osr(function: &str, offset: u64) = "jit:enter:osr";
    /// Native code is about to go on after a return, or after an
    /// instruction the interpreter ran.
    #[cfg(baseline_jit)]
    jit_enter_resume(function: &str, offset: u64) = "jit:enter:resume";
    /// Native code left, before the instruction at `offset`.
    #[cfg(baseline_jit)]
    jit_exit(function: &str, offset: u32, at: At<'_>, reason: &str, calls: u64) = "jit:exit";
    /// The register stack or the frame block, `which`, grew, `depth` calls
    /// deep; `moved` if what it held is now elsewhere.
    stack_grew(which: &str, from_bytes: usize, to_bytes: usize, depth: usize, moved: bool) = "stack:grow";
    /// The collector started a cycle: its roots are marked next.
    gc_started(cycle: u64) = "gc:start";
    /// A slice of a cycle traced marked objects.
    gc_marked(cycle: u64, traced_bytes: usize) = "gc:mark";
    /// The collector ran a cycle.
    gc_collected(cycle: u64, kept_bytes: usize, freed_bytes: usize, reserved_bytes: usize) = "gc:collect";
}
