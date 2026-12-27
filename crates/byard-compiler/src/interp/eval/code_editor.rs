//! The `CodeEditor` intrinsic in the paint walk (RFC-0079).
//!
//! `crate::code` is the model: the text, the caret, undo, the colours, and
//! what each key does. This is the widget: it draws the lines in view of the
//! document its `document:` names, with their numbers, colours, marks,
//! selection and caret, and registers the handlers that hand it its keys,
//! typed text and presses.
//!
//! # What a frame costs
//!
//! Only the lines in view are read, coloured, measured and drawn: a frame of
//! a file of 20,000 lines costs what a frame of its first screen does. A
//! line of ASCII in a monospace font is placed by its columns, with no
//! measuring; any other line is measured once per text and font, and the
//! width kept.
//!
//! # What an idle editor costs
//!
//! Nothing, unfocused: no timer, no wake. Focused, the caret blinks through
//! the field's blink (RFC-0041 §6), two wakes a second while the window has
//! focus. An edit made from outside (the app's Rust editing the document)
//! asks for one frame through the documents' [`byard_core::Wake`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use byard_core::KeyModifiers;
use byard_core::edit::MULTI_PRESS_MS;
use byard_core::frame::{RenderFrame, Transform};

use self::look::{Feel, Look, Past, Wrap};
use self::paint::{AtCaret, Painter, Scratch};
use super::editing::{SharedClipboard, SharedMeasurer};
use super::paint::dim_alpha;
use super::scroll::WheelTurns;
use super::{Interpreter, WheelHandler};
use crate::code::{Buffer, Document, Documents, Keymap, Outcome, Pos, Selection, Wrapping, motion};
use crate::interp::edit::{EditStore, FieldFont};
use crate::interp::env::Value;
use crate::interp::events::{
    Action, CURRENT_EVENT_MODS, CURRENT_EVENT_POS, CURRENT_EVENT_TIME, EventKind, KeyFilter,
};
use crate::interp::intrinsics::Rect;
use crate::parser::ast::Attr;
use crate::symbol::Symbol;

mod look;
mod paint;

/// How far from the line numbers the text starts, in logical pixels.
const TEXT_GAP: f32 = 6.0;

/// The space either side of the line numbers.
const GUTTER_PAD: f32 = 10.0;

/// The width of the caret.
const CARET_W: f32 = 2.0;

/// The width of a scroll bar's thumb, and of the strip a press drags it in.
const BAR_W: f32 = 7.0;
const BAR_HIT: f32 = 12.0;

/// How tall a row is in the small picture of the code.
const MAP_ROW: f32 = 2.5;

/// How long the caret takes to glide to a new place.
const GLIDE_MS: u32 = 90;

/// How far the wheel turns for one step of `zoom`.
const ZOOM_STEP: f32 = 24.0;

/// The events the editor handles itself, which run what is written on the
/// element for them.
const OWN_EVENTS: &[&str] = &[
    "change",
    "caret",
    "scroll",
    "hover_at",
    "navigate",
    "gutter_tap",
    "zoom",
    "text_input",
    "key_down",
    "pointer_down",
    "pointer_up",
    "pointer_move",
    "pointer_enter",
    "pointer_exit",
];

/// How many of the measured widths are kept before they are dropped.
const WIDTH_CACHE: usize = 16_384;

/// The keys a `completing:` editor hands to its own `key_down`, for the
/// popup the app draws (RFC-0079 §5).
const COMPLETION_KEYS: [&str; 7] = [
    "ArrowUp",
    "ArrowDown",
    "PageUp",
    "PageDown",
    "Enter",
    "Tab",
    "Escape",
];

/// What the editors share across frames: per document their view, and the
/// widths measured.
#[derive(Default)]
pub(super) struct CodeState {
    views: HashMap<Arc<str>, ViewState>,
    widths: WidthCache,
    /// The wake hub the documents were last given a wake of.
    hub: usize,
    /// The events this frame's paint found to fire, fired after it.
    pending: Vec<(Vec<Action>, Value)>,
    scratch: Scratch,
}

/// One document's view: what was last told to the app, and the gesture in
/// progress.
#[derive(Default)]
struct ViewState {
    /// The frame it was last drawn on; a view not drawn is dropped.
    seen: u64,
    last: Option<Observed>,
    /// Where the lines the app asked for were last told to be.
    tops: Vec<f32>,
    /// The last press: when, where, and how many in a row.
    press: Option<(u64, Pos, u8)>,
    hover: Option<Pos>,
    /// A scroll bar being dragged, with the pointer and the scroll where it
    /// started.
    bar: Option<(Bar, f32, f32)>,
    /// Whether the pointer is over the editor.
    over: bool,
    /// The selected text, pressed to be taken somewhere else.
    carry: Option<Carry>,
    glide: Glide,
    /// How far the wheel has turned since the last step of `zoom`.
    zoomed: f32,
}

/// What of the editor scrolls it when it is dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bar {
    Down,
    Across,
    /// The small picture of the code.
    Map,
}

