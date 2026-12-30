//! The drawing of a `CodeEditor`: the rows in view of its document, what is
//! behind and over their text, and the bars at its edges.

use byard_core::TextLine;
use byard_core::frame::{RenderFrame, TextAlign, Transform};

use super::look::{Bars, Caret, Look, Palette, Whitespace, fill};
use super::{
    BAR_W, CARET_W, GUTTER_PAD, Geom, MAP_ROW, Metrics, TEXT_GAP, content_size, decimal,
    expand_tabs, map_top, thumb,
};
use crate::code::highlight::Style;
use crate::code::{Buffer, Pos, Selection, Severity, motion};

/// How many lines the ends of a block are looked for in.
const BLOCK_REACH: usize = 5_000;

/// What a paint keeps from one frame to the next, so that it allocates none of
/// it again.
#[derive(Default)]
pub(super) struct Scratch {
    /// The runs of a line.
    runs: Vec<(usize, usize, Style)>,
    /// The brackets of a line.
    brackets: Vec<(usize, u32)>,
}

/// What is on the caret's place besides the caret.
pub(super) struct AtCaret<'a> {
    /// Whether the caret is showing now.
    pub shown: bool,
    /// Where it is drawn, when it is on its way from another place.
    pub gliding: Option<(f32, f32)>,
    /// What an input method is composing.
    pub preedit: Option<&'a str>,
    /// Where what is dragged would go.
    pub drop: Option<Pos>,
    /// Whether the scroll bars are drawn.
    pub bars: bool,
}

/// One row of the text in view.
#[derive(Clone, Copy)]
struct Row {
    line: usize,
    /// Which of the line's rows it is.
    sub: usize,
    /// The bytes of the line it shows.
    start: usize,
    end: usize,
    /// Its top.
    y: f32,
    /// What is added to a place measured from the line's start to have its x.
    x: f32,
}

pub(super) struct Painter<'a, 'm> {
    pub frame: &'a mut RenderFrame,
    pub transform: Transform,
    pub b: &'a mut Buffer,
    pub m: Metrics<'m>,
    pub scratch: &'a mut Scratch,
    pub geom: &'a Geom,
    pub look: &'a Look,
    pub palette: &'a Palette,
    /// The size of the line numbers, and the width of one digit of them.
    pub number: (f32, f32),
}

impl Painter<'_, '_> {
    fn fill(&mut self, rect: [f32; 4], color: [f32; 4]) {
        fill(self.frame, self.transform, rect, [0.0; 4], color);
    }

    /// Glyphs carry no transform of their own: they are put where it takes
    /// them, as every other text is.
    fn write(&mut self, at: [f32; 2], text: &str, size: f32, color: [f32; 4]) {
        let [x, y] = self.transform.apply_point(at);
        let text = self.frame.copy_text(text);
        let font = &self.geom.font;
        self.frame.push_text(TextLine {
            align: TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            weight: font.face.weight,
            family: font.family.clone(),
            variations: None,
            spacing: font.face.spacing,
            x,
            y,
            text,
            font_size: size * self.transform.uniform_scale(),
            color,
            dirty: true,
        });
    }

    fn clip(&mut self, [x, y, w, h]: [f32; 4]) {
        let cut = self
            .frame
            .upright(self.transform)
            .bounds_of(byard_core::frame::Rect::new(x, y, w, h));
        self.frame.begin_clip(cut);
    }

    /// From a row's top to the top of its text.
    fn text_pad(&self) -> f32 {
        let font = &self.geom.font;
        (self.geom.line_h - font.face.spacing.line_px(font.size)) / 2.0
    }

    /// Row `row` of the document.
    fn row(&mut self, row: usize) -> Row {
        let geom = self.geom;
        let map = self.b.rows();
        let (line, sub) = map.line_at(row);
        let (start, end) = map.span(line, sub);
        let hang = map.hang(line, sub) as f32 * self.m.space;
        let text = self.b.text().line(line);
        let before = if start == 0 {
            0.0
        } else {
            self.m.x_of(text, start)
        };
        let scroll = self.b.scroll();
        Row {
            line,
            sub,
            start,
            end,
            y: geom.rect.y + row as f32 * geom.line_h - scroll.1,
            x: geom.text_x - scroll.0 + hang - before,
        }
    }

