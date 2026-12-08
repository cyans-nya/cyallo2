//! Token streams, error tokens, keywords and the coverage invariant.

use cyallo_lexer::class::{TableDispatch, class_by_match};
use cyallo_lexer::error::EscapeProblem;
use cyallo_lexer::syntax::KEYWORDS;
use cyallo_lexer::trivia::scan_block_comment;
use cyallo_lexer::{Interner, LexError, Lexed, TokenKind as K, lex, lex_with};
use proptest::collection::vec;
use proptest::prelude::{ProptestConfig, Strategy, any, prop_assert_eq, prop_oneof, proptest};
use proptest::sample::select;

use crate::common::{buffer, lex_text, significant};

/// Longest random input.
const MAX_RANDOM_LEN: usize = 200;

/// Cases per `proptest` property.
const PROPERTY_CASES: u32 = 2000;

/// Most pieces in one generated text.
const MAX_SOUP_PIECES: usize = 30;

/// Bytes that start or end things in the lexer, and a two-byte character.
const TRICKY_BYTES: &[u8] = b" \n\r\"'\\/*#rb_a0-.{}\xC3\xA9";

/// Pieces that make random "token soup": valid and broken syntax.
const FRAGMENTS: &[&str] = &[
    "fn",
    "gc",
    "dynamic",
    "foo",
    "_",
    "_x",
    "é",
    "日本",
    "a→b",
    "0x",
    "0b12",
    "1.5e3",
    "1..2",
    "0xFFu8",
    "\"s\\n\"",
    "\"open",
    "\"\\q\"",
    "\"\\é\"",
    "'\\é'",
    "'\\日",
    "r#\"raw\"#",
    "r#\"open",
    "b\"x\"",
    "b'x'",
    "'a'",
    "'a",
    "'",
    "''",
    "/* c */",
    "/* open",
    "/*",
    "*/",
    "// line",
    "{",
    "}",
    ".{",
    ".*",
    "..=",
    "...",
    "as?",
    "<<=",
    "::",
    "->",
    "`",
    "\\",
    "\n",
    " ",
    "\t",
    "\u{1F600}",
    "9",
    "$",
    "?",
];

fn kinds(text: &str) -> Vec<K> {
    let lexed = lex_text(text);
    lexed.tokens.kinds().to_vec()
}

fn sig(text: &str) -> Vec<(K, &str)> {
    significant(text, &lex_text(text))
}

/// Checks the coverage invariant and returns the lexed output.
fn check_invariants(bytes: &[u8]) -> Lexed {
    let src = buffer(bytes);
    let lexed = lex(&src, &Interner::new());
    let t = &lexed.tokens;
    let n = t.len();
    assert!(n >= 1);
    assert_eq!(t.kind(n - 1), Some(K::Eof), "{bytes:?}");
    assert_eq!(t.start(n - 1), Some(bytes.len() as u32), "{bytes:?}");
    assert_eq!(t.start(0), Some(0));
    for i in 0..n - 1 {
        assert_ne!(t.kind(i), Some(K::Eof));
        assert!(
            t.start(i) < t.start(i + 1),
            "token {i} is empty in {bytes:?}"
        );
    }
    let idents = (0..n).filter(|&i| t.kind(i) == Some(K::Ident)).count();
    assert_eq!(idents, t.idents.len());
    let errors = (0..n).filter(|&i| t.kind(i) == Some(K::Error)).count();
    assert!(
        errors <= lexed.diagnostics.len(),
        "error token without diagnostic"
    );
    for d in &lexed.diagnostics {
        let span = d.span();
        assert!(
            span.start <= span.end && span.end as usize <= bytes.len(),
            "{d:?}"
        );
    }
    lexed
}

/// For valid UTF-8 input, every token start and every diagnostic span edge
/// is on a character boundary, so slicing the text by them never panics.
fn check_char_boundaries(text: &str, lexed: &Lexed) {
    let on_boundary = |offset: u32| text.is_char_boundary(offset as usize);
    for &start in lexed.tokens.starts() {
        assert!(on_boundary(start), "token start {start} in {text:?}");
    }
    for d in &lexed.diagnostics {
        let span = d.span();
        assert!(
            on_boundary(span.start) && on_boundary(span.end),
            "{d:?} in {text:?}"
        );
    }
}

#[test]
fn empty_input_is_just_eof() {
    let lexed = check_invariants(b"");
    assert_eq!(lexed.tokens.kinds(), &[K::Eof]);
}

#[test]
fn whitespace_and_identifiers() {
    assert_eq!(kinds("a  b"), [K::Ident, K::Whitespace, K::Ident, K::Eof]);
    assert_eq!(kinds(" a"), [K::Whitespace, K::Ident, K::Eof]);
}

