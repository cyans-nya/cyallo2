//! Comments. Whitespace is `simd::skip_whitespace`.

use crate::error::{LexError, Span};
use crate::simd::{find_block_delimiter, find_line_end};
use crate::source::SourceBuffer;
use crate::unicode::check_utf8;

/// Length of `//`, `/*` and `*/`.
const DELIMITER_LEN: usize = 2;

/// Whether `/* */` comments nest, as in Rust. PROVISIONAL: not decided, see
/// report. Set to `false` for C-style comments that end at the first `*/`.
pub const NESTED_BLOCK_COMMENTS: bool = true;

/// Scans `// ...` from `start` (at the first `/`). Returns the end: the
/// newline, which is left for the whitespace token, or the end of input.
pub fn scan_line_comment(
    src: &SourceBuffer,
    start: usize,
    diagnostics: &mut Vec<LexError>,
) -> usize {
    let end = find_line_end(src, start + DELIMITER_LEN);
    check_utf8(&src.bytes()[start..end], start, diagnostics);
    end
}

/// Scans `/* ... */` from `start` (at the `/`). An unfinished comment ends
/// at the end of input and gets a diagnostic.
pub fn scan_block_comment<const NESTED: bool>(
    src: &SourceBuffer,
    start: usize,
    diagnostics: &mut Vec<LexError>,
) -> usize {
    let len = src.len();
    let padded = src.padded();
    let mut depth = 1_usize;
    let mut at = start + DELIMITER_LEN;
    while depth > 0 {
        let found = find_block_delimiter::<NESTED>(src, at);
        if found >= len {
            diagnostics.push(LexError::UnterminatedBlockComment {
                span: Span::new(start, len),
            });
            return len;
        }
        if padded[found] == b'*' {
            depth -= 1;
        } else {
            depth += 1;
        }
        at = found + DELIMITER_LEN;
    }
    check_utf8(&src.bytes()[start..at], start, diagnostics);
    at
}
