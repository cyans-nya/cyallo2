//! Intrinsics: the routines the VM itself provides, the `#[cyallo::runtime]`
//! routines of `core` (Q43.2). Each is found by its path when a module is
//! loaded, and a stub function runs it with `br.call.intr`.
//!
//! An intrinsic is pure: it reads its parameters and the byte memory, and
//! writes its results and, through a `&mut` parameter, the byte memory.

use std::fmt::Write as _;

use crate::Trap;
use crate::bigint;
use crate::cx::Cx;

/// The most registers an intrinsic takes or gives.
pub(crate) const MAX_REGISTERS: usize = 4;

/// What an intrinsic does to its parameters' registers, giving its
/// results'.
type Run = fn(&mut Cx<'_>, &[u64], &mut [u64]) -> Result<(), Trap>;

/// One intrinsic: where it is found, its frame, and what it does.
pub(crate) struct Intrinsic {
    /// The routine's path in `core`, with the type an `impl` is for.
    pub(crate) path: &'static str,
    /// How many registers its parameters take.
    pub(crate) params: u32,
    /// How many registers its result takes.
    pub(crate) returns: u32,
    pub(crate) run: Run,
}

/// Every intrinsic, by path.
pub(crate) const INTRINSICS: &[Intrinsic] = &[
    Intrinsic {
        path: "core::utf8::utf8::from_bytes",
        params: 2,
        returns: 3,
        run: utf8_from_bytes,
    },
    Intrinsic {
        path: "core::fmt::format_f64",
        params: 2,
        returns: 1,
        run: format_f64,
    },
    Intrinsic {
        path: "core::fmt::format_f32",
        params: 2,
        returns: 1,
        run: format_f32,
    },
    // `core::Int` (Q44.7): its natives, then what lowering calls for an
    // integer literal nothing types while checking.
    Intrinsic {
        path: "core::int::Int::add",
        params: 2,
        returns: 1,
        run: bigint::add,
    },
    Intrinsic {
        path: "core::int::Int::sub",
        params: 2,
        returns: 1,
        run: bigint::sub,
    },
    Intrinsic {
        path: "core::int::Int::mul",
        params: 2,
        returns: 1,
        run: bigint::mul,
    },
    Intrinsic {
        path: "core::int::Int::div",
        params: 2,
        returns: 1,
        run: bigint::div,
    },
    Intrinsic {
        path: "core::int::Int::rem",
        params: 2,
        returns: 1,
        run: bigint::rem,
    },
    Intrinsic {
        path: "core::int::Int::neg",
        params: 1,
        returns: 1,
        run: bigint::neg,
    },
    Intrinsic {
        path: "core::int::Int::eq",
        params: 2,
        returns: 1,
        run: bigint::eq,
    },
    Intrinsic {
        path: "core::int::Int::cmp",
        params: 2,
        returns: 1,
        run: bigint::cmp,
    },
    Intrinsic {
        path: "core::int::Int::drop",
        params: 1,
        returns: 0,
        run: bigint::drop,
    },
    Intrinsic {
        path: "core::int::bit_and",
        params: 2,
        returns: 1,
        run: bigint::bit_and,
    },
    Intrinsic {
        path: "core::int::bit_or",
        params: 2,
        returns: 1,
        run: bigint::bit_or,
    },
    Intrinsic {
        path: "core::int::bit_xor",
        params: 2,
        returns: 1,
        run: bigint::bit_xor,
    },
    Intrinsic {
        path: "core::int::shl",
        params: 2,
        returns: 1,
        run: bigint::shl,
    },
    Intrinsic {
        path: "core::int::shr",
        params: 2,
        returns: 1,
        run: bigint::shr,
    },
    Intrinsic {
        path: "core::int::not",
        params: 1,
        returns: 1,
        run: bigint::not,
    },
    Intrinsic {
        path: "core::int::compare",
        params: 2,
        returns: 1,
        run: bigint::compare,
    },
    Intrinsic {
        path: "core::int::from_bytes",
        params: 2,
        returns: 1,
        run: bigint::from_bytes,
    },
    Intrinsic {
        path: "core::int::low_bits",
        params: 1,
        returns: 1,
        run: bigint::low_bits,
    },
    Intrinsic {
        path: "core::int::from_i64",
        params: 1,
        returns: 1,
        run: bigint::from_i64,
    },
];

/// The intrinsic at `path`, if the VM has one.
pub(crate) fn find(path: &str) -> Option<&'static Intrinsic> {
    INTRINSICS.iter().find(|i| i.path == path)
}

/// The tag of `Result::Ok`, its first variant.
const OK: u64 = 0;

/// The tag of `Result::Err`, its second variant.
const ERR: u64 = 1;

/// `utf8::from_bytes(bytes: &[]u8) -> Result(&utf8, EncodingError)`:
/// the same address and length if the bytes are well-formed UTF-8, or how
/// far they are.
fn utf8_from_bytes(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let [ptr, len] = [args[0], args[1]];
    match std::str::from_utf8(cx.bytes(ptr, len)?) {
        Ok(_) => out[..3].copy_from_slice(&[OK, ptr, len]),
        Err(e) => out[..2].copy_from_slice(&[ERR, e.valid_up_to() as u64]),
    }
    Ok(())
}

/// `format_f64(value: f64, buf: &mut [N]u8) -> usize`: writes the value
/// as Rust's `Display` does, the shortest digits that read back to it, and
/// gives how many bytes.
fn format_f64(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    write_float(cx, args[1], f64::from_bits(args[0]), out)
}

/// `format_f32(value: f32, buf: &mut [N]u8) -> usize`, as `format_f64`.
fn format_f32(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    // An `f32` is kept in a register's low 32 bits.
    let bits = u32::try_from(args[0] & u64::from(u32::MAX)).unwrap_or(0);
    write_float(cx, args[1], f32::from_bits(bits), out)
}

/// The most bytes a float's `Display` text takes: an `f64`'s smallest
/// subnormal is `0.` then 323 zeros and `5`, and a sign may come first.
pub(crate) const FLOAT_TEXT: usize = 328;

/// A float's text, built on the stack.
struct FloatText {
    bytes: [u8; FLOAT_TEXT],
    len: usize,
}

impl std::fmt::Write for FloatText {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len + s.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(std::fmt::Error)?
            .copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Writes `value`'s `Display` text at `buf`, and its length to `out[0]`.
fn write_float(
    cx: &mut Cx<'_>,
    buf: u64,
    value: impl std::fmt::Display,
    out: &mut [u64],
) -> Result<(), Trap> {
    let mut text = FloatText {
        bytes: [0; FLOAT_TEXT],
        len: 0,
    };
    // Every float's text fits, so this never fails.
    let _ = write!(text, "{value}");
    let len = text.len;
    cx.bytes_mut(buf, len)?.copy_from_slice(&text.bytes[..len]);
    out[0] = len as u64;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::{FLOAT_TEXT, FloatText};

    #[test]
    fn the_longest_floats_fit() {
        for value in [
            f64::MIN_POSITIVE * f64::EPSILON,
            -f64::MIN_POSITIVE * f64::EPSILON,
            f64::MIN,
        ] {
            let mut text = FloatText {
                bytes: [0; FLOAT_TEXT],
                len: 0,
            };
            assert!(write!(text, "{value}").is_ok(), "{value}");
        }
    }
}
