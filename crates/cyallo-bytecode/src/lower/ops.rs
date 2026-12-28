//! Choosing instructions, and reading literals.

use cyallo_air::int_range::IntRange;
use cyallo_air::types::Value;
use cyallo_hir::hir::{BinaryOp, LitKind, UnaryOp};
use cyallo_lexer::number::{IntLiteral, split_suffix};
use cyallo_lexer::value::char_value;

use super::layout::Scalar;
use crate::encode::{Arg, Assembler};
use crate::interval::Interval;
use crate::op::Op;

/// Emits `dst = a op b` on `scalar`; `None` if no instruction does it.
fn emit_op(
    asm: &mut Assembler,
    dst: u32,
    op: BinaryOp,
    scalar: Scalar,
    a: u32,
    b: u32,
) -> Option<()> {
    let (op, swap) = binary_op(op, scalar)?;
    let (x, y) = if swap { (b, a) } else { (a, b) };
    asm.emit(op, &[Arg::Reg(dst), Arg::Reg(x), Arg::Reg(y)]);
    Some(())
}

/// Emits `x`, a `from`, converted to `to` into `value`, and into `tag` 0
/// where the result equals `x` exactly and 1 where it doesn't (Q47): it
/// converts back and compares, and checks the sign, so 300 to a `u8`, -1
/// to a `u16`, 2.5 or a NaN to an `i32` are 1. A conversion to or from a
/// 64-bit integer saturates or rounds at 2^63 or 2^64, where converting
/// back can give the value again by accident, so values from there on are
/// 1 too. `temp` gives a free register. `None` if one of the types isn't
/// a number, `bool` or `char`.
pub(super) fn emit_exact(
    asm: &mut Assembler,
    (tag, value): (u32, u32),
    x: u32,
    (from, to): (Scalar, Scalar),
    temp: &mut impl FnMut() -> u32,
) -> Option<()> {
    emit_convert(asm, value, x, from, to)?;
    let back = temp();
    emit_convert(asm, back, value, to, from)?;
    emit_op(asm, tag, BinaryOp::Ne, from, back, x)?;
    let int = |s: Scalar| !s.float();
    // `tag |= reg < 0`, `reg` a `scalar`: a sign lost or gained.
    let mut below_zero = |asm: &mut Assembler, reg: u32, scalar: Scalar| {
        let (zero, below) = (temp(), temp());
        asm.load(zero, 0);
        emit_op(asm, below, BinaryOp::Lt, scalar, reg, zero)?;
        emit_op(asm, tag, BinaryOp::BitOr, Scalar::U64, tag, below)
    };
    if from.signed() && int(to) && !to.signed() {
        below_zero(asm, x, from)?;
    }
    if int(from) && !from.signed() && to.signed() {
        below_zero(asm, value, to)?;
    }
    // `tag |= reg >= 2^power`, `reg` a float of type `scalar`: where a
    // 64-bit integer's range ends.
    let mut at_least_power = |asm: &mut Assembler, reg: u32, scalar: Scalar, power: i32| {
        let (bound, above) = (temp(), temp());
        let bits = match scalar {
            Scalar::F32 => u64::from(2f32.powi(power).to_bits()),
            _ => 2f64.powi(power).to_bits(),
        };
        asm.load(bound, bits);
        emit_op(asm, above, BinaryOp::Ge, scalar, reg, bound)?;
        emit_op(asm, tag, BinaryOp::BitOr, Scalar::U64, tag, above)
    };
    let limit = |s: Scalar| if s.signed() { 63 } else { 64 };
    if from.float() && int(to) && to.bits() == 64 {
        at_least_power(asm, x, from, limit(to))?;
    }
    if int(from) && from.bits() == 64 && to.float() {
        at_least_power(asm, value, to, limit(from))?;
    }
    Some(())
}

