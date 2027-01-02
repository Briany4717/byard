//! A text as it is drawn, kept to answer what the pointer is over and where
//! what is selected is.
//!
//! [`TextMeasurer`](super::TextMeasurer) forgets the glyphs of what it shaped.
//! A text that is being selected is asked about them for every move of the
//! pointer and on every frame, so that one, and only that one, is kept here. It
//! is shaped by the function that shapes it to be painted: its lines, where
//! they are cut and where each of them sits are the ones on the screen.

use glyphon::{Affinity, Buffer, LayoutGlyph, Metrics};
use unicode_segmentation::UnicodeSegmentation;

use super::TextMeasurer;
use crate::encoder::text_glyph::{shape_key, shape_line};
use crate::frame::TextLine;

/// What a cut text ends in.
const MARK: usize = '\u{2026}'.len_utf8();

/// Where the pointer is in a text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextHit {
    /// The nearest place between two characters, as a byte offset.
    pub offset: usize,
    /// Whether the character the pointer is over is the one before it.
    pub after: bool,
}

/// A rectangle of a selection: the part of one line that is in it, from the
/// top left corner of the text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSpan {
    /// Its left edge.
    pub x: f32,
    /// The top of its line.
    pub y: f32,
    /// How wide it is.
    pub width: f32,
    /// The height of its line.
    pub height: f32,
    /// Whether the selection goes on past the end of this line, to the next
    /// one the text itself begins.
    pub breaks: bool,
}

/// A shaped text.
#[derive(Debug)]
pub struct LaidText {
    buffer: Buffer,
    /// Where each line of the text starts in it.
    starts: Vec<usize>,
    /// How much of the text there is to see; less than all of it when it was
    /// cut to a number of lines.
    shown: usize,
    len: usize,
    key: u64,
}

impl TextMeasurer {
    /// Shapes `line` within `wrap` as it is painted, to be asked about.
    #[must_use]
    pub fn lay(&mut self, line: &TextLine, wrap: Option<f32>) -> LaidText {
        let fonts = self
            .fallback
            .for_family(&mut self.font_system, line.family.as_deref());
        let mut buffer = Buffer::new_empty(Metrics::new(16.0, 19.2));
        shape_line(fonts, &mut buffer, line, wrap, 0);
        let mut starts = Vec::with_capacity(buffer.lines.len());
        let mut end = 0;
        for l in &buffer.lines {
            starts.push(end);
            end += l.text().len() + l.ending().as_str().len();
        }
        let len = line.text.len();
        let shown = if end == len {
            len
        } else {
            end.saturating_sub(MARK).min(len)
        };
        LaidText {
            buffer,
            starts,
            shown,
            len,
            key: shape_key(line, wrap),
        }
    }
}

impl LaidText {
    /// Whether this is what `line` within `wrap` is drawn as.
    #[must_use]
    pub fn is_of(&self, line: &TextLine, wrap: Option<f32>) -> bool {
        self.key == shape_key(line, wrap)
    }

    /// The place nearest to `(x, y)`, from the top left corner of the text.
    /// Above the first line is its start and below the last one its end.
    #[must_use]
    pub fn hit(&self, x: f32, y: f32) -> TextHit {
        // To the left of a line that does not start at the edge is its start.
        let mut x = x;
        for run in self.buffer.layout_runs() {
            if y < run.line_top + run.line_height {
                let left = run.glyphs.iter().map(|g| g.x).fold(f32::INFINITY, f32::min);
                if left.is_finite() {
                    x = x.max(left);
                }
                break;
            }
        }
        let Some(at) = self.buffer.hit(x, y) else {
            return TextHit::default();
        };
        let start = self.starts.get(at.line).copied().unwrap_or(0);
        let offset = start + at.index;
        TextHit {
            offset: if offset > self.shown {
                self.len
            } else {
                offset
            },
            after: at.affinity == Affinity::Before,
        }
    }

    /// Calls `each` with the rectangles that `lo..hi` covers, a line at a time.
    pub fn spans(&self, lo: usize, hi: usize, mut each: impl FnMut(TextSpan)) {
        if lo >= hi {
            return;
        }
        // The mark at the end of a cut text stands for the rest of it.
        let hi = if hi > self.shown { usize::MAX } else { hi };
        let mut runs = self.buffer.layout_runs().peekable();
        while let Some(run) = runs.next() {
            let start = self.starts.get(run.line_i).copied().unwrap_or(0);
            let end = start + run.text.len();
            if hi <= start {
                break;
            }
            if lo > end {
                continue;
            }
            let last = runs.peek().is_none_or(|next| next.line_i != run.line_i);
            let breaks = last && hi > end && runs.peek().is_some();
            let (from, to) = (lo.saturating_sub(start), hi.min(end) - start);
            let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
            for g in run.glyphs.iter().filter(|g| g.end > from && g.start < to) {
                let (x0, x1) = (edge(run.text, g, from), edge(run.text, g, to));
                left = left.min(x0.min(x1));
                right = right.max(x0.max(x1));
            }
            let (x, width) = if left < right {
                (left, right - left)
            } else if lo > start {
                (run.line_w, 0.0)
            } else {
                (0.0, 0.0)
            };
            if width > 0.0 || breaks {
                each(TextSpan {
                    x,
                    y: run.line_top,
                    width,
                    height: run.line_height,
                    breaks,
                });
            }
        }
    }

