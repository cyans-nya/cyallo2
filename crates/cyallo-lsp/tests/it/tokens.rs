//! Highlighter spans as LSP semantic tokens.

use cyallo_highlight::{HighlightClass, HighlightSpan, highlight};
use cyallo_lexer::{Interner, SourceBuffer, lex};
use cyallo_lsp::tokens::{EncodedToken, TokenType, encode};
use proptest::prelude::{ProptestConfig, proptest};

/// Cases per property.
const PROPERTY_CASES: u32 = 2000;

/// Characters that make comments, strings, line breaks and wide characters
/// likely in generated text, with `\r\n` line breaks, a two-byte character
/// and a character that takes two UTF-16 units.
const DENSE_TEXT: &str = "[a-z0-9 /*\"'\\\\\n\r\t{}.:é😀]{0,80}";

fn encoded(text: &str) -> Vec<EncodedToken> {
    let src = SourceBuffer::new(text).expect("test input is small");
    encode(text, &highlight(&lex(&src, &Interner::new())))
}

/// A token as (delta line, delta start, length, type).
fn token(delta_line: u32, delta_start: u32, length: u32, token_type: TokenType) -> EncodedToken {
    let index = TokenType::ALL
        .iter()
        .position(|&t| t == token_type)
        .expect("every type is in ALL");
    EncodedToken {
        delta_line,
        delta_start,
        length,
        token_type: u32::try_from(index).expect("the legend is small"),
    }
}

#[test]
fn identifiers_get_no_token_and_columns_are_relative() {
    assert_eq!(
        encoded("fn a  let"),
        [
            token(0, 0, 2, TokenType::Keyword),
            token(0, 6, 3, TokenType::Keyword),
        ]
    );
}

#[test]
fn a_new_line_restarts_the_column() {
    assert_eq!(
        encoded("fn\n  let"),
        [
            token(0, 0, 2, TokenType::Keyword),
            token(1, 2, 3, TokenType::Keyword),
        ]
    );
}

#[test]
fn a_multi_line_token_becomes_one_token_per_line() {
    assert_eq!(
        encoded("/* a\nbc */ fn"),
        [
            token(0, 0, 4, TokenType::Comment),
            token(1, 0, 5, TokenType::Comment),
            token(0, 6, 2, TokenType::Keyword),
        ]
    );
}

#[test]
fn a_carriage_return_is_not_part_of_a_token() {
    assert_eq!(
        encoded("// x\r\nlet"),
        [
            token(0, 0, 4, TokenType::Comment),
            token(1, 0, 3, TokenType::Keyword),
        ]
    );
}

#[test]
fn lengths_and_columns_count_utf16_units() {
    // `"é😀"` is 1 + 1 + 2 + 1 = 5 units (9 bytes), then a space, then `fn`.
    assert_eq!(
        encoded("\"é😀\" fn"),
        [
            token(0, 0, 5, TokenType::String),
            token(0, 6, 2, TokenType::Keyword),
        ]
    );
}

#[test]
fn a_span_inside_a_character_is_skipped() {
    // Byte 1 is the middle of `é`.
    let spans = [HighlightSpan {
        start: 1,
        end: 2,
        class: HighlightClass::Keyword,
    }];
    assert_eq!(encode("é", &spans), []);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PROPERTY_CASES))]

    /// Every token lies inside its line, and has a legend type.
    #[test]
    fn tokens_stay_inside_their_line(text in DENSE_TEXT) {
        // Lines end at `\n`, `\r\n` or a lone `\r`, as the protocol says.
        let line_lengths: Vec<u32> = text
            .replace("\r\n", "\n")
            .split(['\n', '\r'])
            .map(|line| u32::try_from(line.encode_utf16().count()).expect("short line"))
            .collect();
        let (mut line, mut column) = (0_u32, 0_u32);
        for token in encoded(&text) {
            line += token.delta_line;
            column = if token.delta_line == 0 { column + token.delta_start } else { token.delta_start };
            let line_length = line_lengths.get(line as usize).copied();
            assert!(
                line_length.is_some_and(|len| column + token.length <= len),
                "{token:?} at {line}:{column} in {text:?}"
            );
            assert!((token.token_type as usize) < TokenType::ALL.len());
            assert!(token.length > 0);
        }
    }
}