/// The selected text on its way to another place.
#[derive(Clone, Copy, Debug)]
struct Carry {
    from: Pos,
    to: Pos,
    /// Whether it has left the place it was pressed at: a press that does not
    /// only puts the caret there.
    moved: bool,
}

/// The caret going from one place to the next.
#[derive(Clone, Copy, Debug, Default)]
struct Glide {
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

/// What an editor tells the app about, compared frame to frame so each is
/// told once per change.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Observed {
    version: u64,
    modified: bool,
    sel: Selection,
    scroll: (f32, f32),
    /// The first line in view.
    first: usize,
    caret_xy: (f32, f32),
    gutter: f32,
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
struct Geom {
    rect: Rect,
    /// Where the text starts, before the horizontal scroll.
    text_x: f32,
    /// The width and height of the text area.
    view_w: f32,
    view_h: f32,
    line_h: f32,
    font: FieldFont,
    tab: usize,
    feel: Feel,
    /// Whether a small picture of the code is at the right.
    mapped: bool,
    frame: Option<Transform>,
    /// How far what it is in has scrolled it from where it was laid out.
    scrolled: (f32, f32),
    /// The lines kept at the top, as drawn.
    sticky: Vec<u32>,
}

/// The measuring an editor's paint and handlers share.
struct Metrics<'a> {
    font: &'a FieldFont,
    tab: usize,
    advance: f32,
    mono: bool,
    space: f32,
    measurer: &'a SharedMeasurer,
    cache: &'a mut HashMap<(u64, u32), f32>,
}

fn hash_line(line: &str) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    line.hash(&mut h);
    h.finish()
}

/// `text` with its tabs as spaces, `start` columns into its line.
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
            .get_or_insert_with(byard_core::text::TextMeasurer::new)
            .measure_wrapped(text, f.size, None, f.face, f.family.as_deref())
            .0
    }

    /// The x of byte `col` of `line`, from the line's start.
    fn x_of(&mut self, line: &str, col: usize) -> f32 {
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

/// Everything an editor's handlers share.
struct CodeHandle {
    doc: Arc<Document>,
    key: Arc<str>,
    state: Rc<RefCell<CodeState>>,
    edit: Rc<RefCell<EditStore>>,
    clipboard: SharedClipboard,
    measurer: SharedMeasurer,
    geom: Geom,
}

/// A record value, from its fields.
fn record(fields: &[(&str, Value)]) -> Value {
    Value::Record(
        fields
            .iter()
            .map(|(k, v)| (Symbol::intern(k), v.clone()))
            .collect(),
    )
}

fn int(n: usize) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// What the `caret` event carries.
fn caret_value(b: &Buffer, xy: (f32, f32), line_h: f32, tab: usize) -> Value {
    let sel = b.selection();
    let head = sel.head;
    let line = b.text().line(head.line);
    let (lo, hi) = sel.range();
    let selected = if sel.is_empty() {
        0
    } else {
        b.text().slice(lo, hi).chars().count()
    };
    // The word the caret ends, for a completion list to start from.
    let before = &line[..head.col];
    let word_start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| motion::is_word_char(*c))
        .last()
        .map_or(before.len(), |(i, _)| i);
    record(&[
        ("line", int(head.line + 1)),
        ("column", int(motion::visual_col(line, head.col, tab) + 1)),
        ("offset", int(b.text().offset(head))),
        ("selected", int(selected)),
        ("word", Value::Str(before[word_start..].to_string())),
        (
            "before",
            Value::Str(
                before
                    .chars()
                    .next_back()
                    .map(String::from)
                    .unwrap_or_default(),
            ),
        ),
        ("x", Value::Float(f64::from(xy.0))),
        ("y", Value::Float(f64::from(xy.1))),
        ("height", Value::Float(f64::from(line_h))),
    ])
}

impl CodeHandle {
    fn metrics<'a>(&'a self, state: &'a mut CodeState) -> Metrics<'a> {
        let wide = self.geom.font.size * 0.6;
        let column = state.widths.column.unwrap_or(Column {
            wide,
            mono: true,
            space: wide,
        });
        Metrics {
            font: &self.geom.font,
            tab: self.geom.tab,
            advance: column.wide,
            mono: column.mono,
            space: column.space,
            measurer: &self.measurer,
            cache: &mut state.widths.px,
        }
    }

    /// The pointer of the event being handled, in the editor's own space.
    fn pointer(&self) -> (f32, f32) {
        let pos = CURRENT_EVENT_POS.with(std::cell::Cell::get);
        let (x, y) = crate::interp::events::local_point(self.geom.frame, pos);
        let (dx, dy) = self.geom.scrolled;
        (x - dx, y - dy)
    }

