//! First-byte classes for the main dispatch, in two interchangeable forms:
//! a `match` on the byte, and a 256-entry table built from that same
//! `match`. The benchmark compares them.

/// First non-ASCII byte value.
const NON_ASCII_START: u8 = 0x80;

/// Number of distinct byte values.
const BYTE_VALUES: usize = 256;

/// How a token starting with a given byte is scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ByteClass {
    /// Space, tab, newline, carriage return.
    Whitespace,
    /// Letter or `_` other than `b` and `r`.
    IdentStart,
    /// `b` or `r`: may start a string literal, else an identifier.
    StrPrefix,
    /// A byte of a non-ASCII character: starts an identifier.
    High,
    /// `0` to `9`.
    Digit,
    /// `"`.
    DoubleQuote,
    /// `'`: char literal or lifetime.
    SingleQuote,
    /// `/`: comment or operator.
    Slash,
    /// Any other punctuation.
    Punct,
    /// A byte that starts no token.
    Invalid,
}

/// The reference classifier: a plain `match`.
pub const fn class_by_match(b: u8) -> ByteClass {
    match b {
        b' ' | b'\t' | b'\n' | b'\r' => ByteClass::Whitespace,
        b'b' | b'r' => ByteClass::StrPrefix,
        b'a'..=b'z' | b'A'..=b'Z' | b'_' => ByteClass::IdentStart,
        NON_ASCII_START..=u8::MAX => ByteClass::High,
        b'0'..=b'9' => ByteClass::Digit,
        b'"' => ByteClass::DoubleQuote,
        b'\'' => ByteClass::SingleQuote,
        b'/' => ByteClass::Slash,
        b'+' | b'-' | b'*' | b'%' | b'^' | b'!' | b'&' | b'|' | b'=' | b'<' | b'>' | b'@'
        | b'.' | b',' | b';' | b':' | b'#' | b'$' | b'?' | b'~' | b'(' | b')' | b'[' | b']'
        | b'{' | b'}' => ByteClass::Punct,
        _ => ByteClass::Invalid,
    }
}

/// Builds the table from [`class_by_match`], so there is one source of truth.
const fn build_table() -> [ByteClass; BYTE_VALUES] {
    let mut table = [ByteClass::Invalid; BYTE_VALUES];
    let mut i = 0;
    while i < BYTE_VALUES {
        table[i] = class_by_match(i as u8);
        i += 1;
    }
    table
}

/// Class of every byte value.
static CLASS_TABLE: [ByteClass; BYTE_VALUES] = build_table();

/// Chooses how the lexer classifies the first byte of a token.
pub trait Classify {
    /// The class of `b`.
    fn class(b: u8) -> ByteClass;
}

/// Classify with a `match` (the default).
pub struct MatchDispatch;

/// Classify with a table lookup.
pub struct TableDispatch;

impl Classify for MatchDispatch {
    #[inline(always)]
    fn class(b: u8) -> ByteClass {
        class_by_match(b)
    }
}

impl Classify for TableDispatch {
    #[inline(always)]
    fn class(b: u8) -> ByteClass {
        CLASS_TABLE[usize::from(b)]
    }
}
