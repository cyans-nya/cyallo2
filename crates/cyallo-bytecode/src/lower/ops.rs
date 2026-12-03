//! Choosing instructions, and reading literals.

use cyallo_air::prim::Prim;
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
            S::F32 if strict => O::LtF32,
            S::F32 => O::LeF32,
            S::F64 if strict => O::LtF64,
            S::F64 => O::LeF64,
            s if s.signed() && strict => O::LtS,
            s if s.signed() => O::LeS,
            _ if strict => O::LtU,
            _ => O::LeU,
        };
        Some((op, swap))
    };
    let plain = |op: Option<Op>| op.map(|o| (o, false));
    match op {
        B::Add if scalar.float() => plain(float(O::AddF32, O::AddF64)),
        B::Sub if scalar.float() => plain(float(O::SubF32, O::SubF64)),
        B::Mul if scalar.float() => plain(float(O::MulF32, O::MulF64)),
        B::Div if scalar.float() => plain(float(O::DivF32, O::DivF64)),
        B::Rem if scalar.float() => plain(float(O::RemF32, O::RemF64)),
        B::Add => plain(int([
            O::AddI8,
            O::AddI16,
            O::AddI32,
            O::AddI64,
            O::AddU8,
            O::AddU16,
            O::AddU32,
            O::AddU64,
        ])),
        B::Sub => plain(int([
            O::SubI8,
            O::SubI16,
            O::SubI32,
            O::SubI64,
            O::SubU8,
            O::SubU16,
            O::SubU32,
            O::SubU64,
        ])),
        B::Mul => plain(int([
            O::MulI8,
            O::MulI16,
            O::MulI32,
            O::MulI64,
            O::MulU8,
            O::MulU16,
            O::MulU32,
            O::MulU64,
        ])),
        B::Div => plain(int([
            O::DivI8,
            O::DivI16,
            O::DivI32,
            O::DivI64,
            O::DivU8,
            O::DivU16,
            O::DivU32,
            O::DivU64,
        ])),
        B::Rem => plain(int([
            O::RemI8,
            O::RemI16,
            O::RemI32,
            O::RemI64,
            O::RemU8,
            O::RemU16,
            O::RemU32,
            O::RemU64,
        ])),
        B::Shl => plain(int([
            O::ShlI8,
            O::ShlI16,
            O::ShlI32,
            O::ShlI64,
            O::ShlU8,
            O::ShlU16,
            O::ShlU32,
            O::ShlU64,
        ])),
        B::Shr => plain(int([
            O::ShrI8,
            O::ShrI16,
            O::ShrI32,
            O::ShrI64,
            O::ShrU8,
            O::ShrU16,
            O::ShrU32,
            O::ShrU64,
        ])),
        B::BitAnd if !scalar.float() => Some((O::And, false)),
        B::BitOr if !scalar.float() => Some((O::Or, false)),
        B::BitXor if !scalar.float() => Some((O::Xor, false)),
        B::Eq => Some((float(O::EqF32, O::EqF64).unwrap_or(O::Eq), false)),
        B::Ne => Some((float(O::NeF32, O::NeF64).unwrap_or(O::Ne), false)),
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
        (UnaryOp::Neg, Scalar::I8) => Op::NegI8,
        (UnaryOp::Neg, Scalar::I16) => Op::NegI16,
        (UnaryOp::Neg, Scalar::I32) => Op::NegI32,
        (UnaryOp::Neg, Scalar::I64) => Op::NegI64,
        (UnaryOp::Neg, Scalar::F32) => Op::NegF32,
        (UnaryOp::Neg, Scalar::F64) => Op::NegF64,
        (UnaryOp::Not, Scalar::Bool) => Op::NotBool,
        (UnaryOp::Not, s) if s.signed() => Op::NotS,
        (UnaryOp::Not, Scalar::U8) => Op::NotU8,
        (UnaryOp::Not, Scalar::U16) => Op::NotU16,
        (UnaryOp::Not, Scalar::U32) => Op::NotU32,
        (UnaryOp::Not, Scalar::U64) => Op::NotU64,
        _ => return None,
    })
}

/// The instruction that cuts an integer to `to`; `None` for a 64-bit one,
/// or a `bool`, which need only a move.
pub(super) fn wrap_op(to: Scalar) -> Option<Op> {
    Some(match to {
        Scalar::I8 => Op::WrapI8,
        Scalar::I16 => Op::WrapI16,
        Scalar::I32 => Op::WrapI32,
        Scalar::U8 => Op::WrapU8,
        Scalar::U16 => Op::WrapU16,
        Scalar::U32 | Scalar::Char => Op::WrapU32,
        _ => return None,
    })
}

/// The instruction that converts an `f64` to the integer `to`.
pub(super) fn f64_to_int(to: Scalar) -> Option<Op> {
    Some(match to {
        Scalar::I8 => Op::F64ToI8,
        Scalar::I16 => Op::F64ToI16,
        Scalar::I32 => Op::F64ToI32,
        Scalar::I64 => Op::F64ToI64,
        Scalar::U8 => Op::F64ToU8,
        Scalar::U16 => Op::F64ToU16,
        Scalar::U32 => Op::F64ToU32,
        Scalar::U64 => Op::F64ToU64,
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

/// The value of an integer literal, as written.
pub(super) fn int_literal(text: &str) -> Option<i128> {
    parse_int(strip_suffix(text))
}

/// The digits of a number without its type suffix, a number type's name.
fn strip_suffix(text: &str) -> &str {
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