    /// The place in the text under `(x, y)`, with the scroll `scroll`.
    fn place_at(&self, b: &Buffer, scroll: (f32, f32), (x, y): (f32, f32)) -> Pos {
        let geom = &self.geom;
        let rows = b.rows();
        // Above the text is its first row. Rows are never near `usize::MAX`.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((y - geom.rect.y + scroll.1) / geom.line_h).max(0.0) as usize;
        let (line, sub) = rows.line_at(row);
        let text = b.text().line(line);
        let mut state = self.state.borrow_mut();
        let mut m = self.metrics(&mut state);
        let begins = m.x_of(text, rows.span(line, sub).0) - rows.hang(line, sub) as f32 * m.space;
        let col = m.col_at(text, x - geom.text_x + scroll.0 + begins);
        Pos::new(line, rows.within(line, sub, col))
    }

    /// The top left of `pos`, from the editor's, with the scroll `scroll`.
    fn place_of(&self, b: &Buffer, scroll: (f32, f32), pos: Pos) -> (f32, f32) {
        let geom = &self.geom;
        let rows = b.rows();
        let row = rows.row_of(pos);
        let sub = row - rows.first_of(pos.line);
        let text = b.text().line(pos.line);
        let mut state = self.state.borrow_mut();
        let mut m = self.metrics(&mut state);
        let begins = m.x_of(text, rows.span(pos.line, sub).0);
        let hang = rows.hang(pos.line, sub) as f32 * m.space;
        (
            geom.text_x - geom.rect.x + m.x_of(text, pos.col) - begins + hang - scroll.0,
            row as f32 * geom.line_h - scroll.1,
        )
    }

    fn blink(&self, outcome: Outcome) {
        if outcome != Outcome::None {
            self.edit.borrow_mut().blink_reset = true;
        }
    }

