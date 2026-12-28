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
        path: "core::text::Utf8::from_bytes",
        params: VEC,
        returns: 1 + VEC,
        run: owned_utf8_from_bytes,
    },
    Intrinsic {
        path: "core::text::Utf8::from_utf16",
        params: 2,
        returns: VEC,
        run: utf8_from_utf16,
    },
    Intrinsic {
        path: "core::text::Utf8::as_utf8",
        params: 1,
        returns: 2,
        run: vec_as_text,
    },
    Intrinsic {
        path: "core::text::Utf16::from_units",
        params: VEC,
        returns: 1 + VEC,
        run: owned_utf16_from_units,
    },
    Intrinsic {
        path: "core::text::Utf16::from_utf8",
        params: 2,
        returns: VEC,
        run: utf16_from_utf8,
    },
    Intrinsic {
        path: "core::text::Utf16::as_utf16",
        params: 1,
        returns: 2,
        run: vec_as_text,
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

/// How many registers a `Vec` takes: its items' address, its length and
/// its capacity.
const VEC: u32 = cyallo_bytecode::lower::VEC_WORDS;

/// The bytes of a UTF-16 unit.
pub(crate) const UNIT: usize = size_of::<u16>();

/// The tag of `Result::Ok`, its first variant.
pub(crate) const OK: u64 = 0;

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

/// `Utf8::from_bytes(bytes: Vec(u8)) -> Result(Self, EncodingError)`: the
/// same `Vec`, or how far it is well-formed, the `Vec` given up.
fn owned_utf8_from_bytes(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let [ptr, len, _] = [args[0], args[1], args[2]];
    let valid = std::str::from_utf8(cx.bytes(ptr, len)?)
        .map(|_| ())
        .map_err(|e| e.valid_up_to());
    checked_text(cx, valid, args, out)
}

/// `Utf16::from_units(units: Vec(u16)) -> Result(Self, EncodingError)`, as
/// `Utf8::from_bytes`.
fn owned_utf16_from_units(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let mut valid = Ok(());
    let mut at = 0;
    for c in char::decode_utf16(units(cx, args[0], args[1])?) {
        match c {
            Ok(c) => at += c.len_utf16(),
            Err(_) => {
                valid = Err(at);
                break;
            }
        }
    }
    checked_text(cx, valid, args, out)
}

/// The `Vec` `args` holds as `Ok`, or `Err` of how far it was `valid`, its
/// block freed.
fn checked_text(
    cx: &mut Cx<'_>,
    valid: Result<(), usize>,
    args: &[u64],
    out: &mut [u64],
) -> Result<(), Trap> {
    match valid {
        Ok(()) => {
            out[0] = OK;
            out[1..].copy_from_slice(args);
        }
        Err(up_to) => {
            if args[2] != 0 {
                cx.heap_free(args[0])?;
            }
            out[..2].copy_from_slice(&[ERR, up_to as u64]);
        }
    }
    Ok(())
}

/// The `len` UTF-16 units at `ptr`.
fn units<'c>(
    cx: &'c Cx<'_>,
    ptr: u64,
    len: u64,
) -> Result<impl Iterator<Item = u16> + Clone + use<'c>, Trap> {
    let bytes = cx.bytes(ptr, len.checked_mul(UNIT as u64).ok_or(Trap::BadAddress)?)?;
    let (units, _) = bytes.as_chunks::<UNIT>();
    Ok(units.iter().map(|unit| u16::from_le_bytes(*unit)))
}

/// `Utf8::from_utf16(text: &utf16) -> Self`.
fn utf8_from_utf16(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let [ptr, len] = [args[0], args[1]];
    let chars = |cx: &Cx<'_>, at: &mut dyn FnMut(char)| -> Result<(), Trap> {
        for c in char::decode_utf16(units(cx, ptr, len)?) {
            // `&utf16` is always well-formed.
            at(c.map_err(|_| Trap::BadAddress)?);
        }
        Ok(())
    };
    let mut size = 0;
    chars(cx, &mut |c| size += c.len_utf8())?;
    let block = new_text(cx, size, 1, out)?;
    if let Some(block) = block {
        let mut text = std::mem::take(&mut cx.text);
        text.clear();
        chars(cx, &mut |c| text.push(c))?;
        cx.bytes_mut(block, size)?.copy_from_slice(text.as_bytes());
        cx.text = text;
    }
    Ok(())
}

/// `Utf16::from_utf8(text: &utf8) -> Self`.
fn utf16_from_utf8(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let mut text = std::mem::take(&mut cx.text);
    text.clear();
    // `&utf8` is always well-formed.
    let bytes = cx.bytes(args[0], args[1])?;
    text.push_str(std::str::from_utf8(bytes).map_err(|_| Trap::BadAddress)?);
    let len = text.encode_utf16().count();
    if let Some(block) = new_text(cx, len, UNIT, out)? {
        let (to, _) = cx.bytes_mut(block, len * UNIT)?.as_chunks_mut::<UNIT>();
        for (to, unit) in to.iter_mut().zip(text.encode_utf16()) {
            *to = unit.to_le_bytes();
        }
    }
    cx.text = text;
    Ok(())
}

/// A new `Vec` of `len` units of `unit` bytes in `out`: its block, to be
/// written, or none if it is empty.
fn new_text(
    cx: &mut Cx<'_>,
    len: usize,
    unit: usize,
    out: &mut [u64],
) -> Result<Option<u64>, Trap> {
    if len == 0 {
        out.copy_from_slice(&[cyallo_bytecode::lower::NO_BLOCK, 0, 0]);
        return Ok(None);
    }
    let block = cx.heap_resize(0, len * unit)?;
    out.copy_from_slice(&[block, len as u64, len as u64]);
    Ok(Some(block))
}

/// `Utf8::as_utf8(&self) -> &utf8`, and `Utf16`'s: the address and the
/// length of the `Vec` that is all of `self`.
fn vec_as_text(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let (words, _) = cx
        .bytes(args[0], size_of_val(out) as u64)?
        .as_chunks::<{ size_of::<u64>() }>();
    for (out, word) in out.iter_mut().zip(words) {
        *out = u64::from_le_bytes(*word);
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
