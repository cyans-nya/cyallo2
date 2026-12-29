//! Typed errors. Lexing never aborts: problems become [`LexError`] values
//! in a list, next to an error token in the stream.

use std::fmt;

/// A byte range in the source, `start..end`. Ready to turn into a
/// diagnostics label later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// Offset of the first byte.
    pub start: u32,
    /// Offset one past the last byte.
    pub end: u32,
}

impl Span {
    /// Builds a span from `usize` offsets. Source length is limited to
    /// `u32::MAX` by `SourceBuffer`, so the conversion cannot overflow in
    /// practice. It saturates instead of panicking if that ever breaks.
    pub fn new(start: usize, end: usize) -> Self {
        Self {
            start: to_offset(start),
            end: to_offset(end),
        }
    }
}

/// Converts a byte position to a `u32` offset, saturating.
pub fn to_offset(pos: usize) -> u32 {
    u32::try_from(pos).unwrap_or(u32::MAX)
}

/// Why an escape sequence is rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeProblem {
    /// A backslash followed by a character that is not an escape.
    Unknown,
    /// `\x` without two hex digits.
    HexTooShort,
    /// `\x` above `0x7F` in a text string or char.
    HexOutOfRange,
    /// `\u` not followed by `{`, 1 to 6 hex digits, and `}`.
    UnicodeSyntax,
    /// `\u{..}` that is not a Unicode scalar value.
    UnicodeValue,
    /// `\u` inside a byte string or byte char.
    UnicodeInBytes,
}

impl fmt::Display for EscapeProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Unknown => "unknown escape",
            Self::HexTooShort => "`\\x` needs two hex digits",
            Self::HexOutOfRange => "`\\x` escape above 0x7F in text",
            Self::UnicodeSyntax => "`\\u` needs the form `\\u{XXXX}`",
            Self::UnicodeValue => "`\\u{..}` is not a Unicode scalar value",
            Self::UnicodeInBytes => "`\\u` is not allowed in bytes",
        };
        f.write_str(text)
    }
}

/// A problem found while lexing. Each variant carries the span to report.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LexError {
    /// A string reached a newline or the end of input before its closing `"`.
    #[error("unterminated string literal")]
    UnterminatedString { span: Span },
    /// A `/*` with no matching `*/`.
    #[error("unterminated block comment")]
    UnterminatedBlockComment { span: Span },
    /// A character literal that is empty, unclosed, or too long.
    #[error("malformed character literal")]
    BadCharLiteral { span: Span },
    /// A byte that cannot start any token.
    #[error("invalid byte 0x{byte:02X}")]
    InvalidByte { span: Span, byte: u8 },
    /// An invalid escape inside a string or char literal.
    #[error("invalid escape: {problem}")]
    BadEscape { span: Span, problem: EscapeProblem },
    /// Bytes that are not valid UTF-8.
    #[error("invalid UTF-8")]
    InvalidUtf8 { span: Span },
    /// A character that is not allowed in an identifier (not XID).
    #[error("`{found}` is not allowed in an identifier")]
    NonXidIdentifier { span: Span, found: char },
    /// A prefixed number (`0x`, `0o`, `0b`) with no digits.
    #[error("no digits after base-{base} prefix")]
    MissingDigits { span: Span, base: u32 },
    /// A digit that is too large for the number's base.
    #[error("digit is too large for base {base}")]
    InvalidDigit { span: Span, base: u32 },
    /// A base prefix in upper case (`0X`, `0O`, `0B`). Only `0x`, `0o` and
    /// `0b` are allowed.
    #[error("the base-{base} prefix must be lower case")]
    UppercaseBasePrefix { span: Span, base: u32 },
    /// An exponent (`e`, an optional sign) with no digit after it.
    #[error("exponent has no digits")]
    MissingExponentDigits { span: Span },
    /// A number suffix with a non-ASCII character.
    #[error("number suffix must be ASCII")]
    NonAsciiNumberSuffix { span: Span },
    /// A number suffix that is not `f`, `i` or `u` followed by digits, nor
    /// `isize` or `usize`.
    #[error("number suffix must be `f`, `i` or `u` followed by digits, or `isize` or `usize`")]
    InvalidNumberSuffix { span: Span },
    /// The interner ran out of symbol numbers.
    #[error("too many distinct identifiers")]
    SymbolTableFull { span: Span },
    /// A carriage return: line breaks are `\n` only (Q25.3). Reported once
    /// per file, at the first one, with how many the file has.
    #[error("a carriage return: line breaks must be `\\n` only{}", how_many(*.count))]
    CarriageReturn { span: Span, count: u32 },
    /// `r#self`, `r#Self`, `r#super`, `r#crate` or `r#_`.
    #[error("`self`, `Self`, `super`, `crate` and `_` can't be raw identifiers")]
    RawIdentNotAllowed { span: Span },
}

impl LexError {
    /// True if the token this error was found in is no longer what its kind
    /// says, so the lexer turns it into [`TokenKind::Error`](crate::TokenKind::Error).
    ///
    /// The exceptions are problems inside a literal that is still well
    /// delimited: a bad escape, and a number with a defect (digits, prefix,
    /// exponent or suffix). The literal keeps its `Str`, `ByteStr`, `Char`,
    /// `Byte`, `Int` or `Float` kind, and only the problem is reported.
    ///
    /// The match has no wildcard, so a new error must decide which side it is on.
    pub fn invalidates_token(&self) -> bool {
        match self {
            Self::BadEscape { .. }
            | Self::MissingDigits { .. }
            | Self::InvalidDigit { .. }
            | Self::UppercaseBasePrefix { .. }
            | Self::MissingExponentDigits { .. }
            | Self::NonAsciiNumberSuffix { .. }
            | Self::InvalidNumberSuffix { .. }
            | Self::CarriageReturn { .. } => false,
            Self::UnterminatedString { .. }
            | Self::UnterminatedBlockComment { .. }
            | Self::BadCharLiteral { .. }
            | Self::InvalidByte { .. }
            | Self::InvalidUtf8 { .. }
            | Self::NonXidIdentifier { .. }
            | Self::SymbolTableFull { .. }
            | Self::RawIdentNotAllowed { .. } => true,
        }
    }

    /// The source range this error is about.
    pub fn span(&self) -> Span {
        match self {
            Self::UnterminatedString { span }
            | Self::UnterminatedBlockComment { span }
            | Self::BadCharLiteral { span }
            | Self::InvalidByte { span, .. }
            | Self::BadEscape { span, .. }
            | Self::InvalidUtf8 { span }
            | Self::NonXidIdentifier { span, .. }
            | Self::MissingDigits { span, .. }
            | Self::InvalidDigit { span, .. }
            | Self::UppercaseBasePrefix { span, .. }
            | Self::MissingExponentDigits { span }
            | Self::NonAsciiNumberSuffix { span }
            | Self::InvalidNumberSuffix { span }
            | Self::SymbolTableFull { span }
            | Self::CarriageReturn { span, .. }
            | Self::RawIdentNotAllowed { span } => *span,
        }
    }
}

/// Why a [`SourceBuffer`](crate::source::SourceBuffer) could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    /// The file is longer than `u32::MAX` bytes, so offsets would not fit.
    #[error("source of {len} bytes is larger than {} bytes", u32::MAX)]
    TooLarge { len: usize },
}

/// The end of [`LexError::CarriageReturn`]'s message: how many the file has,
/// if more than the one reported.
fn how_many(count: u32) -> impl fmt::Display {
    fmt::from_fn(move |f| match count {
        1 => Ok(()),
        _ => write!(f, ", and this file has {count}"),
    })
}
