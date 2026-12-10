//! What a number literal stands for: its value and the type its suffix
//! names. The text is taken apart by `cyallo_lexer::number`, which scans it
//! by the same rules.

use cyallo_lexer::number::IntLiteral;
use dashu_int::IBig;

use crate::prim::Prim;

/// The number type a suffix names, as `u8` in `42u8`; `None` for no suffix
/// or one that names no number type.
pub fn number_type(suffix: &str) -> Option<Prim> {
    if suffix.is_empty() {
        return None;
    }
    Prim::from_name(suffix).filter(|p| p.is_number())
}

/// The value of an integer literal of any size, with its sign. `None` if its
/// digits are invalid, or its suffix names no number type.
pub fn int_value(literal: &IntLiteral<'_>) -> Option<IBig> {
    if !literal.suffix.is_empty() && number_type(literal.suffix).is_none() {
        return None;
    }
    let value = match literal.magnitude() {
        Some(small) => IBig::from(small),
        // Cold: no literal in practice has over 128 bits, so this may
        // allocate for each digit.
        None => wide_magnitude(literal)?,
    };
    Some(if literal.negative { -value } else { value })
}

/// The digits of a literal that doesn't fit `u128`.
fn wide_magnitude(literal: &IntLiteral<'_>) -> Option<IBig> {
    let radix = IBig::from(literal.radix);
    let mut value = IBig::ZERO;
    let mut any = false;
    for digit in literal.digit_values() {
        value = value * &radix + IBig::from(digit?);
        any = true;
    }
    any.then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> Option<IBig> {
        int_value(&IntLiteral::new(text))
    }

    #[test]
    fn every_base_with_separators_and_a_sign() {
        assert_eq!(value("1_000"), Some(IBig::from(1000)));
        assert_eq!(value("0xFF_u8"), Some(IBig::from(255)));
        assert_eq!(value("0o17"), Some(IBig::from(15)));
        assert_eq!(value("0b1010i64"), Some(IBig::from(10)));
        assert_eq!(value("-5"), Some(IBig::from(-5)));
        assert_eq!(value("- 5usize"), Some(IBig::from(-5)));
    }

    #[test]
    fn a_literal_over_128_bits_keeps_every_digit() {
        let text = "340282366920938463463374607431768211456"; // 2^128
        assert_eq!(value(text), Some(IBig::ONE << 128));
        assert_eq!(
            value("0x1_0000_0000_0000_0000_0000_0000_0000_0000"),
            Some(IBig::ONE << 128)
        );
    }

    #[test]
    fn a_bad_digit_or_suffix_has_no_value() {
        assert_eq!(value("0b102"), None);
        assert_eq!(value("0x"), None);
        assert_eq!(value("12abc"), None);
        assert_eq!(value("5u7"), None);
    }

    #[test]
    fn hex_letters_are_digits_not_a_float_suffix() {
        assert_eq!(value("0x1f32"), Some(IBig::from(0x1f32)));
        assert_eq!(number_type("u8"), Some(Prim::U8));
        assert_eq!(number_type(""), None);
    }
}
