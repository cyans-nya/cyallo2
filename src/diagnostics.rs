//! Lexing problems as `oxc_diagnostics` reports. The source shown in a report
//! is syntax highlighted: the reports are rendered over a copy of the source
//! that has the highlight escapes in it.
//!
//! The renderer reads source offsets from that copy, so each problem's span is
//! first moved to where its text lies in the copy. The renderer ignores the
//! escapes when it aligns the underlines.

use std::fmt::{self, Write as _};
use std::ops::Range;

use anstyle::{AnsiColor, Reset, Style};
use cyallo_highlight::HighlightSpan;
use cyallo_lexer::error::to_offset;
use cyallo_lexer::{LexError, Span};
use oxc_diagnostics::{
    GraphicalReportHandler, GraphicalTheme, LabeledSpan, OxcDiagnostic, SourceCode,
};

use crate::pretty::{line_col, style_of};

/// What the renderer shows for a byte that is not valid UTF-8.
pub const REPLACEMENT: char = '\u{FFFD}';

/// The first of the Unicode "control pictures" (`␀`): the picture of the
/// control character `c` is this plus `c`.
const CONTROL_PICTURES: u32 = 0x2400;

/// One past the last C0 control character.
const C0_END: u32 = 0x20;

/// The delete character, and its picture `␡`.
const DELETE: char = '\u{7F}';
const DELETE_PICTURE: char = '\u{2421}';

/// What a message that isn't a report on the source is.
#[derive(Clone, Copy, Debug)]
pub enum Level {
    Error,
    Warning,
    Note,
}

/// The label before such a message: bold, and colored as the reports are,
/// when `color` is on.
pub fn label(level: Level, color: bool) -> impl fmt::Display {
    let (text, hue) = match level {
        Level::Error => ("error:", AnsiColor::Red),
        Level::Warning => ("warning:", AnsiColor::Yellow),
        Level::Note => ("note:", AnsiColor::Cyan),
    };
    let style = if color {
        hue.on_default().bold()
    } else {
        Style::new()
    };
    fmt::from_fn(move |f| write!(f, "{style}{text}{style:#}"))
}

/// A source file ready to be shown in reports.
pub struct ShownSource<'a> {
    /// The original source, to find positions in.
    source: &'a [u8],
    /// The name in the report header.
    name: String,
    /// The text, valid UTF-8, with highlight escapes when colored.
    text: String,
    /// For each byte offset of the original source, and the end offset: where
    /// that byte's character starts in `text`.
    offsets: Vec<u32>,
}

impl SourceCode for ShownSource<'_> {
    fn data(&self) -> &[u8] {
        self.text.as_bytes()
    }

    fn name(&self) -> Option<&str> {
        Some(&self.name)
    }
}

/// Builds `ShownSource::text` and `ShownSource::offsets`.
struct Builder<'a> {
    source: &'a [u8],
    color: bool,
    text: String,
    offsets: Vec<u32>,
    /// One past the line break that ends the line last asked about.
    line_end: usize,
    /// Whether that line can be shown with highlighting.
    line_is_plain: bool,
}

impl Builder<'_> {
    /// Whether the line that holds `at` can be shown with highlighting. The
    /// renderer measures a line that has both escapes and non-ASCII text
    /// wrongly (it loses its place after the first escape), so a line that
    /// has non-ASCII text, or a control character that is shown as a
    /// picture, is shown without highlighting. `at` never goes back to an
    /// earlier line.
    fn is_plain_line(&mut self, at: usize) -> bool {
        if at >= self.line_end {
            let newline = self.source[at..].iter().position(|&b| b == b'\n');
            let end = newline.map_or(self.source.len(), |newline| at + newline);
            self.line_is_plain = self.source[at..end].iter().enumerate().all(|(i, &b)| {
                let crlf_carriage_return = b == b'\r' && at + i + 1 == end && newline.is_some();
                b.is_ascii() && (!b.is_ascii_control() || b == b'\t' || crlf_carriage_return)
            });
            self.line_end = end + 1;
        }
        self.line_is_plain
    }

    /// Adds `source[range]`, in `style` when it is given.
    ///
    /// The style is started again on each line and ended before each line
    /// break, so every line of the text can be shown by itself.
    fn push_range(&mut self, range: Range<usize>, style: Option<Style>) {
        let mut line_start = range.start;
        while line_start < range.end {
            let line_end = self.source[line_start..range.end]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(range.end, |newline| line_start + newline);
            // A carriage return right before a line break stays out of the
            // style, and is written as it is: the renderer looks for it right
            // before the break. Any other carriage return is shown as a picture.
            let crlf = line_end > line_start
                && self.source[line_end - 1] == b'\r'
                && self.source.get(line_end) == Some(&b'\n');
            let body_end = if crlf { line_end - 1 } else { line_end };
            // Asked for every piece, styled or not: it follows the lines.
            let plain = self.is_plain_line(line_start);
            let style = style.filter(|_| self.color && plain && body_end > line_start);
            if let Some(style) = style {
                // Writing to a `String` can't fail.
                let _ = write!(self.text, "{style}");
            }
            self.push_text(line_start..body_end);
            if style.is_some() {
                let _ = write!(self.text, "{}", Reset.render());
            }
            // The carriage return and the line break themselves.
            self.push_raw(body_end..(line_end + 1).min(range.end));
            line_start = line_end + 1;
        }
    }

    /// Adds `source[range]`, which is only carriage returns and line breaks,
    /// as it is.
    fn push_raw(&mut self, range: Range<usize>) {
        for at in range {
            self.offsets[at] = to_offset(self.text.len());
            self.text.push(char::from(self.source[at]));
        }
    }

    /// Adds `source[range]`, replacing bytes that are not UTF-8 and control
    /// characters (see [`shown_char`]).
    fn push_text(&mut self, range: Range<usize>) {
        let mut at = range.start;
        for chunk in self.source[range].utf8_chunks() {
            for c in chunk.valid().chars() {
                let start = to_offset(self.text.len());
                self.offsets[at..at + c.len_utf8()].fill(start);
                self.text.push(shown_char(c));
                at += c.len_utf8();
            }
            let invalid = chunk.invalid().len();
            if invalid > 0 {
                let start = to_offset(self.text.len());
                self.offsets[at..at + invalid].fill(start);
                self.text.push(REPLACEMENT);
                at += invalid;
            }
        }
    }
}

