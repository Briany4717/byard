//! Layout, hit testing and painting for a shared editor document.
// Logical geometry uses f32, including offsets from line and column counts.
#![allow(clippy::cast_precision_loss)]
use super::{Buffer, Document, Pos, Wrapping, events::Observed, motion};
use crate::edit::FieldFont;
use crate::frame::{Rect, RenderFrame, Transform};
use crate::text::TextMeasurer;
use look::{Feel, Look, Palette, Past, Wrap};
use paint::{AtCaret, Painter, Scratch};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

mod input;
pub mod look;
pub mod paint;
pub mod properties;
type Measurer = RefCell<Option<TextMeasurer>>;
fn dim_alpha(mut color: [f32; 4], opacity: f32) -> [f32; 4] {
    color[3] *= opacity;
    color
}
/// How far from the line numbers the text starts, in logical pixels.
pub const TEXT_GAP: f32 = 6.0;

/// The space either side of the line numbers.
const GUTTER_PAD: f32 = 10.0;

/// The width of the caret.
const CARET_W: f32 = 2.0;

/// The width of a scroll bar's thumb, and of the strip a press drags it in.
const BAR_W: f32 = 7.0;

/// How tall a row is in the small picture of the code.
const MAP_ROW: f32 = 2.5;

/// How long the caret takes to glide to a new place.
const GLIDE_MS: u32 = 90;

/// How many of the measured widths are kept before they are dropped.
const WIDTH_CACHE: usize = 16_384;

/// The caret going from one place to the next.
#[derive(Clone, Copy, Debug, Default)]
pub struct Glide {
    from: (f32, f32),
    to: Option<(f32, f32)>,
    since: u32,
}

impl Glide {
    /// Where the caret is on its way to `to`, or `None` when it is there.
    fn toward(&mut self, to: (f32, f32), now: u32) -> Option<(f32, f32)> {
        let Some(was) = self.to else {
            self.to = Some(to);
            return None;
        };
        if was != to {
            self.from = self.at(was, now).unwrap_or(was);
            self.to = Some(to);
            self.since = now;
        }
        self.at(to, now)
    }

    fn at(&self, to: (f32, f32), now: u32) -> Option<(f32, f32)> {
        let gone = now.wrapping_sub(self.since);
        if self.since == 0 || gone >= GLIDE_MS {
            return None;
        }
        let left = 1.0 - gone as f32 / GLIDE_MS as f32;
        let left = left * left * left;
        Some((
            to.0 + (self.from.0 - to.0) * left,
            to.1 + (self.from.1 - to.1) * left,
        ))
    }
}

/// Widths of line prefixes, by the line's text and the prefix's length.
#[derive(Default)]
struct WidthCache {
    font: Option<FieldFont>,
    column: Option<Column>,
    px: HashMap<(u64, u32), f32>,
}

/// The columns of a font.
#[derive(Clone, Copy, Debug)]
struct Column {
    /// The width of its widest letters.
    wide: f32,
    /// Whether every character is that wide.
    mono: bool,
    space: f32,
}

/// Where an editor's parts are, captured when it is drawn, for its handlers.
pub struct Geom {
    pub rect: Rect,
    /// Where the text starts, before the horizontal scroll.
    pub text_x: f32,
    /// The width and height of the text area.
    pub view_w: f32,
    pub view_h: f32,
    pub line_h: f32,
    pub font: FieldFont,
    pub tab: usize,
    pub feel: Feel,
    /// Whether a small picture of the code is at the right.
    pub mapped: bool,
    pub frame: Option<Transform>,
    /// How far what it is in has scrolled it from where it was laid out.
    pub scrolled: (f32, f32),
    /// The lines kept at the top, as drawn.
    pub sticky: Vec<u32>,
}

/// The measuring an editor's paint and handlers share.
pub struct Metrics<'a> {
    font: &'a FieldFont,
    tab: usize,
    advance: f32,
    mono: bool,
    pub space: f32,
    measurer: &'a Measurer,
    cache: &'a mut HashMap<(u64, u32), f32>,
}

fn hash_line(line: &str) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    line.hash(&mut h);
    h.finish()
}

/// `n` written in decimal in `digits`, without allocating: a line number
/// of the gutter, drawn each frame.
fn decimal(mut n: usize, digits: &mut [u8; 20]) -> &str {
    let mut at = digits.len();
    loop {
        at -= 1;
        // A digit is below ten.
        #[allow(clippy::cast_possible_truncation)]
        let d = (n % 10) as u8;
        digits[at] = b'0' + d;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&digits[at..]).unwrap_or("")
}

