//! Everything about the language's fixed words and symbols, in one place:
//! the token kinds, the keyword list and the punctuation scanner.
//!
//! To change the keywords, edit `TokenKind` (the `Kw*` variants) and
//! [`KEYWORDS`]. To change punctuation, edit `TokenKind` and [`scan_punct`].

/// What a token is. One byte, so the kind array stays small.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenKind {
    // Special.
    /// End of input. Always the last token, at the source length.
    Eof,
    /// Bad input. A diagnostic explains it.
    Error,

    // Trivia.
    /// A run of whitespace.
    Whitespace,
    /// `// ...` up to, not including, the newline.
    LineComment,
    /// `/* ... */`.
    BlockComment,

    // Names and literals.
    /// An identifier that is not a keyword. Its symbol is in `Tokens::idents`.
    Ident,
    /// A single `_`.
    Underscore,
    /// Integer literal, with an optional suffix.
    Int,
    /// Float literal, with an optional suffix.
    Float,
    /// `"..."` or a raw string.
    Str,
    /// `b"..."` or a raw byte string.
    ByteStr,
    /// `'x'`.
    Char,
    /// `b'x'`.
    Byte,
    /// `'name`.
    Lifetime,

    // Keyword kinds, following `docs/syntax.md` (S3, S24, S26). `extern`, `where`,
    // `crate` and `super` stay until the decisions that need them. No `move`:
    // capture lists replace it (S15).
    // They must be contiguous, from `KwAs` to `KwProc`: `is_keyword` is a range
    // check. A test keeps this block and `KEYWORDS` in step.
    KwAs,
    KwBreak,
    KwConst,
    KwContinue,
    KwCrate,
    KwElse,
    KwEnum,
    KwFalse,
    KwFn,
    KwFor,
    KwIf,
    KwImpl,
    KwIn,
    KwLet,
    KwLoop,
    KwMatch,
    KwMod,
    KwMut,
    KwPub,
    KwRef,
    KwReturn,
    KwSelfValue,
    KwSelfType,
    KwSuper,
    KwTrait,
    KwTrue,
    KwUnsafe,
    KwUse,
    KwWhile,
    KwDyn,
    KwGc,
    KwRc,
    KwWeak,
    KwPinned,
    KwIndirect,
    KwFrozen,
    KwDynamic,
    KwObject,
    KwRecord,
    KwDelete,
    KwPriv,
    KwProc,

    // Punctuation kinds, following `docs/syntax.md` (S9-S11, S39).
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    Bang,
    And,
    Or,
    Eq,
    Lt,
    Gt,
    At,
    Dot,
    Comma,
    Semi,
    Colon,
    Pound,
    Dollar,
    Question,
    Tilde,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    CaretEq,
    AndEq,
    OrEq,
    ShlEq,
    ShrEq,
    AndAnd,
    OrOr,
    PipeGt,
    Shl,
    Shr,
    EqEq,
    Ne,
    Le,
    Ge,
    PathSep,
    Arrow,
    FatArrow,
    DotDot,
    DotDotEq,
    /// `.{`, the opener of a literal whose type comes from context. Only when
    /// the two bytes are adjacent: `. {` is `.` then `{`.
    DotBrace,
    /// `.*`, a dereference. Only when the two bytes are adjacent.
    DotStar,
    /// `as?`, a checked conversion. Only when `?` directly follows `as`.
    AsQuestion,
}

/// The first and the last keyword kind. Every kind between them is a keyword.
const FIRST_KEYWORD: u8 = TokenKind::KwAs as u8;
const LAST_KEYWORD: u8 = TokenKind::KwProc as u8;

impl TokenKind {
    /// True for the keyword kinds, `KwAs` to `KwProc`.
    pub fn is_keyword(self) -> bool {
        (FIRST_KEYWORD..=LAST_KEYWORD).contains(&(self as u8))
    }

    /// True for whitespace and comments.
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            Self::Whitespace | Self::LineComment | Self::BlockComment
        )
    }
}

