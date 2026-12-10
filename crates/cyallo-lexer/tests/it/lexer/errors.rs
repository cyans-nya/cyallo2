//! Lexing problems: what is reported, where, and what token is kept.

use super::*;

/// Lexes `bytes`, which must give exactly one error token with the
/// given diagnostics.
fn expect_error(bytes: &[u8], expected: &[LexError]) {
    let lexed = check_invariants(bytes);
    assert_eq!(lexed.diagnostics, expected, "{bytes:?}");
    assert!(lexed.tokens.kinds().contains(&K::Error), "{bytes:?}");
}

/// Lexes `bytes`, which must give exactly one token of the given kind (a
/// literal that keeps its kind despite the diagnostics) and no error token.
fn expect_kept_kind(bytes: &[u8], kind: K, expected: &[LexError]) {
    let lexed = check_invariants(bytes);
    assert_eq!(lexed.diagnostics, expected, "{bytes:?}");
    assert_eq!(lexed.tokens.kinds(), &[kind, K::Eof], "{bytes:?}");
}

#[test]
fn error_unterminated_string() {
    expect_error(
        b"\"abc",
        &[LexError::UnterminatedString { span: span(0, 4) }],
    );
    // A newline ends the string; the newline is whitespace.
    let lexed = check_invariants(b"\"abc\nx");
    assert_eq!(
        lexed.diagnostics,
        [LexError::UnterminatedString { span: span(0, 4) }]
    );
    assert_eq!(
        lexed.tokens.kinds(),
        &[K::Error, K::Whitespace, K::Ident, K::Eof]
    );
    expect_error(
        b"r#\"abc\"",
        &[LexError::UnterminatedString { span: span(0, 7) }],
    );
}

#[test]
fn a_line_break_ends_a_text_or_byte_string() {
    // `\n`, `\r\n` and a lone `\r` all end the string before the line break,
    // and the line break stays whitespace. One missing quote, one error.
    for (text, whitespace) in [
        ("\"abc\nx", "\n"),
        ("\"abc\r\nx", "\r\n"),
        ("\"abc\rx", "\r"),
        ("b\"abc\nx", "\n"),
    ] {
        let end = u32::try_from(text.find(whitespace).expect("the text has a line break"))
            .expect("a short test string");
        let lexed = check_invariants(text.as_bytes());
        assert_eq!(
            without_carriage_returns(&lexed.diagnostics),
            [LexError::UnterminatedString { span: span(0, end) }],
            "{text:?}"
        );
        assert_eq!(
            lexed.tokens.kinds(),
            &[K::Error, K::Whitespace, K::Ident, K::Eof],
            "{text:?}"
        );
    }
}

#[test]
fn a_backslash_continues_a_text_string_over_a_line_break() {
    for text in ["\"a\\\nb\"", "\"a\\\r\nb\""] {
        assert_eq!(sig(text), [(K::Str, text)], "{text:?}");
        assert!(
            without_carriage_returns(&lex_text(text).diagnostics).is_empty(),
            "{text:?}"
        );
    }
    // Not in a byte string: there it is an unknown escape, and the literal
    // still ends at its closing quote.
    let text = "b\"a\\\nb\"";
    assert_eq!(sig(text), [(K::ByteStr, text)]);
    assert_eq!(lex_text(text).diagnostics.len(), 1);
    // A backslash before a lone `\r` is an unknown escape too.
    let text = "\"a\\\rb\"";
    assert_eq!(sig(text), [(K::Str, text)]);
    assert_eq!(
        without_carriage_returns(&lex_text(text).diagnostics).len(),
        1
    );
}

#[test]
fn a_raw_string_may_span_lines() {
    for text in ["r\"a\nb\"", "r#\"a\r\nb\"#", "br\"a\nb\"", "r\"a\rb\""] {
        let kind = if text.starts_with('b') {
            K::ByteStr
        } else {
            K::Str
        };
        assert_eq!(sig(text), [(kind, text)], "{text:?}");
        assert!(
            without_carriage_returns(&lex_text(text).diagnostics).is_empty(),
            "{text:?}"
        );
    }
    // Only the closing quote and hashes end it: without them the rest of the
    // file is the string, and the error is at its end.
    let lexed = check_invariants(b"r\"abc\nlet x = 1;\n");
    assert_eq!(
        lexed.diagnostics,
        [LexError::UnterminatedString { span: span(0, 17) }]
    );
}