    /// The x of byte `col` of `row`'s line, drawn in that row.
    fn x(&mut self, row: Row, col: usize) -> f32 {
        let line = self.b.text().line(row.line);
        row.x + self.m.x_of(line, col.clamp(row.start, row.end))
    }

    /// The rows in view, from the first to the one after the last.
    pub fn view(&self) -> (usize, usize) {
        let geom = self.geom;
        let top = self.b.scroll().1;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let first = (top / geom.line_h).floor().max(0.0) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let last = ((top + geom.view_h) / geom.line_h).ceil() as usize;
        (first, last.min(self.b.rows().len()))
    }

    /// Where the caret is, from the top left of the window.
    pub fn caret_at(&mut self) -> (f32, f32) {
        let head = self.b.selection().head;
        let row = self.b.rows().row_of(head);
        let row = self.row(row);
        (self.x(row, head.col), row.y)
    }

    /// Scrolls to the caret after a key or an edit from outside, and keeps the
    /// scroll within the text.
    pub fn settle_scroll(&mut self) {
        let geom = self.geom;
        let content = content_size(self.b, geom);
        let mut scroll = self.b.scroll();
        let middle = self.b.take_middle();
        if self.b.take_reveal() {
            let head = self.b.selection().head;
            let row = self.b.rows().row_of(head);
            let top = row as f32 * geom.line_h;
            // A small view has room for a few lines round the caret.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let room = (geom.view_h / geom.line_h).max(1.0) as usize - 1;
            let below = self.look.margin.0.min(room / 2);
            // Nor is it left under the lines kept at the top.
            let kept = self.b.sticky_of(head.line).len().min(self.look.sticky);
            let above = below.max(kept.min(room)) as f32 * geom.line_h;
            let below = below as f32 * geom.line_h;
            if middle {
                scroll.1 = top - (geom.view_h - geom.line_h) / 2.0;
            } else if top < scroll.1 + above {
                scroll.1 = (top - above).max(0.0);
            } else if top + geom.line_h + below > scroll.1 + geom.view_h {
                scroll.1 = top + geom.line_h + below - geom.view_h;
            }
            let at = self.row(row);
            let x = self.x(at, head.col) - geom.text_x + scroll.0;
            let margin = (self.m.advance * self.look.margin.1 as f32).min(geom.view_w / 2.0);
            if x < scroll.0 + margin {
                scroll.0 = (x - margin).max(0.0);
            } else if x + margin > scroll.0 + geom.view_w {
                scroll.0 = x + margin - geom.view_w;
            }
        }
        scroll.0 = scroll.0.clamp(0.0, (content.0 - geom.view_w).max(0.0));
        scroll.1 = scroll.1.clamp(0.0, (content.1 - geom.view_h).max(0.0));
        self.b.set_scroll(scroll);
    }

    /// Draws it all. Gives the lines kept at the top.
    pub fn paint(&mut self, at: &AtCaret) -> Vec<u32> {
        let geom = self.geom;
        let (first, last) = self.view();
        if self.look.numbers {
            self.numbers(first, last);
        }
        self.clip([
            geom.text_x - TEXT_GAP / 2.0,
            geom.rect.y,
            geom.view_w + TEXT_GAP / 2.0,
            geom.view_h,
        ]);
        self.current_line(first, last);
        self.rulers();
        self.guides(first, last);
        self.found(first, last);
        self.same(first, last);
        self.selection(first, last);
        for i in first..last {
            let row = self.row(i);
            self.text(row);
            if self.look.whitespace != Whitespace::None {
                self.whitespace(row);
            }
            self.marks(row);
        }
        self.caret(at);
        self.frame.end_clip();
        let sticky = self.sticky(first);
        if self.look.minimap > 0 {
            self.minimap();
        }
        if at.bars {
            self.bars();
        }
        sticky
    }

    /// The line numbers, in the gutter, which does not scroll sideways.
    fn numbers(&mut self, first: usize, last: usize) {
        let geom = self.geom;
        let head = self.b.selection().head.line;
        for i in first..last {
            let row = self.row(i);
            if row.line == head {
                if let Some(c) = self.palette.gutter_line {
                    let width = geom.text_x - TEXT_GAP / 2.0 - geom.rect.x;
                    self.fill([geom.rect.x, row.y, width, geom.line_h], c);
                }
            }
            // The rows after a line's first one have no number.
            if row.sub == 0 {
                let color = if row.line == head {
                    self.palette.gutter_active
                } else {
                    self.palette.gutter
                };
                self.number(row.line, head, row.y, color);
            }
        }
    }

