//! `core::Int`, an integer of any size, as the VM keeps it (Q44.3, Q44.7).
//!
//! An `Int` is one register, tagged. An odd word is a small integer, 63
//! bits shifted left once, so ordinary numbers never allocate. An even one
//! points to an `rc` block on the heap holding a bigger one: its length in
//! bytes, then its bytes, little-endian two's complement. An `Int` is
//! immutable: every operation makes a new one, and copying one counts one
//! more owner of its block. The arithmetic is `dashu`'s.
//!
//! The intrinsics here are `core::int`'s natives. Each operator consumes
//! its operands, as `Add::add(self, rhs)` takes them, so it counts one
//! owner fewer of each once it has read them.

use dashu_int::IBig;

use crate::Trap;
use crate::cx::{Cx, RC_HEADER};
use crate::runtime::Memory;

/// The tag bit: set for a small integer.
const SMALL: u64 = 1;

/// How many bytes a big integer's length takes before its bytes.
const LENGTH: u64 = size_of::<u64>() as u64;

/// What a register holding `Ordering` holds for each variant, in order.
const LESS: u64 = 0;
const EQUAL: u64 = 1;
const GREATER: u64 = 2;

/// True if `value` points to a big integer's block rather than holding a
/// small one.
pub(crate) fn is_big(value: u64) -> bool {
    value & SMALL == 0 && value != 0
}

/// `n` as a small integer's register, if it fits in 63 bits.
pub(crate) fn small(n: i64) -> Option<u64> {
    let shifted = n.checked_shl(1)?;
    ((shifted >> 1) == n).then_some(shifted as u64 | SMALL)
}

/// The integer a register holds, reading a big one's block through `read`.
fn decode(value: u64, read: impl Fn(u64, u64) -> Result<Vec<u8>, Trap>) -> Result<IBig, Trap> {
    if !is_big(value) {
        return Ok(IBig::from((value as i64) >> 1));
    }
    let len = u64::from_le_bytes(
        read(value, LENGTH)?
            .try_into()
            .map_err(|_| Trap::BadAddress)?,
    );
    Ok(IBig::from_le_bytes(&read(value + LENGTH, len)?))
}

/// The integer `value` holds, read through a running VM's memory.
pub(crate) fn read(cx: &Cx<'_>, value: u64) -> Result<IBig, Trap> {
    decode(value, |at, len| cx.bytes(at, len).map(<[u8]>::to_vec))
}

/// The integer `value` holds, read through `memory`: how a host reads an
/// `Int` a call gave back.
pub fn int_value(memory: &Memory<'_>, value: u64) -> Option<IBig> {
    decode(value, |at, len| memory.bytes(at, len).map(<[u8]>::to_vec)).ok()
}

/// A register holding `n`: small if it fits, otherwise a new block on the
/// heap, with one owner.
pub(crate) fn make(cx: &mut Cx<'_>, n: &IBig) -> Result<u64, Trap> {
    if let Some(value) = i64::try_from(n).ok().and_then(small) {
        return Ok(value);
    }
    let bytes = n.to_le_bytes();
    let len = bytes.len() as u64;
    let size = usize::try_from(RC_HEADER + LENGTH + len).map_err(|_| Trap::OutOfMemory)?;
    let block = cx.heap_resize(0, size)?;
    let value = block + RC_HEADER;
    cx.bytes_mut(block, size_of::<u64>())?
        .copy_from_slice(&1u64.to_le_bytes());
    cx.bytes_mut(value, size_of::<u64>())?
        .copy_from_slice(&len.to_le_bytes());
    cx.bytes_mut(value + LENGTH, bytes.len())?
        .copy_from_slice(&bytes);
    Ok(value)
}

/// True if `value` is a big integer whose owners are counted: one on the
/// heap. A literal's block in the read-only data lives as long as the
/// module, and nothing counts its owners.
fn counted(cx: &Cx<'_>, value: u64) -> bool {
    is_big(value) && !cx.in_data(value as usize, LENGTH as usize)
}

/// Counts one more owner of `value`, if it is a big integer on the heap.
pub(crate) fn retain(cx: &mut Cx<'_>, value: u64) -> Result<(), Trap> {
    if counted(cx, value) {
        cx.retain(value)?;
    }
    Ok(())
}

/// Counts one owner fewer of `value`, if it is a big integer on the heap,
/// freeing its block once none is left.
pub(crate) fn release(cx: &mut Cx<'_>, value: u64) -> Result<(), Trap> {
    if counted(cx, value) && cx.release(value)? {
        cx.heap_free(value - RC_HEADER)?;
    }
    Ok(())
}

/// Reads and gives up an operand: its value, with one owner fewer.
fn take(cx: &mut Cx<'_>, value: u64) -> Result<IBig, Trap> {
    let n = read(cx, value)?;
    release(cx, value)?;
    Ok(n)
}

/// The `Int` `&self` points to, read without giving it up.
fn behind(cx: &Cx<'_>, pointer: u64) -> Result<IBig, Trap> {
    let bytes = cx.bytes(pointer, LENGTH)?;
    let value = u64::from_le_bytes(bytes.try_into().map_err(|_| Trap::BadAddress)?);
    read(cx, value)
}