#[test]
fn zig_style_literals() {
    assert_eq!(
        sig("let a = .{ hello: 42 };"),
        [
            (K::KwLet, "let"),
            (K::Ident, "a"),
            (K::Eq, "="),
            (K::DotBrace, ".{"),
            (K::Ident, "hello"),
            (K::Colon, ":"),
            (K::Int, "42"),
            (K::RBrace, "}"),
            (K::Semi, ";"),
        ]
    );
    assert_eq!(
        sig("Point{ x: 1.0 }"),
        [
            (K::Ident, "Point"),
            (K::LBrace, "{"),
            (K::Ident, "x"),
            (K::Colon, ":"),
            (K::Float, "1.0"),
            (K::RBrace, "}"),
        ]
    );
}

#[test]
fn dynamic_view_with_optional_field_and_open_marker() {
    assert_eq!(
        sig("dynamic { a?: T, .. }"),
        [
            (K::KwDynamic, "dynamic"),
            (K::LBrace, "{"),
            (K::Ident, "a"),
            (K::Question, "?"),
            (K::Colon, ":"),
            (K::Ident, "T"),
            (K::Comma, ","),
            (K::DotDot, ".."),
            (K::RBrace, "}"),
        ]
    );
}

#[test]
fn gc_object_and_as_question() {
    assert_eq!(
        sig("gc object { .. }"),
        [
            (K::KwGc, "gc"),
            (K::KwObject, "object"),
            (K::LBrace, "{"),
            (K::DotDot, ".."),
            (K::RBrace, "}"),
        ]
    );
    assert_eq!(
        sig("v.foobar as? i32"),
        [
            (K::Ident, "v"),
            (K::Dot, "."),
            (K::Ident, "foobar"),
            (K::AsQuestion, "as?"),
            (K::Ident, "i32"),
        ]
    );
    // Only adjacent bytes make the single tokens.
    assert_eq!(sig("as ?"), [(K::KwAs, "as"), (K::Question, "?")]);
    assert_eq!(sig(". {"), [(K::Dot, "."), (K::LBrace, "{")]);
    assert_eq!(sig("as"), [(K::KwAs, "as")]);
    assert_eq!(sig("ask?"), [(K::Ident, "ask"), (K::Question, "?")]);
}

#[test]
fn ranges_are_not_floats() {
    assert_eq!(
        sig("1..2"),
        [(K::Int, "1"), (K::DotDot, ".."), (K::Int, "2")]
    );
    assert_eq!(
        sig("0..=n"),
        [(K::Int, "0"), (K::DotDotEq, "..="), (K::Ident, "n")]
    );
    assert_eq!(sig("1.."), [(K::Int, "1"), (K::DotDot, "..")]);
    assert_eq!(sig("1.5"), [(K::Float, "1.5")]);
    assert_eq!(sig("1."), [(K::Float, "1.")]);
    assert_eq!(
        sig("1.foo"),
        [(K::Int, "1"), (K::Dot, "."), (K::Ident, "foo")]
    );
    assert_eq!(sig("..."), [(K::DotDot, ".."), (K::Dot, ".")]);
}

#[test]
fn dot_star_is_one_token() {
    let [p, star] = [(K::Ident, "p"), (K::DotStar, ".*")];
    let one = (K::Int, "1");
    assert_eq!(sig("p.*=1"), [p, star, (K::Eq, "="), one]);
    assert_eq!(sig("p.* += 1"), [p, star, (K::PlusEq, "+="), one]);
    assert_eq!(sig("p.**=1"), [p, star, (K::StarEq, "*="), one]);
    assert_eq!(sig("p.**p"), [p, star, (K::Star, "*"), p]);
    assert_eq!(sig("p.*.*"), [p, star, star]);
    // A tuple index after the `.` that follows is still one.
    let dot = (K::Dot, ".");
    assert_eq!(sig("p.*.0.1"), [p, star, dot, (K::Int, "0"), dot, one]);
    // Not when something else takes the `.`, or the bytes are apart.
    assert_eq!(sig("p..*p"), [p, (K::DotDot, ".."), (K::Star, "*"), p]);
    assert_eq!(sig("p. *"), [p, dot, (K::Star, "*")]);
    assert_eq!(sig("1.*p"), [(K::Float, "1."), (K::Star, "*"), p]);
    assert_eq!(sig("p::*"), [p, (K::PathSep, "::"), (K::Star, "*")]);
}

