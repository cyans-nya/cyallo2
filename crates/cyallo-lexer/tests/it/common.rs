//! Helpers shared by the integration tests.

use cyallo_lexer::{Interner, Lexed, SourceBuffer, TokenKind, lex};

/// Builds a padded buffer, which cannot fail for test sizes.
pub fn buffer(bytes: &[u8]) -> SourceBuffer {
    SourceBuffer::new(bytes).expect("test input is small")
}

/// Lexes text with a fresh interner.
pub fn lex_text(text: &str) -> Lexed {
    let src = buffer(text.as_bytes());
    lex(&src, &Interner::new())
}

/// The non-trivia tokens as (kind, text).
pub fn significant<'a>(text: &'a str, lexed: &Lexed) -> Vec<(TokenKind, &'a str)> {
    let t = &lexed.tokens;
    (0..t.len())
        .filter_map(|i| {
            let kind = t.kind(i)?;
            if kind.is_trivia() || kind == TokenKind::Eof {
                return None;
            }
            let span = t.span(i)?;
            Some((kind, &text[span.start as usize..span.end as usize]))
        })
        .collect()
}
