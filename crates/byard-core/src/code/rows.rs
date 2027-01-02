//! The rows a document is drawn in, when a line too long for its editor goes
//! on on the next one.
//!
//! A line that fits is one row, and a document whose lines are not wrapped
//! keeps nothing: its rows are its lines. Where a line is cut is worked out in
//! columns, after the last space that fits, so the text is measured nowhere,
//! and a change works out the lines it touched and no other.

use unicode_segmentation::UnicodeSegmentation;

use super::motion::{first_non_blank, prev_grapheme};
use super::text::{Pos, Text};

/// How far in the rows after a line's first one begin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hang {
    /// At the start of the row.
    None,
    /// Under the line's first character.
    #[default]
    Same,
    /// One level further in than that.
    More,
}

/// Where lines are cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wrapping {
    /// How many columns a row has.
    pub columns: usize,
    /// How far in the rows after the first one begin.
    pub hang: Hang,
}

/// The rows of a document whose lines are cut.
#[derive(Clone, Debug)]
pub(super) struct Rows {
    pub wrapping: Wrapping,
    /// For each line, the bytes at which its second row and those after begin.
    cuts: Vec<Box<[u32]>>,
    /// For each line, its first row; one more at the end, for how many there
    /// are.
    first: Vec<u32>,
}

/// How many columns a character takes: two for those an Asian font draws in a
/// square.
fn columns(g: &str) -> usize {
    let wide = matches!(
        g.chars().next(),
        Some(
            '\u{1100}'..='\u{115f}'
            | '\u{2e80}'..='\u{a4cf}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{f900}'..='\u{faff}'
            | '\u{fe30}'..='\u{fe6f}'
            | '\u{ff00}'..='\u{ff60}'
            | '\u{1f300}'..='\u{1faff}'
            | '\u{20000}'..='\u{3fffd}',
        )
    );
    if wide { 2 } else { 1 }
}

/// How many columns in the rows after the first one of `line` begin.
fn hang_of(line: &str, wrapping: Wrapping, tab: usize) -> usize {
    let lead = super::motion::indent_width(line, tab);
    let hang = match wrapping.hang {
        Hang::None => 0,
        Hang::Same => lead,
        Hang::More => lead + tab,
    };
    // A line far in keeps half of the row to itself.
    hang.min(wrapping.columns / 2)
}

/// The bytes at which the rows of `line` after its first begin.
fn cut(line: &str, wrapping: Wrapping, tab: usize) -> Box<[u32]> {
    let width = wrapping.columns.max(8);
    if line.len() <= width && !line.contains('\t') {
        return Box::default();
    }
    let hang = hang_of(line, wrapping, tab);
    let lead = first_non_blank(line);
    let mut cuts = Vec::new();
    let (mut at, mut start) = (0, 0);
    // Where the row may be cut, and the column that is at.
    let mut space: Option<(usize, usize)> = None;
    for (i, g) in line.grapheme_indices(true) {
        let wide = if g == "\t" {
            (at / tab + 1) * tab - at
        } else {
            columns(g)
        };
        let blank = g == " " || g == "\t";
        // A space that does not fit stays at the end of its row.
        if at + wide > width && !blank && i > start {
            let (cut, column) = space.take().filter(|(b, _)| *b > start).unwrap_or((i, at));
            cuts.push(u32::try_from(cut).unwrap_or(u32::MAX));
            start = cut;
            at = hang + (at - column);
        }
        at += wide;
        if blank && i >= lead {
            space = Some((i + g.len(), at));
        }
    }
    cuts.into()
}

impl Rows {
    pub fn new(text: &Text, wrapping: Wrapping, tab: usize) -> Self {
        let mut rows = Self {
            wrapping,
            cuts: text.lines().map(|line| cut(line, wrapping, tab)).collect(),
            first: Vec::new(),
        };
        rows.count();
        rows
    }

    /// Adds the rows up again.
    fn count(&mut self) {
        self.first.clear();
        let mut row = 0;
        self.first.push(row);
        self.first.extend(self.cuts.iter().map(|cuts| {
            row += 1 + u32::try_from(cuts.len()).unwrap_or(u32::MAX);
            row
        }));
    }

    /// Works the lines `from..=to` out again, which took the place of
    /// `from..=was`.
    pub fn changed(&mut self, text: &Text, from: usize, was: usize, to: usize, tab: usize) {
        let wrapping = self.wrapping;
        let fresh = (from..=to).map(|i| cut(text.line(i), wrapping, tab));
        let fresh: Vec<_> = fresh.collect();
        let same = from == was && from == to && self.cuts[from].len() == fresh[0].len();
        self.cuts.splice(from..=was, fresh);
        if !same {
            self.count();
        }
    }
}

/// The rows of a document, for whoever draws it or moves in it.
#[derive(Clone, Copy, Debug)]
pub struct RowMap<'a> {
    pub(super) rows: Option<&'a Rows>,
    pub(super) text: &'a Text,
    pub(super) tab: usize,
}

