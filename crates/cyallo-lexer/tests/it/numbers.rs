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
