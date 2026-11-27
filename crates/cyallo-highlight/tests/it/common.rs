//! Helpers shared by the highlight tests.

use cyallo_highlight::{HighlightClass, highlight};
use cyallo_lexer::{Interner, SourceBuffer, lex};

/// Builds a padded buffer, which cannot fail for test sizes.
pub fn buffer(bytes: &[u8]) -> SourceBuffer {
    SourceBuffer::new(bytes).expect("test input is small")
}

/// Highlights `text` and returns each span's class with its source text.
pub fn highlighted(text: &str) -> Vec<(HighlightClass, &str)> {
    let lexed = lex(&buffer(text.as_bytes()), &Interner::new());
    highlight(&lexed)
        .iter()
        .map(|span| (span.class, &text[span.start as usize..span.end as usize]))
        .collect()
}
