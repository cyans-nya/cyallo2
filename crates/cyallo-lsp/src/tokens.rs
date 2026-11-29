//! Semantic tokens: the highlighter's spans in the LSP wire format.
//!
//! LSP sends tokens as one flat list, each token positioned relative to the
//! one before it, with lines and columns counted in UTF-16 code units. A
//! token may not span lines, so a multi-line comment or string becomes one
//! token per line.

use cyallo_highlight::{HighlightClass, HighlightSpan};

/// The token types the server uses. The order is the legend sent to the
/// client, and a token carries its type's position in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenType {
    Keyword,
    Comment,
    String,
    Number,
    Lifetime,
    Operator,
    Punctuation,
    Error,
}

impl TokenType {
    /// Every token type, in legend order.
    pub const ALL: [Self; 8] = [
        Self::Keyword,
        Self::Comment,
        Self::String,
        Self::Number,
        Self::Lifetime,
        Self::Operator,
        Self::Punctuation,
        Self::Error,
    ];

    /// The name in the legend. `keyword`, `comment`, `string`, `number` and
    /// `operator` are standard LSP types. The others are custom, so a client
    /// needs a rule to color them.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Comment => "comment",
            Self::String => "string",
            Self::Number => "number",
            Self::Lifetime => "lifetime",
            Self::Operator => "operator",
            Self::Punctuation => "punctuation",
            Self::Error => "error",
        }
    }

    /// The token type of a highlight class, or `None` for classes shown in
    /// the editor's normal text color (identifiers).
    pub const fn of_class(class: HighlightClass) -> Option<Self> {
        match class {
            HighlightClass::Keyword => Some(Self::Keyword),
            HighlightClass::Comment => Some(Self::Comment),
            HighlightClass::String => Some(Self::String),
            HighlightClass::Number => Some(Self::Number),
            HighlightClass::Lifetime => Some(Self::Lifetime),
            HighlightClass::Identifier => None,
            HighlightClass::Operator => Some(Self::Operator),
            HighlightClass::Punctuation => Some(Self::Punctuation),
            HighlightClass::Error => Some(Self::Error),
        }
    }

    /// The position of this type in [`TokenType::ALL`].
    const fn index(self) -> u32 {
        self as u32
    }
}

/// One token in LSP's relative encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodedToken {
    /// Lines since the previous token.
    pub delta_line: u32,
    /// UTF-16 columns since the previous token if it is on the same line,
    /// else the column from the start of the line.
    pub delta_start: u32,
    /// Length in UTF-16 code units.
    pub length: u32,
    /// Position in the legend, see [`TokenType::ALL`].
    pub token_type: u32,
}

/// A position that only moves forward through the text, counting lines and
/// UTF-16 columns as it goes, so a whole file is walked once.
struct Cursor {
    byte: usize,
    line: u32,
    column: u32,
}

impl Cursor {
    /// Moves to byte offset `to`. Returns `false`, and does not move, if
    /// `to` is behind the cursor or not on a character boundary.
    fn advance_to(&mut self, text: &str, to: usize) -> bool {
        let Some(passed) = text.get(self.byte..to) else {
            return false;
        };
        let mut chars = passed.chars().peekable();
        while let Some(c) = chars.next() {
            // `\n`, and a `\r` not followed by `\n`, end a line, as the
            // protocol says. In `\r\n` the `\n` ends it.
            let lone_cr = c == '\r' && chars.peek() != Some(&'\n') && !text[to..].starts_with('\n');
            if c == '\n' || lone_cr {
                self.line += 1;
                self.column = 0;
            } else {
                self.column += utf16_len_of_char(c);
            }
        }
        self.byte = to;
        true
    }
}

/// Length of one character in UTF-16 code units (1 or 2).
fn utf16_len_of_char(c: char) -> u32 {
    u32::try_from(c.len_utf16()).unwrap_or(u32::MAX)
}

/// Length of `text` in UTF-16 code units.
fn utf16_len(text: &str) -> u32 {
    text.chars().map(utf16_len_of_char).sum()
}

/// The lines of `text`, each with its offset, without the `\n`, `\r\n` or
/// lone `\r` that ends it.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    std::iter::from_fn(move || {
        if start > bytes.len() {
            return None;
        }
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
            i += 1;
        }
        let line = (start, &text[start..i]);
        let break_len = match (bytes.get(i), bytes.get(i + 1)) {
            (Some(b'\r'), Some(b'\n')) => 2,
            (Some(_), _) => 1,
            (None, _) => 1,
        };
        i += break_len;
        start = i;
        Some(line)
    })
}

/// Encodes the highlighter's spans of `text` as semantic tokens.
///
/// `spans` must be sorted and must not overlap, which
/// `cyallo_highlight::highlight` guarantees. A span that is not on character
/// boundaries of `text` is skipped, so wrong input cannot panic.
pub fn encode(text: &str, spans: &[HighlightSpan]) -> Vec<EncodedToken> {
    let mut tokens = Vec::new();
    let mut cursor = Cursor {
        byte: 0,
        line: 0,
        column: 0,
    };
    let (mut previous_line, mut previous_column) = (0, 0);
    for span in spans {
        let Some(token_type) = TokenType::of_class(span.class) else {
            continue;
        };
        let (start, end) = (span.start as usize, span.end as usize);
        let Some(span_text) = text.get(start..end) else {
            continue;
        };
        // One token per line of the span.
        for (offset, piece) in lines(span_text) {
            let piece_start = start + offset;
            if !piece.is_empty() && cursor.advance_to(text, piece_start) {
                let delta_line = cursor.line - previous_line;
                let delta_start = if delta_line == 0 {
                    cursor.column - previous_column
                } else {
                    cursor.column
                };
                tokens.push(EncodedToken {
                    delta_line,
                    delta_start,
                    length: utf16_len(piece),
                    token_type: token_type.index(),
                });
                (previous_line, previous_column) = (cursor.line, cursor.column);
            }
        }
    }
    tokens
}