/// Emits `dst = src` converted from `from` to `to`: an integer cut to
/// `to`'s width, keeping its low bits, an integer to the nearest float,
/// a float to the integer toward zero, saturating, or a float widened or
/// rounded. `None` if one of them isn't a number, `bool` or `char`.
pub(super) fn emit_convert(
    asm: &mut Assembler,
    dst: u32,
    src: u32,
    from: Scalar,
    to: Scalar,
) -> Option<()> {
    let mut emit = |op: Op, x: u32, y: u32| asm.emit(op, &[Arg::Reg(x), Arg::Reg(y)]);
    match (from.float(), to.float()) {
        (false, false) => match wrap_op(to) {
            Some(op) => emit(op, dst, src),
            None if dst != src => emit(Op::MoveReg, dst, src),
            None => {}
        },
        (false, true) => {
            let op = match (from.signed(), to) {
                (true, Scalar::F32) => Op::ConvI64F32,
                (false, Scalar::F32) => Op::ConvU64F32,
                (true, _) => Op::ConvI64F64,
                (false, _) => Op::ConvU64F64,
            };
            emit(op, dst, src);
        }
        (true, true) => match (from, to) {
            (Scalar::F32, Scalar::F64) => emit(Op::ConvF32F64, dst, src),
            (Scalar::F64, Scalar::F32) => emit(Op::ConvF64F32, dst, src),
            _ if dst != src => emit(Op::MoveReg, dst, src),
            _ => {}
        },
        (true, false) => {
            let op = f64_to_int(to)?;
            if from == Scalar::F32 {
                emit(Op::ConvF32F64, dst, src);
                emit(op, dst, dst);
            } else {
                emit(op, dst, src);
            }
        }
    }
    Some(())
}

/// The first and last value of the integer type `scalar`, as a register
/// holds them.
fn scalar_ends(scalar: Scalar) -> (u64, u64) {
    let bits = scalar.bits();
    if scalar.signed() {
        let half = 1u64 << (bits - 1);
        (scalar.normalize(half), half - 1)
    } else {
        (0, u64::MAX >> (u64::BITS - bits))
    }
}

/// The first and last value of `range` as a register of its base's type
/// `scalar` holds them.
pub(super) fn range_ends(range: IntRange, scalar: Scalar) -> (u64, u64) {
    let (first, last) = scalar_ends(scalar);
    let end = |end: Option<u128>, own: u64| scalar.normalize(end.map_or(own, |end| end as u64));
    (end(range.low_bits(), first), end(range.high_bits(), last))
}

/// The integer the register `bits` holds, of type `scalar`.
fn integer(bits: u64, scalar: Scalar) -> i128 {
    if scalar.signed() {
        i128::from(bits.cast_signed())
    } else {
        i128::from(bits)
    }
}

/// Every value of the integer type `scalar`.
pub(super) fn scalar_values(scalar: Scalar) -> Interval {
    let (first, last) = scalar_ends(scalar);
    Interval {
        first: integer(first, scalar),
        last: integer(last, scalar),
    }
}

/// The values of `range`, whose base is `scalar`.
pub(super) fn range_values(range: IntRange, scalar: Scalar) -> Interval {
    let (low, high) = range_ends(range, scalar);
    Interval {
        first: integer(low, scalar),
        last: integer(high, scalar),
    }
}

/// The one value the literal `text` has as a `scalar`, if it is an integer.
pub(super) fn literal_value(kind: LitKind, text: &str, scalar: Scalar) -> Option<Interval> {
    let bits = literal(kind, text, scalar).filter(|_| !scalar.float())?;
    Some(Interval::only(integer(bits, scalar)))
}

/// The instruction for the low 64 bits of `left op right`, which never
/// traps, if there is one.
fn wrapping_op(op: BinaryOp) -> Option<Op> {
    match op {
        BinaryOp::Add => Some(Op::MathWrapAdd),
        BinaryOp::Sub => Some(Op::MathWrapSub),
        BinaryOp::Mul => Some(Op::MathWrapMul),
        BinaryOp::Div
        | BinaryOp::Rem
        | BinaryOp::Shl
        | BinaryOp::Shr
        | BinaryOp::BitAnd
        | BinaryOp::BitOr
        | BinaryOp::BitXor
        | BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::Eq
        | BinaryOp::Ne
        | BinaryOp::Lt
        | BinaryOp::Le
        | BinaryOp::Gt
        | BinaryOp::Ge => None,
    }
}