    /// Where the place at `offset` is: how far along its line, the top of that
    /// line and its height.
    #[must_use]
    pub fn place(&self, offset: usize) -> (f32, f32, f32) {
        let mut at = (0.0, 0.0, 0.0);
        for run in self.buffer.layout_runs() {
            let start = self.starts.get(run.line_i).copied().unwrap_or(0);
            let first = run.glyphs.first().map_or(0, |g| g.start);
            if start + first > offset {
                break;
            }
            let x = run
                .glyphs
                .iter()
                .find(|g| start + g.end > offset)
                .map_or(run.line_w, |g| {
                    edge(run.text, g, offset.saturating_sub(start))
                });
            at = (x, run.line_top, run.line_height);
        }
        at
    }
}

/// Where the place `at` of a line's `text` is on the glyph it falls in, or the
/// side of the glyph it is past. One glyph can be several characters (`fi` in
/// many fonts), which share its width.
fn edge(text: &str, glyph: &LayoutGlyph, at: usize) -> f32 {
    let along = if at <= glyph.start {
        0.0
    } else if at >= glyph.end {
        1.0
    } else {
        let count = |from, to| {
            text.get(from..to)
                .map_or(0, |t: &str| t.graphemes(true).count())
        };
        #[allow(clippy::cast_precision_loss)]
        let share = count(glyph.start, at) as f32 / count(glyph.start, glyph.end).max(1) as f32;
        share
    };
    let along = if glyph.level.is_rtl() {
        1.0 - along
    } else {
        along
    };
    glyph.x + glyph.w * along
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::TextAlign;

    fn line(text: &str) -> TextLine {
        TextLine {
            x: 0.0,
            y: 0.0,
            text: text.to_string(),
            font_size: 16.0,
            weight: 400,
            family: None,
            variations: None,
            spacing: crate::text::TypeSpacing::default(),
            color: [1.0; 4],
            align: TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            dirty: true,
        }
    }

    fn spans(laid: &LaidText, lo: usize, hi: usize) -> Vec<TextSpan> {
        let mut out = Vec::new();
        laid.spans(lo, hi, |s| out.push(s));
        out
    }

    #[test]
    fn a_place_is_found_again_where_it_is_drawn() {
        let mut m = TextMeasurer::new();
        let text = "one two three four five six\nseven eight nine\n\nten";
        for align in [TextAlign::Start, TextAlign::Center, TextAlign::End] {
            let mut l = line(text);
            l.align = align;
            let laid = m.lay(&l, Some(120.0));
            assert!(laid.buffer.layout_runs().count() > 4, "it wraps");
            // A space that a line was broken at is not drawn.
            for (at, _) in text.char_indices().filter(|(_, c)| c.is_alphabetic()) {
                let [s] = spans(&laid, at, at + 1)[..] else {
                    panic!("one rectangle for {at}");
                };
                let middle = s.y + s.height / 2.0;
                let hit = laid.hit(s.x + s.width * 0.25, middle);
                assert_eq!(hit.offset, at, "{align:?}");
                let hit = laid.hit(s.x + s.width * 0.75, middle);
                assert_eq!((hit.offset, hit.after), (at + 1, true), "{align:?}");
            }
        }
    }

    #[test]
    fn past_the_edges_is_the_start_or_the_end() {
        let mut m = TextMeasurer::new();
        let mut l = line("one\ntwo\nthree");
        l.align = TextAlign::End;
        let laid = m.lay(&l, Some(200.0));
        assert_eq!(laid.hit(0.0, -40.0).offset, 0);
        assert_eq!(laid.hit(0.0, 400.0).offset, "one\ntwo\nthree".len());
        let (_, top, height) = laid.place(5);
        assert_eq!(laid.hit(0.0, top + height / 2.0).offset, 4, "left of `two`");
        assert_eq!(laid.hit(900.0, top + height / 2.0).offset, 7);
    }

    #[test]
    fn a_selection_over_lines_says_which_go_on() {
        let mut m = TextMeasurer::new();
        let laid = m.lay(&line("one\n\nthree"), None);
        let all = spans(&laid, 1, 7);
        assert_eq!(all.len(), 3);
        assert_eq!(
            all.iter().map(|s| s.breaks).collect::<Vec<_>>(),
            [true, true, false]
        );
        assert!(all[0].x > 0.0 && all[1].width == 0.0 && all[2].x == 0.0);
        assert_eq!(spans(&laid, 3, 3).len(), 0);
    }

    #[test]
    fn the_mark_of_a_cut_text_is_the_rest_of_it() {
        let mut m = TextMeasurer::new();
        let text = "one two three four five six seven eight nine ten";
        let mut l = line(text);
        l.max_lines = 2;
        l.ellipsis = true;
        let laid = m.lay(&l, Some(100.0));
        assert!(laid.shown < text.len());
        let (_, top, height) = laid.place(laid.shown);
        assert_eq!(laid.hit(900.0, top + height / 2.0).offset, text.len());
        assert_eq!(spans(&laid, 0, text.len()).len(), 2);
        assert!(laid.is_of(&l, Some(100.0)) && !laid.is_of(&l, Some(101.0)));
    }
}