#[test]
fn numbers() {
    assert_eq!(sig("0xFF_u8"), [(K::Int, "0xFF_u8")]);
    assert_eq!(sig("0b1010"), [(K::Int, "0b1010")]);
    assert_eq!(sig("0o77"), [(K::Int, "0o77")]);
    assert_eq!(sig("1_000i32"), [(K::Int, "1_000i32")]);
    assert_eq!(sig("1e10"), [(K::Float, "1e10")]);
    assert_eq!(sig("2.5e-3f64"), [(K::Float, "2.5e-3f64")]);
    // Underscores may come before the first exponent digit, as in Rust.
    assert_eq!(sig("1e_5"), [(K::Float, "1e_5")]);
    assert_eq!(sig("1e+_5"), [(K::Float, "1e+_5")]);
    assert_eq!(sig("1_e5"), [(K::Float, "1_e5")]);
    assert_eq!(sig("1.5E-3"), [(K::Float, "1.5E-3")]);
    // A suffix is `f`, `i` or `u` plus digits; the width is not checked here.
    assert_eq!(sig("1f32"), [(K::Int, "1f32")]);
    assert_eq!(sig("1u128"), [(K::Int, "1u128")]);
    assert_eq!(sig("200usize"), [(K::Int, "200usize")]);
    assert_eq!(sig("0xFFisize"), [(K::Int, "0xFFisize")]);
    assert_eq!(sig("1.5f32"), [(K::Float, "1.5f32")]);
    assert_eq!(sig("0b1010i8"), [(K::Int, "0b1010i8")]);
}

#[test]
fn a_number_after_a_dot_is_a_tuple_index() {
    // `0.1` is not a float here: each index is its own `Int`.
    assert_eq!(
        sig("x.0.1"),
        [
            (K::Ident, "x"),
            (K::Dot, "."),
            (K::Int, "0"),
            (K::Dot, "."),
            (K::Int, "1"),
        ]
    );
    // Trivia between the dot and the index changes nothing.
    assert_eq!(
        sig("x. /* c */ 0.1"),
        [
            (K::Ident, "x"),
            (K::Dot, "."),
            (K::Int, "0"),
            (K::Dot, "."),
            (K::Int, "1"),
        ]
    );
    // Only digits belong to the index; the rest starts a new token.
    assert_eq!(
        sig("x.12e3"),
        [
            (K::Ident, "x"),
            (K::Dot, "."),
            (K::Int, "12"),
            (K::Ident, "e3"),
        ]
    );
    // Away from a `.`, numbers are as before.
    assert_eq!(
        sig("1.0.max"),
        [(K::Float, "1.0"), (K::Dot, "."), (K::Ident, "max")]
    );
    assert_eq!(
        sig("x..0.5"),
        [(K::Ident, "x"), (K::DotDot, ".."), (K::Float, "0.5")]
    );
}

#[test]
fn comments_are_trivia_and_nest() {
    let text = "a /* x /* y */ z */ b // c\nd";
    assert_eq!(
        kinds(text),
        [
            K::Ident,
            K::Whitespace,
            K::BlockComment,
            K::Whitespace,
            K::Ident,
            K::Whitespace,
            K::LineComment,
            K::Whitespace,
            K::Ident,
            K::Eof
        ]
    );
    let lexed = lex_text(text);
    assert!(lexed.diagnostics.is_empty());
    assert_eq!(
        sig(text),
        [(K::Ident, "a"), (K::Ident, "b"), (K::Ident, "d")]
    );
}

#[test]
fn flat_block_comments_end_at_the_first_close() {
    let src = buffer(b"/* a /* b */ c */");
    let mut diagnostics = Vec::new();
    let end = scan_block_comment::<false>(&src, 0, &mut diagnostics);
    assert_eq!(end, "/* a /* b */".len());
    assert!(diagnostics.is_empty());
}