/// Emits the trap for `value`, minus a value of `range`, outside `range`
/// (Q61.5), if it can be: not for a range as long on each side of 0.
pub(super) fn emit_negated_in_range(
    asm: &mut Assembler,
    value: u32,
    scalar: Scalar,
    range: IntRange,
) {
    let values = range_values(range, scalar);
    let negated = Interval::only(0).apply(BinaryOp::Sub, values);
    if !negated.is_some_and(|negated| values.contains(negated)) {
        emit_in_range(asm, value, scalar, range);
    }
}

/// Emits `dst = a op b` on a ranged integer whose base is `scalar`, with
/// only the checks its operands' values leave needed (Q61.5): each operand
/// is its register and what it may hold. `None` if no instruction does it.
pub(super) fn emit_ranged(
    asm: &mut Assembler,
    dst: u32,
    op: BinaryOp,
    scalar: Scalar,
    [(a, x), (b, y)]: [(u32, Interval); 2],
    range: IntRange,
) -> Option<()> {
    let values = range_values(range, scalar);
    let exact = x.apply(op, y);
    // The check that follows finds every result outside the range by its
    // 64 bits, so the operation needs none of its own.
    match wrapping_op(op).filter(|_| exact.is_some_and(|exact| values.tells_apart(exact))) {
        Some(op) => asm.emit(op, &[Arg::Reg(dst), Arg::Reg(a), Arg::Reg(b)]),
        None => emit_op(asm, dst, op, scalar, a, b)?,
    }
    if !exact.is_some_and(|exact| values.contains(exact)) {
        emit_in_range(asm, dst, scalar, range);
    }
    Some(())
}

/// Emits a trap for a `value`, a `scalar`, outside `range` (Q61.5).
pub(super) fn emit_in_range(asm: &mut Assembler, value: u32, scalar: Scalar, range: IntRange) {
    let (low, high) = range_ends(range, scalar);
    let (low, high) = (asm.constant(low), asm.constant(high));
    asm.emit(
        Op::TrapOutside,
        &[Arg::Reg(value), Arg::Const(low), Arg::Const(high)],
    );
}

/// Emits `tag |= value` outside `range`, `value` a `scalar`: the rest of
/// [`emit_exact`] to a ranged integer. `temp` is as there.
pub(super) fn emit_outside(
    asm: &mut Assembler,
    (tag, value): (u32, u32),
    scalar: Scalar,
    range: IntRange,
    temp: &mut impl FnMut() -> u32,
) -> Option<()> {
    let (low, high) = range_ends(range, scalar);
    for (op, end) in [(BinaryOp::Lt, low), (BinaryOp::Gt, high)] {
        let (bound, outside) = (temp(), temp());
        asm.load(bound, end);
        emit_op(asm, outside, op, scalar, value, bound)?;
        emit_op(asm, tag, BinaryOp::BitOr, Scalar::U64, tag, outside)?;
    }
    Some(())
}

