//! Strings, byte strings, raw strings, char literals, lifetimes, escapes.
//!
//! Follows Rust, with these limits: no `c"..."` strings, no raw
//! identifiers (`r#name`), no non-ASCII check inside byte literals, and
//! lifetimes are ASCII only.
//!
//! Line breaks. A text or byte string, and a char, must end on the line it
//! starts on: a line break (`\n` or `\r`) before the closing quote is
//! reported as an unterminated string, so a missing quote only spoils its own
//! line. A string continues on the next line only with a backslash right
//! before the line break (text strings only). Raw strings may span lines: only
//! their closing quote and hashes end them.

use crate::error::{EscapeProblem, LexError, Span};
use crate::simd::find_string_special;
use crate::source::SourceBuffer;
use crate::syntax::TokenKind;
use crate::unicode::check_utf8;

/// Highest `\x` value allowed in text (ASCII).
const MAX_TEXT_HEX_ESCAPE: u32 = 0x7F;

/// Hex digits in a `\x` escape.
const HEX_ESCAPE_DIGITS: usize = 2;

/// Most hex digits in a `\u{..}` escape.
const MAX_UNICODE_DIGITS: usize = 6;

/// Length of a backslash plus the escape letter.
const SIMPLE_ESCAPE_LEN: usize = 2;

/// Radix of hex digits.
const HEX_RADIX: u32 = 16;

/// Length of the backslash that starts an escape.
const BACKSLASH_LEN: usize = 1;

/// Length of a byte that does not belong to a well-formed UTF-8 sequence.
const STRAY_BYTE_LEN: usize = 1;

/// Fewest bytes in a multi-byte UTF-8 sequence.
const MIN_MULTI_BYTE_LEN: usize = 2;

/// Most bytes in a UTF-8 sequence.
const MAX_UTF8_LEN: usize = 4;

/// Selects the two high bits of a UTF-8 continuation byte (`10xxxxxx`).
const CONTINUATION_MASK: u8 = 0b1100_0000;

/// The value of those two bits in a continuation byte.
const CONTINUATION_TAG: u8 = 0b1000_0000;

/// Checks the escape whose backslash is at `at`. Returns its length in
/// bytes (always at least 1) and the problem, if any. An unknown escape
/// covers the whole escaped character, so it never ends inside a UTF-8
/// sequence.
///
/// Valid, as in Rust: `\n \r \t \\ \0 \' \"`, `\xHH` (up to `\x7F` in text),
/// `\u{H..}` (text only), and a backslash before a newline (line
/// continuation, text only).
fn check_escape(
    b: &[u8],
    at: usize,
    len: usize,
    bytes_mode: bool,
) -> (usize, Option<EscapeProblem>) {
    if at + 1 >= len {
        // A backslash at the very end: the unterminated literal is reported.
        return (1, None);
    }
    match b[at + 1] {
        b'n' | b'r' | b't' | b'\\' | b'0' | b'\'' | b'"' => (SIMPLE_ESCAPE_LEN, None),
        b'\n' if !bytes_mode => (SIMPLE_ESCAPE_LEN, None),
        b'\r' if !bytes_mode && b[at + 2] == b'\n' => (SIMPLE_ESCAPE_LEN + 1, None),
        b'x' => check_hex_escape(b, at, bytes_mode),
        b'u' => {
            // Bytes take no `\u`, but the whole `\u{..}` is still skipped, so
            // the literal ends where it should.
            let (len, problem) = check_unicode_escape(b, at);
            let problem = if bytes_mode {
                Some(EscapeProblem::UnicodeInBytes)
            } else {
                problem
            };
            (len, problem)
        }
        _ => (
            BACKSLASH_LEN + char_len(b, at + BACKSLASH_LEN),
            Some(EscapeProblem::Unknown),
        ),
    }
}

/// `\xHH`, the backslash at `at`.
fn check_hex_escape(b: &[u8], at: usize, bytes_mode: bool) -> (usize, Option<EscapeProblem>) {
    let digits_at = at + SIMPLE_ESCAPE_LEN;
    let found = b[digits_at..digits_at + HEX_ESCAPE_DIGITS]
        .iter()
        .take_while(|d| d.is_ascii_hexdigit())
        .count();
    let len = SIMPLE_ESCAPE_LEN + found;
    if found < HEX_ESCAPE_DIGITS {
        return (len, Some(EscapeProblem::HexTooShort));
    }
    let value = char::from(b[digits_at])
        .to_digit(HEX_RADIX)
        .zip(char::from(b[digits_at + 1]).to_digit(HEX_RADIX))
        .map(|(high, low)| high * HEX_RADIX + low);
    match value {
        Some(v) if !bytes_mode && v > MAX_TEXT_HEX_ESCAPE => {
            (len, Some(EscapeProblem::HexOutOfRange))
        }
        _ => (len, None),
    }
}