/// How `c` is shown. A control character would act on the terminal, or on
/// the renderer's own layout: it becomes its picture from the Unicode
/// "control pictures" block (`ESC` becomes `␛`), or the replacement character
/// when it has none. Tabs stay, and the renderer lays them out.
pub fn shown_char(c: char) -> char {
    match c {
        '\t' => c,
        DELETE => DELETE_PICTURE,
        c if c.is_control() => char::from_u32(CONTROL_PICTURES + u32::from(c))
            .filter(|_| u32::from(c) < C0_END)
            .unwrap_or(REPLACEMENT),
        c => c,
    }
}

impl<'a> ShownSource<'a> {
    /// Prepares `source`, named `name`, with the class colors of `spans` when
    /// `color` is on. The spans must be sorted, must not overlap and must end
    /// inside the source, which `cyallo_highlight::highlight` guarantees.
    pub fn new(name: String, source: &'a [u8], spans: &[HighlightSpan], color: bool) -> Self {
        let mut builder = Builder {
            source,
            color,
            text: String::with_capacity(source.len()),
            offsets: vec![0; source.len() + 1],
            line_end: 0,
            line_is_plain: true,
        };
        let mut written = 0;
        for span in spans {
            let (start, end) = (span.start as usize, span.end as usize);
            builder.push_range(written..start, None);
            builder.push_range(start..end, style_of(span.class));
            written = end;
        }
        builder.push_range(written..source.len(), None);
        let end = to_offset(builder.text.len());
        builder.offsets[source.len()] = end;
        Self {
            source,
            name,
            text: builder.text,
            offsets: builder.offsets,
        }
    }

    /// Where the byte at `offset` of the original source is in the text.
    fn shown_offset(&self, offset: u32) -> u32 {
        let last = self.offsets.len() - 1;
        self.offsets[(offset as usize).min(last)]
    }

    /// Where a span of the original source that ends before `end` ends in the
    /// text: right after its last character, before any escape that starts
    /// the next token. An empty span ends where it starts.
    fn shown_end(&self, start: u32, end: u32) -> u32 {
        let last = self.offsets.len() - 1;
        let end = (end as usize).min(last);
        let Some(last_byte) = end.checked_sub(1) else {
            return self.shown_offset(start);
        };
        let char_start = self.offsets[last_byte] as usize;
        let char_len = self.text[char_start..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        to_offset(char_start + char_len).max(self.shown_offset(start))
    }
}

/// `source` seen by one report. The renderer takes its source by value.
struct SourceRef<'a, 'b>(&'a ShownSource<'b>);

impl SourceCode for SourceRef<'_, '_> {
    fn data(&self) -> &[u8] {
        self.0.data()
    }