    fn number(&mut self, line: usize, head: usize, y: f32, color: [f32; 4]) {
        let geom = self.geom;
        let (size, digit) = self.number;
        let said = if self.look.relative && line != head {
            line.abs_diff(head)
        } else {
            line + 1
        };
        let mut digits = [0u8; 20];
        let label = decimal(said, &mut digits);
        let right = geom.text_x - TEXT_GAP - self.look.extra - GUTTER_PAD;
        let x = right - label.len() as f32 * digit;
        self.write([x, y + (geom.line_h - size) / 2.0], label, size, color);
    }

    /// The caret's line, behind everything on it.
    fn current_line(&mut self, first: usize, last: usize) {
        let geom = self.geom;
        let sel = self.b.selection();
        let Some(color) = self.palette.current_line.filter(|_| sel.is_empty()) else {
            return;
        };
        let from = self.b.rows().first_of(sel.head.line).max(first);
        let to = self.b.rows().first_of(sel.head.line + 1).min(last);
        if from < to {
            let y = self.row(from).y;
            let height = (to - from) as f32 * geom.line_h;
            let x = geom.text_x - TEXT_GAP / 2.0;
            self.fill([x, y, geom.view_w + TEXT_GAP / 2.0, height], color);
        }
    }

    /// A line down the text at each of the columns asked for.
    fn rulers(&mut self) {
        let geom = self.geom;
        let left = geom.text_x - self.b.scroll().0;
        for i in 0..self.look.rulers.len() {
            let x = left + self.look.rulers[i] as f32 * self.m.space;
            self.fill([x, geom.rect.y, 1.0, geom.view_h], self.palette.ruler);
        }
    }

    /// How many columns in `line` is, or, with nothing on it, the block it is
    /// in.
    fn indented(&self, line: usize) -> usize {
        let text = self.b.text();
        let tab = self.geom.tab;
        let of = |i: usize| {
            let l = text.line(i);
            (!l.trim().is_empty()).then(|| motion::indent_width(l, tab))
        };
        of(line).unwrap_or_else(|| {
            let above = (line.saturating_sub(BLOCK_REACH)..line).rev().find_map(of);
            let end = text.len_lines().min(line + BLOCK_REACH);
            let below = (line + 1..end).find_map(of);
            let (above, below) = (above.unwrap_or(0), below.unwrap_or(0));
            if above == below {
                above
            } else {
                above.min(below) + self.step()
            }
        })
    }

    /// How many columns one level of indentation is.
    fn step(&self) -> usize {
        match self.b.settings().indent {
            crate::code::Indent::Spaces(n) => n.max(1),
            crate::code::Indent::Tab => self.geom.tab.max(1),
        }
    }

    /// The level of the block the caret is in, with the lines it goes over.
    fn block(&self, first: usize, last: usize) -> Option<(usize, usize, usize)> {
        let head = self.b.selection().head.line;
        let step = self.step();
        let here = self.indented(head);
        let lines = self.b.text().len_lines();
        // On the line that opens a block, that block.
        let opens = head + 1 < lines && self.indented(head + 1) > here;
        let level = if opens {
            here.div_ceil(step)
        } else {
            here.div_ceil(step).checked_sub(1)?
        };
        let inside = |line: &usize| self.indented(*line) > level * step;
        let start = if opens { head + 1 } else { head };
        let above = (first.max(start.saturating_sub(BLOCK_REACH))..start)
            .rev()
            .take_while(inside)
            .last()
            .unwrap_or(start);
        let below = (start..last.min(start.saturating_add(BLOCK_REACH)))
            .take_while(inside)
            .last()?;
        Some((level, above, below))
    }