/// Keyword spellings and their token kinds. The interner is seeded with
/// these in this order, so keyword `i` has symbol `i`. The set follows
/// `docs/syntax.md`. `type` is not a keyword: it is a built-in type name, like
/// `i32`; nor are `struct` (`record` replaces it), `static`, `async` or `await`.
///
/// A slice, not an array, so that there is no length to keep in step by hand.
/// The row order and the order of the `Kw*` kinds need not match; the kinds
/// must be exactly the range that `TokenKind::is_keyword` checks.
pub const KEYWORDS: &[(&str, TokenKind)] = &[
    ("as", TokenKind::KwAs),
    ("break", TokenKind::KwBreak),
    ("const", TokenKind::KwConst),
    ("continue", TokenKind::KwContinue),
    ("crate", TokenKind::KwCrate),
    ("else", TokenKind::KwElse),
    ("enum", TokenKind::KwEnum),
    ("false", TokenKind::KwFalse),
    ("fn", TokenKind::KwFn),
    ("for", TokenKind::KwFor),
    ("if", TokenKind::KwIf),
    ("impl", TokenKind::KwImpl),
    ("in", TokenKind::KwIn),
    ("let", TokenKind::KwLet),
    ("loop", TokenKind::KwLoop),
    ("match", TokenKind::KwMatch),
    ("mod", TokenKind::KwMod),
    ("mut", TokenKind::KwMut),
    ("pub", TokenKind::KwPub),
    ("ref", TokenKind::KwRef),
    ("return", TokenKind::KwReturn),
    ("self", TokenKind::KwSelfValue),
    ("Self", TokenKind::KwSelfType),
    ("super", TokenKind::KwSuper),
    ("trait", TokenKind::KwTrait),
    ("true", TokenKind::KwTrue),
    ("unsafe", TokenKind::KwUnsafe),
    ("use", TokenKind::KwUse),
    ("while", TokenKind::KwWhile),
    ("dyn", TokenKind::KwDyn),
    ("gc", TokenKind::KwGc),
    ("rc", TokenKind::KwRc),
    ("weak", TokenKind::KwWeak),
    ("pinned", TokenKind::KwPinned),
    ("indirect", TokenKind::KwIndirect),
    ("frozen", TokenKind::KwFrozen),
    ("dynamic", TokenKind::KwDynamic),
    ("object", TokenKind::KwObject),
    ("record", TokenKind::KwRecord),
    ("delete", TokenKind::KwDelete),
    ("priv", TokenKind::KwPriv),
    ("proc", TokenKind::KwProc),
];

/// Number of keywords. Symbols below this are keywords.
pub const KEYWORD_COUNT: u32 = KEYWORDS.len() as u32;

/// The longest keyword, in bytes; longer words are never looked up.
const MAX_KEYWORD_LEN: usize = 8;

/// Slots in the keyword table: a power of two, so a mask finds the slot.
const KEYWORD_SLOTS: usize = 128;

/// What each byte, and the length, counts for in [`keyword_slot`]. Chosen so
/// that no two keywords share a slot; the table's test checks it.
const FIRST_BYTE_WEIGHT: usize = 3;
const SECOND_BYTE_WEIGHT: usize = 58;
const LENGTH_WEIGHT: usize = 15;

/// The keyword table's hash (a perfect hash for `KEYWORDS`, Q25.5): the
/// first two bytes, the last byte and the length, as pierre's lexer does
/// (`docs/lexer_reference.md`). `bytes` has at least two bytes.
const fn keyword_slot(bytes: &[u8]) -> usize {
    let len = bytes.len();
    let hash = bytes[0] as usize * FIRST_BYTE_WEIGHT
        + bytes[1] as usize * SECOND_BYTE_WEIGHT
        + bytes[len - 1] as usize
        + len * LENGTH_WEIGHT;
    hash & (KEYWORD_SLOTS - 1)
}

/// For each slot, the index in `KEYWORDS` plus one, or zero. Built at
/// compile time, which fails if two keywords share a slot: then choose new
/// multipliers in [`keyword_slot`].
const KEYWORD_TABLE: [u8; KEYWORD_SLOTS] = {
    let mut table = [0u8; KEYWORD_SLOTS];
    let mut i = 0;
    while i < KEYWORDS.len() {
        let bytes = KEYWORDS[i].0.as_bytes();
        assert!(
            bytes.len() >= 2 && bytes.len() <= MAX_KEYWORD_LEN,
            "a keyword's length is outside the table's range"
        );
        let slot = keyword_slot(bytes);
        assert!(
            table[slot] == 0,
            "two keywords share a slot: choose new multipliers in `keyword_slot`"
        );
        table[slot] = (i + 1) as u8;
        i += 1;
    }
    table
};

