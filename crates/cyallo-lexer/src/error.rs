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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LexError {
    /// A string reached a newline or the end of input before its closing `"`.
    UnterminatedString { span: Span },
    /// A `/*` with no matching `*/`.
    UnterminatedBlockComment { span: Span },
    /// A character literal that is empty, unclosed, or too long.
    BadCharLiteral { span: Span },
    /// A byte that cannot start any token.
    InvalidByte { span: Span, byte: u8 },
    /// An invalid escape inside a string or char literal.
    BadEscape { span: Span, problem: EscapeProblem },
    /// Bytes that are not valid UTF-8.
    InvalidUtf8 { span: Span },
    /// A character that is not allowed in an identifier (not XID).
    NonXidIdentifier { span: Span, found: char },
    /// A prefixed number (`0x`, `0o`, `0b`) with no digits.
    MissingDigits { span: Span, base: u32 },
    /// A digit that is too large for the number's base.
    InvalidDigit { span: Span, base: u32 },
    /// A base prefix in upper case (`0X`, `0O`, `0B`). Only `0x`, `0o` and
    /// `0b` are allowed.
    UppercaseBasePrefix { span: Span, base: u32 },
    /// An exponent (`e`, an optional sign) with no digit after it.
    MissingExponentDigits { span: Span },
    /// A number suffix with a non-ASCII character.
    NonAsciiNumberSuffix { span: Span },
    /// A number suffix that is not `f`, `i` or `u` followed by digits, nor
    /// `isize` or `usize`.
    InvalidNumberSuffix { span: Span },
    /// The interner ran out of symbol numbers.
    SymbolTableFull { span: Span },
    /// A carriage return: line breaks are `\n` only (Q25.3). Reported once
    /// per file, at the first one, with how many the file has.
    CarriageReturn { span: Span, count: u32 },
    /// `r#self`, `r#Self`, `r#super`, `r#crate` or `r#_`.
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

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnterminatedString { .. } => f.write_str("unterminated string literal"),
            Self::UnterminatedBlockComment { .. } => f.write_str("unterminated block comment"),
            Self::BadCharLiteral { .. } => f.write_str("malformed character literal"),
            Self::InvalidByte { byte, .. } => write!(f, "invalid byte 0x{byte:02X}"),
            Self::BadEscape { problem, .. } => write!(f, "invalid escape: {problem}"),
            Self::InvalidUtf8 { .. } => f.write_str("invalid UTF-8"),
            Self::NonXidIdentifier { found, .. } => {
                write!(f, "`{found}` is not allowed in an identifier")
            }
            Self::MissingDigits { base, .. } => write!(f, "no digits after base-{base} prefix"),
            Self::InvalidDigit { base, .. } => write!(f, "digit is too large for base {base}"),
            Self::UppercaseBasePrefix { base, .. } => {
                write!(f, "the base-{base} prefix must be lower case")
            }
            Self::MissingExponentDigits { .. } => f.write_str("exponent has no digits"),
            Self::NonAsciiNumberSuffix { .. } => f.write_str("number suffix must be ASCII"),
            Self::InvalidNumberSuffix { .. } => f.write_str(
                "number suffix must be `f`, `i` or `u` followed by digits, or `isize` or `usize`",
            ),
            Self::SymbolTableFull { .. } => f.write_str("too many distinct identifiers"),
            Self::CarriageReturn { count: 1, .. } => {
                f.write_str("a carriage return: line breaks must be `\\n` only")
            }
            Self::CarriageReturn { count, .. } => write!(
                f,
                "a carriage return: line breaks must be `\\n` only, and this file has {count}"
            ),
            Self::RawIdentNotAllowed { .. } => {
                f.write_str("`self`, `Self`, `super`, `crate` and `_` can't be raw identifiers")
            }
        }
    }
}

impl std::error::Error for LexError {}

/// Why a [`SourceBuffer`](crate::source::SourceBuffer) could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// The file is longer than `u32::MAX` bytes, so offsets would not fit.
    TooLarge { len: usize },
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { len } => {
                write!(f, "source of {len} bytes is larger than {} bytes", u32::MAX)
            }
        }
    }
}

impl std::error::Error for SourceError {}