/// The instruction for `left op right` on `scalar`, and whether its
/// operands swap (`a > b` is `b < a`).
pub(super) fn binary_op(op: BinaryOp, scalar: Scalar) -> Option<(Op, bool)> {
    use BinaryOp as B;
    use Op as O;
    use Scalar as S;
    let int = |ops: [Op; 8]| -> Option<Op> {
        Some(match scalar {
            S::I8 => ops[0],
            S::I16 => ops[1],
            S::I32 => ops[2],
            S::I64 => ops[3],
            S::U8 => ops[4],
            S::U16 => ops[5],
            S::U32 => ops[6],
            S::U64 => ops[7],
            _ => return None,
        })
    };
    let float = |f32_op: Op, f64_op: Op| -> Option<Op> {
        match scalar {
            S::F32 => Some(f32_op),
            S::F64 => Some(f64_op),
            _ => None,
        }
    };
    let order = |swap: bool, strict: bool| -> Option<(Op, bool)> {
        let op = match scalar {
            S::F32 if strict => O::CmpLtF32,
            S::F32 => O::CmpLeF32,
            S::F64 if strict => O::CmpLtF64,
            S::F64 => O::CmpLeF64,
            s if s.signed() && strict => O::CmpLtI64,
            s if s.signed() => O::CmpLeI64,
            _ if strict => O::CmpLtU64,
            _ => O::CmpLeU64,
        };
        Some((op, swap))
    };
    let plain = |op: Option<Op>| op.map(|o| (o, false));
    match op {
        B::Add if scalar.float() => plain(float(O::MathAddF32, O::MathAddF64)),
        B::Sub if scalar.float() => plain(float(O::MathSubF32, O::MathSubF64)),
        B::Mul if scalar.float() => plain(float(O::MathMulF32, O::MathMulF64)),
        B::Div if scalar.float() => plain(float(O::MathDivF32, O::MathDivF64)),
        B::Rem if scalar.float() => plain(float(O::MathRemF32, O::MathRemF64)),
        B::Add => plain(int([
            O::MathAddI8,
            O::MathAddI16,
            O::MathAddI32,
            O::MathAddI64,
            O::MathAddU8,
            O::MathAddU16,
            O::MathAddU32,
            O::MathAddU64,
        ])),
        B::Sub => plain(int([
            O::MathSubI8,
            O::MathSubI16,
            O::MathSubI32,
            O::MathSubI64,
            O::MathSubU8,
            O::MathSubU16,
            O::MathSubU32,
            O::MathSubU64,
        ])),
        B::Mul => plain(int([
            O::MathMulI8,
            O::MathMulI16,
            O::MathMulI32,
            O::MathMulI64,
            O::MathMulU8,
            O::MathMulU16,
            O::MathMulU32,
            O::MathMulU64,
        ])),
        B::Div => plain(int([
            O::MathDivI8,
            O::MathDivI16,
            O::MathDivI32,
            O::MathDivI64,
            O::MathDivU8,
            O::MathDivU16,
            O::MathDivU32,
            O::MathDivU64,
        ])),
        B::Rem => plain(int([
            O::MathRemI8,
            O::MathRemI16,
            O::MathRemI32,
            O::MathRemI64,
            O::MathRemU8,
            O::MathRemU16,
            O::MathRemU32,
            O::MathRemU64,
        ])),
        B::Shl => plain(int([
            O::BitsShlI8,
            O::BitsShlI16,
            O::BitsShlI32,
            O::BitsShlI64,
            O::BitsShlU8,
            O::BitsShlU16,
            O::BitsShlU32,
            O::BitsShlU64,
        ])),
        B::Shr => plain(int([
            O::BitsShrI8,
            O::BitsShrI16,
            O::BitsShrI32,
            O::BitsShrI64,
            O::BitsShrU8,
            O::BitsShrU16,
            O::BitsShrU32,
            O::BitsShrU64,
        ])),
        B::BitAnd if !scalar.float() => Some((O::BitsAnd, false)),
        B::BitOr if !scalar.float() => Some((O::BitsOr, false)),
        B::BitXor if !scalar.float() => Some((O::BitsXor, false)),
        B::Eq => Some((float(O::CmpEqF32, O::CmpEqF64).unwrap_or(O::CmpEq), false)),
        B::Ne => Some((float(O::CmpNeF32, O::CmpNeF64).unwrap_or(O::CmpNe), false)),
        B::Lt => order(false, true),
        B::Le => order(false, false),
        B::Gt => order(true, true),
        B::Ge => order(true, false),
        _ => None,
    }
}

/// The instruction for `op x` on `scalar`.
pub(super) fn unary_op(op: UnaryOp, scalar: Scalar) -> Option<Op> {
    Some(match (op, scalar) {
        (UnaryOp::Neg, Scalar::I8) => Op::MathNegI8,
        (UnaryOp::Neg, Scalar::I16) => Op::MathNegI16,
        (UnaryOp::Neg, Scalar::I32) => Op::MathNegI32,
        (UnaryOp::Neg, Scalar::I64) => Op::MathNegI64,
        (UnaryOp::Neg, Scalar::F32) => Op::MathNegF32,
        (UnaryOp::Neg, Scalar::F64) => Op::MathNegF64,
        (UnaryOp::Not, Scalar::Bool) => Op::BitsNotBool,
        (UnaryOp::Not, s) if s.signed() => Op::BitsNotI64,
        (UnaryOp::Not, Scalar::U8) => Op::BitsNotU8,
        (UnaryOp::Not, Scalar::U16) => Op::BitsNotU16,
        (UnaryOp::Not, Scalar::U32) => Op::BitsNotU32,
        (UnaryOp::Not, Scalar::U64) => Op::BitsNotU64,
        _ => return None,
    })
}