/// `\u{H..}`, the backslash at `at`.
fn check_unicode_escape(b: &[u8], at: usize) -> (usize, Option<EscapeProblem>) {
    let open = at + SIMPLE_ESCAPE_LEN;
    if b[open] != b'{' {
        return (SIMPLE_ESCAPE_LEN, Some(EscapeProblem::UnicodeSyntax));
    }
    let mut value = 0_u32;
    let mut digits = 0_usize;
    let mut cursor = open + 1;
    while digits < MAX_UNICODE_DIGITS {
        let Some(digit) = char::from(b[cursor]).to_digit(HEX_RADIX) else {
            break;
        };
        value = value * HEX_RADIX + digit;
        digits += 1;
        cursor += 1;
    }
    if digits == 0 || b[cursor] != b'}' {
        return (cursor - at, Some(EscapeProblem::UnicodeSyntax));
    }
    let len = cursor + 1 - at;
    if char::from_u32(value).is_none() {
        return (len, Some(EscapeProblem::UnicodeValue));
    }
    (len, None)
}

/// Records a bad escape as a diagnostic.
fn report_escape(
    at: usize,
    len: usize,
    problem: Option<EscapeProblem>,
    out: &mut impl Extend<LexError>,
) {
    if let Some(problem) = problem {
        out.extend([LexError::BadEscape {
            span: Span::new(at, at + len),
            problem,
        }]);
    }
}

/// Scans a `"..."` body. `start` is the token start (it may include a `b`
/// prefix), `quote` the offset of the opening quote.
fn scan_string(
    src: &SourceBuffer,
    start: usize,
    quote: usize,
    bytes_mode: bool,
    diagnostics: &mut impl Extend<LexError>,
) -> (TokenKind, usize) {
    let kind = if bytes_mode {
        TokenKind::ByteStr
    } else {
        TokenKind::Str
    };
    let len = src.len();
    let padded = src.padded();
    let mut at = quote + 1;
    loop {
        at = find_string_special::<true, true>(src, at);
        if at >= len || matches!(padded[at], b'\n' | b'\r') {
            diagnostics.extend([LexError::UnterminatedString {
                span: Span::new(start, at),
            }]);
            return (kind, at);
        }
        if padded[at] == b'"' {
            let end = at + 1;
            check_text(src, start, end, bytes_mode, diagnostics);
            return (kind, end);
        }
        let (escape_len, problem) = check_escape(padded, at, len, bytes_mode);
        report_escape(at, escape_len, problem, diagnostics);
        at += escape_len;
    }
}