    /// A line down each level of indentation.
    fn guides(&mut self, first: usize, last: usize) {
        let geom = self.geom;
        let Some(plain) = self.palette.guide.filter(|_| first < last) else {
            return;
        };
        let (from, to) = (self.row(first).line, self.row(last - 1).line);
        let active = self
            .palette
            .guide_active
            .and_then(|c| self.block(from, to + 1).map(|b| (c, b)));
        let step = self.step();
        let left = geom.text_x - self.b.scroll().0;
        for i in first..last {
            let row = self.row(i);
            let levels = self.indented(row.line).div_ceil(step);
            for level in 0..levels {
                let own = active.filter(|(_, (at, above, below))| {
                    *at == level && (*above..=*below).contains(&row.line)
                });
                let colors = &self.palette.guide_colors;
                let color = match (own, colors.get(level % colors.len().max(1))) {
                    (Some(_), Some(c)) => *c,
                    (None, Some(c)) => super::dim_alpha(*c, 0.45),
                    (Some((c, _)), None) => c,
                    (None, None) => plain,
                };
                let width = if own.is_some() {
                    self.look.guide_active_width
                } else {
                    self.look.guide_width
                };
                let x = left + (level * step) as f32 * self.m.space;
                self.fill([x, row.y, width, geom.line_h], color);
            }
        }
    }

    /// The part of `row` that `from..to` covers, if any.
    fn part(&mut self, row: Row, from: Pos, to: Pos) -> Option<(f32, f32)> {
        let place = |col| Pos::new(row.line, col);
        let more = row.end < self.b.text().line(row.line).len();
        if to < place(row.start) || from > place(row.end) || (more && from == place(row.end)) {
            return None;
        }
        if to == place(row.start) && from < to {
            return None;
        }
        let x0 = if from > place(row.start) {
            self.x(row, from.col)
        } else {
            self.x(row, row.start)
        };
        let x1 = if to < place(row.end) {
            self.x(row, to.col)
        } else {
            self.x(row, row.end)
        };
        Some((x0, x1))
    }

    /// The matches of a search.
    fn found(&mut self, first: usize, last: usize) {
        if self.b.found().is_empty() || first >= last {
            return;
        }
        let (top, bottom) = (self.row(first), self.row(last - 1));
        let current = self.b.found_current();
        for n in 0..self.b.found().len() {
            let (from, to) = self.b.found()[n];
            if to.line < top.line || from.line > bottom.line {
                continue;
            }
            let color = if current == Some(n) {
                self.palette.found_current
            } else {
                self.palette.found
            };
            self.range(first, last, from, to, color);
        }
    }

    /// Fills `from..to` where it is in view.
    fn range(&mut self, first: usize, last: usize, from: Pos, to: Pos, color: [f32; 4]) {
        let rows = self.b.rows();
        let (start, end) = (rows.row_of(from), rows.row_of(to));
        for i in start.max(first)..(end + 1).min(last) {
            let row = self.row(i);
            if let Some((x0, x1)) = self.part(row, from, to) {
                let width = (x1 - x0).max(2.0);
                let radius = self.look.selection_radius.min(width / 2.0);
                fill(
                    self.frame,
                    self.transform,
                    [x0, row.y, width, self.geom.line_h],
                    [radius; 4],
                    color,
                );
            }
        }
    }

    /// The other places where what is selected is.
    fn same(&mut self, first: usize, last: usize) {
        let sel = self.b.selection();
        let (lo, hi) = sel.range();
        let Some(color) = self.palette.same else {
            return;
        };
        if lo.line != hi.line || lo == hi || hi.col - lo.col > 200 {
            return;
        }
        let word = self.b.selected_text();
        if word.trim().is_empty() {
            return;
        }
        let mut done = None;
        for i in first..last {
            let line = self.row(i).line;
            if done == Some(line) {
                continue;
            }
            done = Some(line);
            let mut from = 0;
            while let Some(at) = self.b.text().line(line)[from..].find(&word) {
                let (a, z) = (from + at, from + at + word.len());
                from = z;
                let (a, z) = (Pos::new(line, a), Pos::new(line, z));
                if (a, z) != (lo, hi) {
                    self.range(first, last, a, z, color);
                }
            }
        }
    }