/// The keyword spelled `bytes`, if it is one: its index in `KEYWORDS`.
/// One table read and one comparison, without the interner.
#[inline]
pub fn keyword_index(bytes: &[u8]) -> Option<usize> {
    if !(2..=MAX_KEYWORD_LEN).contains(&bytes.len()) {
        return None;
    }
    let index = usize::from(KEYWORD_TABLE[keyword_slot(bytes)]).checked_sub(1)?;
    (KEYWORDS[index].0.as_bytes() == bytes).then_some(index)
}

/// Scans punctuation from the next three bytes (`b0` is the first byte of
/// the token; the others may be padding zeros). Returns the kind and its
/// length, or `None` if `b0` is not punctuation. Longest match wins.
///
/// `.{` and `.*` are one token each (S9 and S39 in `docs/syntax.md`), so
/// `p.*=1` is `p`, `.*`, `=`, `1`. There is no `...` (S11): it lexes as `..`
/// then `.`. `as?` is made in the identifier path, not here.
pub fn scan_punct(b0: u8, b1: u8, b2: u8) -> Option<(TokenKind, usize)> {
    use TokenKind::*;
    let found = match (b0, b1, b2) {
        (b'<', b'<', b'=') => (ShlEq, 3),
        (b'>', b'>', b'=') => (ShrEq, 3),
        (b'.', b'.', b'=') => (DotDotEq, 3),
        (b'+', b'=', _) => (PlusEq, 2),
        (b'-', b'=', _) => (MinusEq, 2),
        (b'*', b'=', _) => (StarEq, 2),
        (b'/', b'=', _) => (SlashEq, 2),
        (b'%', b'=', _) => (PercentEq, 2),
        (b'^', b'=', _) => (CaretEq, 2),
        (b'&', b'=', _) => (AndEq, 2),
        (b'|', b'=', _) => (OrEq, 2),
        (b'&', b'&', _) => (AndAnd, 2),
        (b'|', b'|', _) => (OrOr, 2),
        (b'|', b'>', _) => (PipeGt, 2),
        (b'<', b'<', _) => (Shl, 2),
        (b'>', b'>', _) => (Shr, 2),
        (b'=', b'=', _) => (EqEq, 2),
        (b'!', b'=', _) => (Ne, 2),
        (b'<', b'=', _) => (Le, 2),
        (b'>', b'=', _) => (Ge, 2),
        (b':', b':', _) => (PathSep, 2),
        (b'-', b'>', _) => (Arrow, 2),
        (b'=', b'>', _) => (FatArrow, 2),
        (b'.', b'.', _) => (DotDot, 2),
        (b'.', b'{', _) => (DotBrace, 2),
        (b'.', b'*', _) => (DotStar, 2),
        (b'+', _, _) => (Plus, 1),
        (b'-', _, _) => (Minus, 1),
        (b'*', _, _) => (Star, 1),
        (b'/', _, _) => (Slash, 1),
        (b'%', _, _) => (Percent, 1),
        (b'^', _, _) => (Caret, 1),
        (b'!', _, _) => (Bang, 1),
        (b'&', _, _) => (And, 1),
        (b'|', _, _) => (Or, 1),
        (b'=', _, _) => (Eq, 1),
        (b'<', _, _) => (Lt, 1),
        (b'>', _, _) => (Gt, 1),
        (b'@', _, _) => (At, 1),
        (b'.', _, _) => (Dot, 1),
        (b',', _, _) => (Comma, 1),
        (b';', _, _) => (Semi, 1),
        (b':', _, _) => (Colon, 1),
        (b'#', _, _) => (Pound, 1),
        (b'$', _, _) => (Dollar, 1),
        (b'?', _, _) => (Question, 1),
        (b'~', _, _) => (Tilde, 1),
        (b'(', _, _) => (LParen, 1),
        (b')', _, _) => (RParen, 1),
        (b'[', _, _) => (LBracket, 1),
        (b']', _, _) => (RBracket, 1),
        (b'{', _, _) => (LBrace, 1),
        (b'}', _, _) => (RBrace, 1),
        _ => return None,
    };
    Some(found)
}