    fn text_input(self: Rc<Self>, mut typed: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let Some(Value::Str(text)) = payload else {
                return;
            };
            let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
            if Keymap::here().is_shortcut(mods) || self.geom.feel.read_only {
                return;
            }
            // Tab, Enter and Backspace are keys; their characters are not text.
            if text.chars().any(char::is_control) {
                return;
            }
            let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
            let outcome = self.doc.update_in_view(|b| b.type_text(text, now));
            self.blink(outcome);
            for action in &mut typed {
                action(ctx, payload);
            }
        })
    }

    fn key_down(self: Rc<Self>, mut keys: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let Some(Value::Str(key)) = payload else {
                return;
            };
            let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
            let passed = self.geom.feel.completing && COMPLETION_KEYS.contains(&key.as_str());
            if !passed {
                let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
                let page = (self.geom.view_h / self.geom.line_h).floor().max(1.0);
                // A page of lines is a small count.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let page = page as usize;
                let read_only = self.geom.feel.read_only;
                let mut clipboard = self.clipboard.borrow_mut();
                let outcome = self.doc.update_in_view(|b| {
                    if read_only && edits(key, mods) {
                        return Outcome::None;
                    }
                    b.key(key, mods, Keymap::here(), &mut **clipboard, now, page)
                });
                drop(clipboard);
                self.blink(outcome);
            }
            for action in &mut keys {
                action(ctx, payload);
            }
        })
    }

    fn pointer_down(
        self: Rc<Self>,
        mut navigate: Vec<Action>,
        mut gutter: Vec<Action>,
        mut user: Vec<Action>,
    ) -> Action {
        Box::new(move |ctx, payload| {
            let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
            let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
            let (x, y) = self.pointer();
            let geom = &self.geom;
            let (scroll, content) = self.doc.read(|b| (b.scroll(), content_size(b, geom)));
            // A press on a scroll bar drags it.
            let right = geom.text_x + geom.view_w;
            let bottom = geom.rect.y + geom.rect.h;
            let shown = geom.feel.bars != look::Bars::Never;
            let bar = if geom.mapped && x > right {
                Some((Bar::Map, y, scroll.1))
            } else if shown && content.1 > geom.view_h && x >= right - BAR_HIT {
                Some((Bar::Down, y, scroll.1))
            } else if shown && content.0 > geom.view_w && y >= bottom - BAR_HIT && x >= geom.text_x
            {
                Some((Bar::Across, x, scroll.0))
            } else {
                None
            };
            if let Some((kind, ..)) = bar {
                if let Some(v) = self.state.borrow_mut().views.get_mut(&self.key) {
                    v.bar = bar;
                }
                if kind == Bar::Map {
                    self.doc.update_in_view(|b| to_mapped(b, geom, y));
                }
                return;
            }
            // A press on a sticky line goes to the line.
            let row = ((y - geom.rect.y) / geom.line_h).floor();
            // A row of the sticky stack is a small count.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            if row >= 0.0 && (row as usize) < geom.sticky.len() {
                let row = row as usize;
                let h = geom.sticky[row] as usize;
                self.doc.update_in_view(|b| {
                    let first = motion::first_non_blank(b.text().line(h));
                    b.set_selection(Selection::caret(Pos::new(h, first)));
                    b.take_reveal();
                    let s = b.scroll();
                    let top = b.rows().first_of(h);
                    b.set_scroll((s.0, (top - row.min(top)) as f32 * geom.line_h));
                });
                self.blink(Outcome::Moved);
                return;
            }
            let in_gutter = x < geom.text_x - TEXT_GAP / 2.0;
            let pos = self.doc.read(|b| self.place_at(b, scroll, (x, y)));
            // The app does something with a press beside a line, which with
            // Shift held still selects.
            if in_gutter && !mods.shift && !gutter.is_empty() {
                let value = record(&[("line", int(pos.line + 1))]);
                for action in gutter.iter_mut().chain(&mut user) {
                    action(ctx, Some(&value));
                }
                return;
            }
            let clicks = {
                let mut state = self.state.borrow_mut();
                let view = state.views.entry(Arc::clone(&self.key)).or_default();
                view.bar = None;
                view.carry = None;
                let clicks = match view.press {
                    Some((at, last, count))
                        if now.saturating_sub(at) <= MULTI_PRESS_MS && last.line == pos.line =>
                    {
                        count % 3 + 1
                    }
                    _ => 1,
                };
                view.press = Some((now, pos, clicks));
                if in_gutter { 3 } else { clicks }
            };
            let held = geom.feel.drag_text && !geom.feel.read_only && clicks == 1 && !mods.shift;
            if held && self.doc.read(|b| paint::holds(b.selection(), pos)) {
                // What is selected may be on its way somewhere else.
                if let Some(v) = self.state.borrow_mut().views.get_mut(&self.key) {
                    v.carry = Some(Carry {
                        from: pos,
                        to: pos,
                        moved: false,
                    });
                }
            } else {
                let outcome = self
                    .doc
                    .update_in_view(|b| b.press(pos, mods.shift, clicks));
                self.blink(outcome.or_moved());
            }
            if Keymap::here().is_shortcut(mods) && !mods.shift && !in_gutter {
                let value = self.doc.read(|b| {
                    let line = b.text().line(pos.line);
                    record(&[
                        ("line", int(pos.line + 1)),
                        (
                            "column",
                            int(motion::visual_col(line, pos.col, geom.tab) + 1),
                        ),
                        ("offset", int(b.text().offset(pos))),
                    ])
                });
                for action in &mut navigate {
                    action(ctx, Some(&value));
                }
            }
            for action in &mut user {
                action(ctx, payload);
            }
        })
    }

    fn pointer_drag(self: Rc<Self>) -> Action {
        Box::new(move |_ctx, _| {
            let (x, y) = self.pointer();
            let geom = &self.geom;
            let (bar, carry) = {
                let state = self.state.borrow();
                let view = state.views.get(&self.key);
                (view.and_then(|v| v.bar), view.and_then(|v| v.carry))
            };
            if let Some((bar, from, start)) = bar {
                self.doc.update_in_view(|b| {
                    let content = content_size(b, geom);
                    let mut scroll = b.scroll();
                    match bar {
                        Bar::Down => {
                            let track = (geom.view_h - thumb(geom.view_h, content.1)).max(1.0);
                            let range = (content.1 - geom.view_h).max(0.0);
                            scroll.1 = (start + (y - from) * range / track).clamp(0.0, range);
                        }
                        Bar::Across => {
                            let track = (geom.view_w - thumb(geom.view_w, content.0)).max(1.0);
                            let range = (content.0 - geom.view_w).max(0.0);
                            scroll.0 = (start + (x - from) * range / track).clamp(0.0, range);
                        }
                        Bar::Map => {
                            to_mapped(b, geom, y);
                            return;
                        }
                    }
                    b.set_scroll(scroll);
                });
                return;
            }
            self.doc.update_in_view(|b| {
                if !b.dragging() && carry.is_none() {
                    return;
                }
                // Past an edge, the text scrolls after the pointer.
                let mut scroll = b.scroll();
                let content = content_size(b, geom);
                let top = geom.rect.y;
                if y < top {
                    scroll.1 = (scroll.1 - (top - y).min(geom.line_h * 3.0)).max(0.0);
                } else if y > top + geom.view_h {
                    let max = (content.1 - geom.view_h).max(0.0);
                    scroll.1 = (scroll.1 + (y - top - geom.view_h).min(geom.line_h * 3.0)).min(max);
                }
                if x < geom.text_x {
                    scroll.0 = (scroll.0 - (geom.text_x - x).min(40.0)).max(0.0);
                } else if x > geom.text_x + geom.view_w {
                    let max = (content.0 - geom.view_w).max(0.0);
                    scroll.0 = (scroll.0 + (x - geom.text_x - geom.view_w).min(40.0)).min(max);
                }
                b.set_scroll(scroll);
                let pos = self.place_at(b, scroll, (x, y));
                if carry.is_none() {
                    b.drag_to(pos);
                    return;
                }
                let mut state = self.state.borrow_mut();
                let view = state.views.get_mut(&self.key);
                if let Some(carry) = view.and_then(|v| v.carry.as_mut()) {
                    carry.moved |= pos != carry.from;
                    carry.to = pos;
                }
            });
            self.edit.borrow_mut().blink_reset = true;
        })
    }

    fn pointer_up(self: Rc<Self>, mut user: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let carry = {
                let mut state = self.state.borrow_mut();
                state.views.get_mut(&self.key).and_then(|v| {
                    v.bar = None;
                    v.carry.take()
                })
            };
            let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
            let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
            let outcome = self.doc.update_in_view(|b| {
                let outcome = match carry {
                    Some(carry) if carry.moved => b.move_selected(carry.to, mods.alt, now),
                    Some(carry) => b.press(carry.from, false, 1),
                    None => Outcome::None,
                };
                b.release();
                outcome
            });
            self.blink(outcome);
            for action in &mut user {
                action(ctx, payload);
            }
        })
    }

    /// The pointer moved over the editor: the place under it is told to the
    /// app when it is another place than before, with the mark there.
    fn pointer_move(self: Rc<Self>, mut hover: Vec<Action>, mut user: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let (x, y) = self.pointer();
            let geom = &self.geom;
            let over_text = x >= geom.text_x
                && x < geom.text_x + geom.view_w
                && y >= geom.rect.y
                && y < geom.rect.y + geom.view_h;
            let found = self.doc.read(|b| {
                if !over_text {
                    return None;
                }
                let scroll = b.scroll();
                let pos = self.place_at(b, scroll, (x, y));
                // Past the end of its line is no place in it.
                let line = b.text().line(pos.line);
                let mut state = self.state.borrow_mut();
                let mut m = self.metrics(&mut state);
                let rows = b.rows();
                let sub = rows.row_of(pos) - rows.first_of(pos.line);
                let (start, end) = rows.span(pos.line, sub);
                let hang = rows.hang(pos.line, sub) as f32 * m.space;
                let end_x = m.x_of(line, end) - m.x_of(line, start) + hang;
                drop(state);
                if x - geom.text_x + scroll.0 > end_x + 2.0 {
                    return Some((None, scroll));
                }
                Some((Some(pos), scroll))
            });
            let (pos, scroll) = found.unwrap_or((None, (0.0, 0.0)));
            let changed = {
                let mut state = self.state.borrow_mut();
                let view = state.views.entry(Arc::clone(&self.key)).or_default();
                let changed = view.hover != pos;
                view.hover = pos;
                changed
            };
            if changed && !hover.is_empty() {
                let value = self.doc.read(|b| match pos {
                    Some(p) => {
                        let line = b.text().line(p.line);
                        let mark = b.mark_at(p);
                        let (px, py) = self.place_of(b, scroll, p);
                        record(&[
                            ("line", int(p.line + 1)),
                            ("column", int(motion::visual_col(line, p.col, geom.tab) + 1)),
                            ("offset", int(b.text().offset(p))),
                            ("x", Value::Float(f64::from(px))),
                            ("y", Value::Float(f64::from(py))),
                            (
                                "message",
                                Value::Str(mark.map(|m| m.message.clone()).unwrap_or_default()),
                            ),
                            (
                                "severity",
                                Value::Str(
                                    mark.map(|m| m.severity.name().to_string())
                                        .unwrap_or_default(),
                                ),
                            ),
                        ])
                    }
                    None => record(&[
                        ("line", Value::Int(0)),
                        ("column", Value::Int(0)),
                        ("offset", Value::Int(-1)),
                        ("x", Value::Float(0.0)),
                        ("y", Value::Float(0.0)),
                        ("message", Value::Str(String::new())),
                        ("severity", Value::Str(String::new())),
                    ]),
                });
                for action in &mut hover {
                    action(ctx, Some(&value));
                }
            }
            for action in &mut user {
                action(ctx, payload);
            }
        })
    }

    /// The pointer came over the editor, or left it.
    fn over(self: Rc<Self>, over: bool, mut user: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let mut state = self.state.borrow_mut();
            state.views.entry(Arc::clone(&self.key)).or_default().over = over;
            drop(state);
            for action in &mut user {
                action(ctx, payload);
            }
        })
    }

    /// The wheel over the editor: scrolls by `(dx, dy)` (positive reveals
    /// earlier text), and says whether it moved. With the shortcut key held,
    /// it is a step of `zoom` when the element has one.
    fn wheel(self: Rc<Self>, zoom: Vec<Action>) -> WheelHandler {
        let zoom = RefCell::new(zoom);
        Rc::new(move |ctx, (dx, dy), mods| {
            let geom = &self.geom;
            if Keymap::here().is_shortcut(mods) && !zoom.borrow().is_empty() {
                let step = {
                    let mut state = self.state.borrow_mut();
                    let view = state.views.entry(Arc::clone(&self.key)).or_default();
                    view.zoomed += dy;
                    let step = (view.zoomed / ZOOM_STEP).trunc();
                    view.zoomed -= step * ZOOM_STEP;
                    step
                };
                if step != 0.0 {
                    // The wheel turns a few steps at a time.
                    #[allow(clippy::cast_possible_truncation)]
                    let value = Value::Int(step as i64);
                    for action in &mut *zoom.borrow_mut() {
                        action(ctx, Some(&value));
                    }
                }
                return true;
            }
            let speed = if mods.alt {
                geom.feel.speed_alt
            } else {
                geom.feel.speed
            };
            let (dx, dy) = (dx * speed, dy * speed);
            self.doc.update_in_view(|b| {
                let content = content_size(b, geom);
                let before = b.scroll();
                let x = (before.0 - dx).clamp(0.0, (content.0 - geom.view_w).max(0.0));
                let y = (before.1 - dy).clamp(0.0, (content.1 - geom.view_h).max(0.0));
                b.set_scroll((x, y));
                (x - before.0).abs() > f32::EPSILON || (y - before.1).abs() > f32::EPSILON
            })
        })
    }
}