    /// What is selected, its rows one shape.
    fn selection(&mut self, first: usize, last: usize) {
        let sel = self.b.selection();
        if sel.is_empty() {
            return;
        }
        let (lo, hi) = sel.range();
        let rows = self.b.rows();
        let (start, end) = (rows.row_of(lo), rows.row_of(hi));
        let radius = self.look.selection_radius;
        let after = self.m.advance * 0.6;
        let at = |this: &mut Self, i: Option<usize>| {
            let row = this.row(i.filter(|i| (start..=end).contains(i))?);
            let (x0, x1) = this.part(row, lo, hi)?;
            // The end of a line is selected too.
            let ends = hi.line > row.line && row.end == this.b.text().line(row.line).len();
            Some((row.y, x0, if ends { x1 + after } else { x1 }))
        };
        let from = start.max(first);
        let mut above = at(self, from.checked_sub(1));
        let mut here = at(self, Some(from));
        for i in from..(end + 1).min(last) {
            let below = at(self, Some(i + 1));
            if let Some((y, x0, x1)) = here {
                // A corner is round where no row beside it goes on.
                let open = |x: f32, beside: Option<(f32, f32, f32)>| {
                    beside.is_none_or(|(_, a, b)| b <= a || x < a - 0.5 || x > b + 0.5)
                };
                let r = radius.min((x1 - x0) / 2.0).max(0.0);
                let round = |yes: bool| if yes { r } else { 0.0 };
                let radii = [
                    round(open(x0, above)),
                    round(open(x1, above)),
                    round(open(x1, below)),
                    round(open(x0, below)),
                ];
                fill(
                    self.frame,
                    self.transform,
                    [x0, y, x1 - x0, self.geom.line_h],
                    radii,
                    self.palette.selection,
                );
            }
            above = here;
            here = below;
        }
    }

