//! Document notifications shared by editor hosts. No dependency on the rendering tree.
use super::{Buffer, Selection, motion};

/// What an editor tells the app about, compared frame to frame so each is
/// told once per change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observed {
    pub version: u64,
    pub modified: bool,
    pub sel: Selection,
    pub scroll: (f32, f32),
    /// The first line in view.
    pub first: usize,
    pub caret_xy: (f32, f32),
    pub gutter: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changes {
    pub change: bool,
    pub caret: bool,
    pub scroll: bool,
}

impl Observed {
    #[must_use]
    pub fn changes_since(self, last: Option<Self>, tops_moved: bool) -> Changes {
        Changes {
            change: last.is_some_and(|l| l.version != self.version || l.modified != self.modified),
            caret: last.is_none_or(|l| {
                l.sel != self.sel || l.version != self.version || l.caret_xy != self.caret_xy
            }),
            scroll: tops_moved
                || last.is_none_or(|l| {
                    l.scroll != self.scroll
                        || l.first != self.first
                        || l.gutter.to_bits() != self.gutter.to_bits()
                }),
        }
    }
}

/// The text portion of a caret notification, borrowed during a document read.
#[derive(Debug, PartialEq, Eq)]
pub struct CaretInfo<'a> {
    pub line: usize,
    pub column: usize,
    pub offset: usize,
    pub selected: usize,
    pub word: &'a str,
    pub before: &'a str,
}

impl<'a> CaretInfo<'a> {
    #[must_use]
    pub fn read(buffer: &'a Buffer, tab: usize) -> Self {
        let text = buffer.text();
        let selection = buffer.selection();
        let head = selection.head;
        let line = text.line(head.line);
        let (lo, hi) = selection.range();
        // Count Unicode scalar values in place. Each logical line break
        // contributes one even when the file is stored with CRLF.
        let selected = if lo.line == hi.line {
            line[lo.col..hi.col].chars().count()
        } else {
            text.line(lo.line)[lo.col..].chars().count()
                + (lo.line + 1..hi.line)
                    .map(|i| text.line(i).chars().count())
                    .sum::<usize>()
                + text.line(hi.line)[..hi.col].chars().count()
                + (hi.line - lo.line)
        };
        let prefix = &line[..head.col];
        let start = prefix
            .char_indices()
            .rev()
            .take_while(|(_, c)| motion::is_word_char(*c))
            .last()
            .map_or(prefix.len(), |(i, _)| i);
        Self {
            line: head.line + 1,
            column: motion::visual_col(line, head.col, tab) + 1,
            offset: text.offset(head),
            selected,
            word: &prefix[start..],
            before: prefix
                .char_indices()
                .next_back()
                .map_or("", |(i, _)| &prefix[i..]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::Pos;

    #[test]
    fn caret_borrows_unicode_text_and_counts_normalized_line_breaks() {
        let mut b = Buffer::new("xé\r\n🦀\r\n\tabc", None);
        let a = Pos::new(0, 1);
        let z = Pos::new(2, 4);
        b.set_selection(Selection::new(a, z));
        let caret = CaretInfo::read(&b, 4);
        assert_eq!(caret.selected, b.text().slice(a, z).chars().count());
        assert_eq!(
            (caret.line, caret.column, caret.word, caret.before),
            (3, 8, "abc", "c")
        );
        b.set_selection(Selection::new(z, a));
        assert_eq!(CaretInfo::read(&b, 4).selected, 8);
        b.set_selection(Selection::new(Pos::new(0, 3), a));
        assert_eq!(CaretInfo::read(&b, 4).selected, 1);
    }

    #[test]
    fn first_draw_and_reflow_do_not_report_edits() {
        let now = Observed {
            version: 1,
            modified: false,
            sel: Selection::caret(Pos::new(0, 0)),
            scroll: (0., 0.),
            first: 0,
            caret_xy: (0., 0.),
            gutter: 0.,
        };
        assert_eq!(
            now.changes_since(None, false),
            Changes {
                change: false,
                caret: true,
                scroll: true
            }
        );
        assert_eq!(
            now.changes_since(Some(now), false),
            Changes {
                change: false,
                caret: false,
                scroll: false
            }
        );
        let reflow = Observed { first: 1, ..now };
        assert_eq!(
            reflow.changes_since(Some(now), false),
            Changes {
                change: false,
                caret: false,
                scroll: true
            }
        );
    }
}
