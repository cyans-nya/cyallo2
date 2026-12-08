//! `core::Int` while checking (Q44.3, Q44.7): an integer literal nothing
//! types is an `Int` then, and its operators call `core::int`'s
//! intrinsics through stubs lowering makes itself ([`super::Helper`]).
//!
//! An `Int` is one register: a small integer, odd, or a pointer to an
//! `rc` block holding a bigger one. A literal too large for a register is
//! such a block in the module's read-only data, which counting owners
//! leaves alone. Each intrinsic takes its operands as `Add::add(self, rhs)`
//! does, giving them up, so an operand MIR copies rather than moves counts
//! one more owner first.

use cyallo_hir::hir::{BinaryOp, UnaryOp};
use cyallo_mir::mir::Operand;
use dashu_int::IBig;

use super::Unlowered;
use super::body::BodyLowerer;
use super::layout::Scalar;
use super::ops::{strip_suffix, wrap_op};
use super::place::Regs;
use super::unlowered::Built;
use super::{Helper, IntrinsicStub};
use crate::encode::Arg;
use crate::op::Op;

/// An intrinsic taking two `Int`s and giving one.
const fn binary(path: &'static str) -> IntrinsicStub {
    IntrinsicStub {
        path,
        params: 2,
        returns: 1,
        host: false,
    }
}

/// An intrinsic taking one register and giving one.
const fn unary(path: &'static str) -> IntrinsicStub {
    IntrinsicStub {
        path,
        params: 1,
        returns: 1,
        host: false,
    }
}

/// `-1`, `0` or `1` as the first `Int` is below, equal to or above the
/// second.
const COMPARE: IntrinsicStub = binary("core::int::compare");

/// The low 64 bits of an `Int`'s two's complement.
const LOW_BITS: IntrinsicStub = unary("core::int::low_bits");

/// An `Int`'s block in the read-only data: no owners counted, its length
/// in bytes, then its bytes.
const HEADER_WORDS: usize = 3;

/// How a block's start is aligned: as the heap aligns one.
const BLOCK_ALIGN: usize = 16;

/// The bytes before an `rc` value's own: its two counts.
const RC_HEADER: u64 = 2 * size_of::<u64>() as u64;

/// A small integer's tag bit.
const SMALL: u64 = 1;

impl BodyLowerer<'_, '_> {
    /// Calls `helper` on `args`, each an `Int` or a fixed-width integer as
    /// `like` lays it out, in a window at the start of the region; gives
    /// the window, where its result is.
    pub(super) fn int_call(
        &mut self,
        helper: IntrinsicStub,
        args: &[(&Operand, Scalar)],
    ) -> Result<u32, Unlowered> {
        let function = self.driver.helper(Helper::Intrinsic(helper))?;
        let window = self.region;
        let width = helper.returns + helper.params;
        self.region_size = self.region_size.max(width);
        self.scratch = width;
        self.call_area.clear();
        for (i, &(arg, scalar)) in (0u32..).zip(args) {
            let regs = Regs {
                first: window + helper.returns + i,
                scalars: self.types.layouts.list(&[scalar]),
            };
            self.assign(&regs, arg)?;
        }
        self.asm
            .emit(Op::BrCall, &[Arg::Func(function), Arg::Reg(window)]);
        self.mark_call();
        self.scratch = helper.returns;
        Ok(window)
    }

    /// `dest = left op right` on two `Int`s.
    pub(super) fn int_binary(
        &mut self,
        dest: &Regs,
        op: BinaryOp,
        left: &Operand,
        right: &Operand,
    ) -> Result<(), Unlowered> {
        use BinaryOp as B;
        let helper = match op {
            B::Add => binary("core::int::Int::add"),
            B::Sub => binary("core::int::Int::sub"),
            B::Mul => binary("core::int::Int::mul"),
            B::Div => binary("core::int::Int::div"),
            B::Rem => binary("core::int::Int::rem"),
            B::BitAnd => binary("core::int::bit_and"),
            B::BitOr => binary("core::int::bit_or"),
            B::BitXor => binary("core::int::bit_xor"),
            B::Shl => binary("core::int::shl"),
            B::Shr => binary("core::int::shr"),
            B::Eq | B::Ne | B::Lt | B::Le | B::Gt | B::Ge => COMPARE,
            B::And | B::Or => return Err(Unlowered::Rvalue(Built::IntOperator)),
        };
        let window = self.int_call(helper, &[(left, Scalar::Int), (right, Scalar::Int)])?;
        if helper == COMPARE {
            // The order, against zero, says the answer.
            let zero = self.scratch(1);
            self.asm.load(zero, 0);
            return self.emit_binary(dest.first, op, Scalar::I64, window, zero);
        }
        self.copy(dest.first, window, 1);
        Ok(())
    }

