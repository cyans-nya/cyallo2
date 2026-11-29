//! Converts between byte offsets and LSP positions: a line, and a column
//! counted in UTF-16 code units, as LSP counts by default. Lines end at
//! `\n`, `\r\n` or a lone `\r`, as the protocol says.

use cyallo_lexer::Span;
use lsp_types::{Position, Range};

/// The line starts of one text.
pub struct LineIndex<'a> {
    text: &'a [u8],
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    /// Indexes `text`.
    pub fn new(text: &'a [u8]) -> Self {
        let mut starts = vec![0];
        for (i, &b) in text.iter().enumerate() {
            let lone_cr = b == b'\r' && text.get(i + 1) != Some(&b'\n');
            if b == b'\n' || lone_cr {
                starts.push(i + 1);
            }
        }
        Self { text, starts }
    }

    /// The position of byte `offset`.
    pub fn position(&self, offset: u32) -> Position {
        let offset = (offset as usize).min(self.text.len());
        let line = self.starts.partition_point(|&start| start <= offset) - 1;
        let before = &self.text[self.starts[line]..offset];
        let character = String::from_utf8_lossy(before).encode_utf16().count();
        Position {
            line: u32::try_from(line).unwrap_or(u32::MAX),
            character: u32::try_from(character).unwrap_or(u32::MAX),
        }
    }

    /// The range of `span`.
    pub fn range(&self, span: Span) -> Range {
        Range {
            start: self.position(span.start),
            end: self.position(span.end),
        }
    }

    /// The end of the line that the line starting at `next` follows: before
    /// its `\n`, `\r\n` or `\r`.
    fn line_end(&self, next: usize) -> usize {
        let before_break = next - 1;
        if self.text.get(before_break) == Some(&b'\n')
            && before_break > 0
            && self.text.get(before_break - 1) == Some(&b'\r')
        {
            before_break - 1
        } else {
            before_break
        }
    }

    /// The byte offset of `position`. A column past the end of its line
    /// is the end of the line, and a line past the end is the end of text.
    pub fn offset(&self, position: Position) -> u32 {
        let Some(&start) = self.starts.get(position.line as usize) else {
            return u32::try_from(self.text.len()).unwrap_or(u32::MAX);
        };
        let end = self
            .starts
            .get(position.line as usize + 1)
            .map_or(self.text.len(), |&next| self.line_end(next));
        let line = &self.text[start..end];
        let mut units = 0_u32;
        let mut byte = line.len();
        if let Ok(line) = std::str::from_utf8(line) {
            for (i, c) in line.char_indices() {
                if units >= position.character {
                    byte = i;
                    break;
                }
                units += u32::try_from(c.len_utf16()).unwrap_or(1);
            }
        } else {
            byte = (position.character as usize).min(line.len());
        }
        u32::try_from(start + byte).unwrap_or(u32::MAX)
    }
}
