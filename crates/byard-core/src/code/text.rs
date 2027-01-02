//! The text of a document as lines, and the one way it changes: a range
//! replaced by a string ([`Text::replace`]), which answers with the
//! [`Change`] it made so that it can be undone and told to whoever follows
//! the document.
//!
//! Lines are kept apart, without their line breaks, because everything an
//! editor does is by line: it draws the lines in view, it moves the caret to
//! the line above, it indents a line. A change splices the lines it touches
//! and leaves the others where they are, so typing in a file of 20,000 lines
//! copies one line, not the file.

use unicode_segmentation::GraphemeCursor;

/// A place in a text: a line, from 0, and a byte offset into it.
///
/// Every place an edit makes is on a grapheme boundary; [`Text::clamp`]
/// brings any other place to the nearest one before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    /// The line, from 0.
    pub line: usize,
    /// The byte offset into the line.
    pub col: usize,
}

impl Pos {
    /// The place at `line` and byte `col`.
    #[must_use]
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// How the lines of a file end on disk. Kept so that saving writes back what
/// was read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineEnding {
    /// `\n`.
    #[default]
    Lf,
    /// `\r\n`.
    CrLf,
}

impl LineEnding {
    /// The bytes of a line break.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }
}

/// One replacement made in a text: what `start..old_end` held, and what
/// `start..new_end` holds now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Where it starts, the same before and after.
    pub start: Pos,
    /// Where the replaced text ended, in the text before.
    pub old_end: Pos,
    /// Where the new text ends, in the text after.
    pub new_end: Pos,
    /// The text that was there, with `\n` between lines.
    pub old_text: String,
    /// The text that is there now, with `\n` between lines.
    pub new_text: String,
}

impl Change {
    /// The change that undoes this one.
    #[must_use]
    pub fn inverse(&self) -> Self {
        Self {
            start: self.start,
            old_end: self.new_end,
            new_end: self.old_end,
            old_text: self.new_text.clone(),
            new_text: self.old_text.clone(),
        }
    }

    /// Where `pos`, a place in the text before, is in the text after. A place
    /// inside the replaced range goes to the end of the new text.
    #[must_use]
    pub fn map(&self, pos: Pos) -> Pos {
        map_pos(pos, self.start, self.old_end, self.new_end)
    }
}

/// Where `pos` goes when `start..old_end` is replaced by text that ends at
/// `new_end`.
pub(crate) fn map_pos(pos: Pos, start: Pos, old_end: Pos, new_end: Pos) -> Pos {
    if pos <= start {
        pos
    } else if pos >= old_end {
        if pos.line == old_end.line {
            Pos::new(new_end.line, new_end.col + (pos.col - old_end.col))
        } else {
            Pos::new(pos.line + new_end.line - old_end.line, pos.col)
        }
    } else {
        new_end
    }
}

/// A text as lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    /// Never empty: an empty text is one empty line.
    lines: Vec<String>,
    ending: LineEnding,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            lines: vec![String::new()],
            ending: LineEnding::Lf,
        }
    }
}

impl Text {
    /// `source` as lines. Its line endings are read: `\r\n` when most of its
    /// line breaks are, `\n` otherwise. A `\r` that ends no line is kept as
    /// a character of its line.
    #[must_use]
    pub fn new(source: &str) -> Self {
        let breaks = source.matches('\n').count();
        let crlf = source.matches("\r\n").count();
        let ending = if breaks > 0 && crlf * 2 > breaks {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        };
        let lines = source
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
            .collect();
        Self { lines, ending }
    }

    /// How its lines end when it is written out.
    #[must_use]
    pub const fn line_ending(&self) -> LineEnding {
        self.ending
    }

    /// Writes its lines out with `ending` from now on.
    pub const fn set_line_ending(&mut self, ending: LineEnding) {
        self.ending = ending;
    }

    /// How many lines it has, at least one.
    #[must_use]
    pub fn len_lines(&self) -> usize {
        self.lines.len()
    }

    /// Line `i`, or the empty text past the last line.
    #[must_use]
    pub fn line(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", String::as_str)
    }

