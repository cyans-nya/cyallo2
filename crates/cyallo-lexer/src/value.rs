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

/// Radix of the digits in `\x` and `\u{..}`.
const HEX_RADIX: u32 = 16;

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
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'x' => {
                let high = chars.next()?.to_digit(HEX_RADIX)?;
                let low = chars.next()?.to_digit(HEX_RADIX)?;
                out.push(char::from_u32(high * HEX_RADIX + low)?);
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
                out.push(char::from_u32(value)?);
            }
            // A line continuation: the line break and the next line's
            // leading whitespace are dropped, as in Rust.
            '\n' | '\r' => while chars.next_if(|c| c.is_whitespace()).is_some() {},
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::text_value;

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
}