fn expand_tabs(text: &str, start: usize, tab: usize) -> std::borrow::Cow<'_, str> {
    if !text.contains('\t') {
        return std::borrow::Cow::Borrowed(text);
    }
    let tab = tab.max(1);
    let mut out = String::with_capacity(text.len() + tab * 2);
    let mut col = start;
    for g in unicode_segmentation::UnicodeSegmentation::graphemes(text, true) {
        if g == "\t" {
            let to = (col / tab + 1) * tab;
            out.extend(std::iter::repeat_n(' ', to - col));
            col = to;
        } else {
            out.push_str(g);
            col += 1;
        }
    }
    std::borrow::Cow::Owned(out)
}

impl Metrics<'_> {
    fn measure(&self, text: &str) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let f = self.font;
        self.measurer
            .borrow_mut()
            .get_or_insert_with(crate::text::TextMeasurer::new)
            .measure_wrapped(text, f.size, None, f.face, f.family.as_deref())
            .0
    }

    /// The x of byte `col` of `line`, from the line's start.
    pub fn x_of(&mut self, line: &str, col: usize) -> f32 {
        let col = col.min(line.len());
        if self.mono && line.is_ascii() {
            return motion::visual_col(line, col, self.tab) as f32 * self.advance;
        }
        if col == 0 {
            return 0.0;
        }
        let key = (hash_line(line), u32::try_from(col).unwrap_or(u32::MAX));
        if let Some(x) = self.cache.get(&key) {
            return *x;
        }
        let x = self.measure(&expand_tabs(&line[..col], 0, self.tab));
        if self.cache.len() >= WIDTH_CACHE {
            self.cache.clear();
        }
        self.cache.insert(key, x);
        x
    }

    /// The grapheme boundary of `line` nearest `x`.
    fn col_at(&mut self, line: &str, x: f32) -> usize {
        if x <= 0.0 {
            return 0;
        }
        if self.mono && line.is_ascii() {
            let v = (x / self.advance).round();
            // A column count of a line never comes near `usize::MAX`.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            return motion::col_at_visual(line, v as usize, self.tab);
        }
        let mut bounds: Vec<usize> = vec![0];
        let mut at = 0;
        while at < line.len() {
            at = motion::next_grapheme(line, at);
            bounds.push(at);
        }
        // The last boundary whose x is at or before `x`, then the nearer of
        // it and the next.
        let (mut lo, mut hi) = (0usize, bounds.len() - 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if self.x_of(line, bounds[mid]) <= x {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo + 1 < bounds.len() {
            let a = self.x_of(line, bounds[lo]);
            let b = self.x_of(line, bounds[lo + 1]);
            if x - a > b - x {
                return bounds[lo + 1];
            }
        }
        bounds[lo]
    }
}

/// How wide and tall the text is, with the room to scroll past its last line.
pub fn content_size(b: &Buffer, g: &Geom) -> (f32, f32) {
    let rows = b.rows();
    // Lines that are cut fit, so there is nothing at their right.
    let wide = if b.wrapped() {
        0.0
    } else {
        b.widest_columns() as f32 * g.font.size * 0.62 + g.font.size * 2.0
    };
    let past = match g.feel.past {
        Past::Third => (g.view_h / 3.0).max(g.line_h),
        Past::None => 0.0,
        Past::Margin => g.feel.margin as f32 * g.line_h,
        Past::Page => g.view_h - g.line_h,
    };
    (wide, rows.len() as f32 * g.line_h + past)
}

/// How far down the small picture of the code is scrolled: one that is taller
/// than the view goes along with the text.
fn map_top(b: &Buffer, g: &Geom) -> f32 {
    let tall = b.rows().len() as f32 * MAP_ROW;
    let range = (content_size(b, g).1 - g.view_h).max(1.0);
    (tall - g.view_h).max(0.0) * (b.scroll().1 / range).clamp(0.0, 1.0)
}

/// Scrolls to what is at `y` of the small picture of the code.
pub fn to_mapped(b: &mut Buffer, g: &Geom, y: f32) {
    let row = (y - g.rect.y + map_top(b, g)) / MAP_ROW;
    let range = (content_size(b, g).1 - g.view_h).max(0.0);
    let scroll = b.scroll();
    let top = row * g.line_h - g.view_h / 2.0;
    b.set_scroll((scroll.0, top.clamp(0.0, range)));
}

/// Cuts the lines of `b` where `look` asks, keeping the first one in view where
/// it is when its row is another.
fn wrap(b: &mut Buffer, look: &Look, g: &Geom, advance: f32) {
    // A column is a small count.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let edge = ((g.view_w - BAR_W - 4.0) / advance).max(1.0) as usize;
    let columns = match look.wrap {
        Wrap::None => None,
        Wrap::Edge => Some(edge),
        Wrap::Column => Some(look.wrap_column.max(1)),
        Wrap::Bounded => Some(edge.min(look.wrap_column.max(1))),
    };
    let wrapping = columns.map(|columns| Wrapping {
        columns,
        hang: look.hang,
    });
    if wrapping == b.wrapping() {
        return;
    }
    let scroll = b.scroll();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let first = (scroll.1 / g.line_h).max(0.0) as usize;
    let line = b.rows().line_at(first).0;
    let past = scroll.1 - b.rows().first_of(line) as f32 * g.line_h;
    b.set_wrapping(wrapping);
    let top = b.rows().first_of(line) as f32 * g.line_h;
    b.set_scroll((scroll.0, top + past.min(g.line_h)));
}

/// `color` with nothing seen through it.
const fn opaque([r, g, b, _]: [f32; 4]) -> [f32; 4] {
    [r, g, b, 1.0]
}

/// The length of a scroll bar's thumb for a view of `view` over `content`.
#[must_use]
pub fn thumb(view: f32, content: f32) -> f32 {
    if content <= 0.0 {
        return view;
    }
    (view * view / content).clamp(24.0_f32.min(view), view)
}

/// Caches owned by one rendering host. No document contents are stored here.
#[derive(Default)]
pub struct Renderer {
    widths: WidthCache,
    scratch: Scratch,
}

/// Inputs resolved by a host before entering the shared document.
pub struct Draw<'a> {
    pub rect: Rect,
    pub transform: Transform,
    pub input_transform: Option<Transform>,
    pub scrolled: (f32, f32),
    pub font: FieldFont,
    pub line_height: f32,
    pub look: &'a Look,
    pub palette: &'a Palette,
    pub feel: Feel,
    pub asked: &'a [usize],
    pub focused: bool,
    pub shows: bool,
    pub preedit: Option<&'a str>,
    pub clock: Option<u32>,
    pub drop_at: Option<Pos>,
    pub over: bool,
}

