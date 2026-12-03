//! UTF-8 and Unicode identifier checks: the slow path of the lexer.
//! Pure-ASCII code never gets here.

use crate::error::{LexError, Span};

/// Reports the first invalid UTF-8 sequence in `bytes`, if any.
/// `base` is the source offset of `bytes[0]`.
pub fn check_utf8(bytes: &[u8], base: usize, diagnostics: &mut impl Extend<LexError>) {
    if bytes.is_ascii() {
        return;
    }
    if let Err(error) = std::str::from_utf8(bytes) {
        let start = base + error.valid_up_to();
        let bad_len = error
            .error_len()
            .unwrap_or(bytes.len() - error.valid_up_to());
        diagnostics.extend([LexError::InvalidUtf8 {
            span: Span::new(start, start + bad_len),
        }]);
    }
}

/// Start of an identifier: XID_Start or `_`. The only use of `unicode-ident`
/// for starts; swap this function to change the Unicode data source.
fn is_ident_start(c: char) -> bool {
    c == '_' || unicode_ident::is_xid_start(c)
}

/// Continuation of an identifier: XID_Continue.
fn is_ident_continue(c: char) -> bool {
    unicode_ident::is_xid_continue(c)
}

/// Checks an identifier run that contains non-ASCII bytes. Returns the text
/// if it is valid UTF-8 made of one XID_Start and then XID_Continue
/// characters; otherwise pushes one diagnostic and returns `None`.
/// `base` is the source offset of `bytes[0]`.
pub fn check_unicode_ident<'a>(
    bytes: &'a [u8],
    base: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> Option<&'a str> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            check_utf8(bytes, base, diagnostics);
            return None;
        }
    };
    for (offset, c) in text.char_indices() {
        let allowed = if offset == 0 {
            is_ident_start(c)
        } else {
            is_ident_continue(c)
        };
        if !allowed {
            let start = base + offset;
            diagnostics.extend([LexError::NonXidIdentifier {
                span: Span::new(start, start + c.len_utf8()),
                found: c,
            }]);
            return None;
        }
    }
    Some(text)
}

/// Converts an ASCII identifier run to text. The run is ASCII by
/// construction, so the error path is not expected; it still reports
/// instead of panicking.
pub fn check_ascii_ident<'a>(
    bytes: &'a [u8],
    base: usize,
    diagnostics: &mut impl Extend<LexError>,
) -> Option<&'a str> {
    let text = std::str::from_utf8(bytes).ok();
    if text.is_none() {
        check_utf8(bytes, base, diagnostics);
    }
    text
}
