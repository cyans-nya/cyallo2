//! Lexical syntax highlighting: maps each lexer token to a highlight class.
//!
//! Classes are purely lexical. Telling a function name from a variable
//! needs a parser, so both are [`HighlightClass::Identifier`].
//!
//! Nothing here reads the source text: the spans come from the token
//! stream alone.

use cyallo_lexer::{Lexed, TokenKind};

/// The lexical class of a token, used for coloring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightClass {
    /// A keyword, such as `fn`, `let` or `if`.
    Keyword,
    /// A line comment or a block comment.
    Comment,
    /// A string, byte string, char or byte literal.
    String,
    /// An integer or float literal.
    Number,
    /// A lifetime, such as `'a`.
    Lifetime,
    /// A name: an identifier or a lone `_`.
    Identifier,
    /// An operator, such as `+`, `==` or `->`.
    Operator,
    /// A bracket or delimiter: `( ) [ ] { }`, and `, ; : .`.
    Punctuation,
    /// Bad input that the lexer could not read.
    Error,
}

/// One highlighted token: its class and its byte range in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    /// Start byte offset, inclusive.
    pub start: u32,
    /// End byte offset, exclusive.
    pub end: u32,
    /// The class of the token.
    pub class: HighlightClass,
}

/// The class of a token kind, or `None` if nothing is highlighted
/// (whitespace and the end of input).
///
/// Keywords are found with [`TokenKind::is_keyword`], so new keyword kinds
/// need no change here. Any punctuation not listed as [`HighlightClass::Punctuation`]
/// is an operator.
pub fn class_of(kind: TokenKind) -> Option<HighlightClass> {
    let class = match kind {
        TokenKind::Eof | TokenKind::Whitespace => return None,
        TokenKind::Error => HighlightClass::Error,
        TokenKind::LineComment | TokenKind::BlockComment => HighlightClass::Comment,
        TokenKind::Ident | TokenKind::Underscore => HighlightClass::Identifier,
        TokenKind::Int | TokenKind::Float => HighlightClass::Number,
        TokenKind::Str | TokenKind::ByteStr | TokenKind::Char | TokenKind::Byte => {
            HighlightClass::String
        }
        TokenKind::Lifetime => HighlightClass::Lifetime,
        TokenKind::LParen
        | TokenKind::RParen
        | TokenKind::LBracket
        | TokenKind::RBracket
        | TokenKind::LBrace
        | TokenKind::RBrace
        | TokenKind::Comma
        | TokenKind::Semi
        | TokenKind::Colon
        | TokenKind::Dot
        | TokenKind::DotBrace => HighlightClass::Punctuation,
        TokenKind::AsQuestion => HighlightClass::Keyword,
        _ if kind.is_keyword() => HighlightClass::Keyword,
        _ => HighlightClass::Operator,
    };
    Some(class)
}

/// Highlights a lexed file: one span per highlighted token, in source
/// order. Whitespace and the end of input get no span.
pub fn highlight(lexed: &Lexed) -> Vec<HighlightSpan> {
    let tokens = &lexed.tokens;
    (0..tokens.len())
        .filter_map(|i| {
            let class = class_of(tokens.kind(i)?)?;
            let span = tokens.span(i)?;
            Some(HighlightSpan {
                start: span.start,
                end: span.end,
                class,
            })
        })
        .collect()
}
