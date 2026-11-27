//! The main loop: classify the first byte, scan one token, repeat.
//!
//! Every iteration consumes at least one byte, and no scanner goes past
//! the real end, so the tokens cover every byte exactly once.

use crate::class::{ByteClass, Classify, MatchDispatch};
use crate::error::{LexError, Span};
use crate::interner::Interner;
use crate::number::{scan_number, scan_tuple_index};
use crate::simd::{ident_run, skip_whitespace};
use crate::source::SourceBuffer;
use crate::string::{scan_prefixed, scan_quote, scan_text_string};
use crate::syntax::{KEYWORDS, TokenKind, scan_punct};
use crate::token::{Lexed, Tokens};
use crate::trivia::{NESTED_BLOCK_COMMENTS, scan_block_comment, scan_line_comment};
use crate::unicode::{check_ascii_ident, check_unicode_ident};

/// Rough bytes per token, used only to size the arrays up front.
const ESTIMATED_BYTES_PER_TOKEN: usize = 4;

/// Lexes `src` with the default dispatch.
pub fn lex(src: &SourceBuffer, interner: &Interner) -> Lexed {
    lex_with::<MatchDispatch>(src, interner)
}

/// Lexes `src` with a chosen first-byte classifier. Exists so the
/// benchmark can compare `match` against a table.
pub fn lex_with<C: Classify>(src: &SourceBuffer, interner: &Interner) -> Lexed {
    let mut lexer = Lexer {
        src,
        interner,
        tokens: Tokens::with_capacity(src.len() / ESTIMATED_BYTES_PER_TOKEN + 1),
        diagnostics: Vec::new(),
        after_dot: false,
    };
    let end = src.len();
    let mut pos = 0;
    while pos < end {
        let errors_before = lexer.diagnostics.len();
        let (mut kind, next) = lexer.scan_token::<C>(pos);
        if !kind.is_trivia() {
            lexer.after_dot = kind == TokenKind::Dot;
        }
        // A token with a problem is an error token, whatever it looked like,
        // unless the problem is only a bad escape inside a literal.
        if lexer.diagnostics[errors_before..]
            .iter()
            .any(LexError::invalidates_token)
        {
            kind = TokenKind::Error;
        }
        lexer.tokens.push(kind, pos);
        pos = next;
    }
    lexer.tokens.push(TokenKind::Eof, end);
    Lexed {
        tokens: lexer.tokens,
        diagnostics: lexer.diagnostics,
    }
}

/// Lexer state for one file.
struct Lexer<'a> {
    src: &'a SourceBuffer,
    interner: &'a Interner,
    tokens: Tokens,
    diagnostics: Vec<LexError>,
    /// True if the last token that is not trivia was a `.`. A number right
    /// after it is a tuple index, as in `x.0.1`.
    after_dot: bool,
}

impl Lexer<'_> {
    /// Scans the token at `start` (`start < len`). Returns its kind and end,
    /// with `end > start`.
    fn scan_token<C: Classify>(&mut self, start: usize) -> (TokenKind, usize) {
        let b = self.src.padded();
        match C::class(b[start]) {
            ByteClass::Whitespace => (TokenKind::Whitespace, skip_whitespace(self.src, start)),
            ByteClass::IdentStart | ByteClass::High => self.scan_ident(start),
            ByteClass::StrPrefix => match scan_prefixed(self.src, start, &mut self.diagnostics) {
                Some(found) => found,
                None => self.scan_ident(start),
            },
            ByteClass::Digit if self.after_dot => {
                (TokenKind::Int, scan_tuple_index(self.src, start))
            }
            ByteClass::Digit => scan_number(self.src, start, &mut self.diagnostics),
            ByteClass::DoubleQuote => scan_text_string(self.src, start, &mut self.diagnostics),
            ByteClass::SingleQuote => scan_quote(self.src, start, &mut self.diagnostics),
            ByteClass::Slash => self.scan_slash(start),
            ByteClass::Punct => self.scan_punct_token(start),
            ByteClass::Invalid => self.scan_invalid(start),
        }
    }

    /// `//`, `/*`, `/=` or `/`.
    fn scan_slash(&mut self, start: usize) -> (TokenKind, usize) {
        match self.src.padded()[start + 1] {
            b'/' => (
                TokenKind::LineComment,
                scan_line_comment(self.src, start, &mut self.diagnostics),
            ),
            b'*' => (
                TokenKind::BlockComment,
                scan_block_comment::<NESTED_BLOCK_COMMENTS>(self.src, start, &mut self.diagnostics),
            ),
            _ => self.scan_punct_token(start),
        }
    }

    /// Punctuation. The caller checked the byte is punctuation or `/`.
    fn scan_punct_token(&mut self, start: usize) -> (TokenKind, usize) {
        let b = self.src.padded();
        match scan_punct(b[start], b[start + 1], b[start + 2]) {
            Some((kind, len)) => (kind, start + len),
            None => self.scan_invalid(start),
        }
    }

    /// One byte that starts no token.
    fn scan_invalid(&mut self, start: usize) -> (TokenKind, usize) {
        self.diagnostics.push(LexError::InvalidByte {
            span: Span::new(start, start + 1),
            byte: self.src.padded()[start],
        });
        (TokenKind::Error, start + 1)
    }

    /// An identifier, keyword or `_`.
    fn scan_ident(&mut self, start: usize) -> (TokenKind, usize) {
        let run = ident_run(self.src, start);
        let bytes = &self.src.bytes()[start..run.end];
        if bytes == b"_" {
            return (TokenKind::Underscore, run.end);
        }
        // ASCII runs are valid UTF-8 and XID by construction (the first byte
        // is a letter or `_`, from the dispatch); only non-ASCII runs need
        // the slow check.
        let text = if run.non_ascii {
            check_unicode_ident(bytes, start, &mut self.diagnostics)
        } else {
            check_ascii_ident(bytes, start, &mut self.diagnostics)
        };
        let Some(text) = text else {
            return (TokenKind::Error, run.end);
        };
        match self.interner.intern(text) {
            // `is_keyword` guarantees the index is inside `KEYWORDS`.
            Ok(symbol) if symbol.is_keyword() => {
                let kind = KEYWORDS[symbol.0 as usize].1;
                // `as?` is one token when `?` directly follows `as` (S10 in
                // `docs/syntax.md`). The padding makes the lookahead safe.
                if kind == TokenKind::KwAs && self.src.padded()[run.end] == b'?' {
                    (TokenKind::AsQuestion, run.end + 1)
                } else {
                    (kind, run.end)
                }
            }
            Ok(symbol) => {
                self.tokens.idents.push(symbol);
                (TokenKind::Ident, run.end)
            }
            Err(_) => {
                self.diagnostics.push(LexError::SymbolTableFull {
                    span: Span::new(start, run.end),
                });
                (TokenKind::Error, run.end)
            }
        }
    }
}
