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
    KwExtern,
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
    KwWhere,
    KwWhile,
    KwDyn,
    KwGc,
    KwRc,
    KwWeak,
    KwPinned,
    KwIndirect,
    KwDynamic,
    KwObject,
    KwRecord,
    KwDelete,
    KwProc,

    // Punctuation kinds, following `docs/syntax.md` (S9-S11).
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
    ("extern", TokenKind::KwExtern),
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
    ("where", TokenKind::KwWhere),
    ("while", TokenKind::KwWhile),
    ("dyn", TokenKind::KwDyn),
    ("gc", TokenKind::KwGc),
    ("rc", TokenKind::KwRc),
    ("weak", TokenKind::KwWeak),
    ("pinned", TokenKind::KwPinned),
    ("indirect", TokenKind::KwIndirect),
    ("dynamic", TokenKind::KwDynamic),
    ("object", TokenKind::KwObject),
    ("record", TokenKind::KwRecord),
    ("delete", TokenKind::KwDelete),
    ("proc", TokenKind::KwProc),
];

/// Number of keywords. Symbols below this are keywords.
pub const KEYWORD_COUNT: u32 = KEYWORDS.len() as u32;

/// Scans punctuation from the next three bytes (`b0` is the first byte of
/// the token; the others may be padding zeros). Returns the kind and its
/// length, or `None` if `b0` is not punctuation. Longest match wins.
///
/// `.{` is one token (S9 in `docs/syntax.md`). There is no `...` (S11): it
/// lexes as `..` then `.`. `as?` is made in the identifier path, not here.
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
