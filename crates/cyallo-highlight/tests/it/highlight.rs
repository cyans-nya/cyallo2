//! Classes of specific tokens, and which tokens get no highlight.

use cyallo_highlight::HighlightClass as H;
use cyallo_lexer::syntax::KEYWORDS;

use crate::common::highlighted;

#[test]
fn empty_input_has_no_spans() {
    assert!(highlighted("").is_empty());
}

#[test]
fn whitespace_is_not_highlighted() {
    assert!(highlighted(" \t\n  ").is_empty());
    assert_eq!(
        highlighted("a  b"),
        [(H::Identifier, "a"), (H::Identifier, "b")]
    );
}

#[test]
fn every_keyword_is_a_keyword() {
    for &(name, _) in KEYWORDS {
        assert_eq!(highlighted(name), [(H::Keyword, name)]);
    }
}

#[test]
fn names_are_identifiers() {
    assert_eq!(
        highlighted("foo _ _x Point"),
        [
            (H::Identifier, "foo"),
            (H::Identifier, "_"),
            (H::Identifier, "_x"),
            (H::Identifier, "Point"),
        ]
    );
}

#[test]
fn numbers() {
    assert_eq!(
        highlighted("42 0xFF_u8 1.5e3 2.5e-3f64"),
        [
            (H::Number, "42"),
            (H::Number, "0xFF_u8"),
            (H::Number, "1.5e3"),
            (H::Number, "2.5e-3f64"),
        ]
    );
}

#[test]
fn string_and_char_literals_are_strings() {
    assert_eq!(
        highlighted(r##""a\n" b"x" 'c' b'x' r#"raw"#"##),
        [
            (H::String, r#""a\n""#),
            (H::String, r#"b"x""#),
            (H::String, "'c'"),
            (H::String, "b'x'"),
            (H::String, r##"r#"raw"#"##),
        ]
    );
}

#[test]
fn line_and_block_comments() {
    assert_eq!(
        highlighted("// a\n/* b /* c */ d */"),
        [(H::Comment, "// a"), (H::Comment, "/* b /* c */ d */")]
    );
}

#[test]
fn lifetimes() {
    assert_eq!(
        highlighted("&'a T"),
        [
            (H::Operator, "&"),
            (H::Lifetime, "'a"),
            (H::Identifier, "T")
        ]
    );
}

#[test]
fn operators_and_brackets_differ() {
    assert_eq!(
        highlighted("x += 1 == y"),
        [
            (H::Identifier, "x"),
            (H::Operator, "+="),
            (H::Number, "1"),
            (H::Operator, "=="),
            (H::Identifier, "y"),
        ]
    );
    assert_eq!(
        highlighted("(){}[]"),
        [
            (H::Punctuation, "("),
            (H::Punctuation, ")"),
            (H::Punctuation, "{"),
            (H::Punctuation, "}"),
            (H::Punctuation, "["),
            (H::Punctuation, "]"),
        ]
    );
    assert_eq!(
        highlighted("a.b, c;"),
        [
            (H::Identifier, "a"),
            (H::Punctuation, "."),
            (H::Identifier, "b"),
            (H::Punctuation, ","),
            (H::Identifier, "c"),
            (H::Punctuation, ";"),
        ]
    );
}

#[test]
fn error_tokens_are_errors() {
    assert_eq!(highlighted("\"abc"), [(H::Error, "\"abc")]);
    assert_eq!(
        highlighted("a ` b"),
        [(H::Identifier, "a"), (H::Error, "`"), (H::Identifier, "b")]
    );
}

#[test]
fn bad_escape_keeps_the_literal_a_string() {
    assert_eq!(
        highlighted(r#"let s = "hi\q";"#),
        [
            (H::Keyword, "let"),
            (H::Identifier, "s"),
            (H::Operator, "="),
            (H::String, r#""hi\q""#),
            (H::Punctuation, ";"),
        ]
    );
}

#[test]
fn number_with_a_defect_is_still_a_number() {
    assert_eq!(
        highlighted("0b12 1e 0X1F 1é"),
        [
            (H::Number, "0b12"),
            (H::Number, "1e"),
            (H::Number, "0X1F"),
            (H::Number, "1é"),
        ]
    );
}

#[test]
fn realistic_snippet() {
    assert_eq!(
        highlighted("fn add(a: i32) -> i32 { a + 1 } // sum\n"),
        [
            (H::Keyword, "fn"),
            (H::Identifier, "add"),
            (H::Punctuation, "("),
            (H::Identifier, "a"),
            (H::Punctuation, ":"),
            (H::Identifier, "i32"),
            (H::Punctuation, ")"),
            (H::Operator, "->"),
            (H::Identifier, "i32"),
            (H::Punctuation, "{"),
            (H::Identifier, "a"),
            (H::Operator, "+"),
            (H::Number, "1"),
            (H::Punctuation, "}"),
            (H::Comment, "// sum"),
        ]
    );
}
