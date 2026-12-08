//! How diagnostics name a token kind: `` `+` ``, `` `fn` ``, "identifier".

use std::fmt;

use cyallo_lexer::TokenKind;
use cyallo_lexer::syntax::KEYWORDS;

/// A token kind as a diagnostic names it. Its `Display` gives either the
/// spelling in backticks or a description such as "identifier".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Describe(pub TokenKind);

/// What a token kind looks like in a message.
enum Name {
    /// Written in backticks, as the source spells it.
    Spelled(&'static str),
    /// A description of a kind with many spellings.
    Described(&'static str),
}

impl fmt::Display for Describe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match name(self.0) {
            Name::Spelled(text) => write!(f, "`{text}`"),
            Name::Described(text) => f.write_str(text),
        }
    }
}

/// The spelling of a keyword kind, from the lexer's table.
fn keyword(kind: TokenKind) -> Name {
    KEYWORDS
        .iter()
        .find(|&&(_, k)| k == kind)
        .map_or(Name::Described("keyword"), |&(text, _)| Name::Spelled(text))
}

/// The name of every kind. No wildcard: a new kind must be named here.
fn name(kind: TokenKind) -> Name {
    use Name::{Described, Spelled};
    use TokenKind::*;
    match kind {
        Eof => Described("end of input"),
        Error => Described("invalid token"),
        Whitespace => Described("whitespace"),
        LineComment | BlockComment => Described("comment"),
        Ident => Described("identifier"),
        Underscore => Spelled("_"),
        Int => Described("integer literal"),
        Float => Described("float literal"),
        Str => Described("string literal"),
        ByteStr => Described("byte string literal"),
        Char => Described("character literal"),
        Byte => Described("byte literal"),
        Lifetime => Described("label"),
        KwAs | KwBreak | KwConst | KwContinue | KwCrate | KwElse | KwEnum | KwFalse | KwFn
        | KwFor | KwIf | KwImpl | KwIn | KwLet | KwLoop | KwMatch | KwMod | KwMut | KwPub
        | KwRef | KwReturn | KwSelfValue | KwSelfType | KwSuper | KwTrait | KwTrue | KwUnsafe
        | KwUse | KwWhile | KwDyn | KwGc | KwRc | KwWeak | KwPinned | KwIndirect | KwFrozen
        | KwDynamic | KwObject | KwRecord | KwDelete | KwPriv | KwProc => keyword(kind),
        Plus => Spelled("+"),
        Minus => Spelled("-"),
        Star => Spelled("*"),
        Slash => Spelled("/"),
        Percent => Spelled("%"),
        Caret => Spelled("^"),
        Bang => Spelled("!"),
        And => Spelled("&"),
        Or => Spelled("|"),
        Eq => Spelled("="),
        Lt => Spelled("<"),
        Gt => Spelled(">"),
        At => Spelled("@"),
        Dot => Spelled("."),
        Comma => Spelled(","),
        Semi => Spelled(";"),
        Colon => Spelled(":"),
        Pound => Spelled("#"),
        Dollar => Spelled("$"),
        Question => Spelled("?"),
        Tilde => Spelled("~"),
        LParen => Spelled("("),
        RParen => Spelled(")"),
        LBracket => Spelled("["),
        RBracket => Spelled("]"),
        LBrace => Spelled("{"),
        RBrace => Spelled("}"),
        PlusEq => Spelled("+="),
        MinusEq => Spelled("-="),
        StarEq => Spelled("*="),
        SlashEq => Spelled("/="),
        PercentEq => Spelled("%="),
        CaretEq => Spelled("^="),
        AndEq => Spelled("&="),
        OrEq => Spelled("|="),
        ShlEq => Spelled("<<="),
        ShrEq => Spelled(">>="),
        AndAnd => Spelled("&&"),
        OrOr => Spelled("||"),
        PipeGt => Spelled("|>"),
        Shl => Spelled("<<"),
        Shr => Spelled(">>"),
        EqEq => Spelled("=="),
        Ne => Spelled("!="),
        Le => Spelled("<="),
        Ge => Spelled(">="),
        PathSep => Spelled("::"),
        Arrow => Spelled("->"),
        FatArrow => Spelled("=>"),
        DotDot => Spelled(".."),
        DotDotEq => Spelled("..="),
        DotBrace => Spelled(".{"),
        DotStar => Spelled(".*"),
        AsQuestion => Spelled("as?"),
    }
}