    /// `dest = op operand` on an `Int`.
    pub(super) fn int_unary(
        &mut self,
        dest: &Regs,
        op: UnaryOp,
        operand: &Operand,
    ) -> Result<(), Unlowered> {
        let helper = match op {
            UnaryOp::Neg => unary("core::int::Int::neg"),
            UnaryOp::Not => unary("core::int::not"),
            _ => return Err(Unlowered::Rvalue(Built::IntOperator)),
        };
        let window = self.int_call(helper, &[(operand, Scalar::Int)])?;
        self.copy(dest.first, window, 1);
        Ok(())
    }

    /// `dest = operand as T` from an `Int`: its low bits, cut to `T`, as
    /// `as` cuts a wider integer.
    pub(super) fn int_cast(&mut self, dest: &Regs, operand: &Operand) -> Result<(), Unlowered> {
        let to = dest.scalar().ok_or(Unlowered::Cast)?;
        let window = self.int_call(LOW_BITS, &[(operand, Scalar::Int)])?;
        let op = match to {
            Scalar::F32 => Some(Op::ConvI64F32),
            Scalar::F64 => Some(Op::ConvI64F64),
            _ => wrap_op(to),
        };
        match op {
            Some(op) => self.asm.emit(op, &[Arg::Reg(dest.first), Arg::Reg(window)]),
            None => self.copy(dest.first, window, 1),
        }
        Ok(())
    }

    /// Puts the `Int` `value` in register `dst`: a small one in the
    /// register, a larger one as a block in the read-only data.
    pub(super) fn int_constant(&mut self, dst: u32, value: &IBig) {
        if let Some(small) = small(value) {
            self.asm.load(dst, small);
            return;
        }
        let bytes = value.to_le_bytes();
        let mut block = vec![0u8; HEADER_WORDS * size_of::<u64>()];
        let len = (bytes.len() as u64).to_le_bytes();
        block[RC_HEADER as usize..].copy_from_slice(&len);
        block.extend_from_slice(&bytes);
        let at = self.driver.intern(&block, BLOCK_ALIGN) + RC_HEADER;
        self.asm
            .emit(Op::AddrData, &[Arg::Reg(dst), Arg::Imm(at as i64)]);
    }

    /// Counts one more owner of each `Int` in `regs`, copied rather than
    /// moved there.
    pub(super) fn retain_ints(&mut self, regs: &Regs) {
        for (i, scalar) in (0u32..).zip(regs.scalars.iter()) {
            if *scalar == Scalar::Int {
                self.asm.emit(Op::IntRetain, &[Arg::Reg(regs.first + i)]);
            }
        }
    }
}

/// `value` as a small integer's register, if it fits in 63 bits.
fn small(value: &IBig) -> Option<u64> {
    let n = i64::try_from(value).ok()?;
    let shifted = n.checked_shl(1)?;
    ((shifted >> 1) == n).then_some(shifted as u64 | SMALL)
}

/// The value of an integer literal of any size, as written: digits in
/// base 2, 8, 10 or 16, with `_` between them, a `-` before when negated,
/// and no type after.
pub(super) fn parse(text: &str) -> Option<IBig> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let digits = strip_suffix(text).replace('_', "");
    let (radix, digits) = [("0x", 16), ("0o", 8), ("0b", 2)]
        .into_iter()
        .find_map(|(prefix, radix)| digits.strip_prefix(prefix).map(|d| (radix, d.to_owned())))
        .unwrap_or((10, digits));
    let value = IBig::from_str_radix(&digits, radix).ok()?;
    Some(if negative { -value } else { value })
}