#[test]
fn error_unterminated_block_comment() {
    expect_error(
        b"/* abc",
        &[LexError::UnterminatedBlockComment { span: span(0, 6) }],
    );
    expect_error(
        b"/* a /* b */",
        &[LexError::UnterminatedBlockComment { span: span(0, 12) }],
    );
}

#[test]
fn error_invalid_byte() {
    expect_error(
        b"`",
        &[LexError::InvalidByte {
            span: span(0, 1),
            byte: b'`',
        }],
    );
    expect_error(
        b"\x01",
        &[LexError::InvalidByte {
            span: span(0, 1),
            byte: 1,
        }],
    );
    expect_error(
        b"\\",
        &[LexError::InvalidByte {
            span: span(0, 1),
            byte: b'\\',
        }],
    );
}

#[test]
fn error_bad_escape() {
    // A bad escape is reported, but the literal keeps its kind.
    let bad = |text: &str, kind, problem, start, end| {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::BadEscape {
                span: span(start, end),
                problem,
            }],
        );
    };
    bad(r#""\q""#, K::Str, EscapeProblem::Unknown, 1, 3);
    bad(r#""\xZZ""#, K::Str, EscapeProblem::HexTooShort, 1, 3);
    bad(r#""\x1""#, K::Str, EscapeProblem::HexTooShort, 1, 4);
    bad(r#""\x80""#, K::Str, EscapeProblem::HexOutOfRange, 1, 5);
    bad(r#""\u12""#, K::Str, EscapeProblem::UnicodeSyntax, 1, 3);
    bad(r#""\u{}""#, K::Str, EscapeProblem::UnicodeSyntax, 1, 4);
    bad(
        r#""\u{110000}""#,
        K::Str,
        EscapeProblem::UnicodeValue,
        1,
        11,
    );
    // In bytes the whole `\u{..}` is the bad escape, and the literal closes.
    bad(
        r#"b"\u{41}""#,
        K::ByteStr,
        EscapeProblem::UnicodeInBytes,
        2,
        8,
    );
    bad(r"b'\u{41}'", K::Byte, EscapeProblem::UnicodeInBytes, 2, 8);
    bad(r"'\q'", K::Char, EscapeProblem::Unknown, 1, 3);
}

#[test]
fn bad_escape_in_an_unfinished_literal_is_still_an_error_token() {
    // The unterminated string spoils the token, even though it also has a
    // bad escape.
    let lexed = check_invariants(b"\"\\q");
    assert_eq!(lexed.tokens.kinds(), &[K::Error, K::Eof]);
    assert_eq!(lexed.diagnostics.len(), 2);
}

#[test]
fn unknown_escape_covers_the_whole_character() {
    // The escaped character is 2, 3 and 4 bytes long: one error each, and the
    // literal still closes.
    for (text, kind, end) in [
        ("\"\\é\"", K::Str, 4),
        ("'\\日'", K::Char, 5),
        ("\"\\😀\"", K::Str, 6),
    ] {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::BadEscape {
                span: span(1, end),
                problem: EscapeProblem::Unknown,
            }],
        );
        check_char_boundaries(text, &lex_text(text));
    }
}

#[test]
fn bad_lead_byte_in_a_char_literal_takes_one_byte() {
    // `0xFF` announces no valid sequence, so the literal ends right after it
    // instead of swallowing the following bytes.
    let lexed = check_invariants(b"'\xFF abc\ndef");
    assert_eq!(
        lexed.tokens.kinds(),
        &[
            K::Error,
            K::Whitespace,
            K::Ident,
            K::Whitespace,
            K::Ident,
            K::Eof
        ]
    );
    assert_eq!(lexed.tokens.starts(), &[0, 2, 3, 6, 7, 10]);
}

#[test]
fn error_bad_char_literal() {
    expect_error(b"''", &[LexError::BadCharLiteral { span: span(0, 2) }]);
    expect_error(b"'", &[LexError::BadCharLiteral { span: span(0, 1) }]);
    expect_error(b"'\\n", &[LexError::BadCharLiteral { span: span(0, 3) }]);
    // A line break never belongs to a char: the literal ends before it.
    for text in [&b"'\n"[..], b"'\r", b"'\r\n"] {
        let lexed = check_invariants(text);
        assert_eq!(
            without_carriage_returns(&lexed.diagnostics),
            [LexError::BadCharLiteral { span: span(0, 1) }],
            "{text:?}"
        );
    }
}

#[test]
fn error_invalid_utf8() {
    expect_error(b"\"a\xFFb\"", &[LexError::InvalidUtf8 { span: span(2, 3) }]);
    expect_error(b"// a\xFF", &[LexError::InvalidUtf8 { span: span(4, 5) }]);
    expect_error(b"/* \xC3 */", &[LexError::InvalidUtf8 { span: span(3, 4) }]);
    expect_error(b"ab\xC3", &[LexError::InvalidUtf8 { span: span(2, 3) }]);
}

#[test]
fn error_non_xid_identifier() {
    expect_error(
        "a→b".as_bytes(),
        &[LexError::NonXidIdentifier {
            span: span(1, 4),
            found: '→',
        }],
    );
    expect_error(
        "\u{1F600}".as_bytes(),
        &[LexError::NonXidIdentifier {
            span: span(0, 4),
            found: '\u{1F600}',
        }],
    );
}

#[test]
fn error_number_problems() {
    // A number with a defect keeps its kind, and the problem is reported.
    let kept = |text: &str, kind, error| expect_kept_kind(text.as_bytes(), kind, &[error]);
    kept(
        "0x",
        K::Int,
        LexError::MissingDigits {
            span: span(0, 2),
            base: 16,
        },
    );
    kept(
        "0b12",
        K::Int,
        LexError::InvalidDigit {
            span: span(3, 4),
            base: 2,
        },
    );
    kept(
        "0o9",
        K::Int,
        LexError::InvalidDigit {
            span: span(2, 3),
            base: 8,
        },
    );
    for (text, base) in [("0X1F", 16), ("0O7", 8), ("0B1", 2)] {
        kept(
            text,
            K::Int,
            LexError::UppercaseBasePrefix {
                span: span(0, 2),
                base,
            },
        );
    }
    // An exponent needs a digit; underscores alone do not count.
    for (text, end) in [("1e", 2), ("1e+", 3), ("1e_", 3)] {
        kept(
            text,
            K::Float,
            LexError::MissingExponentDigits { span: span(1, end) },
        );
    }
    kept(
        "1.5e-",
        K::Float,
        LexError::MissingExponentDigits { span: span(3, 5) },
    );
}

#[test]
fn error_non_ascii_number_suffix() {
    // The whole identifier-like run is the suffix: one mistake, one error.
    for (text, kind, start, end) in [
        ("1é", K::Int, 1, 3),
        ("1_éa", K::Int, 2, 5),
        ("0xAé", K::Int, 3, 5),
        ("1.5éx", K::Float, 3, 6),
        ("1ab日本", K::Int, 3, 9),
    ] {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::NonAsciiNumberSuffix {
                span: span(start, end),
            }],
        );
        check_char_boundaries(text, &lex_text(text));
    }
}

#[test]
fn error_invalid_number_suffix() {
    // A suffix is `f`, `i` or `u` followed by digits; anything else is
    // reported over the whole suffix, and the number keeps its kind.
    for (text, kind, start, end) in [
        ("1abc", K::Int, 1, 4),
        ("1f", K::Int, 1, 2),
        ("1u", K::Int, 1, 2),
        ("1x8", K::Int, 1, 3),
        ("1i32x", K::Int, 1, 5),
        ("1fsize", K::Int, 1, 6),
        ("1usizes", K::Int, 1, 7),
        ("1siz", K::Int, 1, 4),
        ("0xFFz", K::Int, 4, 5),
        ("1.5f", K::Float, 3, 4),
    ] {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::InvalidNumberSuffix {
                span: span(start, end),
            }],
        );
    }
}

#[test]
fn error_display_has_text() {
    let lexed = lex_text("\"abc");
    assert_eq!(
        lexed.diagnostics[0].to_string(),
        "unterminated string literal"
    );
}