pub struct Drawn {
    pub geom: Geom,
    pub observed: Observed,
    pub tops: Vec<f32>,
    pub animating: bool,
}

impl Renderer {
    /// The width of a column of `font`, measured once for each font, and
    /// whether every character is that wide, in which case a line of ASCII is
    /// placed by its columns.
    fn code_column(&mut self, font: &FieldFont, measurer: &Measurer) -> Column {
        if self.widths.font.as_ref() != Some(font) {
            self.widths.font = Some(font.clone());
            self.widths.column = None;
            self.widths.px.clear();
        }
        if let Some(column) = self.widths.column {
            return column;
        }
        let measure = |text: &str, font: &FieldFont| {
            measurer
                .borrow_mut()
                .get_or_insert_with(TextMeasurer::new)
                .measure_wrapped(text, font.size, None, font.face, font.family.as_deref())
                .0
        };
        let wide = measure("MMMMMMMMMM", font) / 10.0;
        let narrow = measure("iiiiiiiiii", font) / 10.0;
        let spaced = measure("i          i", font) - narrow * 2.0;
        let mono = (wide - narrow).abs() < 0.01;
        let column = Column {
            wide: wide.max(1.0),
            mono,
            space: if mono { wide } else { spaced / 10.0 }.max(1.0),
        };
        self.widths.column = Some(column);
        column
    }