/// The instruction that cuts an integer to `to`; `None` for a 64-bit one,
/// or a `bool`, which need only a move.
pub(super) fn wrap_op(to: Scalar) -> Option<Op> {
    Some(match to {
        Scalar::I8 => Op::ConvWrapI8,
        Scalar::I16 => Op::ConvWrapI16,
        Scalar::I32 => Op::ConvWrapI32,
        Scalar::U8 => Op::ConvWrapU8,
        Scalar::U16 => Op::ConvWrapU16,
        Scalar::U32 | Scalar::Char => Op::ConvWrapU32,
        _ => return None,
    })
}

/// The instruction that converts an `f64` to the integer `to`.
pub(super) fn f64_to_int(to: Scalar) -> Option<Op> {
    Some(match to {
        Scalar::I8 => Op::ConvF64I8,
        Scalar::I16 => Op::ConvF64I16,
        Scalar::I32 => Op::ConvF64I32,
        Scalar::I64 => Op::ConvF64I64,
        Scalar::U8 => Op::ConvF64U8,
        Scalar::U16 => Op::ConvF64U16,
        Scalar::U32 => Op::ConvF64U32,
        Scalar::U64 => Op::ConvF64U64,
        _ => return None,
    })
}

/// A literal's value as a register of type `scalar` holds it.
pub(super) fn literal(kind: LitKind, text: &str, scalar: Scalar) -> Option<u64> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    match kind {
        LitKind::Bool(b) => Some(u64::from(b)),
        // `b'0'` is the byte, `'0'` the code point, a literal stands for.
        LitKind::Char | LitKind::Byte => char_value(text).map(u64::from),
        LitKind::Int if !scalar.float() => {
            let value = i128::try_from(IntLiteral::new(text).magnitude()?).ok()?;
            let value = if negative {
                value.wrapping_neg()
            } else {
                value
            };
            Some(scalar.normalize(value as u64))
        }
        LitKind::Int | LitKind::Float => {
            let value: f64 = match IntLiteral::new(text).magnitude() {
                Some(v) if kind == LitKind::Int => v as f64,
                _ => {
                    let digits = split_suffix(text).0;
                    // Copied only for a float written with `_`, which is rare.
                    if digits.contains('_') {
                        digits.replace('_', "").parse().ok()?
                    } else {
                        digits.parse().ok()?
                    }
                }
            };
            let value = if negative { -value } else { value };
            Some(match scalar {
                Scalar::F32 => u64::from((value as f32).to_bits()),
                _ => value.to_bits(),
            })
        }
        _ => None,
    }
}

/// A `const`'s value as a register of type `scalar` holds it. `None` for
/// an integer that doesn't fit, which is never cut short.
pub(super) fn const_bits(value: &Value, scalar: Scalar) -> Option<u64> {
    Some(match value {
        Value::Bool(b) => u64::from(*b),
        Value::Char(c) => u64::from(u32::from(*c)),
        Value::Float(f) => match scalar {
            Scalar::F32 => u64::from((*f as f32).to_bits()),
            _ => f.to_bits(),
        },
        // An untyped `const N = 3;` may be used as a float.
        Value::Int { value, .. } if scalar == Scalar::F32 => {
            u64::from((value.to_f64().value() as f32).to_bits())
        }
        Value::Int { value, .. } if scalar == Scalar::F64 => value.to_f64().value().to_bits(),
        Value::Int { value, .. } => {
            let value = i128::try_from(value).ok()?;
            let bits = scalar.normalize(value as u64);
            let kept = i128::from(bits) == value || i128::from(bits as i64) == value;
            kept.then_some(bits)?
        }
        _ => return None,
    })
}

pub(super) use cyallo_lexer::error::to_offset as to_u32;
