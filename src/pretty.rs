//! `cyallo pretty`: print a source file with its syntax highlighting, and
//! mark the spans that have a lexing problem with an underline.

use std::io::{self, Write};
use std::ops::Range;

use anstyle::{AnsiColor, Color, Effects, Reset, RgbColor, Style};
use cyallo_highlight::{HighlightClass, HighlightSpan};
use cyallo_lexer::Span;

use crate::diagnostics::{REPLACEMENT, shown_char};

/// Keywords: bold magenta.
const KEYWORD_STYLE: Style = AnsiColor::Magenta.on_default().bold();
/// Comments: gray italic.
const COMMENT_STYLE: Style = AnsiColor::BrightBlack.on_default().italic();
/// Strings and chars: green.
const STRING_STYLE: Style = AnsiColor::Green.on_default();
/// Numbers: yellow.
const NUMBER_STYLE: Style = AnsiColor::Yellow.on_default();
/// Lifetimes: blue italic.
const LIFETIME_STYLE: Style = AnsiColor::Blue.on_default().italic();
/// Operators: cyan.
const OPERATOR_STYLE: Style = AnsiColor::Cyan.on_default();
/// Brackets and delimiters: dim.
const PUNCTUATION_STYLE: Style = Style::new().dimmed();
/// Errors: bold white on red.
const ERROR_STYLE: Style = AnsiColor::White
    .on_default()
    .bg_color(Some(Color::Ansi(AnsiColor::Red)))
    .bold();

/// A curly underline in red. Terminals without undercurl ignore the color
/// and may draw a plain underline.
const CURLY_UNDERLINE: Style = Style::new()
    .effects(Effects::CURLY_UNDERLINE)
    .underline_color(Some(Color::Rgb(RgbColor(229, 72, 77))));
/// The same in the terminal's own red, for terminals that don't report
/// 24-bit color.
const BASIC_CURLY_UNDERLINE: Style =
    CURLY_UNDERLINE.underline_color(Some(Color::Ansi(AnsiColor::Red)));
/// A plain underline, for terminals without undercurl.
const STRAIGHT_UNDERLINE: Style = Style::new().underline();

/// `TERM` values (as substrings) of terminals that draw a curly underline.
const UNDERCURL_TERMS: [&str; 5] = ["ghostty", "kitty", "wezterm", "alacritty", "foot"];
/// `TERM_PROGRAM` values of terminals that draw a curly underline.
const UNDERCURL_PROGRAMS: [&str; 3] = ["ghostty", "WezTerm", "iTerm.app"];

/// How a span with a problem is underlined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Underline {
    /// A wavy line, as editors draw errors.
    Curly,
    /// A wavy line in one of the basic colors.
    BasicCurly,
    /// A plain line.
    Straight,
}

impl Underline {
    /// The best underline for the terminal named by the environment.
    pub fn detect() -> Self {
        let term = std::env::var("TERM").ok();
        let program = std::env::var("TERM_PROGRAM").ok();
        Self::for_terminal(
            term.as_deref(),
            program.as_deref(),
            anstyle_query::truecolor(),
        )
    }

    /// The best underline for a terminal with these `TERM` and
    /// `TERM_PROGRAM` values, with or without 24-bit color.
    pub fn for_terminal(term: Option<&str>, program: Option<&str>, truecolor: bool) -> Self {
        let curly_term = term.is_some_and(|term| UNDERCURL_TERMS.iter().any(|t| term.contains(t)));
        let curly_program = program.is_some_and(|program| UNDERCURL_PROGRAMS.contains(&program));
        match (curly_term || curly_program, truecolor) {
            (true, true) => Self::Curly,
            (true, false) => Self::BasicCurly,
            (false, _) => Self::Straight,
        }
    }

    fn style(self) -> Style {
        match self {
            Self::Curly => CURLY_UNDERLINE,
            Self::BasicCurly => BASIC_CURLY_UNDERLINE,
            Self::Straight => STRAIGHT_UNDERLINE,
        }
    }
}

/// How the highlighted source is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coloring {
    /// The source as it is, with no escapes.
    Plain,
    /// Colors for the classes, and an underline for the problems.
    Color(Underline),
}

/// The style of a class, or `None` if it is shown in the terminal's normal
/// color.
pub fn style_of(class: HighlightClass) -> Option<Style> {
    match class {
        HighlightClass::Keyword => Some(KEYWORD_STYLE),
        HighlightClass::Comment => Some(COMMENT_STYLE),
        HighlightClass::String => Some(STRING_STYLE),
        HighlightClass::Number => Some(NUMBER_STYLE),
        HighlightClass::Lifetime => Some(LIFETIME_STYLE),
        HighlightClass::Identifier => None,
        HighlightClass::Operator => Some(OPERATOR_STYLE),
        HighlightClass::Punctuation => Some(PUNCTUATION_STYLE),
        HighlightClass::Error => Some(ERROR_STYLE),
    }
}

