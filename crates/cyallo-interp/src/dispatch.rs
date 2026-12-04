//! Dispatch: getting from one instruction to the next (Q39.6).
//!
//! Three backends share the handlers of [`crate::exec`]. The build script
//! names one in the `dispatch` cfg: the one a feature asks for, or else
//! `become`, in every build.
//!
//! - **`match`** (`dispatch-match`): a loop with one `match` per operand
//!   width.
//!   It runs on any target, one without tail calls included, but every
//!   instruction goes through the loop's shared jumps.
//! - **`dispatch-tail`**: a table of handlers, one function per opcode and
//!   width, each ending in a call of the next instruction's handler, as
//!   V8's Ignition does. The hot state travels as the handlers' three
//!   arguments, so it stays in machine registers, and every handler has
//!   its own indirect jump, which the branch predictor tells apart. It
//!   relies on LLVM turning each final call into a jump, which an
//!   optimized build on x86-64 and ARM64 does but nothing guarantees; a
//!   build without optimizations would grow the native stack on every
//!   instruction, so the build script refuses it.
//! - **`dispatch-become`**: the same table, with `become`, which
//!   guarantees the jump, in debug builds too, and on WebAssembly with the
//!   tail-call proposal. It needs nightly Rust, which the project pins.
//!   The default.
//!
//! The `dispatch` example times them.

#[cfg(dispatch = "loop")]
pub(crate) use looped::run;
#[cfg(not(dispatch = "loop"))]
pub(crate) use table::run;

/// The `match` loop.
#[cfg(dispatch = "loop")]
mod looped {
    use cyallo_bytecode::encode::Width;
    use cyallo_bytecode::op::{WIDE16, WIDE32};

    use crate::Trap;
    use crate::cx::{Cx, Fp, Ip, Step};
    use crate::exec::{byte, exec, opcode};

    const NARROW: usize = Width::Narrow as usize;
    const WIDE_16: usize = Width::Wide16 as usize;
    const WIDE_32: usize = Width::Wide32 as usize;

    /// Runs from the instruction at `ip` until the outermost function
    /// returns or a trap.
    pub(crate) fn run(cx: &mut Cx<'_>, mut ip: Ip, mut fp: Fp) -> Result<(), Trap> {
        loop {
            let step = match byte(cx, ip, 0) {
                WIDE16 => exec::<WIDE_16>(opcode(byte(cx, ip, 1)), cx, ip.wrapping_add(2), fp),
                WIDE32 => exec::<WIDE_32>(opcode(byte(cx, ip, 1)), cx, ip.wrapping_add(2), fp),
                op => exec::<NARROW>(opcode(op), cx, ip.wrapping_add(1), fp),
            };
            match step {
                Step::Go(next, frame) => (ip, fp) = (next, frame),
                Step::Done(result) => return result,
            }
        }
    }
}

/// The handler table, for both tail-call backends.
#[cfg(not(dispatch = "loop"))]
mod table {
    use cyallo_bytecode::Op;
    use cyallo_bytecode::encode::Width;
    use cyallo_bytecode::op::{WIDE16, WIDE32};

    use crate::Trap;
    use crate::cx::{Cx, Fp, Ip, Step};
    use crate::exec::{byte, exec, opcode};

    /// A handler: one opcode at one width, or a width prefix.
    type Handler = fn(&mut Cx<'_>, Ip, Fp) -> Result<(), Trap>;

    /// How many entries a table has: one per byte value.
    const ENTRIES: usize = 1 << u8::BITS;

    /// `become f(args)`: a guaranteed tail call. Declared apart from the
    /// other `tail!`, since `become` is rejected wherever the feature is
    /// off, even in code `cfg` removes.
    #[cfg(dispatch = "become")]
    macro_rules! tail {
        ($handler:ident($($arg:expr),*)) => {
            become $handler($($arg),*)
        };
    }

    /// `return f(args)`, which LLVM makes a jump in an optimized build.
    #[cfg(dispatch = "tail")]
    macro_rules! tail {
        ($handler:ident($($arg:expr),*)) => {
            return $handler($($arg),*)
        };
    }

    /// Runs from the instruction at `ip` until the outermost function
    /// returns or a trap.
    pub(crate) fn run(cx: &mut Cx<'_>, ip: Ip, fp: Fp) -> Result<(), Trap> {
        let handler = NARROW[usize::from(byte(cx, ip, 0))];
        handler(cx, ip.wrapping_add(1), fp)
    }

    /// Opcode `OP` at operand width `W`, then the next instruction's
    /// handler.
    fn handler<const W: usize, const OP: u8>(cx: &mut Cx<'_>, ip: Ip, fp: Fp) -> Result<(), Trap> {
        match exec::<W>(opcode(OP), cx, ip, fp) {
            Step::Go(next, frame) => {
                let handler = NARROW[usize::from(byte(cx, next, 0))];
                tail!(handler(cx, next.wrapping_add(1), frame))
            }
            Step::Done(result) => result,
        }
    }

    /// A width prefix: the opcode after it, through the table of width
    /// `W`, as V8's `Wide` re-dispatches.
    fn prefix<const W: usize>(cx: &mut Cx<'_>, ip: Ip, fp: Fp) -> Result<(), Trap> {
        let table = if W == Width::Wide16 as usize {
            &WIDE_16
        } else {
            &WIDE_32
        };
        let handler = table[usize::from(byte(cx, ip, 0))];
        tail!(handler(cx, ip.wrapping_add(1), fp))
    }

    /// A byte no verified code has where an opcode goes.
    fn invalid(_: &mut Cx<'_>, _: Ip, _: Fp) -> Result<(), Trap> {
        unreachable!("the verifier accepts only opcodes")
    }

    /// Declares [`handlers`] from the opcode list.
    macro_rules! handler_table {
        ($($name:ident)*) => {
            /// The handlers of every opcode at width `W`, by opcode.
            const fn handlers<const W: usize>() -> [Handler; ENTRIES] {
                let mut table: [Handler; ENTRIES] = [invalid; ENTRIES];
                $( table[Op::$name as usize] = handler::<W, { Op::$name as u8 }>; )*
                table
            }
        };
    }
    cyallo_bytecode::with_opcodes!(handler_table);

    /// Narrow opcodes, and the two prefixes.
    static NARROW: [Handler; ENTRIES] = {
        let mut table = handlers::<{ Width::Narrow as usize }>();
        table[WIDE16 as usize] = prefix::<{ Width::Wide16 as usize }>;
        table[WIDE32 as usize] = prefix::<{ Width::Wide32 as usize }>;
        table
    };
    /// Opcodes after `wide16`.
    static WIDE_16: [Handler; ENTRIES] = handlers::<{ Width::Wide16 as usize }>();
    /// Opcodes after `wide32`.
    static WIDE_32: [Handler; ENTRIES] = handlers::<{ Width::Wide32 as usize }>();
}