    /// The lines, from the first.
    pub fn lines(&self) -> impl ExactSizeIterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }

    /// The place after its last character.
    #[must_use]
    pub fn end(&self) -> Pos {
        let last = self.lines.len() - 1;
        Pos::new(last, self.lines[last].len())
    }

    /// `pos` brought inside the text and onto a grapheme boundary at or
    /// before it.
    #[must_use]
    pub fn clamp(&self, pos: Pos) -> Pos {
        if pos.line >= self.lines.len() {
            return self.end();
        }
        let line = &self.lines[pos.line];
        let mut col = pos.col.min(line.len());
        while !line.is_char_boundary(col) {
            col -= 1;
        }
        let mut cursor = GraphemeCursor::new(col, line.len(), true);
        if !cursor.is_boundary(line, 0).unwrap_or(true) {
            col = cursor.prev_boundary(line, 0).ok().flatten().unwrap_or(0);
        }
        Pos::new(pos.line, col)
    }

    /// The text between `a` and `b` (in either order), with `\n` between
    /// lines.
    #[must_use]
    pub fn slice(&self, a: Pos, b: Pos) -> String {
        let (a, b) = order(self.clamp(a), self.clamp(b));
        if a.line == b.line {
            return self.lines[a.line][a.col..b.col].to_string();
        }
        let mut out = String::with_capacity(
            self.lines[a.line..=b.line]
                .iter()
                .map(|l| l.len() + 1)
                .sum(),
        );
        out.push_str(&self.lines[a.line][a.col..]);
        for line in &self.lines[a.line + 1..b.line] {
            out.push('\n');
            out.push_str(line);
        }
        out.push('\n');
        out.push_str(&self.lines[b.line][..b.col]);
        out
    }

    /// Replaces the text between `a` and `b` (in either order) with `text`,
    /// whose `\r\n` line breaks are read as `\n`, and gives the change made.
    pub fn replace(&mut self, a: Pos, b: Pos, text: &str) -> Change {
        let (start, old_end) = order(self.clamp(a), self.clamp(b));
        let old_text = self.slice(start, old_end);
        let normal;
        let text = if text.contains('\r') {
            normal = text.replace("\r\n", "\n");
            normal.as_str()
        } else {
            text
        };
        let tail = self.lines[old_end.line][old_end.col..].to_string();
        let mut parts = text.split('\n');
        // `split` always yields a first part, even of the empty text.
        let first = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        let head = &mut self.lines[start.line];
        head.truncate(start.col);
        head.push_str(first);
        let new_end = if let Some((last, middle)) = rest.split_last() {
            let end = Pos::new(start.line + rest.len(), last.len());
            let mut inserted: Vec<String> = Vec::with_capacity(rest.len());
            inserted.extend(middle.iter().map(|s| (*s).to_string()));
            let mut last_line = String::with_capacity(last.len() + tail.len());
            last_line.push_str(last);
            last_line.push_str(&tail);
            inserted.push(last_line);
            self.lines.splice(start.line + 1..=old_end.line, inserted);
            end
        } else {
            let end = Pos::new(start.line, self.lines[start.line].len());
            self.lines[start.line].push_str(&tail);
            if old_end.line > start.line {
                self.lines.drain(start.line + 1..=old_end.line);
            }
            end
        };
        Change {
            start,
            old_end,
            new_end,
            old_text,
            new_text: text.to_string(),
        }
    }

    /// Makes `change` again on the text it was made on.
    pub fn apply(&mut self, change: &Change) -> Change {
        self.replace(change.start, change.old_end, &change.new_text)
    }

    /// The whole text, its lines joined by its line ending.
    #[must_use]
    pub fn to_text(&self) -> String {
        let ending = self.ending.as_str();
        let mut out = String::with_capacity(self.len_bytes());
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                out.push_str(ending);
            }
            out.push_str(line);
        }
        out
    }

    /// How many bytes [`to_text`](Self::to_text) gives.
    #[must_use]
    pub fn len_bytes(&self) -> usize {
        let breaks = self.lines.len() - 1;
        self.lines.iter().map(String::len).sum::<usize>() + breaks * self.ending.as_str().len()
    }

    /// The byte offset of `pos` in [`to_text`](Self::to_text).
    #[must_use]
    pub fn offset(&self, pos: Pos) -> usize {
        let pos = self.clamp(pos);
        let ending = self.ending.as_str().len();
        self.lines[..pos.line]
            .iter()
            .map(|l| l.len() + ending)
            .sum::<usize>()
            + pos.col
    }

    /// The place of byte `offset` of [`to_text`](Self::to_text). An offset
    /// inside a line break is the end of its line.
    #[must_use]
    pub fn pos_at(&self, offset: usize) -> Pos {
        let ending = self.ending.as_str().len();
        let mut left = offset;
        for (i, line) in self.lines.iter().enumerate() {
            if left <= line.len() {
                return self.clamp(Pos::new(i, left));
            }
            if left < line.len() + ending {
                return Pos::new(i, line.len());
            }
            left -= line.len() + ending;
        }
        self.end()
    }
}