/// The byte ranges of `problems`, sorted, merged where they touch or
/// overlap, and cut to the source.
fn merged_ranges(problems: &[Span], source_len: usize) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = problems
        .iter()
        .map(|span| (span.start as usize).min(source_len)..(span.end as usize).min(source_len))
        .filter(|range| range.start < range.end)
        .collect();
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Writes `source[range]` in the style `base`, underlined wherever it lies
/// inside one of `marks` (sorted and disjoint, from `merged_ranges`).
fn write_marked(
    out: &mut impl Write,
    source: &[u8],
    range: Range<usize>,
    base: Option<Style>,
    marks: &[Range<usize>],
    underline: Underline,
) -> io::Result<()> {
    let mut at = range.start;
    let mut next = marks.partition_point(|mark| mark.end <= at);
    while at < range.end {
        // Every branch ends the piece after `at`: a mark that is next starts
        // after `at`, and one that is current ends after it.
        let (piece_end, marked) = match marks.get(next) {
            Some(mark) if mark.start <= at => (mark.end.min(range.end), true),
            Some(mark) => (mark.start.min(range.end), false),
            None => (range.end, false),
        };
        if base.is_none() && !marked {
            write_shown(out, &source[at..piece_end])?;
        } else {
            if let Some(base) = base {
                write!(out, "{base}")?;
            }
            if marked {
                write!(out, "{}", underline.style())?;
            }
            write_shown(out, &source[at..piece_end])?;
            write!(out, "{}", Reset.render())?;
        }
        at = piece_end;
        while marks.get(next).is_some_and(|mark| mark.end <= at) {
            next += 1;
        }
    }
    Ok(())
}

/// Writes `source` as [`write_shown`] does, and with [`Coloring::Color`] wraps
/// each span in the color of its class and underlines each byte inside
/// `problems`. The spans must be sorted, must not overlap and must end inside
/// `source`, which `cyallo_highlight::highlight` guarantees.
pub fn render(
    source: &[u8],
    spans: &[HighlightSpan],
    problems: &[Span],
    coloring: Coloring,
    out: &mut impl Write,
) -> io::Result<()> {
    let Coloring::Color(underline) = coloring else {
        return write_shown(out, source);
    };
    let marks = merged_ranges(problems, source.len());
    let mut written = 0;
    for span in spans {
        let (start, end) = (span.start as usize, span.end as usize);
        write_marked(out, source, written..start, None, &marks, underline)?;
        let base = style_of(span.class);
        write_marked(out, source, start..end, base, &marks, underline)?;
        written = end;
    }
    write_marked(out, source, written..source.len(), None, &marks, underline)
}

/// Writes `bytes` as text that can't act on the terminal (Q25.4), as
/// reports show source: a control character becomes its picture (`ESC`
/// becomes `␛`), and a C1 control or bytes that aren't UTF-8 become the
/// replacement character, one per byte. Tabs and line feeds stay.
fn write_shown(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let mut buf = [0; 4];
    for chunk in bytes.utf8_chunks() {
        let valid = chunk.valid();
        let mut written = 0;
        for (at, c) in valid.char_indices() {
            let shown = if c == '\n' { c } else { shown_char(c) };
            if shown != c {
                out.write_all(&valid.as_bytes()[written..at])?;
                out.write_all(shown.encode_utf8(&mut buf).as_bytes())?;
                written = at + c.len_utf8();
            }
        }
        out.write_all(&valid.as_bytes()[written..])?;
        // One per byte, so the text doesn't depend on where a span splits it.
        for _ in chunk.invalid() {
            out.write_all(REPLACEMENT.encode_utf8(&mut buf).as_bytes())?;
        }
    }
    Ok(())
}

/// Selects the two high bits of a UTF-8 continuation byte (`10xxxxxx`).
const CONTINUATION_MASK: u8 = 0b1100_0000;

/// The value of those two bits in a continuation byte.
const CONTINUATION_TAG: u8 = 0b1000_0000;

/// True if `byte` starts a character (is not a UTF-8 continuation byte).
pub fn starts_char(byte: u8) -> bool {
    byte & CONTINUATION_MASK != CONTINUATION_TAG
}

/// Line and column of a byte offset, both counted from 1. The column counts
/// characters, not bytes. An offset past the end counts as the end.
pub fn line_col(source: &[u8], offset: usize) -> (usize, usize) {
    let before = &source[..offset.min(source.len())];
    let line_start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |newline| newline + 1);
    let line = 1 + before[..line_start].iter().filter(|&&b| b == b'\n').count();
    let column = 1 + before[line_start..]
        .iter()
        .copied()
        .filter(|&b| starts_char(b))
        .count();
    (line, column)
}

#[cfg(test)]
mod tests {
    use cyallo_highlight::highlight;
    use cyallo_lexer::{Interner, SourceBuffer, Span, lex};
    use proptest::prelude::{prop_assert_eq, proptest};

    use crate::test_sources::sources;

    use super::{
        CURLY_UNDERLINE, Coloring, KEYWORD_STYLE, NUMBER_STYLE, STRAIGHT_UNDERLINE, Underline,
        line_col, render,
    };
    use crate::diagnostics::shown_char;