/// Scans a `"..."` string whose opening quote is at `start`.
pub fn scan_text_string(
    src: &SourceBuffer,
    start: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> (TokenKind, usize) {
    scan_string(src, start, start, false, diagnostics)
}

/// UTF-8 check of a finished text literal. Byte strings may hold any byte.
fn check_text(
    src: &SourceBuffer,
    start: usize,
    end: usize,
    bytes_mode: bool,
    diagnostics: &mut impl Extend<LexError>,
) {
    if !bytes_mode {
        check_utf8(&src.bytes()[start..end], start, diagnostics);
    }
}

/// Counts `#` bytes from `at`, and returns the count if a `"` follows.
fn raw_string_hashes(b: &[u8], mut at: usize) -> Option<usize> {
    let first = at;
    while b[at] == b'#' {
        at += 1;
    }
    (b[at] == b'"').then_some(at - first)
}

/// Scans a raw string. `quote` is the opening quote, `hashes` the number of
/// `#` before it. The body ends at `"` plus the same number of `#`.
fn scan_raw_string(
    src: &SourceBuffer,
    start: usize,
    quote: usize,
    hashes: usize,
    bytes_mode: bool,
    diagnostics: &mut impl Extend<LexError>,
) -> (TokenKind, usize) {
    let kind = if bytes_mode {
        TokenKind::ByteStr
    } else {
        TokenKind::Str
    };
    let len = src.len();
    let padded = src.padded();
    let mut at = quote + 1;
    loop {
        at = find_string_special::<false, false>(src, at);
        if at >= len {
            diagnostics.extend([LexError::UnterminatedString {
                span: Span::new(start, len),
            }]);
            return (kind, len);
        }
        // The closing hashes must be real source, not padding.
        let end = at + 1 + hashes;
        if end <= len && padded[at + 1..end].iter().all(|&b| b == b'#') {
            check_text(src, start, end, bytes_mode, diagnostics);
            return (kind, end);
        }
        at += 1;
    }
}

/// Tries to scan a literal that starts with the letter `b` or `r`
/// (`b"`, `b'`, `br"`, `r"`, `r#"`, ...). Returns `None` if it is just an
/// identifier.
pub fn scan_prefixed(
    src: &SourceBuffer,
    start: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> Option<(TokenKind, usize)> {
    let b = src.padded();
    let bytes_mode = b[start] == b'b';
    let mut at = start;
    if bytes_mode {
        match b[start + 1] {
            b'"' => return Some(scan_string(src, start, start + 1, true, diagnostics)),
            b'\'' => return Some(scan_char(src, start, start + 1, true, diagnostics)),
            b'r' => at += 1,
            _ => return None,
        }
    }
    // `at` is now the `r` of a raw string, if this is one.
    if b[at] != b'r' {
        return None;
    }
    let hashes = raw_string_hashes(b, at + 1)?;
    let quote = at + 1 + hashes;
    Some(scan_raw_string(
        src,
        start,
        quote,
        hashes,
        bytes_mode,
        diagnostics,
    ))
}

/// Length of the character at `at`: the UTF-8 length its lead byte announces,
/// if the continuation bytes that follow are well formed. Anything else (an
/// ASCII byte, a stray continuation byte, a bad lead byte, a truncated
/// sequence) is one byte. The padding after the real end is zero, so a
/// truncated sequence at the end of input is also one byte.
fn char_len(b: &[u8], at: usize) -> usize {
    let announced = b[at].leading_ones() as usize;
    if !(MIN_MULTI_BYTE_LEN..=MAX_UTF8_LEN).contains(&announced) {
        return STRAY_BYTE_LEN;
    }
    let tail = &b[at + 1..at + announced];
    if tail
        .iter()
        .all(|&c| c & CONTINUATION_MASK == CONTINUATION_TAG)
    {
        announced
    } else {
        STRAY_BYTE_LEN
    }
}

/// Scans a char literal or a lifetime at the `'` at `quote`.
pub fn scan_quote(
    src: &SourceBuffer,
    start: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> (TokenKind, usize) {
    scan_char(src, start, start, false, diagnostics)
}

/// Scans `'x'` (or `b'x'`), or a lifetime `'name` when `bytes_mode` is off.
fn scan_char<D: Extend<LexError>>(
    src: &SourceBuffer,
    start: usize,
    quote: usize,
    bytes_mode: bool,
    diagnostics: &mut D,
) -> (TokenKind, usize) {
    let b = src.padded();
    let len = src.len();
    let kind = if bytes_mode {
        TokenKind::Byte
    } else {
        TokenKind::Char
    };
    let first = quote + 1;
    let bad = |end: usize, diagnostics: &mut D| {
        diagnostics.extend([LexError::BadCharLiteral {
            span: Span::new(start, end),
        }]);
        (kind, end)
    };
    if first >= len {
        return bad(first.min(len), diagnostics);
    }
    let body_len = match b[first] {
        b'\\' => {
            let (escape_len, problem) = check_escape(b, first, len, bytes_mode);
            report_escape(first, escape_len, problem, diagnostics);
            escape_len
        }
        // `''` is one empty literal; a line break never belongs to a char.
        b'\'' => return bad(first + 1, diagnostics),
        b'\n' | b'\r' => return bad(first, diagnostics),
        lead if lead.is_ascii() => {
            let is_lifetime = !bytes_mode
                && b[first + 1] != b'\''
                && (lead.is_ascii_alphabetic() || lead == b'_');
            if is_lifetime {
                let mut at = first;
                while b[at].is_ascii_alphanumeric() || b[at] == b'_' {
                    at += 1;
                }
                return (TokenKind::Lifetime, at);
            }
            1
        }
        _ if bytes_mode => return bad(first, diagnostics),
        _ => char_len(b, first),
    };
    let close = first + body_len;
    if close < len && b[close] == b'\'' {
        check_text(src, start, close + 1, bytes_mode, diagnostics);
        return (kind, close + 1);
    }
    bad(close.min(len), diagnostics)
}
