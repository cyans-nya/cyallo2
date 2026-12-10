//! Number literals: where the suffix starts, and well-formed literals.

use cyallo_lexer::number::scan_number_parts;
use cyallo_lexer::{SourceBuffer, TokenKind as K};
use proptest::prelude::{ProptestConfig, proptest};

use crate::common::{buffer, lex_text};

/// Cases per property.
const PROPERTY_CASES: u32 = 2000;

/// A decimal literal: digits, an optional fraction, an optional exponent
/// (underscores allowed before its first digit), an optional suffix. The
/// suffixes have no `E` or `.`, and `e` only at the end of `size`.
const DECIMAL_LITERAL: &str = r"[0-9][0-9_]{0,5}(\.[0-9][0-9_]{0,3})?([eE][+-]?[0-9_]{0,2}[0-9][0-9_]{0,2})?(i32|u8|f64|i64|usize|isize)?";

/// A `0x`, `0o` or `0b` literal with at least one digit and an optional suffix.
const BASED_LITERAL: &str = r"0(x[0-9a-fA-F_]{0,3}[0-9a-fA-F][0-9a-fA-F_]{0,3}|o[0-7_]{0,3}[0-7][0-7_]{0,3}|b[01_]{0,3}[01][01_]{0,3})(u8|i64|usize|isize)?";

/// Scans `text` as one number and returns its parts.
fn parts(text: &str) -> (usize, usize) {
    let src: SourceBuffer = buffer(text.as_bytes());
    let mut diagnostics = Vec::new();
    let number = scan_number_parts(&src, 0, &mut diagnostics);
    (number.suffix_start, number.end)
}

#[test]
fn suffix_starts_where_the_digits_end() {
    for (text, suffix_start) in [
        ("42", 2),
        ("42u8", 2),
        ("0xFFu8", 4),
        // Every letter here is a hex digit, so there is no suffix.
        ("0x1f32", 6),
        ("1.5e3f64", 5),
        ("1_000i32", 5),
        // A non-ASCII suffix is an error, but it still starts here.
        ("1é", 1),
    ] {
        assert_eq!(parts(text), (suffix_start, text.len()), "{text}");
    }
}

/// One token of `kind` that is the whole text, and no diagnostic.
fn check_one_number(text: &str, kind: K) {
    let lexed = lex_text(text);
    assert!(
        lexed.diagnostics.is_empty(),
        "{text}: {:?}",
        lexed.diagnostics
    );
    assert_eq!(lexed.tokens.kinds(), &[kind, K::Eof], "{text}");
    assert_eq!(
        lexed.tokens.span(0).map(|s| s.end as usize),
        Some(text.len()),
        "{text}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PROPERTY_CASES))]

    /// Well-formed decimal literals are one `Int` or `Float` token.
    #[test]
    fn decimal_literals_are_one_token(text in DECIMAL_LITERAL) {
        // The `e` of a `size` suffix is not an exponent.
        let digits = text.trim_end_matches("size");
        let kind = if digits.contains(['.', 'e', 'E']) { K::Float } else { K::Int };
        check_one_number(&text, kind);
    }

    /// Well-formed `0x`, `0o` and `0b` literals are one `Int` token.
    #[test]
    fn based_literals_are_one_token(text in BASED_LITERAL) {
        check_one_number(&text, K::Int);
    }
}

mod literal_text {
    use cyallo_lexer::number::{HEX_RADIX, IntLiteral, split_suffix};

    #[test]
    fn a_suffix_starts_at_the_first_i_u_or_f() {
        assert_eq!(split_suffix("1_000u8"), ("1_000", "u8"));
        assert_eq!(split_suffix("42"), ("42", ""));
        assert_eq!(split_suffix("1.5f32"), ("1.5", "f32"));
        assert_eq!(split_suffix("0b101isize"), ("0b101", "isize"));
    }

    #[test]
    fn in_hex_the_letters_a_to_f_are_digits() {
        assert_eq!(split_suffix("0x1f32"), ("0x1f32", ""));
        assert_eq!(split_suffix("0xFF_u8"), ("0xFF_", "u8"));
        assert_eq!(split_suffix("0xdeadbeefi64"), ("0xdeadbeef", "i64"));
    }

    #[test]
    fn a_literal_is_taken_apart_without_copying() {
        let lit = IntLiteral::new("- 0o17_u8");
        assert_eq!(
            (lit.negative, lit.radix, lit.digits, lit.suffix),
            (true, 8, "17_", "u8")
        );
        assert_eq!(lit.magnitude(), Some(15));
        assert_eq!(IntLiteral::new("0xFFFF_FFFF").radix, HEX_RADIX);
    }

    #[test]
    fn the_magnitude_is_none_without_digits_or_with_a_bad_one_or_too_big() {
        assert_eq!(IntLiteral::new("0x").magnitude(), None);
        assert_eq!(IntLiteral::new("0b102").magnitude(), None);
        assert_eq!(IntLiteral::new("1.5").magnitude(), None);
        let max = u128::MAX.to_string();
        assert_eq!(IntLiteral::new(&max).magnitude(), Some(u128::MAX));
        assert_eq!(
            IntLiteral::new("340282366920938463463374607431768211456").magnitude(),
            None
        );
    }
}