    /// Lexes, highlights and renders `source` into bytes, underlining the
    /// lexer's own problems.
    fn rendered(source: &[u8], coloring: Coloring) -> Vec<u8> {
        let src = SourceBuffer::new(source).expect("test input is small");
        let lexed = lex(&src, &Interner::new());
        let problems: Vec<Span> = lexed.diagnostics.iter().map(|p| p.span()).collect();
        let mut out = Vec::new();
        render(
            src.bytes(),
            &highlight(&lexed),
            &problems,
            coloring,
            &mut out,
        )
        .expect("writing to a Vec cannot fail");
        out
    }

    /// `bytes` without its `ESC [ ... m` sequences.
    fn without_escapes(bytes: &[u8]) -> Vec<u8> {
        let mut plain = Vec::new();
        let mut rest = bytes;
        while let Some((&byte, tail)) = rest.split_first() {
            if byte == 0x1b {
                let end = tail
                    .iter()
                    .position(|&b| b == b'm')
                    .map_or(tail.len(), |m| m + 1);
                rest = &tail[end..];
            } else {
                plain.push(byte);
                rest = tail;
            }
        }
        plain
    }

    /// `source` as it should be shown: control characters as pictures, and
    /// C1 controls and bytes that aren't UTF-8 as the replacement character.
    fn shown(source: &[u8]) -> Vec<u8> {
        let mut text = String::new();
        for chunk in source.utf8_chunks() {
            text.extend(
                chunk
                    .valid()
                    .chars()
                    .map(|c| if c == '\n' { c } else { shown_char(c) }),
            );
            text.extend(chunk.invalid().iter().map(|_| '\u{fffd}'));
        }
        text.into_bytes()
    }

    proptest! {
        #[test]
        fn plain_output_is_the_shown_source(source in sources()) {
            prop_assert_eq!(rendered(&source, Coloring::Plain), shown(&source));
        }

        #[test]
        fn escapes_never_change_the_text(source in sources()) {
            for underline in [Underline::Curly, Underline::BasicCurly, Underline::Straight] {
                let out = rendered(&source, Coloring::Color(underline));
                prop_assert_eq!(without_escapes(&out), shown(&source));
            }
        }
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let out = rendered(b"// \x1b[2J\x07\x7f\tx\n\xc2\x9b\xff", Coloring::Plain);
        assert_eq!(
            String::from_utf8(out).expect("shown text is UTF-8"),
            "// \u{241b}[2J\u{2407}\u{2421}\tx\n\u{fffd}\u{fffd}"
        );
    }

    #[test]
    fn color_wraps_a_keyword_and_leaves_an_identifier_plain() {
        let reset = anstyle::Reset.render();
        let out = rendered(b"fn foo", Coloring::Color(Underline::Curly));
        let expected = format!("{KEYWORD_STYLE}fn{reset} foo");
        assert_eq!(out, expected.as_bytes());
    }

    #[test]
    fn only_the_bad_digit_is_underlined() {
        let reset = anstyle::Reset.render();
        // The problem is the `2` (bytes 3..4); `0b1` before it is a plain number.
        let out = rendered(b"0b12", Coloring::Color(Underline::Curly));
        let expected = format!("{NUMBER_STYLE}0b1{reset}{NUMBER_STYLE}{CURLY_UNDERLINE}2{reset}");
        assert_eq!(out, expected.as_bytes());
    }

    #[test]
    fn a_terminal_without_undercurl_gets_a_plain_underline() {
        let reset = anstyle::Reset.render();
        let out = rendered(b"0b12", Coloring::Color(Underline::Straight));
        let expected =
            format!("{NUMBER_STYLE}0b1{reset}{NUMBER_STYLE}{STRAIGHT_UNDERLINE}2{reset}");
        assert_eq!(out, expected.as_bytes());
    }

    #[test]
    fn the_terminal_decides_the_underline() {
        let curly =
            |term, program| Underline::for_terminal(term, program, true) == Underline::Curly;
        assert!(curly(Some("xterm-ghostty"), None));
        assert!(curly(Some("xterm-kitty"), None));
        assert!(curly(Some("xterm-256color"), Some("ghostty")));
        assert!(!curly(Some("xterm-256color"), None));
        assert!(!curly(None, None));
        // Without 24-bit color the wave stays, in a basic color.
        let basic = |term| Underline::for_terminal(Some(term), None, false);
        assert_eq!(basic("xterm-kitty"), Underline::BasicCurly);
        assert_eq!(basic("xterm-256color"), Underline::Straight);
    }

    #[test]
    fn line_and_column_count_from_one_and_by_character() {
        let source = "ab\ncé d\n".as_bytes();
        assert_eq!(line_col(source, 0), (1, 1));
        assert_eq!(line_col(source, 1), (1, 2));
        assert_eq!(line_col(source, 3), (2, 1));
        // The space at byte 6 follows two characters (`c` and the two-byte
        // `é`), so it is column 3, not column 4.
        assert_eq!(line_col(source, 6), (2, 3));
        // Past the end counts as the end.
        assert_eq!(line_col(source, 1000), (3, 1));
    }
}