    pub fn metrics<'a>(&'a mut self, geom: &'a Geom, measurer: &'a Measurer) -> Metrics<'a> {
        let column = self.code_column(&geom.font, measurer);
        Metrics {
            font: &geom.font,
            tab: geom.tab,
            advance: column.wide,
            mono: column.mono,
            space: column.space,
            measurer,
            cache: &mut self.widths.px,
        }
    }

    /// The place in the text under `(x, y)`, with the scroll `scroll`.
    pub fn place_at(
        &mut self,
        geom: &Geom,
        measurer: &Measurer,
        b: &Buffer,
        scroll: (f32, f32),
        (x, y): (f32, f32),
    ) -> Pos {
        let rows = b.rows();
        // Above the text is its first row. Rows are never near `usize::MAX`.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((y - geom.rect.y + scroll.1) / geom.line_h).max(0.0) as usize;
        let (line, sub) = rows.line_at(row);
        let text = b.text().line(line);
        let mut m = self.metrics(geom, measurer);
        let begins = m.x_of(text, rows.span(line, sub).0) - rows.hang(line, sub) as f32 * m.space;
        let col = m.col_at(text, x - geom.text_x + scroll.0 + begins);
        Pos::new(line, rows.within(line, sub, col))
    }

    /// The top left of `pos`, from the editor's, with the scroll `scroll`.
    pub fn place_of(
        &mut self,
        geom: &Geom,
        measurer: &Measurer,
        b: &Buffer,
        scroll: (f32, f32),
        pos: Pos,
    ) -> (f32, f32) {
        let rows = b.rows();
        let row = rows.row_of(pos);
        let sub = row - rows.first_of(pos.line);
        let text = b.text().line(pos.line);
        let mut m = self.metrics(geom, measurer);
        let begins = m.x_of(text, rows.span(pos.line, sub).0);
        let hang = rows.hang(pos.line, sub) as f32 * m.space;
        (
            geom.text_x - geom.rect.x + m.x_of(text, pos.col) - begins + hang - scroll.0,
            row as f32 * geom.line_h - scroll.1,
        )
    }

    /// Draw one editor from its shared document, returning geometry for input.
    #[allow(clippy::too_many_lines)]
    pub fn draw(
        &mut self,
        doc: &Document,
        frame: &mut RenderFrame,
        measurer: &Measurer,
        glide: &mut Glide,
        draw: Draw<'_>,
    ) -> Drawn {
        let Draw {
            rect,
            transform,
            input_transform,
            scrolled,
            font,
            line_height,
            look,
            palette,
            feel,
            asked,
            focused,
            shows,
            preedit,
            clock,
            drop_at,
            over,
        } = draw;
        let size = font.size;
        let line_h = line_height.max(size);
        let column = self.code_column(&font, measurer);
        let mut on_its_way = false;
        let cut = frame.upright(transform).bounds_of(rect);
        frame.begin_clip(cut);
        let (observed, tops, geom) = doc.update_in_view(|b| {
            let number_size = (size * 0.92).round();
            let number_adv = column.wide * number_size / size;
            let tab = b.settings().tab_width;
            let lines_total = b.text().len_lines();
            let digits = lines_total.max(1).ilog10() as usize + 1;
            let gutter_w = if look.numbers {
                GUTTER_PAD * 2.0 + digits.max(look.digits) as f32 * number_adv + look.extra
            } else {
                look.extra
            };
            let text_x = rect.x + gutter_w + TEXT_GAP;
            let map_w = if look.minimap > 0 {
                look.minimap as f32 + 10.0
            } else {
                0.0
            };
            let view_w = (rect.width - gutter_w - TEXT_GAP - map_w).max(1.0);
            let view_h = rect.height.max(line_h);
            let mut geom = Geom {
                rect,
                text_x,
                view_w,
                view_h,
                line_h,
                font,
                tab,
                feel,
                mapped: look.minimap > 0,
                frame: input_transform,
                scrolled,
                sticky: Vec::new(),
            };
            wrap(b, look, &geom, column.wide);
            let m = Metrics {
                font: &geom.font,
                tab,
                advance: column.wide,
                mono: column.mono,
                space: column.space,
                measurer,
                cache: &mut self.widths.px,
            };
            let mut painter = Painter {
                frame: &mut *frame,
                transform,
                b,
                m,
                scratch: &mut self.scratch,
                geom: &geom,
                look,
                palette,
                number: (number_size, number_adv),
            };
            painter.settle_scroll();
            let caret = painter.caret_at();
            let gliding = clock.and_then(|now| {
                let scroll = painter.b.scroll();
                let to = (caret.0 + scroll.0, caret.1 + scroll.1);
                let at = glide.toward(to, now)?;
                on_its_way = true;
                Some((at.0 - scroll.0, at.1 - scroll.1))
            });
            let sticky = painter.paint(&AtCaret {
                shown: shows,
                gliding,
                preedit,
                drop: drop_at,
                bars: paint::bars_shown(look, over),
            });
            geom.sticky = sticky;
            let scroll = b.scroll();
            let rows = b.rows();
            let last = b.text().len_lines();
            // A row is never near `usize::MAX`.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let first = (scroll.1 / line_h).max(0.0) as usize;
            let tops: Vec<f32> = asked
                .iter()
                .map(|line| rows.first_of((*line).min(last)) as f32 * line_h - scroll.1)
                .collect();
            (
                Observed {
                    version: b.version(),
                    modified: b.modified(),
                    sel: b.selection(),
                    scroll,
                    first: rows.line_at(first).0,
                    caret_xy: (caret.0 - rect.x, caret.1 - rect.y),
                    gutter: gutter_w,
                },
                tops,
                geom,
            )
        });
        frame.end_clip();
        if focused {
            // The candidate window of an input method goes at the caret.
            let (cx, cy) = (rect.x + observed.caret_xy.0, rect.y + observed.caret_xy.1);
            let a = transform.apply_point([cx, cy]);
            let b = transform.apply_point([cx + CARET_W, cy + line_h]);
            frame.set_text_input(crate::frame::TextInputState {
                secret: false,
                caret: crate::frame::Rect::new(
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    (b[0] - a[0]).abs(),
                    (b[1] - a[1]).abs(),
                ),
            });
        }
        Drawn {
            geom,
            observed,
            tops,
            animating: on_its_way,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::Documents;

    #[test]
    fn shared_document_paints_edits_and_maps_pointer_to_the_same_position() {
        let docs = Documents::new();
        let doc = docs.open("source", "alpha\nbeta", None);
        let mut renderer = Renderer::default();
        let mut glide = Glide::default();
        let measurer = Measurer::default();
        let rect = Rect::new(24.0, 16.0, 400.0, 140.0);
        let look = Look {
            numbers: true,
            digits: 2,
            ..Look::default()
        };
        let palette = Palette {
            plain: [1.; 4],
            caret: [1.; 4],
            ..Palette::default()
        };
        let mut paint = |focused| {
            let mut frame = RenderFrame::new();
            let result = renderer.draw(
                &doc,
                &mut frame,
                &measurer,
                &mut glide,
                Draw {
                    rect,
                    transform: Transform::IDENTITY,
                    input_transform: None,
                    scrolled: (0., 0.),
                    font: FieldFont {
                        size: 14.,
                        face: 400.into(),
                        family: None,
                    },
                    line_height: 22.,
                    look: &look,
                    palette: &palette,
                    feel: Feel::default(),
                    asked: &[0, 1],
                    focused,
                    shows: focused,
                    preedit: None,
                    clock: None,
                    drop_at: None,
                    over: false,
                },
            );
            (result, frame)
        };
        let (before, first) = paint(false);
        assert!(first.text_input().is_none());
        assert!(first.texts().iter().any(|run| run.text == "alpha"));
        assert_eq!(before.tops, [0., 22.]);
        let original = docs.get("source").unwrap();
        original.update(|buffer| buffer.type_text("x", 1));
        let (after, second) = paint(true);
        assert!(second.text_input().is_some());
        assert!(second.texts().iter().any(|run| run.text == "xalpha"));
        assert!(
            after
                .observed
                .changes_since(Some(before.observed), false)
                .change
        );
        doc.read(|buffer| {
            let pos = Pos::new(1, 2);
            let scroll = buffer.scroll();
            let (x, y) = renderer.place_of(&after.geom, &measurer, buffer, scroll, pos);
            let hit = renderer.place_at(
                &after.geom,
                &measurer,
                buffer,
                scroll,
                (rect.x + x, rect.y + y + 1.),
            );
            assert_eq!(hit, pos);
        });
        let mut geom = after.geom;
        geom.view_h = geom.line_h;
        geom.feel.past = Past::None;
        geom.feel.speed = 1.;
        geom.feel.speed_alt = 2.;
        assert_eq!(geom.page_lines(), 1);
        assert!(geom.scroll_by(&doc, (0., -2.), true));
        assert_eq!(doc.read(Buffer::scroll), (0., 4.));
        assert!(geom.scroll_by(&doc, (0., -100.), false));
        assert_eq!(doc.read(Buffer::scroll), (0., geom.line_h));
        assert!(!geom.scroll_by(&doc, (0., -1.), false));
    }

    #[test]
    fn a_line_number_is_written_without_allocating() {
        let mut digits = [0u8; 20];
        assert_eq!(super::decimal(0, &mut digits), "0");
        assert_eq!(super::decimal(20_000, &mut digits), "20000");
        assert_eq!(
            super::decimal(usize::MAX, &mut digits),
            usize::MAX.to_string()
        );
    }
}
