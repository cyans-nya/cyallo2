//! Byte offsets and LSP positions.

use cyallo_lexer::Span;
use cyallo_lsp::lines::LineIndex;
use lsp_types::Position;

fn pos(line: u32, character: u32) -> Position {
    Position { line, character }
}

#[test]
fn columns_count_utf16_units() {
    // `é` is two bytes and one unit; `😀` is four bytes and two units.
    let text = "aé😀b\nx";
    let lines = LineIndex::new(text.as_bytes());
    assert_eq!(lines.position(0), pos(0, 0));
    assert_eq!(lines.position(3), pos(0, 2));
    assert_eq!(lines.position(7), pos(0, 4));
    assert_eq!(lines.position(9), pos(1, 0));
    assert_eq!(lines.offset(pos(0, 4)), 7);
    assert_eq!(lines.offset(pos(1, 1)), 10);
}

#[test]
fn positions_past_the_end_are_clamped() {
    let lines = LineIndex::new(b"ab\ncd");
    assert_eq!(lines.offset(pos(0, 99)), 2);
    assert_eq!(lines.offset(pos(9, 0)), 5);
    assert_eq!(lines.position(99), pos(1, 2));
    let range = lines.range(Span { start: 1, end: 4 });
    assert_eq!((range.start, range.end), (pos(0, 1), pos(1, 1)));
}

#[test]
fn every_line_break_the_protocol_knows_ends_a_line() {
    let lines = LineIndex::new(b"a\r\nb\rc\nd");
    assert_eq!(lines.position(3), pos(1, 0));
    assert_eq!(lines.position(5), pos(2, 0));
    assert_eq!(lines.position(7), pos(3, 0));
    // A column past the end stops before the line break.
    assert_eq!(lines.offset(pos(0, 9)), 1);
    assert_eq!(lines.offset(pos(1, 9)), 4);
    assert_eq!(lines.offset(pos(2, 9)), 6);
}