#[test]
fn strings_with_escapes() {
    let text = r#""a\n\"b\x41\u{1F600}\\" "x""#;
    let lexed = lex_text(text);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    assert_eq!(
        sig(text),
        [(K::Str, r#""a\n\"b\x41\u{1F600}\\""#), (K::Str, r#""x""#)]
    );
}

#[test]
fn other_literals() {
    assert_eq!(sig(r##"r#"a"b"#"##), [(K::Str, r##"r#"a"b"#"##)]);
    assert_eq!(sig(r#"b"x\xFF""#), [(K::ByteStr, r#"b"x\xFF""#)]);
    assert_eq!(sig("br\"a\""), [(K::ByteStr, "br\"a\"")]);
    assert_eq!(sig("b'x'"), [(K::Byte, "b'x'")]);
    assert_eq!(sig("'a'"), [(K::Char, "'a'")]);
    assert_eq!(sig(r"'\n'"), [(K::Char, r"'\n'")]);
    assert_eq!(sig("'é'"), [(K::Char, "'é'")]);
    assert_eq!(sig("'static"), [(K::Lifetime, "'static")]);
    assert_eq!(
        sig("&'a T"),
        [(K::And, "&"), (K::Lifetime, "'a"), (K::Ident, "T")]
    );
    // `b` and `r` alone are plain identifiers.
    assert_eq!(
        sig("b r bar rb"),
        [
            (K::Ident, "b"),
            (K::Ident, "r"),
            (K::Ident, "bar"),
            (K::Ident, "rb")
        ]
    );
}

#[test]
fn the_table_holds_exactly_the_keyword_kinds() {
    // `is_keyword` is a range check, so the table must list each kind of the
    // range once, and nothing else.
    let mut kinds: Vec<u8> = KEYWORDS.iter().map(|&(_, kind)| kind as u8).collect();
    kinds.sort_unstable();
    let range: Vec<u8> = (K::KwAs as u8..=K::KwProc as u8).collect();
    assert_eq!(kinds, range);
    assert!(KEYWORDS.iter().all(|&(_, kind)| kind.is_keyword()));
    // The kinds just outside the range are not keywords.
    assert!(!K::Lifetime.is_keyword());
    assert!(!K::Plus.is_keyword());
    // No spelling is listed twice: the interner gives each its own symbol.
    let names: std::collections::HashSet<&str> = KEYWORDS.iter().map(|&(name, _)| name).collect();
    assert_eq!(names.len(), KEYWORDS.len());
}

#[test]
fn keywords_come_from_the_interner() {
    for &(name, kind) in KEYWORDS {
        assert_eq!(sig(name), [(kind, name)]);
    }
    assert_eq!(
        sig("fns _ _x gc_ Self"),
        [
            (K::Ident, "fns"),
            (K::Underscore, "_"),
            (K::Ident, "_x"),
            (K::Ident, "gc_"),
            (K::KwSelfType, "Self"),
        ]
    );
}

#[test]
fn identifier_symbols_follow_token_order() {
    let interner = Interner::new();
    let text = "foo fn bar foo";
    let lexed = lex(&buffer(text.as_bytes()), &interner);
    let names: Vec<_> = lexed
        .tokens
        .idents
        .iter()
        .map(|&s| interner.resolve(s))
        .collect();
    let names: Vec<_> = names.iter().map(|n| n.as_deref()).collect();
    assert_eq!(names, [Some("foo"), Some("bar"), Some("foo")]);
    assert_eq!(lexed.tokens.idents[0], lexed.tokens.idents[2]);
}

#[test]
fn unicode_identifiers() {
    assert_eq!(
        sig("é 日本語 _π x1"),
        [
            (K::Ident, "é"),
            (K::Ident, "日本語"),
            (K::Ident, "_π"),
            (K::Ident, "x1")
        ]
    );
    assert!(lex_text("é 日本語").diagnostics.is_empty());
}

#[test]
fn punctuation_longest_match() {
    assert_eq!(
        sig("<<= >>= << >> <= >= == != && || |> :: -> => += .."),
        [
            (K::ShlEq, "<<="),
            (K::ShrEq, ">>="),
            (K::Shl, "<<"),
            (K::Shr, ">>"),
            (K::Le, "<="),
            (K::Ge, ">="),
            (K::EqEq, "=="),
            (K::Ne, "!="),
            (K::AndAnd, "&&"),
            (K::OrOr, "||"),
            (K::PipeGt, "|>"),
            (K::PathSep, "::"),
            (K::Arrow, "->"),
            (K::FatArrow, "=>"),
            (K::PlusEq, "+="),
            (K::DotDot, ".."),
        ]
    );
}

/// `diagnostics` without the carriage-return report, for tests about how
/// a token recovers at a line break.
fn without_carriage_returns(diagnostics: &[LexError]) -> Vec<LexError> {
    diagnostics
        .iter()
        .filter(|e| !matches!(e, LexError::CarriageReturn { .. }))
        .cloned()
        .collect()
}

/// Lines break at `\n` only (Q25.3): one report per file, at the first
/// carriage return, counting them all. Tokens are unchanged.
#[test]
fn a_carriage_return_is_reported_once() {
    let lexed = check_invariants(b"let a\r\n= 1;\r\n// \r\n");
    assert_eq!(
        lexed.diagnostics,
        [LexError::CarriageReturn {
            span: span(5, 6),
            count: 3
        }]
    );
    assert!(!lexed.tokens.kinds().contains(&K::Error));
    assert_eq!(
        LexError::CarriageReturn {
            span: span(5, 6),
            count: 3
        }
        .to_string(),
        "a carriage return: line breaks must be `\\n` only, and this file has 3"
    );
    assert!(check_invariants(b"let a\n= 1;\n").diagnostics.is_empty());
}

/// `r#name` is a name even when spelled as a keyword (Q25.1); `r#"..."#` is
/// still a raw string, and the path roots can't be raw.
#[test]
fn raw_identifiers() {
    let interner = Interner::new();
    let lexed = lex(&buffer(b"r#delete r#x r#\"s\"#"), &interner);
    assert!(lexed.diagnostics.is_empty());
    assert_eq!(
        lexed
            .tokens
            .kinds()
            .iter()
            .copied()
            .filter(|k| !k.is_trivia() && *k != K::Eof)
            .collect::<Vec<_>>(),
        [K::Ident, K::Ident, K::Str]
    );
    assert_eq!(
        lexed
            .tokens
            .idents
            .iter()
            .map(|&s| interner.resolve(s).expect("interned").to_string())
            .collect::<Vec<_>>(),
        ["delete", "x"]
    );
    for text in [&b"r#self"[..], b"r#Self", b"r#super", b"r#crate", b"r#_"] {
        let lexed = check_invariants(text);
        assert_eq!(
            lexed.diagnostics,
            [LexError::RawIdentNotAllowed {
                span: span(0, u32::try_from(text.len()).expect("short"))
            }],
            "{text:?}"
        );
    }
}

/// Lexes `bytes`, which must give exactly one error token with the
/// given diagnostics.
fn expect_error(bytes: &[u8], expected: &[LexError]) {
    let lexed = check_invariants(bytes);
    assert_eq!(lexed.diagnostics, expected, "{bytes:?}");
    assert!(lexed.tokens.kinds().contains(&K::Error), "{bytes:?}");
}

/// Lexes `bytes`, which must give exactly one token of the given kind (a
/// literal that keeps its kind despite the diagnostics) and no error token.
fn expect_kept_kind(bytes: &[u8], kind: K, expected: &[LexError]) {
    let lexed = check_invariants(bytes);
    assert_eq!(lexed.diagnostics, expected, "{bytes:?}");
    assert_eq!(lexed.tokens.kinds(), &[kind, K::Eof], "{bytes:?}");
}

fn span(start: u32, end: u32) -> cyallo_lexer::Span {
    cyallo_lexer::Span { start, end }
}

#[test]
fn error_unterminated_string() {
    expect_error(
        b"\"abc",
        &[LexError::UnterminatedString { span: span(0, 4) }],
    );
    // A newline ends the string; the newline is whitespace.
    let lexed = check_invariants(b"\"abc\nx");
    assert_eq!(
        lexed.diagnostics,
        [LexError::UnterminatedString { span: span(0, 4) }]
    );
    assert_eq!(
        lexed.tokens.kinds(),
        &[K::Error, K::Whitespace, K::Ident, K::Eof]
    );
    expect_error(
        b"r#\"abc\"",
        &[LexError::UnterminatedString { span: span(0, 7) }],
    );
}

#[test]
fn a_line_break_ends_a_text_or_byte_string() {
    // `\n`, `\r\n` and a lone `\r` all end the string before the line break,
    // and the line break stays whitespace. One missing quote, one error.
    for (text, whitespace) in [
        ("\"abc\nx", "\n"),
        ("\"abc\r\nx", "\r\n"),
        ("\"abc\rx", "\r"),
        ("b\"abc\nx", "\n"),
    ] {
        let end = u32::try_from(text.find(whitespace).expect("the text has a line break"))
            .expect("a short test string");
        let lexed = check_invariants(text.as_bytes());
        assert_eq!(
            without_carriage_returns(&lexed.diagnostics),
            [LexError::UnterminatedString { span: span(0, end) }],
            "{text:?}"
        );
        assert_eq!(
            lexed.tokens.kinds(),
            &[K::Error, K::Whitespace, K::Ident, K::Eof],
            "{text:?}"
        );
    }
}

#[test]
fn a_backslash_continues_a_text_string_over_a_line_break() {
    for text in ["\"a\\\nb\"", "\"a\\\r\nb\""] {
        assert_eq!(sig(text), [(K::Str, text)], "{text:?}");
        assert!(
            without_carriage_returns(&lex_text(text).diagnostics).is_empty(),
            "{text:?}"
        );
    }
    // Not in a byte string: there it is an unknown escape, and the literal
    // still ends at its closing quote.
    let text = "b\"a\\\nb\"";
    assert_eq!(sig(text), [(K::ByteStr, text)]);
    assert_eq!(lex_text(text).diagnostics.len(), 1);
    // A backslash before a lone `\r` is an unknown escape too.
    let text = "\"a\\\rb\"";
    assert_eq!(sig(text), [(K::Str, text)]);
    assert_eq!(
        without_carriage_returns(&lex_text(text).diagnostics).len(),
        1
    );
}

#[test]
fn a_raw_string_may_span_lines() {
    for text in ["r\"a\nb\"", "r#\"a\r\nb\"#", "br\"a\nb\"", "r\"a\rb\""] {
        let kind = if text.starts_with('b') {
            K::ByteStr
        } else {
            K::Str
        };
        assert_eq!(sig(text), [(kind, text)], "{text:?}");
        assert!(
            without_carriage_returns(&lex_text(text).diagnostics).is_empty(),
            "{text:?}"
        );
    }
    // Only the closing quote and hashes end it: without them the rest of the
    // file is the string, and the error is at its end.
    let lexed = check_invariants(b"r\"abc\nlet x = 1;\n");
    assert_eq!(
        lexed.diagnostics,
        [LexError::UnterminatedString { span: span(0, 17) }]
    );
}

#[test]
fn error_unterminated_block_comment() {
    expect_error(
        b"/* abc",
        &[LexError::UnterminatedBlockComment { span: span(0, 6) }],
    );
    expect_error(
        b"/* a /* b */",
        &[LexError::UnterminatedBlockComment { span: span(0, 12) }],
    );
}

#[test]
fn error_invalid_byte() {
    expect_error(
        b"`",
        &[LexError::InvalidByte {
            span: span(0, 1),
            byte: b'`',
        }],
    );
    expect_error(
        b"\x01",
        &[LexError::InvalidByte {
            span: span(0, 1),
            byte: 1,
        }],
    );
    expect_error(
        b"\\",
        &[LexError::InvalidByte {
            span: span(0, 1),
            byte: b'\\',
        }],
    );
}

#[test]
fn error_bad_escape() {
    // A bad escape is reported, but the literal keeps its kind.
    let bad = |text: &str, kind, problem, start, end| {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::BadEscape {
                span: span(start, end),
                problem,
            }],
        );
    };
    bad(r#""\q""#, K::Str, EscapeProblem::Unknown, 1, 3);
    bad(r#""\xZZ""#, K::Str, EscapeProblem::HexTooShort, 1, 3);
    bad(r#""\x1""#, K::Str, EscapeProblem::HexTooShort, 1, 4);
    bad(r#""\x80""#, K::Str, EscapeProblem::HexOutOfRange, 1, 5);
    bad(r#""\u12""#, K::Str, EscapeProblem::UnicodeSyntax, 1, 3);
    bad(r#""\u{}""#, K::Str, EscapeProblem::UnicodeSyntax, 1, 4);
    bad(
        r#""\u{110000}""#,
        K::Str,
        EscapeProblem::UnicodeValue,
        1,
        11,
    );
    // In bytes the whole `\u{..}` is the bad escape, and the literal closes.
    bad(
        r#"b"\u{41}""#,
        K::ByteStr,
        EscapeProblem::UnicodeInBytes,
        2,
        8,
    );
    bad(r"b'\u{41}'", K::Byte, EscapeProblem::UnicodeInBytes, 2, 8);
    bad(r"'\q'", K::Char, EscapeProblem::Unknown, 1, 3);
}

#[test]
fn bad_escape_in_an_unfinished_literal_is_still_an_error_token() {
    // The unterminated string spoils the token, even though it also has a
    // bad escape.
    let lexed = check_invariants(b"\"\\q");
    assert_eq!(lexed.tokens.kinds(), &[K::Error, K::Eof]);
    assert_eq!(lexed.diagnostics.len(), 2);
}

#[test]
fn unknown_escape_covers_the_whole_character() {
    // The escaped character is 2, 3 and 4 bytes long: one error each, and the
    // literal still closes.
    for (text, kind, end) in [
        ("\"\\é\"", K::Str, 4),
        ("'\\日'", K::Char, 5),
        ("\"\\😀\"", K::Str, 6),
    ] {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::BadEscape {
                span: span(1, end),
                problem: EscapeProblem::Unknown,
            }],
        );
        check_char_boundaries(text, &lex_text(text));
    }
}

#[test]
fn bad_lead_byte_in_a_char_literal_takes_one_byte() {
    // `0xFF` announces no valid sequence, so the literal ends right after it
    // instead of swallowing the following bytes.
    let lexed = check_invariants(b"'\xFF abc\ndef");
    assert_eq!(
        lexed.tokens.kinds(),
        &[
            K::Error,
            K::Whitespace,
            K::Ident,
            K::Whitespace,
            K::Ident,
            K::Eof
        ]
    );
    assert_eq!(lexed.tokens.starts(), &[0, 2, 3, 6, 7, 10]);
}

#[test]
fn error_bad_char_literal() {
    expect_error(b"''", &[LexError::BadCharLiteral { span: span(0, 2) }]);
    expect_error(b"'", &[LexError::BadCharLiteral { span: span(0, 1) }]);
    expect_error(b"'\\n", &[LexError::BadCharLiteral { span: span(0, 3) }]);
    // A line break never belongs to a char: the literal ends before it.
    for text in [&b"'\n"[..], b"'\r", b"'\r\n"] {
        let lexed = check_invariants(text);
        assert_eq!(
            without_carriage_returns(&lexed.diagnostics),
            [LexError::BadCharLiteral { span: span(0, 1) }],
            "{text:?}"
        );
    }
}

#[test]
fn error_invalid_utf8() {
    expect_error(b"\"a\xFFb\"", &[LexError::InvalidUtf8 { span: span(2, 3) }]);
    expect_error(b"// a\xFF", &[LexError::InvalidUtf8 { span: span(4, 5) }]);
    expect_error(b"/* \xC3 */", &[LexError::InvalidUtf8 { span: span(3, 4) }]);
    expect_error(b"ab\xC3", &[LexError::InvalidUtf8 { span: span(2, 3) }]);
}

#[test]
fn error_non_xid_identifier() {
    expect_error(
        "a→b".as_bytes(),
        &[LexError::NonXidIdentifier {
            span: span(1, 4),
            found: '→',
        }],
    );
    expect_error(
        "\u{1F600}".as_bytes(),
        &[LexError::NonXidIdentifier {
            span: span(0, 4),
            found: '\u{1F600}',
        }],
    );
}

#[test]
fn error_number_problems() {
    // A number with a defect keeps its kind, and the problem is reported.
    let kept = |text: &str, kind, error| expect_kept_kind(text.as_bytes(), kind, &[error]);
    kept(
        "0x",
        K::Int,
        LexError::MissingDigits {
            span: span(0, 2),
            base: 16,
        },
    );
    kept(
        "0b12",
        K::Int,
        LexError::InvalidDigit {
            span: span(3, 4),
            base: 2,
        },
    );
    kept(
        "0o9",
        K::Int,
        LexError::InvalidDigit {
            span: span(2, 3),
            base: 8,
        },
    );
    for (text, base) in [("0X1F", 16), ("0O7", 8), ("0B1", 2)] {
        kept(
            text,
            K::Int,
            LexError::UppercaseBasePrefix {
                span: span(0, 2),
                base,
            },
        );
    }
    // An exponent needs a digit; underscores alone do not count.
    for (text, end) in [("1e", 2), ("1e+", 3), ("1e_", 3)] {
        kept(
            text,
            K::Float,
            LexError::MissingExponentDigits { span: span(1, end) },
        );
    }
    kept(
        "1.5e-",
        K::Float,
        LexError::MissingExponentDigits { span: span(3, 5) },
    );
}

#[test]
fn error_non_ascii_number_suffix() {
    // The whole identifier-like run is the suffix: one mistake, one error.
    for (text, kind, start, end) in [
        ("1é", K::Int, 1, 3),
        ("1_éa", K::Int, 2, 5),
        ("0xAé", K::Int, 3, 5),
        ("1.5éx", K::Float, 3, 6),
        ("1ab日本", K::Int, 3, 9),
    ] {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::NonAsciiNumberSuffix {
                span: span(start, end),
            }],
        );
        check_char_boundaries(text, &lex_text(text));
    }
}

#[test]
fn error_invalid_number_suffix() {
    // A suffix is `f`, `i` or `u` followed by digits; anything else is
    // reported over the whole suffix, and the number keeps its kind.
    for (text, kind, start, end) in [
        ("1abc", K::Int, 1, 4),
        ("1f", K::Int, 1, 2),
        ("1u", K::Int, 1, 2),
        ("1x8", K::Int, 1, 3),
        ("1i32x", K::Int, 1, 5),
        ("1fsize", K::Int, 1, 6),
        ("1usizes", K::Int, 1, 7),
        ("1siz", K::Int, 1, 4),
        ("0xFFz", K::Int, 4, 5),
        ("1.5f", K::Float, 3, 4),
    ] {
        expect_kept_kind(
            text.as_bytes(),
            kind,
            &[LexError::InvalidNumberSuffix {
                span: span(start, end),
            }],
        );
    }
}

#[test]
fn error_display_has_text() {
    let lexed = lex_text("\"abc");
    assert_eq!(
        lexed.diagnostics[0].to_string(),
        "unterminated string literal"
    );
}

#[test]
fn every_byte_value_advances() {
    for byte in 0..=u8::MAX {
        for tail in [&b""[..], b"a", b"\"", b"/", b"'"] {
            let mut bytes = vec![byte];
            bytes.extend_from_slice(tail);
            check_invariants(&bytes);
        }
    }
}

/// Valid UTF-8 text: pieces that are either a fragment from [`FRAGMENTS`] or
/// arbitrary Unicode text, glued together.
fn text_soup() -> impl Strategy<Value = String> {
    let piece = prop_oneof![select(FRAGMENTS).prop_map(String::from), any::<String>()];
    vec(piece, 0..=MAX_SOUP_PIECES).prop_map(|pieces| pieces.concat())
}

/// Fragments from [`FRAGMENTS`], each followed by a space or not.
fn fragment_soup() -> impl Strategy<Value = String> {
    vec((select(FRAGMENTS), any::<bool>()), 0..=MAX_SOUP_PIECES).prop_map(|pieces| {
        pieces
            .into_iter()
            .map(|(fragment, space)| {
                if space {
                    format!("{fragment} ")
                } else {
                    fragment.to_owned()
                }
            })
            .collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PROPERTY_CASES))]

    /// Any bytes at all: the tokens still cover the input exactly once.
    #[test]
    fn any_bytes_keep_the_invariants(bytes in vec(any::<u8>(), 0..=MAX_RANDOM_LEN)) {
        check_invariants(&bytes);
    }

    /// The same, from bytes that start and end things in the lexer, so
    /// literals and comments are often nearly well formed.
    #[test]
    fn tricky_bytes_keep_the_invariants(
        bytes in vec(select(TRICKY_BYTES.to_vec()), 0..=MAX_RANDOM_LEN),
    ) {
        check_invariants(&bytes);
    }

    /// The same, from valid and broken pieces of syntax.
    #[test]
    fn token_soup_keeps_the_invariants(text in fragment_soup()) {
        check_invariants(text.as_bytes());
    }

    /// The table and `match` dispatch lex every text the same way.
    #[test]
    fn table_dispatch_lexes_like_match_dispatch(text in fragment_soup()) {
        let src = buffer(text.as_bytes());
        let interner = Interner::new();
        let a = lex(&src, &interner);
        let b = lex_with::<TableDispatch>(&src, &interner);
        prop_assert_eq!(a.tokens.kinds(), b.tokens.kinds());
        prop_assert_eq!(a.tokens.starts(), b.tokens.starts());
        prop_assert_eq!(a.diagnostics, b.diagnostics);
    }

    /// Valid UTF-8 never gives a token or a diagnostic edge inside a character.
    #[test]
    fn valid_utf8_stays_on_char_boundaries(text in text_soup()) {
        let lexed = check_invariants(text.as_bytes());
        check_char_boundaries(&text, &lexed);
    }
}

#[test]
fn table_dispatch_matches_match_dispatch() {
    use cyallo_lexer::class::{Classify, TableDispatch as T};
    for b in 0..=u8::MAX {
        assert_eq!(T::class(b), class_by_match(b));
    }
}

/// The keyword table (Q25.5) finds every keyword at its index, and nothing
/// else: not a keyword with one byte changed, a prefix, or a longer word.
#[test]
fn the_keyword_table_matches_the_keyword_list() {
    use cyallo_lexer::syntax::{KEYWORDS, keyword_index};
    for (index, &(word, _)) in KEYWORDS.iter().enumerate() {
        assert_eq!(keyword_index(word.as_bytes()), Some(index), "{word}");
        let mut changed = word.as_bytes().to_vec();
        for at in 0..changed.len() {
            let before = changed[at];
            changed[at] = if before == b'z' { b'a' } else { before + 1 };
            assert_eq!(keyword_index(&changed), None, "{word} at {at}");
            changed[at] = before;
        }
        assert_eq!(
            keyword_index(&word.as_bytes()[..word.len() - 1]).filter(|_| word.len() > 2),
            None
        );
        assert_eq!(
            keyword_index(format!("{word}s").as_bytes()),
            None,
            "{word}s"
        );
    }
    for word in ["type", "struct", "where", "extern", "static", "r", "_", ""] {
        assert_eq!(keyword_index(word.as_bytes()), None, "{word}");
    }
}