    /// The text of a row, a run of one colour at a time, past what is out of
    /// view sideways.
    fn text(&mut self, row: Row) {
        let mut scratch = std::mem::take(self.scratch);
        self.b.line_runs(row.line, &mut scratch.runs);
        scratch.brackets.clear();
        if !self.palette.bracket_colors.is_empty() {
            self.b.brackets_on(row.line, &mut scratch.brackets);
        }
        let mut brackets = scratch.brackets.iter().copied().peekable();
        'line: for &(s, e, style) in &scratch.runs {
            let (mut s, e) = (s.max(row.start), e.min(row.end));
            let color = self.palette.of(style);
            while let Some(&(at, open)) = brackets.peek() {
                if at >= e {
                    break;
                }
                brackets.next();
                if at < s {
                    continue;
                }
                let colors = &self.palette.bracket_colors;
                let own = colors[open as usize % colors.len()];
                if !self.piece(row, s, at, color) || !self.piece(row, at, at + 1, own) {
                    break 'line;
                }
                s = at + 1;
            }
            if s < e && !self.piece(row, s, e, color) {
                break;
            }
        }
        *self.scratch = scratch;
    }

    /// Writes bytes `s..e` of `row`'s line. Says whether there is room for
    /// more after it.
    fn piece(&mut self, row: Row, s: usize, e: usize, color: [f32; 4]) -> bool {
        let geom = self.geom;
        // Spaces draw nothing: a run is drawn from its first character that is
        // not one to its last.
        let line = self.b.text().line(row.line);
        let piece = &line[s.min(e)..e];
        let lead = piece.len() - piece.trim_start().len();
        let piece = piece.trim();
        if piece.is_empty() {
            return true;
        }
        let (s, e) = (s + lead, s + lead + piece.len());
        let x0 = row.x + self.m.x_of(line, s);
        if x0 > geom.text_x + geom.view_w {
            return false;
        }
        if e < line.len() && row.x + self.m.x_of(line, e) < geom.text_x - TEXT_GAP {
            return true;
        }
        let start = motion::visual_col(line, s, geom.tab);
        let [x, y] = self.transform.apply_point([x0, row.y + self.text_pad()]);
        let text = self.frame.copy_text(&expand_tabs(piece, start, geom.tab));
        let font = &geom.font;
        self.frame.push_text(TextLine {
            align: TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            weight: font.face.weight,
            family: font.family.clone(),
            variations: None,
            spacing: font.face.spacing,
            x,
            y,
            text,
            font_size: font.size * self.transform.uniform_scale(),
            color,
            dirty: true,
        });
        true
    }

    /// A mark on each space of a row that is asked for.
    fn whitespace(&mut self, row: Row) {
        let geom = self.geom;
        let (lo, hi) = self.b.selection().range();
        let line = self.b.text().line(row.line);
        let ends = line.trim_end().len();
        let begins = motion::first_non_blank(line);
        let bytes = line.as_bytes();
        let blank = |at: usize| matches!(bytes.get(at), Some(b' ' | b'\t'));
        let wanted = |at: usize| match self.look.whitespace {
            Whitespace::None => false,
            Whitespace::Selection => {
                let pos = Pos::new(row.line, at);
                lo <= pos && pos < hi
            }
            Whitespace::Trailing => at >= ends,
            Whitespace::Boundary => {
                let edge = at < begins || at >= ends || bytes[at] == b'\t';
                edge || blank(at + 1) || (at > 0 && blank(at - 1))
            }
            Whitespace::All => true,
        };
        let marks: Vec<(usize, bool)> = (row.start..row.end)
            .filter(|at| blank(*at) && wanted(*at))
            .map(|at| (at, bytes[at] == b'\t'))
            .collect();
        let size = geom.font.size;
        for (at, tab) in marks {
            let x = self.x(row, at);
            if x > geom.text_x + geom.view_w {
                break;
            }
            let mark = if tab {
                Some(self.look.tab_mark.as_deref().unwrap_or("\u{2192}"))
            } else {
                self.look.space_mark.as_deref().filter(|m| *m != "\u{2022}")
            };
            let color = self.palette.whitespace;
            if let Some(mark) = mark {
                let y = row.y + self.text_pad();
                self.write([x, y], mark, size, color);
            } else {
                // The usual one, a dot in the middle, is drawn as one.
                let r = (size / 14.0).max(0.75);
                let rect = [
                    x + self.m.space / 2.0 - r,
                    row.y + geom.line_h / 2.0 - r,
                    r * 2.0,
                    r * 2.0,
                ];
                fill(self.frame, self.transform, rect, [r; 4], color);
            }
        }
    }

    /// The marks of a row, each a wavy line under its text, and what the most
    /// serious one says after the line.
    fn marks(&mut self, row: Row) {
        let geom = self.geom;
        let Some(least) = self.look.marks else {
            return;
        };
        let size = geom.font.size;
        let mut said: Option<(Severity, usize)> = None;
        for n in 0..self.b.marks().len() {
            let mark = &self.b.marks()[n];
            let (from, to, severity) = (mark.start, mark.end, mark.severity);
            if from.line > row.line || to.line < row.line || severity > least {
                continue;
            }
            if from.line == row.line && said.is_none_or(|(s, _)| severity < s) {
                said = Some((severity, n));
            }
            let Some((x0, mut x1)) = self.part(row, from, to) else {
                continue;
            };
            if x1 - x0 < self.m.advance {
                x1 = x0 + self.m.advance;
            }
            let color = self.palette.mark(severity);
            let base = row.y + self.text_pad() + size + 1.0;
            let mut x = x0;
            let mut up = false;
            while x < x1 {
                let y = if up { base } else { base + 1.5 };
                self.fill([x, y, 2.0_f32.min(x1 - x), 1.2], color);
                up = !up;
                x += 2.0;
            }
        }
        let line_len = self.b.text().line(row.line).len();
        if let Some((severity, n)) = said.filter(|_| self.look.mark_text && row.end == line_len) {
            let x = self.x(row, row.end) + self.m.advance * 3.0;
            let message = self.b.marks()[n].message.lines().next().unwrap_or_default();
            let message = self.frame.copy_text(message);
            let color = super::dim_alpha(self.palette.mark(severity), 0.85);
            let y = row.y + self.text_pad();
            self.write([x, y], &message, size, color);
        }
    }

    /// The caret, or an input method's text being composed at it.
    fn caret(&mut self, at: &AtCaret) {
        let geom = self.geom;
        let size = geom.font.size;
        let height = (size * 1.35).min(geom.line_h);
        let inset = (geom.line_h - height) / 2.0;
        if let Some(pos) = at.drop {
            let row = self.b.rows().row_of(pos);
            let row = self.row(row);
            let x = self.x(row, pos.col) - CARET_W / 2.0;
            self.fill([x, row.y + inset, CARET_W, height], self.palette.caret);
            return;
        }
        let (mut x, mut y) = self.caret_at();
        if let Some(text) = at.preedit {
            let w = self.m.measure(text);
            self.fill([x, y, w, geom.line_h], self.palette.selection);
            let top = y + self.text_pad();
            self.write([x, top], text, size, self.palette.plain);
            self.fill([x, top + size + 1.0, w, 1.0], self.palette.plain);
            x += w;
        } else if let Some(way) = at.gliding {
            (x, y) = way;
        }
        let out = y + geom.line_h < geom.rect.y || y > geom.rect.y + geom.view_h;
        if !at.shown || out {
            return;
        }
        let wide = self.under_caret();
        let color = self.palette.caret;
        match self.look.caret {
            Caret::Bar => self.fill([x - CARET_W / 2.0, y + inset, CARET_W, height], color),
            Caret::Block => {
                let color = super::dim_alpha(color, 0.45);
                self.fill([x, y + inset, wide, height], color);
            }
            Caret::Underline => {
                self.fill([x, y + inset + height - 2.0, wide, 2.0], color);
            }
            Caret::Hollow => {
                let (top, bottom) = (y + inset, y + inset + height);
                self.fill([x, top, wide, 1.0], color);
                self.fill([x, bottom - 1.0, wide, 1.0], color);
                self.fill([x, top + 1.0, 1.0, height - 2.0], color);
                self.fill([x + wide - 1.0, top + 1.0, 1.0, height - 2.0], color);
            }
        }
    }

    /// How wide the character at the caret is.
    fn under_caret(&mut self) -> f32 {
        let head = self.b.selection().head;
        let line = self.b.text().line(head.line);
        let next = motion::next_grapheme(line, head.col);
        let wide = self.m.x_of(line, next) - self.m.x_of(line, head.col);
        if wide > 0.0 { wide } else { self.m.advance }
    }

    /// The lines that open the blocks the first line in view is inside, kept
    /// at the top over the lines they cover.
    fn sticky(&mut self, first: usize) -> Vec<u32> {
        let geom = self.geom;
        if self.look.sticky == 0 || self.b.scroll().1 <= 0.0 {
            return Vec::new();
        }
        let top = self.b.rows().line_at(first).0;
        let under = self.b.sticky_of(top).len();
        let lines = self.b.text().len_lines();
        let blocks = self.b.sticky_of(top + under);
        let room = top + blocks.len();
        let sticky: Vec<u32> = blocks
            .iter()
            .copied()
            .filter(|h| (*h as usize) < room.min(lines))
            .take(self.look.sticky)
            .collect();
        let left = geom.text_x - self.b.scroll().0;
        let head = self.b.selection().head.line;
        for (k, &h) in sticky.iter().enumerate() {
            let line = h as usize;
            let y = geom.rect.y + k as f32 * geom.line_h;
            let width = geom.view_w + geom.text_x - geom.rect.x;
            self.fill([geom.rect.x, y, width, geom.line_h], self.palette.sticky_bg);
            if self.look.numbers {
                self.number(line, head, y, self.palette.gutter);
            }
            self.clip([geom.text_x, y, geom.view_w, geom.line_h]);
            let (start, end) = self.b.rows().span(line, 0);
            self.text(Row {
                line,
                sub: 0,
                start,
                end,
                y,
                x: left,
            });
            self.frame.end_clip();
        }
        if !sticky.is_empty() {
            let y = geom.rect.y + sticky.len() as f32 * geom.line_h;
            let width = geom.view_w + geom.text_x - geom.rect.x;
            self.fill([geom.rect.x, y, width, 1.0], self.palette.gutter);
        }
        sticky
    }

    /// The code seen from afar, at the right, with what is in view of it.
    fn minimap(&mut self) {
        let geom = self.geom;
        let rows = self.b.rows().len();
        let left = geom.text_x + geom.view_w + 6.0;
        let width = self.look.minimap as f32;
        let top = map_top(self.b, geom);
        self.clip([left, geom.rect.y, width, geom.view_h]);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let first = (top / MAP_ROW) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let last = (((top + geom.view_h) / MAP_ROW).ceil() as usize).min(rows);
        let mut runs = std::mem::take(&mut self.scratch.runs);
        for i in first..last {
            let (line, sub) = self.b.rows().line_at(i);
            let (start, end) = self.b.rows().span(line, sub);
            let hang = self.b.rows().hang(line, sub);
            self.b.line_runs(line, &mut runs);
            let y = geom.rect.y + i as f32 * MAP_ROW - top;
            let text = self.b.text().line(line);
            let origin = motion::visual_col(text, start, geom.tab);
            for &(s, e, style) in &runs {
                let (s, e) = (s.max(start), e.min(end));
                if s >= e {
                    continue;
                }
                let piece = &text[s..e];
                let lead = piece.len() - piece.trim_start().len();
                let len = piece.trim().chars().count();
                if len == 0 {
                    continue;
                }
                let at = motion::visual_col(text, s + lead, geom.tab) - origin + hang;
                if at >= self.look.minimap {
                    break;
                }
                let color = super::dim_alpha(self.palette.of(style), 0.5);
                fill(
                    self.frame,
                    self.transform,
                    [left + at as f32, y, len as f32, MAP_ROW * 0.6],
                    [0.0; 4],
                    color,
                );
            }
        }
        self.scratch.runs = runs;
        let scroll = self.b.scroll().1;
        let y = geom.rect.y + scroll / geom.line_h * MAP_ROW - top;
        let height = geom.view_h / geom.line_h * MAP_ROW;
        let color = super::dim_alpha(self.palette.scrollbar, 0.6);
        fill(
            self.frame,
            self.transform,
            [left, y, width, height],
            [2.0; 4],
            color,
        );
        self.frame.end_clip();
    }

    /// The scroll bars, thin, over the text, with what is marked beside them.
    fn bars(&mut self) {
        let geom = self.geom;
        let content = content_size(self.b, geom);
        let scroll = self.b.scroll();
        let right = geom.text_x + geom.view_w - BAR_W - 2.0;
        if content.1 > geom.view_h {
            if self.look.bar_marks.any() {
                self.bar_marks(right, content.1);
            }
            let t = thumb(geom.view_h, content.1);
            let y = geom.rect.y + scroll.1 / (content.1 - geom.view_h) * (geom.view_h - t);
            self.fill([right, y, BAR_W, t], self.palette.scrollbar);
        }
        if content.0 > geom.view_w {
            let t = thumb(geom.view_w, content.0);
            let x = geom.text_x + scroll.0 / (content.0 - geom.view_w) * (geom.view_w - t);
            let y = geom.rect.y + geom.rect.height - BAR_W - 2.0;
            self.fill([x, y, t, BAR_W], self.palette.scrollbar);
        }
    }

    /// Where what is asked for is in the whole text, along the bar.
    fn bar_marks(&mut self, x: f32, tall: f32) {
        let geom = self.geom;
        let wanted = self.look.bar_marks;
        let place = |b: &Buffer, line: usize| {
            geom.rect.y + b.rows().first_of(line) as f32 * geom.line_h / tall * geom.view_h
        };
        // Those that would go in the same place as the last one are not drawn.
        let mut last = f32::MIN;
        if wanted.found {
            for n in 0..self.b.found().len() {
                let y = place(self.b, self.b.found()[n].0.line);
                if y - last >= 1.0 {
                    last = y;
                    self.fill([x, y, BAR_W, 2.0], super::opaque(self.palette.found));
                }
            }
        }
        if let Some(least) = wanted.problems {
            for n in 0..self.b.marks().len() {
                let mark = &self.b.marks()[n];
                let (line, severity) = (mark.start.line, mark.severity);
                if severity <= least {
                    let y = place(self.b, line);
                    self.fill([x, y, BAR_W, 2.0], self.palette.mark(severity));
                }
            }
        }
        if wanted.caret {
            let y = place(self.b, self.b.selection().head.line);
            self.fill([x, y, BAR_W, 2.0], self.palette.caret);
        }
    }
}

/// Whether the bars are drawn: `over` is whether the pointer is over the
/// editor.
pub(super) const fn bars_shown(look: &Look, over: bool) -> bool {
    match look.bars {
        Bars::Always => true,
        Bars::Auto => over,
        Bars::Never => false,
    }
}

/// Whether anything is selected that `pos` is well inside of, for a press
/// there to take it somewhere else.
pub(crate) fn holds(sel: Selection, pos: Pos) -> bool {
    let (lo, hi) = sel.range();
    lo < pos && pos < hi
}
