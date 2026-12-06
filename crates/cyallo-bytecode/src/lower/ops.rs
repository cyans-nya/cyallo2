//! Choosing instructions, and reading literals.

use cyallo_air::prim::Prim;
use cyallo_air::types::Value;
use cyallo_hir::hir::{BinaryOp, LitKind, UnaryOp};

use super::layout::Scalar;
use crate::op::Op;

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
/// The letter before a byte literal's quote, `b'0'`.
const BYTE_PREFIX: char = 'b';

pub(super) fn literal(kind: LitKind, text: &str, scalar: Scalar) -> Option<u64> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    match kind {
        LitKind::Bool(b) => Some(u64::from(b)),
        // `b'0'`: the byte a one-character literal stands for.
        LitKind::Byte if text.starts_with(BYTE_PREFIX) => {
            char_literal(&text[BYTE_PREFIX.len_utf8()..]).map(u64::from)
        }
        LitKind::Int | LitKind::Byte if !scalar.float() => {
            let value = parse_int(strip_suffix(text))?;
            let value = if negative {
                value.wrapping_neg()
            } else {
                value
            };
            Some(scalar.normalize(value as u64))
        }
        LitKind::Int | LitKind::Float => {
            let digits = strip_suffix(text);
            let value: f64 = match parse_int(digits) {
                Some(v) if kind == LitKind::Int => v as f64,
                // Copied only for a float written with `_`, which is rare.
                _ if digits.contains('_') => digits.replace('_', "").parse().ok()?,
                _ => digits.parse().ok()?,
            };
            let value = if negative { -value } else { value };
            Some(match scalar {
                Scalar::F32 => u64::from((value as f32).to_bits()),
                _ => value.to_bits(),
            })
        }
        LitKind::Char => char_literal(text).map(u64::from),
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

/// The value of an integer literal, as written.
pub(super) fn int_literal(text: &str) -> Option<i128> {
    parse_int(strip_suffix(text))
}

/// The digits of a number without its type suffix, a number type's name.
pub(super) fn strip_suffix(text: &str) -> &str {
    let hex = text.starts_with("0x");
    Prim::ALL
        .iter()
        // In hex, `f32` could be digits.
        .filter(|p| p.is_number() && !(hex && p.is_float()))
        .map(|p| p.name())
        .filter(|name| text.ends_with(name))
        .max_by_key(|name| name.len())
        .map_or(text, |name| &text[..text.len() - name.len()])
}

/// An integer in decimal, hex, octal or binary, its `_`s skipped.
fn parse_int(text: &str) -> Option<i128> {
    const HEX: u32 = 16;
    const OCTAL: u32 = 8;
    const BINARY: u32 = 2;
    const DECIMAL: u32 = 10;
    let (radix, digits) = if let Some(d) = text.strip_prefix("0x") {
        (HEX, d)
    } else if let Some(d) = text.strip_prefix("0o") {
        (OCTAL, d)
    } else if let Some(d) = text.strip_prefix("0b") {
        (BINARY, d)
    } else {
        (DECIMAL, text)
    };
    let mut value: i128 = 0;
    let mut any = false;
    for c in digits.chars().filter(|&c| c != '_') {
        let digit = c.to_digit(radix)?;
        value = value
            .checked_mul(i128::from(radix))?
            .checked_add(i128::from(digit))?;
        any = true;
    }
    any.then_some(value)
}

/// A character literal's code point: `'a'`, or a simple escape.
fn char_literal(text: &str) -> Option<u32> {
    let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut chars = inner.chars();
    let c = match chars.next()? {
        '\\' => match chars.next()? {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '0' => '\0',
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            _ => return None,
        },
        c => c,
    };
    chars.next().is_none().then_some(u32::from(c))
}

/// A count as the `u32` the format uses.
pub(super) fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
