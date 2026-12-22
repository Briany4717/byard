//! High-performance line index for converting between byte offsets and LSP positions.

use byard_compiler::diagnostics::Span;
use lsp_types::{Position, Range};

/// Fast line index structure built from source code text.
#[derive(Debug, Clone)]
pub struct LineIndex {
    /// Byte offsets where each line starts.
    line_starts: Vec<usize>,
    /// Total byte length of the source text.
    len: usize,
}

impl LineIndex {
    /// Builds a new `LineIndex` for the given source text.
    #[must_use]
    pub fn new(source: &str) -> Self {
        let mut line_starts = vec![0];
        for (byte_idx, c) in source.char_indices() {
            if c == '\n' {
                line_starts.push(byte_idx + 1);
            }
        }
        Self {
            line_starts,
            len: source.len(),
        }
    }

    /// Converts a 0-indexed byte offset into an LSP `Position` (line, character).
    #[must_use]
    pub fn offset_to_position(&self, source: &str, offset: usize) -> Position {
        let offset = offset.min(self.len);
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(idx) => idx,
            Err(idx) => idx.saturating_sub(1),
        };

        let line_start = self.line_starts[line_idx];
        let line_text = &source[line_start..offset.min(self.len)];
        let utf16_char_count = line_text.chars().map(|c| c.len_utf16() as u32).sum();

        Position::new(line_idx as u32, utf16_char_count)
    }

    /// Converts an LSP `Position` into a 0-indexed byte offset in the source text.
    ///
    /// As the protocol has it, a line past the last is the end of the text,
    /// and a character past the end of its line is the end of the line: the
    /// place before its line break, `\r\n` or `\n`. A character inside a
    /// pair of UTF-16 surrogates is the end of the character it splits.
    #[must_use]
    pub fn position_to_offset(&self, source: &str, pos: Position) -> Option<usize> {
        let line_idx = pos.line as usize;
        if line_idx >= self.line_starts.len() {
            return Some(self.len);
        }

        let line_start = self.line_starts[line_idx];
        let line_end = if line_idx + 1 < self.line_starts.len() {
            let newline = self.line_starts[line_idx + 1].saturating_sub(1);
            if newline > line_start && source.as_bytes().get(newline - 1) == Some(&b'\r') {
                newline - 1
            } else {
                newline
            }
        } else {
            self.len
        };

        let line_text = source.get(line_start..line_end)?;
        let mut utf16_accum = 0;
        for (byte_offset, c) in line_text.char_indices() {
            if utf16_accum >= pos.character {
                return Some(line_start + byte_offset);
            }
            utf16_accum += c.len_utf16() as u32;
        }

        Some(line_start + line_text.len())
    }

    /// Follows an edit of the text: the bytes `start..end` were replaced by
    /// `inserted`. Only the lines from the edit on move; nothing before it
    /// is read again.
    pub fn apply_edit(&mut self, start: usize, end: usize, inserted: &str) {
        // Lines that started inside the replaced bytes are gone.
        let first_after = self.line_starts.partition_point(|&s| s <= start);
        let first_kept = self.line_starts.partition_point(|&s| s <= end);
        let added = inserted
            .bytes()
            .enumerate()
            .filter(|(_, b)| *b == b'\n')
            .map(|(i, _)| start + i + 1);
        let shift = |s: usize| s - end + start + inserted.len();
        let tail: Vec<usize> = self.line_starts[first_kept..]
            .iter()
            .map(|&s| shift(s))
            .collect();
        self.line_starts.truncate(first_after);
        self.line_starts.extend(added);
        self.line_starts.extend(tail);
        self.len = self.len - (end - start) + inserted.len();
    }

    /// Converts a compiler `Span` (start/end byte offset) into an LSP `Range`.
    #[must_use]
    pub fn span_to_range(&self, source: &str, span: Span) -> Range {
        Range::new(
            self.offset_to_position(source, span.start as usize),
            self.offset_to_position(source, span.end as usize),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_line_index_basic() {
        let source = "View Main {\n  var x = 10\n}";
        let index = LineIndex::new(source);

        let pos = index.offset_to_position(source, 14); // inside line 1 `var x = 10`
        assert_eq!(pos.line, 1);
        assert_eq!(pos.character, 2);

        let offset = index.position_to_offset(source, pos).unwrap();
        assert_eq!(offset, 14);
    }

    #[test]
    fn a_position_past_a_crlf_line_is_before_its_line_break() {
        let source = "ab\r\ncd";
        let index = LineIndex::new(source);
        assert_eq!(
            index.position_to_offset(source, Position::new(0, 9)),
            Some(2)
        );
        assert_eq!(
            index.position_to_offset(source, Position::new(1, 9)),
            Some(6)
        );
        assert_eq!(
            index.position_to_offset(source, Position::new(5, 0)),
            Some(6)
        );
    }

    #[test]
    fn utf16_columns_count_surrogate_pairs_as_two() {
        let source = "a\u{1F600}b\n\u{e9}x";
        let index = LineIndex::new(source);
        assert_eq!(
            index.position_to_offset(source, Position::new(0, 3)),
            Some(5)
        );
        assert_eq!(index.offset_to_position(source, 5), Position::new(0, 3));
        assert_eq!(
            index.position_to_offset(source, Position::new(1, 1)),
            Some(9)
        );
    }

    #[test]
    fn an_edit_moves_the_lines_as_a_fresh_index_would() {
        let mut text = String::from("one\ntwo\nthree\nfour\n");
        let mut index = LineIndex::new(&text);
        let edits: [(usize, usize, &str); 6] = [
            (0, 0, "zero\n"),
            (5, 13, ""),
            (2, 2, "a\nb\nc"),
            (0, text.len() - 3, "x"),
            (1, 1, "\r\n\r\n"),
            (0, 0, ""),
        ];
        for (start, end, inserted) in edits {
            let end = end.min(text.len());
            text.replace_range(start..end, inserted);
            index.apply_edit(start, end, inserted);
            let fresh = LineIndex::new(&text);
            assert_eq!(index.line_starts, fresh.line_starts, "after {inserted:?}");
            assert_eq!(index.len, fresh.len);
        }
    }
}
