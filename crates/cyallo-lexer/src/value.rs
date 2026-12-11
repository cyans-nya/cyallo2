//! The value a text literal stands for: its source with the quotes taken
//! off and the escapes turned into what they mean.
//!
//! The lexer has already checked the literal (`string.rs`), so this only
//! decodes. A literal it would have reported gives `None`.

/// The quote that opens and closes a text literal.
const QUOTE: char = '"';

/// The letter that starts a raw literal, `r"..."` or `r#"..."#`.
const RAW: char = 'r';

/// The mark a raw literal's quotes are wrapped in.
const HASH: char = '#';

use crate::number::HEX_RADIX;

/// The letter before a byte literal's quote, `b'0'`.
const BYTE_PREFIX: char = 'b';

/// The quote around a `char` or byte literal.
const CHAR_QUOTE: char = '\'';

/// The character an escape stands for, read after its `\`: `n`, `x41`,
/// `u{1F600}`. The one rule for string, `char` and byte literals.
fn escape(chars: &mut impl Iterator<Item = char>) -> Option<char> {
    Some(match chars.next()? {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        '0' => '\0',
        '\\' => '\\',
        '\'' => '\'',
        '"' => '"',
        'x' => {
            let high = chars.next()?.to_digit(HEX_RADIX)?;
            let low = chars.next()?.to_digit(HEX_RADIX)?;
            char::from_u32(high * HEX_RADIX + low)?
        }
        'u' => {
            if chars.next()? != '{' {
                return None;
            }
            let mut value = 0_u32;
            loop {
                match chars.next()? {
                    '}' => break,
                    d => value = value.checked_mul(HEX_RADIX)? + d.to_digit(HEX_RADIX)?,
                }
            }
            char::from_u32(value)?
        }
        _ => return None,
    })
}

/// The code point a `char` literal, `'a'` or `'\u{e9}'`, or a byte literal,
/// `b'a'` or `b'\xFF'`, stands for. A byte's value is at most `0xFF`.
pub fn char_value(literal: &str) -> Option<u32> {
    let body = literal.strip_prefix(BYTE_PREFIX).unwrap_or(literal);
    let body = body.strip_prefix(CHAR_QUOTE)?.strip_suffix(CHAR_QUOTE)?;
    let mut chars = body.chars();
    let c = match chars.next()? {
        '\\' => escape(&mut chars)?,
        c => c,
    };
    chars.next().is_none().then_some(u32::from(c))
}

/// The text a text literal, `"a\tb"` or `r#"a"b"#`, stands for.
pub fn text_value(literal: &str) -> Option<String> {
    if let Some(raw) = literal.strip_prefix(RAW) {
        let hashes = raw.len() - raw.trim_start_matches(HASH).len();
        let body = raw[hashes..].strip_prefix(QUOTE)?;
        let body = body.strip_suffix(&raw[..hashes])?.strip_suffix(QUOTE)?;
        return Some(body.to_owned());
    }
    let body = literal.strip_prefix(QUOTE)?.strip_suffix(QUOTE)?;
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
        } else if chars.next_if(|c| matches!(c, '\n' | '\r')).is_some() {
            // A line continuation: the line break and the next line's
            // leading whitespace are dropped, as in Rust.
            while chars.next_if(|c| c.is_whitespace()).is_some() {}
        } else {
            out.push(escape(&mut chars)?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{char_value, text_value};

    #[test]
    fn escapes_raw_strings_and_continuations() {
        assert_eq!(text_value(r#""a\tb\n""#).as_deref(), Some("a\tb\n"));
        assert_eq!(text_value(r#""\x41\u{e9}\"\\""#).as_deref(), Some("Aé\"\\"));
        assert_eq!(
            text_value("\"one \\\n    two\"").as_deref(),
            Some("one two")
        );
        assert_eq!(
            text_value(r###"r#"a "quoted" b"#"###).as_deref(),
            Some("a \"quoted\" b")
        );
        assert_eq!(text_value(r#"r"\n""#).as_deref(), Some("\\n"));
        assert_eq!(text_value("\"héllo\"").as_deref(), Some("héllo"));
        assert_eq!(text_value(r#""\q""#), None);
        assert_eq!(text_value("b\"x\""), None);
    }

    #[test]
    fn char_and_byte_literals_decode_every_escape() {
        let cases = [
            ("'a'", 0x61),
            ("'é'", 0xE9),
            ("'\\n'", 0x0A),
            ("'\\r'", 0x0D),
            ("'\\t'", 0x09),
            ("'\\0'", 0),
            ("'\\\\'", 0x5C),
            ("'\\''", 0x27),
            ("'\\\"'", 0x22),
            ("'\\x41'", 0x41),
            ("'\\x7F'", 0x7F),
            ("'\\u{41}'", 0x41),
            ("'\\u{D7FF}'", 0xD7FF),
            ("'\\u{E000}'", 0xE000),
            ("'\\u{10FFFF}'", 0x10_FFFF),
            ("b'a'", 0x61),
            ("b'\\n'", 0x0A),
            ("b'\\x41'", 0x41),
            ("b'\\xFF'", 0xFF),
            ("b'\\x80'", 0x80),
        ];
        for (text, value) in cases {
            assert_eq!(char_value(text), Some(value), "{text}");
        }
    }

    #[test]
    fn char_and_byte_literals_that_are_not_one_character_have_no_value() {
        for text in [
            "''",
            "'ab'",
            "'\\q'",
            "'\\u{D800}'",
            "'\\u{110000}'",
            "'\\u41'",
            "'\\xZZ'",
            "'\\x4'",
            "a",
            "'a",
            "b",
            "b'",
        ] {
            assert_eq!(char_value(text), None, "{text}");
        }
    }
}
