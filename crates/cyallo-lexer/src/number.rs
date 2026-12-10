//! Number literals: decimal, `0x`, `0o`, `0b`, with `_` separators,
//! floats with a fraction and/or exponent, and a trailing suffix.
//!
//! A number with a defect (a digit too large for the base, no digits after a
//! prefix, an upper-case prefix, an exponent with no digits, a bad suffix)
//! keeps its `Int` or `Float` kind, and the problem is a diagnostic.
//!
//! A suffix is `f`, `i` or `u` followed by digits, such as `u8` or `f64`,
//! or is `isize` or `usize`. Which widths exist is for a later stage to decide.

use crate::error::{LexError, Span};
use crate::simd::ident_run;
use crate::source::SourceBuffer;
use crate::syntax::TokenKind;

/// Base of `0x` literals, and of the digits in `\x` and `\u{..}` escapes.
pub const HEX_RADIX: u32 = 16;
/// Base of `0o` literals.
const OCTAL: u32 = 8;
/// Base of `0b` literals.
const BINARY: u32 = 2;
/// Base of literals with no prefix.
const DECIMAL: u32 = 10;

/// Length of a `0x`, `0o` or `0b` prefix.
const PREFIX_LEN: usize = 2;

/// Base selected by the letter after a leading `0`. Upper-case letters
/// select a base too: the prefix is reported, and its digits still scanned.
fn prefix_base(letter: u8) -> Option<u32> {
    match letter {
        b'x' | b'X' => Some(HEX_RADIX),
        b'o' | b'O' => Some(OCTAL),
        b'b' | b'B' => Some(BINARY),
        _ => None,
    }
}

/// Skips decimal digits and `_`.
fn skip_digits(b: &[u8], mut at: usize) -> usize {
    while b[at].is_ascii_digit() || b[at] == b'_' {
        at += 1;
    }
    at
}

/// True if `b` may start an identifier (ASCII letter, `_`, or non-ASCII).
fn starts_ident(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || !b.is_ascii()
}

/// True if `suffix` is `f`, `i` or `u` followed by at least one digit, or
/// `i` or `u` followed by `size`.
fn is_valid_suffix(suffix: &[u8]) -> bool {
    match suffix {
        [b'i' | b'u', b's', b'i', b'z', b'e'] => true,
        [b'f' | b'i' | b'u', digits @ ..] => {
            !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
        }
        _ => false,
    }
}

/// Skips an ASCII suffix such as `i32` or `u8`.
fn skip_suffix(b: &[u8], mut at: usize) -> usize {
    if b[at].is_ascii_alphabetic() || b[at] == b'_' {
        while b[at].is_ascii_alphanumeric() || b[at] == b'_' {
            at += 1;
        }
    }
    at
}

/// The exponent that starts at `at`: `e` or `E`, an optional sign, then
/// digits and `_`. Returns its end and whether it has at least one digit,
/// or `None` if there is no `e` at `at`.
fn scan_exponent(b: &[u8], at: usize) -> Option<(usize, bool)> {
    if !matches!(b[at], b'e' | b'E') {
        return None;
    }
    let mut end = at + 1;
    if matches!(b[end], b'+' | b'-') {
        end += 1;
    }
    let digits_start = end;
    end = skip_digits(b, end);
    let has_digit = b[digits_start..end].iter().any(u8::is_ascii_digit);
    Some((end, has_digit))
}

/// A scanned number, split into its parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberScan {
    /// `Int` or `Float`.
    pub kind: TokenKind,
    /// Offset where the suffix starts, or `end` if there is none. The text
    /// before it is the digits (with prefix, fraction and exponent).
    pub suffix_start: usize,
    /// Offset one past the last byte of the number.
    pub end: usize,
}