impl RowMap<'_> {
    /// How many rows there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.map_or_else(
            || self.text.len_lines(),
            |r| r.first.last().map_or(0, |n| *n as usize),
        )
    }

    /// Whether there are none, which never is: an empty text is one row.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The first row of `line`.
    #[must_use]
    pub fn first_of(&self, line: usize) -> usize {
        self.rows.map_or(line, |r| {
            let at = line.min(r.first.len().saturating_sub(1));
            r.first.get(at).map_or(0, |n| *n as usize)
        })
    }

    /// The line of `row`, and which of the line's rows it is.
    #[must_use]
    pub fn line_at(&self, row: usize) -> (usize, usize) {
        let last = self.text.len_lines() - 1;
        let Some(r) = self.rows else {
            return (row.min(last), 0);
        };
        let row = row.min(self.len().saturating_sub(1));
        let after = r.first.partition_point(|first| *first as usize <= row);
        let line = after.saturating_sub(1).min(last);
        (line, row - self.first_of(line))
    }

    /// The bytes of `line` its row `sub` shows.
    #[must_use]
    pub fn span(&self, line: usize, sub: usize) -> (usize, usize) {
        let len = self.text.line(line).len();
        let Some(cuts) = self.rows.and_then(|r| r.cuts.get(line)) else {
            return (0, len);
        };
        let at = |i: usize| cuts.get(i).map(|c| *c as usize);
        let start = if sub == 0 {
            0
        } else {
            at(sub - 1).unwrap_or(len)
        };
        (start, at(sub).unwrap_or(len))
    }

    /// The row `pos` is in.
    #[must_use]
    pub fn row_of(&self, pos: Pos) -> usize {
        let first = self.first_of(pos.line);
        let Some(cuts) = self.rows.and_then(|r| r.cuts.get(pos.line)) else {
            return first;
        };
        first + cuts.partition_point(|c| *c as usize <= pos.col)
    }

    /// How many columns in row `sub` of `line` begins.
    #[must_use]
    pub fn hang(&self, line: usize, sub: usize) -> usize {
        match self.rows {
            Some(r) if sub > 0 => hang_of(self.text.line(line), r.wrapping, self.tab),
            _ => 0,
        }
    }

    /// `col` of `line` kept in row `sub`: the end of a row that goes on is the
    /// start of the next, and what is before it is the last place in this one.
    #[must_use]
    pub fn within(&self, line: usize, sub: usize, col: usize) -> usize {
        let (start, end) = self.span(line, sub);
        let text = self.text.line(line);
        if col >= end && end < text.len() {
            return prev_grapheme(text, end).max(start);
        }
        col.clamp(start, end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cuts(line: &str, columns: usize, hang: Hang) -> Vec<&str> {
        let text = Text::new(line);
        let rows = Rows::new(&text, Wrapping { columns, hang }, 4);
        let map = RowMap {
            rows: Some(&rows),
            text: &text,
            tab: 4,
        };
        (0..map.len())
            .map(|row| {
                let (l, sub) = map.line_at(row);
                let (a, b) = map.span(l, sub);
                &line[a..b]
            })
            .collect()
    }

    #[test]
    fn a_line_is_cut_after_the_last_space_that_fits() {
        assert_eq!(cuts("let it be", 20, Hang::None), ["let it be"]);
        assert_eq!(
            cuts("let the words go on", 10, Hang::None),
            ["let the ", "words go ", "on"]
        );
        // The space that does not fit stays where it is.
        assert_eq!(cuts("let words go", 9, Hang::None), ["let words ", "go"]);
        // A word longer than a row is cut anywhere.
        assert_eq!(
            cuts("abcdefghijklmnopqrst", 8, Hang::None),
            ["abcdefgh", "ijklmnop", "qrst"]
        );
    }

    #[test]
    fn what_goes_on_is_as_far_in_as_its_line() {
        assert_eq!(
            cuts("    let the words go", 12, Hang::Same),
            ["    let the ", "words go"]
        );
        assert_eq!(
            cuts("    let the words go", 12, Hang::More),
            ["    let the ", "words ", "go"]
        );
        // The indentation is no place to cut at.
        assert_eq!(
            cuts("      abcdefgh", 10, Hang::None),
            ["      abcd", "efgh"]
        );
    }

    #[test]
    fn characters_of_two_columns_take_two() {
        assert_eq!(cuts("日本語日本語", 8, Hang::None), ["日本語日", "本語"]);
    }

    #[test]
    fn a_change_works_out_its_own_lines() {
        let mut text = Text::new("one two three four\nfive\nsix seven eight nine");
        let wrapping = Wrapping {
            columns: 10,
            hang: Hang::None,
        };
        let mut rows = Rows::new(&text, wrapping, 4);
        let c = text.replace(Pos::new(0, 7), Pos::new(1, 0), "\nand\nthen it is ");
        rows.changed(&text, c.start.line, c.old_end.line, c.new_end.line, 4);
        let whole = Rows::new(&text, wrapping, 4);
        assert_eq!(rows.cuts, whole.cuts);
        assert_eq!(rows.first, whole.first);
    }

    #[test]
    fn a_place_is_in_the_row_that_shows_it() {
        let text = Text::new("let the words go on\nend");
        let rows = Rows::new(
            &text,
            Wrapping {
                columns: 10,
                hang: Hang::None,
            },
            4,
        );
        let map = RowMap {
            rows: Some(&rows),
            text: &text,
            tab: 4,
        };
        assert_eq!(map.len(), 4);
        let rows: Vec<_> = [0, 7, 8, 16, 17, 19]
            .map(|col| map.row_of(Pos::new(0, col)))
            .into();
        assert_eq!(rows, [0, 0, 1, 1, 2, 2]);
        assert_eq!(map.first_of(1), 3);
        assert_eq!(map.line_at(3), (1, 0));
        assert_eq!(map.line_at(99), (1, 0));
        // The end of a row that goes on is before its space.
        assert_eq!(map.within(0, 0, 40), 7);
        assert_eq!(map.within(0, 2, 40), 19);
    }
}