    fn name(&self) -> Option<&str> {
        self.0.name()
    }
}

/// Renders `problem` as a report: the message, the position, and the source
/// lines around it with the problem underlined.
pub fn render_problem(
    source: &ShownSource<'_>,
    problem: &LexError,
    color: bool,
) -> Result<String, fmt::Error> {
    render_report(
        source,
        problem.span(),
        &problem.to_string(),
        None,
        false,
        color,
    )
}

/// Renders a report of `message` at `span`, from any stage, with a `help`
/// line when there is one, such as a suggested replacement. A warning is
/// shown as one.
pub fn render_report(
    source: &ShownSource<'_>,
    span: Span,
    message: &str,
    help: Option<&str>,
    warning: bool,
    color: bool,
) -> Result<String, fmt::Error> {
    let start = source.shown_offset(span.start);
    let end = source.shown_end(span.start, span.end);
    let diagnostic = if warning {
        OxcDiagnostic::warn(message.to_owned())
    } else {
        OxcDiagnostic::error(message.to_owned())
    };
    let mut diagnostic = diagnostic.with_label(LabeledSpan::new(None, start, end - start));
    if let Some(help) = help {
        diagnostic = diagnostic.with_help(help.to_owned());
    }
    let diagnostic = diagnostic.with_source_code(SourceRef(source));
    let theme = if color {
        GraphicalTheme::unicode()
    } else {
        GraphicalTheme::unicode_nocolor()
    };
    let mut report = String::new();
    GraphicalReportHandler::new_themed(theme)
        .with_links(false)
        .render_report(&mut report, diagnostic.as_ref())?;
    Ok(with_true_column(report, source, span.start))
}

/// Where the renderer writes the position of a report's first label.
const HEADER_OPEN: &str = "╭─[";

/// The renderer writes the position in its header as a line and a byte
/// column of its own text, which has escapes in it, counts bytes, and takes a
/// lone carriage return for a line break. This puts the line and the
/// character column of the original source there instead.
fn with_true_column(report: String, source: &ShownSource<'_>, original_start: u32) -> String {
    let (line, column) = line_col(source.source, original_start as usize);
    let Some(open) = report.find(HEADER_OPEN).map(|at| at + HEADER_OPEN.len()) else {
        return report;
    };
    let Some(close) = report[open..].find(']').map(|at| open + at) else {
        return report;
    };
    // The header is `name:line:column`, and the name may hold colons itself.
    let header = &report[open..close];
    let Some(column_colon) = header.rfind(':') else {
        return report;
    };
    let Some(line_colon) = header[..column_colon].rfind(':') else {
        return report;
    };
    let name = &header[..line_colon];
    format!(
        "{}{name}:{line}:{column}{}",
        &report[..open],
        &report[close..]
    )
}

#[cfg(test)]
mod tests {
    use cyallo_highlight::{HighlightClass, highlight};
    use cyallo_lexer::{Interner, SourceBuffer, lex};
    use proptest::prelude::{prop_assert_eq, proptest};

    use super::{ShownSource, render_problem};
    use crate::pretty::style_of;
    use crate::test_sources::sources;

    /// Every problem of `source` as a report.
    fn reports(source: &[u8], color: bool) -> Vec<String> {
        let src = SourceBuffer::new(source).expect("test input is small");
        let lexed = lex(&src, &Interner::new());
        let shown = ShownSource::new("a.ya".to_owned(), source, &highlight(&lexed), color);
        lexed
            .diagnostics
            .iter()
            .map(|problem| render_problem(&shown, problem, color).expect("the report renders"))
            .collect()
    }

    /// `text` without its `ESC [ ... m` sequences.
    fn without_escapes(text: &str) -> String {
        let mut plain = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                chars.by_ref().find(|&c| c == 'm');
            } else {
                plain.push(c);
            }
        }
        plain
    }

    #[test]
    fn a_report_names_the_message_and_the_position() {
        let report = &reports(b"let n = 0b12;\n", false)[0];
        assert!(report.contains("digit is too large for base 2"), "{report}");
        assert!(report.contains("a.ya:1:12"), "{report}");
        assert!(report.contains("let n = 0b12;"), "{report}");
    }

    #[test]
    fn the_column_counts_characters_with_or_without_color() {
        // `é` is two bytes: the bad digit is the sixth character, the seventh byte.
        for color in [false, true] {
            let report = &reports("é 0b12\n".as_bytes(), color)[0];
            assert!(report.contains(":1:6]"), "{report}");
        }
    }

    #[test]
    fn the_source_in_a_report_is_highlighted() {
        let report = &reports(b"let n = 0b12;\n", true)[0];
        // `let` is a keyword, in the same style as in `cyallo pretty`.
        let style = style_of(HighlightClass::Keyword).expect("keywords are colored");
        assert!(report.contains(&format!("{style}let{style:#}")), "{report}");
    }

    proptest! {
        #[test]
        fn highlighting_does_not_move_the_position_or_the_underline(source in sources()) {
            let plain = reports(&source, false);
            let colored = reports(&source, true);
            prop_assert_eq!(plain.len(), colored.len());
            for (plain, colored) in plain.iter().zip(&colored) {
                prop_assert_eq!(&without_escapes(colored), plain, "{}", colored);
            }
        }
    }

    #[test]
    fn control_characters_are_shown_as_pictures() {
        // Neither the escape, nor a lone carriage return, nor a bell reaches
        // the terminal as itself.
        for color in [false, true] {
            let report = &reports(b"let \x1b = 0b12; \x07\r x\x7f\n", color)[0];
            assert!(report.contains('\u{241B}'), "{report}");
            assert!(report.contains('\u{2407}'), "{report}");
            assert!(report.contains('\u{240D}'), "{report}");
            assert!(report.contains('\u{2421}'), "{report}");
            assert!(
                !report.contains('\r') && !report.contains('\x07'),
                "{report}"
            );
        }
    }

    #[test]
    fn empty_and_unterminated_sources_render() {
        reports(b"\"open", true);
        reports(b"/* open", true);
        reports(b"0x", true);
    }
}