impl Outcome {
    /// A press always shows the caret again, even one that left it in place.
    const fn or_moved(self) -> Self {
        match self {
            Self::None => Self::Moved,
            other => other,
        }
    }
}

/// Whether `key` changes the text, which a read-only editor refuses.
fn edits(key: &str, mods: KeyModifiers) -> bool {
    match key {
        "Backspace" | "Delete" | "Enter" | "Tab" => true,
        _ if Keymap::here().is_shortcut(mods) => {
            matches!(key.to_ascii_lowercase().as_str(), "x" | "v" | "z" | "y")
        }
        _ => false,
    }
}

/// How wide and tall the text is, with the room to scroll past its last line.
fn content_size(b: &Buffer, g: &Geom) -> (f32, f32) {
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
fn to_mapped(b: &mut Buffer, g: &Geom, y: f32) {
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
fn thumb(view: f32, content: f32) -> f32 {
    if content <= 0.0 {
        return view;
    }
    (view * view / content).clamp(24.0_f32.min(view), view)
}

impl Interpreter {
    /// The documents the app shared, given a wake so an edit from outside
    /// draws.
    fn code_documents(&mut self) -> Option<Arc<Documents>> {
        let docs = self.native_shared.get::<Documents>()?;
        let hub = Arc::as_ptr(&self.wake_hub) as usize;
        let mut state = self.code.borrow_mut();
        if state.hub != hub || !docs.has_wake() {
            docs.set_wake(self.wake_hub.frame_wake());
            state.hub = hub;
        }
        Some(docs)
    }

    /// Draws a `CodeEditor` and registers its handlers (RFC-0079).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_code_editor(
        &mut self,
        attrs: &[Attr],
        rect: Rect,
        hit_rect: Rect,
        bounds: Rect,
        elem_idx: Option<u32>,
        transform: Transform,
        opacity: f32,
        frame: &mut RenderFrame,
    ) {
        let Some(key) = self.eval_str_prop(attrs, "document") else {
            return;
        };
        let Some(doc) = self.code_documents().and_then(|docs| docs.get(&key)) else {
            return;
        };
        let key: Arc<str> = Arc::from(key);

        // The font: the element's `size:`, `typo:`, `font:` and `weight:`.
        let size = self
            .eval_int_prop(attrs, "size")
            .or_else(|| self.eval_typo_size(attrs))
            .unwrap_or(13) as f32;
        let font = FieldFont {
            size,
            face: self.field_face(attrs),
            family: self.resolve_family(attrs),
        };
        let line_h = self
            .eval_float_prop(attrs, "line_height")
            .map_or((size * 1.7).round(), |h| h as f32)
            .max(size);
        let palette = self.code_palette(attrs, opacity);
        let look = self.code_look(attrs);
        let feel = self.code_feel(attrs, &look);
        let asked = self.code_asked_lines(attrs);
        let is_focused = elem_idx.is_some_and(|i| self.router.is_focused(i));
        let seq = self.frame_seq;

        let column = self.code_column(&font);
        let number_size = (size * 0.92).round();
        let number_adv = column.wide * number_size / size;
        let tab = doc.read(|b| b.settings().tab_width);
        let lines_total = doc.read(|b| b.text().len_lines());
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
        let view_w = (rect.w - gutter_w - TEXT_GAP - map_w).max(1.0);
        let view_h = rect.h.max(line_h);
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
            frame: self.router.current_frame(),
            scrolled: (bounds.x - rect.x, bounds.y - rect.y),
            sticky: Vec::new(),
        };
        let shows = is_focused && (!look.blink || self.caret_shown());
        let preedit = self
            .composition
            .as_ref()
            .filter(|c| is_focused && elem_idx == Some(c.owner()) && !c.text().is_empty())
            .map(|c| c.text().to_string());

        let cut = frame
            .upright(transform)
            .bounds_of(byard_core::frame::Rect::new(rect.x, rect.y, rect.w, rect.h));
        frame.begin_clip(cut);
        let state = Rc::clone(&self.code);
        let measurer = Rc::clone(&self.text_measurer);
        // Nothing glides where nothing else moves.
        let clock = (look.glide && self.clock_set && !self.reduced_motion).then_some(self.now_ms);
        let mut on_its_way = false;
        let (observed, tops, sticky) = doc.update_in_view(|b| {
            let mut st = state.borrow_mut();
            let CodeState {
                widths,
                scratch,
                views,
                ..
            } = &mut *st;
            let view = views.entry(Arc::clone(&key)).or_default();
            wrap(b, &look, &geom, column.wide);
            let m = Metrics {
                font: &geom.font,
                tab,
                advance: column.wide,
                mono: column.mono,
                space: column.space,
                measurer: &measurer,
                cache: &mut widths.px,
            };
            let mut painter = Painter {
                frame: &mut *frame,
                transform,
                b,
                m,
                scratch,
                geom: &geom,
                look: &look,
                palette: &palette,
                number: (number_size, number_adv),
            };
            painter.settle_scroll();
            let caret = painter.caret_at();
            let gliding = clock.and_then(|now| {
                let scroll = painter.b.scroll();
                let to = (caret.0 + scroll.0, caret.1 + scroll.1);
                let at = view.glide.toward(to, now)?;
                on_its_way = true;
                Some((at.0 - scroll.0, at.1 - scroll.1))
            });
            let sticky = painter.paint(&AtCaret {
                shown: shows,
                gliding,
                preedit: preedit.as_deref(),
                drop: view.carry.filter(|c| c.moved).map(|c| c.to),
                bars: paint::bars_shown(&look, view.over || view.bar.is_some()),
            });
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
                sticky,
            )
        });
        frame.end_clip();
        if on_its_way {
            self.any_active = true;
        }

        if is_focused {
            // The candidate window of an input method goes at the caret.
            let (cx, cy) = (rect.x + observed.caret_xy.0, rect.y + observed.caret_xy.1);
            let a = transform.apply_point([cx, cy]);
            let b = transform.apply_point([cx + CARET_W, cy + line_h]);
            frame.set_text_input(byard_core::frame::TextInputState {
                caret: byard_core::frame::Rect::new(
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    (b[0] - a[0]).abs(),
                    (b[1] - a[1]).abs(),
                ),
            });
            if let Some(idx) = elem_idx.filter(|_| look.blink) {
                self.start_blink(idx);
            }
        }

        self.code_events(attrs, bounds, &key, &doc, observed, tops, line_h, tab);
        let Some(idx) = elem_idx else {
            return;
        };
        self.view_seen(&key, seq);

        // The handlers. The ones written on the element for an event the
        // editor handles itself run inside its own.
        self.register_event_attrs_except(attrs, hit_rect, bounds, elem_idx, OWN_EVENTS);
        geom.sticky = sticky;
        let handle = Rc::new(CodeHandle {
            doc,
            key,
            state: Rc::clone(&self.code),
            edit: Rc::clone(&self.edit),
            clipboard: self.clipboard.clone(),
            measurer: Rc::clone(&self.text_measurer),
            geom,
        });
        let typed = self.field_actions(attrs, bounds, &["text_input"]);
        let keys = self.field_actions(attrs, bounds, &["key_down"]);
        let navigate = self.field_actions(attrs, bounds, &["navigate"]);
        let gutter = self.field_actions(attrs, bounds, &["gutter_tap"]);
        let downs = self.field_actions(attrs, bounds, &["pointer_down"]);
        let ups = self.field_actions(attrs, bounds, &["pointer_up"]);
        let hover = self.field_actions(attrs, bounds, &["hover_at"]);
        let moves = self.field_actions(attrs, bounds, &["pointer_move"]);
        let enters = self.field_actions(attrs, bounds, &["pointer_enter"]);
        let exits = self.field_actions(attrs, bounds, &["pointer_exit"]);
        let zoom = self.field_actions(attrs, bounds, &["zoom"]);
        let completing = feel.completing;
        let filter: KeyFilter = Rc::new(move |key, mods| {
            !(completing && COMPLETION_KEYS.contains(&key))
                && Buffer::claims(key, mods, Keymap::here())
        });
        self.router
            .on_filtered_key(idx, hit_rect, filter, Rc::clone(&handle).key_down(keys));
        for (kind, action) in [
            (EventKind::TextInput, Rc::clone(&handle).text_input(typed)),
            (
                EventKind::PointerDown,
                Rc::clone(&handle).pointer_down(navigate, gutter, downs),
            ),
            (EventKind::PointerDrag, Rc::clone(&handle).pointer_drag()),
            (EventKind::PointerUp, Rc::clone(&handle).pointer_up(ups)),
            (
                EventKind::PointerMove,
                Rc::clone(&handle).pointer_move(hover, moves),
            ),
        ] {
            self.router.on(idx, hit_rect, kind, action);
        }
        // Whether the pointer is over it is only asked for the bars.
        if feel.bars == look::Bars::Auto || !enters.is_empty() || !exits.is_empty() {
            let enter = Rc::clone(&handle).over(true, enters);
            self.router
                .on(idx, hit_rect, EventKind::PointerEnter, enter);
            let exit = Rc::clone(&handle).over(false, exits);
            self.router.on(idx, hit_rect, EventKind::PointerExit, exit);
        }
        self.note_wheel(
            self.hit_area(hit_rect),
            WheelTurns::Code(handle.wheel(zoom)),
        );
        self.router.capture_drag(idx);
        let fsig = self.focus_signal(attrs);
        self.router.focusable(idx, hit_rect, fsig);
        self.router.text_entry(idx);
        self.router.keeps_tab(idx);
    }

    /// The width of a column of `font`, measured once for each font, and
    /// whether every character is that wide, in which case a line of ASCII is
    /// placed by its columns.
    fn code_column(&mut self, font: &FieldFont) -> Column {
        {
            let mut state = self.code.borrow_mut();
            if state.widths.font.as_ref() != Some(font) {
                state.widths.font = Some(font.clone());
                state.widths.column = None;
                state.widths.px.clear();
            }
            if let Some(column) = state.widths.column {
                return column;
            }
        }
        let wide = self.measure_in("MMMMMMMMMM", font) / 10.0;
        let narrow = self.measure_in("iiiiiiiiii", font) / 10.0;
        let spaced = self.measure_in("i          i", font) - narrow * 2.0;
        let mono = (wide - narrow).abs() < 0.01;
        let column = Column {
            wide: wide.max(1.0),
            mono,
            space: if mono { wide } else { spaced / 10.0 }.max(1.0),
        };
        self.code.borrow_mut().widths.column = Some(column);
        column
    }

    /// Notes that the view of `key` was drawn this frame.
    fn view_seen(&self, key: &Arc<str>, seq: u64) {
        let mut state = self.code.borrow_mut();
        state.views.entry(Arc::clone(key)).or_default().seen = seq;
    }

    /// Queues the `change`, `caret` and `scroll` events for what differs
    /// from what the app was last told.
    #[allow(clippy::too_many_arguments)]
    fn code_events(
        &mut self,
        attrs: &[Attr],
        bounds: Rect,
        key: &Arc<str>,
        doc: &Arc<Document>,
        now: Observed,
        tops: Vec<f32>,
        line_h: f32,
        tab: usize,
    ) {
        let (last, moved) = {
            let mut state = self.code.borrow_mut();
            let view = state.views.entry(Arc::clone(key)).or_default();
            let last = view.last;
            view.last = Some(now);
            let moved = view.tops != tops;
            view.tops = tops;
            (last, moved)
        };
        // A document drawn for the first time tells where its caret and its
        // scroll are; its text has not changed yet.
        let wrote = |a: &str| attrs.iter().any(|x| x.name.as_str() == a);
        let changed = last.is_some_and(|l| l.version != now.version || l.modified != now.modified);
        if changed && wrote("change") {
            let actions = self.field_actions(attrs, bounds, &["change"]);
            let value = record(&[
                (
                    "version",
                    Value::Int(i64::try_from(now.version).unwrap_or(i64::MAX)),
                ),
                ("modified", Value::Bool(now.modified)),
            ]);
            self.code.borrow_mut().pending.push((actions, value));
        }
        let caret = last.is_none_or(|l| {
            l.sel != now.sel || l.version != now.version || l.caret_xy != now.caret_xy
        });
        if caret && wrote("caret") {
            let actions = self.field_actions(attrs, bounds, &["caret"]);
            let value = doc.read(|b| caret_value(b, now.caret_xy, line_h, tab));
            self.code.borrow_mut().pending.push((actions, value));
        }
        let scrolled = moved
            || last.is_none_or(|l| {
                l.scroll != now.scroll || l.gutter.to_bits() != now.gutter.to_bits()
            });
        if scrolled && wrote("scroll") {
            let actions = self.field_actions(attrs, bounds, &["scroll"]);
            let tops = {
                let state = self.code.borrow();
                let tops = state.views.get(key).map_or(&[][..], |v| &v.tops);
                tops.iter().map(|y| Value::Float(f64::from(*y))).collect()
            };
            let value = record(&[
                ("x", Value::Float(f64::from(now.scroll.0))),
                ("y", Value::Float(f64::from(now.scroll.1))),
                ("line", int(now.first + 1)),
                ("gutter", Value::Float(f64::from(now.gutter))),
                ("tops", Value::List(tops)),
            ]);
            self.code.borrow_mut().pending.push((actions, value));
        }
    }

    /// What a frame leaves to settle about code editors: the events its
    /// paint found are fired, and the view of a document that was not drawn
    /// is dropped.
    pub(super) fn settle_code_editors(&mut self) {
        let pending = {
            let mut state = self.code.borrow_mut();
            if state.views.is_empty() && state.pending.is_empty() {
                return;
            }
            let seq = self.frame_seq;
            state.views.retain(|_, v| v.seen == seq);
            std::mem::take(&mut state.pending)
        };
        let fired = !pending.is_empty();
        for (mut actions, value) in pending {
            for action in &mut actions {
                action(&mut self.ctx, Some(&value));
            }
        }
        if fired {
            self.measure_fired = true;
        }
    }

    /// The selection of the document under `key`, for a test.
    #[must_use]
    pub fn code_selection(&self, key: &str) -> Option<Selection> {
        let docs = self.native_shared.get::<Documents>()?;
        docs.get(key).map(|d| d.read(Buffer::selection))
    }
}

#[cfg(test)]
mod tests {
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