/// Scans a number starting at the digit at `start`, and says where its
/// suffix starts. Later stages that read the literal's value use this to
/// split digits from suffix by the same rules as the lexer.
pub fn scan_number_parts(
    src: &SourceBuffer,
    start: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> NumberScan {
    let b = src.padded();
    if b[start] == b'0'
        && let Some(base) = prefix_base(b[start + 1])
    {
        let digits_end = scan_based_digits(b, start, base, diagnostics);
        return with_suffix(src, TokenKind::Int, digits_end, diagnostics);
    }
    let mut kind = TokenKind::Int;
    let mut at = skip_digits(b, start);
    // `1.5` and `1.` are floats; `1..2` is a range and `1.foo` a field.
    if b[at] == b'.' && b[at + 1] != b'.' && !starts_ident(b[at + 1]) {
        at = skip_digits(b, at + 1);
        kind = TokenKind::Float;
    }
    if let Some((end, has_digit)) = scan_exponent(b, at) {
        if !has_digit {
            diagnostics.extend([LexError::MissingExponentDigits {
                span: Span::new(at, end),
            }]);
        }
        at = end;
        kind = TokenKind::Float;
    }
    with_suffix(src, kind, at, diagnostics)
}

/// Scans a tuple index, the number after a `.` in `x.0.1`: decimal digits
/// only, so `0.1` is not read as a float. Returns the end offset.
pub fn scan_tuple_index(src: &SourceBuffer, start: usize) -> usize {
    let b = src.padded();
    let mut at = start;
    while b[at].is_ascii_digit() {
        at += 1;
    }
    at
}

/// Scans a number starting at the digit at `start`. Returns the kind and
/// the end offset. The suffix is part of the token.
pub fn scan_number(
    src: &SourceBuffer,
    start: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> (TokenKind, usize) {
    let number = scan_number_parts(src, start, diagnostics);
    (number.kind, number.end)
}

/// Adds the suffix that starts at `suffix_start`. A suffix that
/// [`is_valid_suffix`] rejects is reported. A non-ASCII character in a suffix is
/// reported too, and the whole identifier-like run is taken as the suffix, so
/// one mistake gives one error.
fn with_suffix(
    src: &SourceBuffer,
    kind: TokenKind,
    suffix_start: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> NumberScan {
    let b = src.padded();
    let ascii_end = skip_suffix(b, suffix_start);
    let end = if b[ascii_end].is_ascii() {
        if ascii_end > suffix_start && !is_valid_suffix(&b[suffix_start..ascii_end]) {
            diagnostics.extend([LexError::InvalidNumberSuffix {
                span: Span::new(suffix_start, ascii_end),
            }]);
        }
        ascii_end
    } else {
        let run_end = ident_run(src, ascii_end).end;
        diagnostics.extend([LexError::NonAsciiNumberSuffix {
            span: Span::new(ascii_end, run_end),
        }]);
        run_end
    };
    NumberScan {
        kind,
        suffix_start,
        end,
    }
}

/// Scans the digits after `0x`, `0o` or `0b`. Returns where they end.
fn scan_based_digits(
    b: &[u8],
    start: usize,
    base: u32,
    diagnostics: &mut impl Extend<LexError>,
) -> usize {
    if b[start + 1].is_ascii_uppercase() {
        diagnostics.extend([LexError::UppercaseBasePrefix {
            span: Span::new(start, start + PREFIX_LEN),
            base,
        }]);
    }
    let digits_start = start + PREFIX_LEN;
    let mut at = digits_start;
    let mut digits = 0_usize;
    let mut reported_bad_digit = false;
    loop {
        let byte = b[at];
        if byte == b'_' {
            at += 1;
            continue;
        }
        // Hex takes letters too; the other bases take every decimal digit
        // so `0b12` is one bad literal, not two tokens.
        let in_alphabet = if base == HEX_RADIX {
            byte.is_ascii_hexdigit()
        } else {
            byte.is_ascii_digit()
        };
        if !in_alphabet {
            break;
        }
        let too_large = char::from(byte)
            .to_digit(HEX_RADIX)
            .is_none_or(|d| d >= base);
        if too_large && !reported_bad_digit {
            reported_bad_digit = true;
            diagnostics.extend([LexError::InvalidDigit {
                span: Span::new(at, at + 1),
                base,
            }]);
        }
        digits += 1;
        at += 1;
    }
    if digits == 0 {
        diagnostics.extend([LexError::MissingDigits {
            span: Span::new(start, at),
            base,
        }]);
    }
    at
}

/// Splits the text of a number literal, with no sign, into what comes
/// before its suffix and the suffix, as `("1_000", "u8")`. The suffix is
/// empty if there is none. In a `0x` literal, which takes the letters `a` to
/// `f` as digits, a suffix starts at the first other character, so `f32` is
/// never a suffix there; elsewhere it starts at the first `i`, `u` or `f`.
pub fn split_suffix(text: &str) -> (&str, &str) {
    let bytes = text.as_bytes();
    let hex = matches!(bytes, [b'0', b'x' | b'X', ..]);
    let from = if hex { PREFIX_LEN } else { 0 };
    let at = bytes[from..]
        .iter()
        .position(|&b| {
            if hex {
                !(b.is_ascii_hexdigit() || b == b'_')
            } else {
                matches!(b, b'i' | b'u' | b'f')
            }
        })
        .map_or(bytes.len(), |at| from + at);
    text.split_at(at)
}

/// An integer literal's text taken apart: sign, base, digits and suffix.
/// Nothing is copied. Whether the digits are valid and fit is asked of
/// [`IntLiteral::magnitude`] or [`IntLiteral::digit_values`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntLiteral<'a> {
    /// A `-` came before it.
    pub negative: bool,
    /// The base its prefix selects.
    pub radix: u32,
    /// What follows the prefix and precedes the suffix: digits and `_`.
    pub digits: &'a str,
    /// The text after the digits, as `u8`; empty if there is none.
    pub suffix: &'a str,
}

impl<'a> IntLiteral<'a> {
    /// Takes `text` apart: an optional `-`, then `0x`, `0o` or `0b` if the
    /// base is not ten, the digits, and the suffix. A pattern's span may
    /// have a space after its `-`.
    pub fn new(text: &'a str) -> Self {
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, text),
        };
        let (body, suffix) = split_suffix(text);
        let prefixed = match body.as_bytes() {
            [b'0', letter, ..] => prefix_base(*letter),
            _ => None,
        };
        let (radix, digits) = match prefixed {
            Some(radix) => (radix, &body[PREFIX_LEN..]),
            None => (DECIMAL, body),
        };
        Self {
            negative,
            radix,
            digits,
            suffix,
        }
    }

    /// The value of each digit, skipping `_`; `None` for a character that is
    /// no digit of the base.
    pub fn digit_values(&self) -> impl Iterator<Item = Option<u32>> + 'a {
        let radix = self.radix;
        self.digits
            .chars()
            .filter(|&c| c != '_')
            .map(move |c| c.to_digit(radix))
    }

    /// The value of the digits, without the sign. `None` if there is no
    /// digit, a character is no digit of the base, or the value is over
    /// `u128::MAX`.
    pub fn magnitude(&self) -> Option<u128> {
        let radix = u128::from(self.radix);
        let mut value: u128 = 0;
        let mut any = false;
        for digit in self.digit_values() {
            value = value.checked_mul(radix)?.checked_add(u128::from(digit?))?;
            any = true;
        }
        any.then_some(value)
    }
}