/// What an operator on two `Int`s computes.
type Binary = fn(IBig, IBig) -> Result<IBig, Trap>;

/// Runs `f` on the two operands `args` holds, giving them up, and puts
/// the new `Int` in `out`.
fn binary(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64], f: Binary) -> Result<(), Trap> {
    let a = take(cx, args[0])?;
    let b = take(cx, args[1])?;
    out[0] = make(cx, &f(a, b)?)?;
    Ok(())
}

pub(crate) fn add(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| Ok(a + b))
}

pub(crate) fn sub(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| Ok(a - b))
}

pub(crate) fn mul(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| Ok(a * b))
}

/// Division rounds toward zero, as Rust's does.
pub(crate) fn div(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| {
        if b.is_zero() {
            return Err(Trap::DivideByZero);
        }
        Ok(a / b)
    })
}

/// The remainder has the sign of the dividend, as Rust's does.
pub(crate) fn rem(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| {
        if b.is_zero() {
            return Err(Trap::DivideByZero);
        }
        Ok(a % b)
    })
}

pub(crate) fn bit_and(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| Ok(a & b))
}

pub(crate) fn bit_or(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| Ok(a | b))
}

pub(crate) fn bit_xor(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| Ok(a ^ b))
}

/// How far an `Int` may be shifted: a shift is as large as a value the
/// heap could hold, or traps.
fn shift_amount(b: &IBig) -> Result<usize, Trap> {
    usize::try_from(b).map_err(|_| Trap::ShiftOverflow)
}

/// `a << b`. A shift past what the heap holds traps before it is made.
pub(crate) fn shl(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let a = take(cx, args[0])?;
    let by = shift_amount(&take(cx, args[1])?)?;
    if !a.is_zero() && by > cx.heap.room().saturating_mul(u8::BITS as usize) {
        return Err(Trap::OutOfMemory);
    }
    out[0] = make(cx, &(a << by))?;
    Ok(())
}

/// `a >> b`, rounding toward negative infinity, as Rust's does.
pub(crate) fn shr(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    binary(cx, args, out, |a, b| Ok(a >> shift_amount(&b)?))
}

pub(crate) fn neg(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let a = take(cx, args[0])?;
    out[0] = make(cx, &-a)?;
    Ok(())
}

/// `!a`, which for an integer of any size is `-a - 1`.
pub(crate) fn not(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let a = take(cx, args[0])?;
    out[0] = make(cx, &(-a - IBig::ONE))?;
    Ok(())
}

/// `-1`, `0` or `1` as `a` is below, equal to or above `b`, giving both up.
pub(crate) fn compare(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let a = take(cx, args[0])?;
    let b = take(cx, args[1])?;
    out[0] = a.cmp(&b) as i64 as u64;
    Ok(())
}

/// `PartialEq::eq(&self, &other)`.
pub(crate) fn eq(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    out[0] = u64::from(behind(cx, args[0])? == behind(cx, args[1])?);
    Ok(())
}

/// `Ord::cmp(&self, &other)`, as an `Ordering`.
pub(crate) fn cmp(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    out[0] = match behind(cx, args[0])?.cmp(&behind(cx, args[1])?) {
        std::cmp::Ordering::Less => LESS,
        std::cmp::Ordering::Equal => EQUAL,
        std::cmp::Ordering::Greater => GREATER,
    };
    Ok(())
}

/// `Drop::drop(&mut self)`: one owner fewer of what `self` holds.
pub(crate) fn drop(cx: &mut Cx<'_>, args: &[u64], _: &mut [u64]) -> Result<(), Trap> {
    let bytes = cx.bytes(args[0], LENGTH)?;
    let value = u64::from_le_bytes(bytes.try_into().map_err(|_| Trap::BadAddress)?);
    release(cx, value)
}

/// An `Int` from the `len` bytes at `pointer`, little-endian two's
/// complement: a literal too large for a register, kept in the data.
pub(crate) fn from_bytes(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let n = IBig::from_le_bytes(cx.bytes(args[0], args[1])?);
    out[0] = make(cx, &n)?;
    Ok(())
}

/// The low 64 bits of an `Int`'s two's complement, giving it up: what
/// `as` keeps converting it to a fixed-width type.
pub(crate) fn low_bits(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    let a = take(cx, args[0])?;
    let mut bytes = [if a < IBig::ZERO { u8::MAX } else { 0 }; size_of::<u64>()];
    let le = a.to_le_bytes();
    let kept = le.len().min(bytes.len());
    bytes[..kept].copy_from_slice(&le[..kept]);
    out[0] = u64::from_le_bytes(bytes);
    Ok(())
}

/// An `Int` from a signed 64-bit integer.
pub(crate) fn from_i64(cx: &mut Cx<'_>, args: &[u64], out: &mut [u64]) -> Result<(), Trap> {
    out[0] = make(cx, &IBig::from(args[0] as i64))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_integers_are_tagged() {
        assert_eq!(small(0), Some(1));
        assert_eq!(small(-1), Some(u64::MAX));
        assert_eq!(small(1 << 62), None);
        assert_eq!(small(-(1 << 62)), Some(1 << 63 | 1));
        assert!(!is_big(small(5).unwrap()));
    }
}
