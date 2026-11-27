//! The token stream, stored as parallel arrays (struct of arrays).

use crate::error::{LexError, Span, to_offset};
use crate::interner::Symbol;
use crate::syntax::TokenKind;

/// Tokens as parallel arrays: a `u8` kind and a `u32` start offset each.
///
/// A token ends where the next one starts, so there is no length array.
/// The last token is always [`TokenKind::Eof`], at the source length.
/// Whitespace and comments are tokens too (trivia), so the tokens cover
/// every byte of the source exactly once.
#[derive(Clone, Debug, Default)]
pub struct Tokens {
    kinds: Vec<TokenKind>,
    starts: Vec<u32>,
    /// One symbol per [`TokenKind::Ident`] token, in token order.
    ///
    /// Only identifiers have a symbol, so a per-token array would waste
    /// 4 bytes on every punctuation and trivia token. The reader keeps a
    /// cursor: the k-th `Ident` token owns `idents[k]`. Keywords need no
    /// entry, their kind says it all.
    pub idents: Vec<Symbol>,
}

impl Tokens {
    /// Empty token arrays with room for `capacity` tokens.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            kinds: Vec::with_capacity(capacity),
            starts: Vec::with_capacity(capacity),
            idents: Vec::new(),
        }
    }

    /// Appends a token that starts at byte `start`.
    pub fn push(&mut self, kind: TokenKind, start: usize) {
        self.kinds.push(kind);
        self.starts.push(to_offset(start));
    }

    /// Number of tokens, including the final `Eof`.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    /// True if there are no tokens (never the case after lexing).
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// The kind array.
    pub fn kinds(&self) -> &[TokenKind] {
        &self.kinds
    }

    /// The start-offset array.
    pub fn starts(&self) -> &[u32] {
        &self.starts
    }

    /// Kind of token `i`.
    pub fn kind(&self, i: usize) -> Option<TokenKind> {
        self.kinds.get(i).copied()
    }

    /// Start offset of token `i`.
    pub fn start(&self, i: usize) -> Option<u32> {
        self.starts.get(i).copied()
    }

    /// End offset of token `i`: the start of token `i + 1`. The `Eof`
    /// token is empty, so its end is its start.
    pub fn end(&self, i: usize) -> Option<u32> {
        let start = self.start(i)?;
        Some(self.start(i + 1).unwrap_or(start))
    }

    /// Source range of token `i`.
    pub fn span(&self, i: usize) -> Option<Span> {
        Some(Span {
            start: self.start(i)?,
            end: self.end(i)?,
        })
    }
}

/// The result of lexing one file.
#[derive(Clone, Debug, Default)]
pub struct Lexed {
    /// The token stream.
    pub tokens: Tokens,
    /// Every problem found, in source order.
    ///
    /// **Source with any diagnostic must not be run**, whether it is a file
    /// of the module tree or code loaded at runtime. Do not use error tokens
    /// as the signal: a literal with a bad escape keeps its kind, and the
    /// problem is only here.
    pub diagnostics: Vec<LexError>,
}