/// `a` and `b`, the earlier first.
#[must_use]
pub fn order(a: Pos, b: Pos) -> (Pos, Pos) {
    if a <= b { (a, b) } else { (b, a) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_endings_are_read_and_written_back() {
        let t = Text::new("a\r\nb\r\n");
        assert_eq!(t.line_ending(), LineEnding::CrLf);
        assert_eq!(t.len_lines(), 3);
        assert_eq!(t.to_text(), "a\r\nb\r\n");
        assert_eq!(t.len_bytes(), 6);
        let t = Text::new("x\ny");
        assert_eq!(t.line_ending(), LineEnding::Lf);
        assert_eq!(t.to_text(), "x\ny");
        assert_eq!(Text::new("").len_lines(), 1);
    }

    #[test]
    fn a_replacement_splices_lines_and_its_inverse_puts_them_back() {
        let mut t = Text::new("one\ntwo\nthree");
        let c = t.replace(Pos::new(0, 1), Pos::new(2, 2), "X\nY");
        assert_eq!(t.to_text(), "oX\nYree");
        assert_eq!(c.old_text, "ne\ntwo\nth");
        assert_eq!(c.new_end, Pos::new(1, 1));
        t.apply(&c.inverse());
        assert_eq!(t.to_text(), "one\ntwo\nthree");
        let c = t.replace(Pos::new(1, 3), Pos::new(1, 3), "\n");
        assert_eq!(t.to_text(), "one\ntwo\n\nthree");
        assert_eq!(c.new_end, Pos::new(2, 0));
        let c = t.replace(Pos::new(0, 3), Pos::new(2, 0), "");
        assert_eq!(t.to_text(), "one\nthree");
        assert_eq!(c.old_text, "\ntwo\n");
    }

    #[test]
    fn crlf_typed_in_is_one_line_break() {
        let mut t = Text::new("ab");
        t.replace(Pos::new(0, 1), Pos::new(0, 1), "1\r\n2");
        assert_eq!(t.len_lines(), 2);
        assert_eq!(t.line(0), "a1");
        assert_eq!(t.line(1), "2b");
    }

    #[test]
    fn places_are_clamped_onto_grapheme_boundaries() {
        // `e` and a combining acute accent are one grapheme of three bytes.
        let t = Text::new("ae\u{301}b");
        assert_eq!(t.clamp(Pos::new(0, 2)), Pos::new(0, 1));
        assert_eq!(t.clamp(Pos::new(0, 3)), Pos::new(0, 1));
        assert_eq!(t.clamp(Pos::new(0, 4)), Pos::new(0, 4));
        assert_eq!(t.clamp(Pos::new(9, 0)), Pos::new(0, 5));
    }

    #[test]
    fn offsets_and_places_agree() {
        let t = Text::new("ab\r\ncd\r\n\r\ne");
        for off in [0, 1, 2, 4, 5, 6, 8, 10, 11] {
            let p = t.pos_at(off);
            assert_eq!(t.offset(p), off, "{off} -> {p:?}");
        }
        assert_eq!(t.pos_at(3), Pos::new(0, 2));
    }

    #[test]
    fn places_map_through_a_change() {
        let mut t = Text::new("abc\ndef");
        let c = t.replace(Pos::new(0, 1), Pos::new(1, 1), "XY\nZ");
        assert_eq!(c.map(Pos::new(0, 0)), Pos::new(0, 0));
        assert_eq!(c.map(Pos::new(1, 2)), Pos::new(1, 2));
        assert_eq!(c.map(Pos::new(0, 2)), Pos::new(1, 1));
    }
}
