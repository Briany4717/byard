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

use byard_core::frame::{RenderFrame, TextAlign, Transform};
use byard_core::{BoxInstance, KeyModifiers, TextLine};

use super::editing::{SharedClipboard, SharedMeasurer};
use super::paint::{dim_alpha, push_fill};
use super::{Interpreter, WheelHandler};
use crate::code::highlight::{PLAIN, Style};
use crate::code::{Buffer, Document, Documents, Keymap, Outcome, Pos, Selection, Severity, motion};
use crate::interp::edit::{EditStore, FieldFont};
use crate::interp::env::Value;
use crate::interp::events::{
    Action, CURRENT_EVENT_MODS, CURRENT_EVENT_POS, CURRENT_EVENT_TIME, EventKind, KeyFilter,
};
use crate::interp::intrinsics::{Rect, SYNTAX_KINDS, color_rgba_auto, color_to_rgba};
use crate::parser::ast::{Attr, AttrKind, Expr};
use crate::symbol::Symbol;

/// Presses this close in time and place are one gesture: a double or a
/// triple press.
const MULTI_PRESS_MS: u64 = 400;

/// How far from the line numbers the text starts, in logical pixels.
const TEXT_GAP: f32 = 6.0;

/// The space either side of the line numbers.
const GUTTER_PAD: f32 = 10.0;

/// The width of the caret.
const CARET_W: f32 = 2.0;

/// The width of a scroll bar's thumb, and of the strip a press drags it in.
const BAR_W: f32 = 7.0;
const BAR_HIT: f32 = 12.0;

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
    /// Scratch for a line's runs.
    runs: Vec<(usize, usize, Style)>,
}

/// One document's view: what was last told to the app, and the gesture in
/// progress.
#[derive(Default)]
struct ViewState {
    /// The frame it was last drawn on; a view not drawn is dropped.
    seen: u64,
    last: Option<Observed>,
    /// The last press: when, where, and how many in a row.
    press: Option<(u64, Pos, u8)>,
    hover: Option<Pos>,
    /// A scroll bar being dragged: the axis (true for vertical), the pointer
    /// and the scroll where it started.
    bar: Option<(bool, f32, f32)>,
}

/// What an editor tells the app about, compared frame to frame so each is
/// told once per change.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Observed {
    version: u64,
    modified: bool,
    sel: Selection,
    scroll: (f32, f32),
    caret_xy: (f32, f32),
    gutter: f32,
}

/// Widths of line prefixes, by the line's text and the prefix's length.
#[derive(Default)]
struct WidthCache {
    font: Option<FieldFont>,
    /// The width of one column of the font, and whether every character is
    /// that wide.
    advance: Option<(f32, bool)>,
    px: HashMap<(u64, u32), f32>,
}

/// Where an editor's parts are, captured when it is drawn, for its handlers.
#[derive(Clone)]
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
    frame: Option<Transform>,
    /// The lines kept at the top, as drawn.
    sticky: Vec<u32>,
}

/// The measuring an editor's paint and handlers share.
struct Metrics<'a> {
    font: &'a FieldFont,
    tab: usize,
    advance: f32,
    mono: bool,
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

/// The colours an editor draws with.
struct Palette {
    plain: [f32; 4],
    syntax: [Option<[f32; 4]>; 11],
    gutter: [f32; 4],
    gutter_active: [f32; 4],
    current_line: Option<[f32; 4]>,
    selection: [f32; 4],
    caret: [f32; 4],
    found: [f32; 4],
    found_current: [f32; 4],
    marks: [[f32; 4]; 3],
    scrollbar: [f32; 4],
    sticky_bg: [f32; 4],
}

impl Palette {
    fn of(&self, style: Style) -> [f32; 4] {
        if style == PLAIN {
            return self.plain;
        }
        self.syntax
            .get(usize::from(style) - 1)
            .copied()
            .flatten()
            .unwrap_or(self.plain)
    }

    const fn mark(&self, severity: Severity) -> [f32; 4] {
        match severity {
            Severity::Error => self.marks[0],
            Severity::Warning => self.marks[1],
            Severity::Info => self.marks[2],
        }
    }
}

/// Everything an editor's handlers share.
#[derive(Clone)]
struct CodeHandle {
    doc: Arc<Document>,
    key: Arc<str>,
    state: Rc<RefCell<CodeState>>,
    edit: Rc<RefCell<EditStore>>,
    clipboard: SharedClipboard,
    measurer: SharedMeasurer,
    geom: Geom,
    read_only: bool,
    completing: bool,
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
        let (advance, mono) = state
            .widths
            .advance
            .unwrap_or((self.geom.font.size * 0.6, true));
        Metrics {
            font: &self.geom.font,
            tab: self.geom.tab,
            advance,
            mono,
            measurer: &self.measurer,
            cache: &mut state.widths.px,
        }
    }

    /// The pointer of the event being handled, in the editor's own space.
    fn pointer(&self) -> (f32, f32) {
        let pos = CURRENT_EVENT_POS.with(std::cell::Cell::get);
        crate::interp::events::local_point(self.geom.frame, pos)
    }

    /// The place in the text under `(x, y)`, with the scroll `scroll`.
    fn place_at(&self, b: &Buffer, scroll: (f32, f32), (x, y): (f32, f32)) -> Pos {
        let geom = &self.geom;
        let rel_y = y - geom.rect.y + scroll.1;
        let last = b.text().len_lines() - 1;
        // Line indices are never near `usize::MAX`.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let line = if rel_y < 0.0 {
            0
        } else {
            ((rel_y / geom.line_h) as usize).min(last)
        };
        let text = b.text().line(line);
        let mut state = self.state.borrow_mut();
        let mut m = self.metrics(&mut state);
        Pos::new(line, m.col_at(text, x - geom.text_x + scroll.0))
    }

    fn blink(&self, outcome: Outcome) {
        if outcome != Outcome::None {
            self.edit.borrow_mut().blink_reset = true;
        }
    }

    fn text_input(self, mut typed: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let Some(Value::Str(text)) = payload else {
                return;
            };
            let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
            if Keymap::here().is_shortcut(mods) || self.read_only {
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

    fn key_down(self, mut keys: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let Some(Value::Str(key)) = payload else {
                return;
            };
            let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
            let passed = self.completing && COMPLETION_KEYS.contains(&key.as_str());
            if !passed {
                let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
                let page = (self.geom.view_h / self.geom.line_h).floor().max(1.0);
                // A page of lines is a small count.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let page = page as usize;
                let read_only = self.read_only;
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

    fn pointer_down(self, mut navigate: Vec<Action>, mut user: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
            let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
            let (x, y) = self.pointer();
            let geom = &self.geom;
            let (scroll, content) = self.doc.read(|b| (b.scroll(), content_size(b, geom)));
            // A press on a scroll bar drags it.
            let right = geom.rect.x + geom.rect.w;
            let bottom = geom.rect.y + geom.rect.h;
            let bar = if content.1 > geom.view_h && x >= right - BAR_HIT {
                Some((true, y, scroll.1))
            } else if content.0 > geom.view_w && y >= bottom - BAR_HIT && x >= geom.text_x {
                Some((false, x, scroll.0))
            } else {
                None
            };
            if bar.is_some() {
                if let Some(v) = self.state.borrow_mut().views.get_mut(&self.key) {
                    v.bar = bar;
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
                    b.set_scroll((s.0, (h - row.min(h)) as f32 * geom.line_h));
                });
                self.blink(Outcome::Moved);
                return;
            }
            let in_gutter = x < geom.text_x - TEXT_GAP / 2.0;
            let pos = self.doc.read(|b| self.place_at(b, scroll, (x, y)));
            let clicks = {
                let mut state = self.state.borrow_mut();
                let view = state.views.entry(Arc::clone(&self.key)).or_default();
                view.bar = None;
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
            let outcome = self
                .doc
                .update_in_view(|b| b.press(pos, mods.shift, clicks));
            self.blink(outcome.or_moved());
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

    fn pointer_drag(self) -> Action {
        Box::new(move |_ctx, _| {
            let (x, y) = self.pointer();
            let geom = self.geom.clone();
            let bar = self.state.borrow().views.get(&self.key).and_then(|v| v.bar);
            if let Some((vertical, from, start)) = bar {
                self.doc.update_in_view(|b| {
                    let content = content_size(b, &geom);
                    let mut scroll = b.scroll();
                    if vertical {
                        let track = (geom.view_h - thumb(geom.view_h, content.1)).max(1.0);
                        let range = (content.1 - geom.view_h).max(0.0);
                        scroll.1 = (start + (y - from) * range / track).clamp(0.0, range);
                    } else {
                        let track = (geom.view_w - thumb(geom.view_w, content.0)).max(1.0);
                        let range = (content.0 - geom.view_w).max(0.0);
                        scroll.0 = (start + (x - from) * range / track).clamp(0.0, range);
                    }
                    b.set_scroll(scroll);
                });
                return;
            }
            self.doc.update_in_view(|b| {
                if !b.dragging() {
                    return;
                }
                // Past an edge, the text scrolls after the pointer.
                let mut scroll = b.scroll();
                let content = content_size(b, &geom);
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
                b.drag_to(pos);
            });
            self.edit.borrow_mut().blink_reset = true;
        })
    }

    fn pointer_up(self, mut user: Vec<Action>) -> Action {
        Box::new(move |ctx, payload| {
            self.doc.update_in_view(Buffer::release);
            if let Some(v) = self.state.borrow_mut().views.get_mut(&self.key) {
                v.bar = None;
            }
            for action in &mut user {
                action(ctx, payload);
            }
        })
    }

    /// The pointer moved over the editor: the place under it is told to the
    /// app when it is another place than before, with the mark there.
    fn pointer_move(self, mut hover: Vec<Action>, mut user: Vec<Action>) -> Action {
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
                let end_x = m.x_of(line, line.len());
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
                        let mut state = self.state.borrow_mut();
                        let mut m = self.metrics(&mut state);
                        let px = geom.text_x - geom.rect.x + m.x_of(line, p.col) - scroll.0;
                        let py = (p.line as f32) * geom.line_h - scroll.1;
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

    /// The wheel over the editor: scrolls by `(dx, dy)` (positive reveals
    /// earlier text), and says whether it moved.
    fn wheel(self) -> WheelHandler {
        Rc::new(move |_ctx, (dx, dy)| {
            let geom = &self.geom;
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

/// How wide and tall the text is, with room to scroll the last line up to a
/// third of the view.
fn content_size(b: &Buffer, g: &Geom) -> (f32, f32) {
    let lines = b.text().len_lines() as f32;
    let widest = b.widest_columns() as f32;
    let advance = g.font.size * 0.62;
    (
        widest * advance + g.font.size * 2.0,
        lines * g.line_h + (g.view_h / 3.0).max(g.line_h),
    )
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

    /// The colours an editor's attributes give, with the defaults it has.
    fn code_palette(&mut self, attrs: &[Attr], opacity: f32) -> Palette {
        let colour = |this: &mut Self, name: &str, default: i64| {
            dim_alpha(
                this.eval_color_prop(attrs, name)
                    .map_or_else(|| color_rgba_auto(default), color_rgba_auto),
                opacity,
            )
        };
        let plain = colour(self, "color", self.theme.on_surface());
        let mut syntax = [None; 11];
        let tuple = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop {
                value: Expr::Tuple(args, _),
            } if a.name.as_str() == "syntax" => Some(args.clone()),
            _ => None,
        });
        for arg in tuple.unwrap_or_default() {
            let Some(name) = &arg.name else {
                continue;
            };
            let Some(i) = SYNTAX_KINDS.iter().position(|k| *k == name.as_str()) else {
                continue;
            };
            syntax[i] = self
                .eval_color_expr(&arg.value)
                .map(|c| dim_alpha(color_rgba_auto(c), opacity));
        }
        let primary = color_to_rgba(self.theme.primary(), false);
        let selection = self
            .eval_color_prop(attrs, "selection")
            .map_or([primary[0], primary[1], primary[2], 0.3], color_rgba_auto);
        let current_line = self
            .eval_color_prop(attrs, "current_line")
            .map(|c| dim_alpha(color_rgba_auto(c), opacity));
        Palette {
            plain,
            syntax,
            gutter: colour(self, "gutter", 0x8080_8080),
            gutter_active: colour(self, "gutter_active", self.theme.on_surface()),
            current_line,
            selection: dim_alpha(selection, opacity),
            caret: colour(self, "caret_color", self.theme.on_surface()),
            found: colour(self, "found", 0x5532_6CE5),
            found_current: colour(self, "found_current", 0x99_3574F0),
            marks: [
                colour(self, "error_color", 0xFFE5_5B5B),
                colour(self, "warning_color", 0xFFE0_B341),
                colour(self, "info_color", 0xAA7A_8899),
            ],
            scrollbar: colour(self, "scrollbar", 0x5580_8080),
            sticky_bg: colour(self, "sticky_bg", self.theme.surface()),
        }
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
        let numbers = self.eval_bool_prop(attrs, "line_numbers").unwrap_or(true);
        let extra = self.eval_float_prop(attrs, "gutter_space").unwrap_or(0.0) as f32;
        let read_only = self.eval_bool_prop(attrs, "read_only").unwrap_or(false);
        let completing = self.eval_bool_prop(attrs, "completing").unwrap_or(false);
        let sticky_max = self
            .eval_int_prop(attrs, "sticky_lines")
            .map_or(0, |n| usize::try_from(n.max(0)).unwrap_or(0));
        let is_focused = elem_idx.is_some_and(|i| self.router.is_focused(i));
        let seq = self.frame_seq;

        // The width of a column, measured once per font: and whether the
        // font is monospace, in which case a line of ASCII is placed by its
        // columns.
        {
            let mut state = self.code.borrow_mut();
            if state.widths.font.as_ref() != Some(&font) {
                state.widths.font = Some(font.clone());
                state.widths.advance = None;
                state.widths.px.clear();
            }
        }
        if self.code.borrow().widths.advance.is_none() {
            let wide = self.measure_in("MMMMMMMMMM", &font) / 10.0;
            let narrow = self.measure_in("iiiiiiiiii", &font) / 10.0;
            let mono = (wide - narrow).abs() < 0.01;
            self.code.borrow_mut().widths.advance = Some((wide.max(1.0), mono));
        }
        let (advance, mono) = self
            .code
            .borrow()
            .widths
            .advance
            .unwrap_or((size * 0.6, true));
        let number_size = (size * 0.92).round();
        let number_adv = advance * number_size / size;
        let tab = doc.read(|b| b.settings().tab_width);
        let lines_total = doc.read(|b| b.text().len_lines());
        let digits = lines_total.max(1).ilog10() as usize + 1;
        let gutter_w = if numbers {
            GUTTER_PAD * 2.0 + digits.max(2) as f32 * number_adv + extra
        } else {
            extra
        };
        let text_x = rect.x + gutter_w + TEXT_GAP;
        let view_w = (rect.w - gutter_w - TEXT_GAP).max(1.0);
        let view_h = rect.h.max(line_h);
        let geom = Geom {
            rect,
            text_x,
            view_w,
            view_h,
            line_h,
            font: font.clone(),
            tab,
            frame: self.router.current_frame(),
            sticky: Vec::new(),
        };
        let caret_shown = is_focused && self.caret_shown();
        let preedit = self
            .composition
            .as_ref()
            .filter(|c| is_focused && elem_idx == Some(c.owner()) && !c.text().is_empty())
            .map(|c| c.text().to_string());

        frame.begin_clip(byard_core::frame::Rect::new(rect.x, rect.y, rect.w, rect.h));
        let state = Rc::clone(&self.code);
        let measurer = Rc::clone(&self.text_measurer);
        let (observed, sticky) = doc.update_in_view(|b| {
            let mut st = state.borrow_mut();
            let CodeState { widths, runs, .. } = &mut *st;
            let mut m = Metrics {
                font: &font,
                tab,
                advance,
                mono,
                measurer: &measurer,
                cache: &mut widths.px,
            };
            let content = content_size(b, &geom);
            let mut scroll = b.scroll();
            // The caret scrolled into view, after a key or an edit from
            // outside, keeping a line above and below it.
            if b.take_reveal() {
                let head = b.selection().head;
                let top = head.line as f32 * line_h;
                if top < scroll.1 + line_h {
                    scroll.1 = (top - line_h).max(0.0);
                } else if top + line_h * 2.0 > scroll.1 + view_h {
                    scroll.1 = top + line_h * 2.0 - view_h;
                }
                let x = m.x_of(b.text().line(head.line), head.col);
                let margin = advance * 4.0;
                if x < scroll.0 + margin {
                    scroll.0 = (x - margin).max(0.0);
                } else if x + margin > scroll.0 + view_w {
                    scroll.0 = x + margin - view_w;
                }
            }
            scroll.0 = scroll.0.clamp(0.0, (content.0 - view_w).max(0.0));
            scroll.1 = scroll.1.clamp(0.0, (content.1 - view_h).max(0.0));
            b.set_scroll(scroll);

            // The lines in view.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let first = (scroll.1 / line_h).floor().max(0.0) as usize;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let last = (((scroll.1 + view_h) / line_h).ceil() as usize).min(b.text().len_lines());
            let sel = b.selection();
            let (lo, hi) = sel.range();
            let head = sel.head;
            let origin_x = text_x - scroll.0;
            let text_y_pad = (line_h - font.face.spacing.line_px(size)) / 2.0;
            let found = b.found().to_vec();
            let current = b.found_current();

            // The line numbers, in the gutter, which does not scroll sideways.
            if numbers {
                let mut digits = [0u8; 20];
                for i in first..last {
                    let y = rect.y + i as f32 * line_h - scroll.1;
                    let label = decimal(i + 1, &mut digits);
                    let x =
                        rect.x + gutter_w - extra - GUTTER_PAD - label.len() as f32 * number_adv;
                    let color = if i == head.line {
                        palette.gutter_active
                    } else {
                        palette.gutter
                    };
                    let text = frame.copy_text(label);
                    frame.push_text(TextLine {
                        align: TextAlign::Start,
                        max_lines: 0,
                        ellipsis: false,
                        weight: font.face.weight,
                        family: font.family.clone(),
                        variations: None,
                        spacing: font.face.spacing,
                        x,
                        y: y + (line_h - number_size) / 2.0,
                        text,
                        font_size: number_size,
                        color,
                        dirty: true,
                    });
                }
            }

            frame.begin_clip(byard_core::frame::Rect::new(
                text_x - TEXT_GAP / 2.0,
                rect.y,
                view_w + TEXT_GAP / 2.0,
                view_h,
            ));
            let fill =
                |frame: &mut RenderFrame, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]| {
                    if w > 0.0 {
                        push_fill(
                            frame,
                            BoxInstance {
                                rect: [x, y, w, h],
                                color,
                                radii: [0.0; 4],
                                transform,
                                smooth: 0.0,
                            },
                        );
                    }
                };
            for i in first..last {
                let y = rect.y + i as f32 * line_h - scroll.1;
                b.line_runs(i, runs);
                let line = b.text().line(i);
                // The caret's line, behind everything on it.
                if let Some(c) = palette
                    .current_line
                    .filter(|_| i == head.line && sel.is_empty())
                {
                    fill(
                        frame,
                        text_x - TEXT_GAP / 2.0,
                        y,
                        view_w + TEXT_GAP / 2.0,
                        line_h,
                        c,
                    );
                }
                // Matches of a search.
                for (n, (a, z)) in found.iter().enumerate() {
                    if a.line > i || z.line < i {
                        continue;
                    }
                    let x0 = if a.line == i {
                        m.x_of(line, a.col)
                    } else {
                        0.0
                    };
                    let x1 = if z.line == i {
                        m.x_of(line, z.col)
                    } else {
                        m.x_of(line, line.len())
                    };
                    let color = if current == Some(n) {
                        palette.found_current
                    } else {
                        palette.found
                    };
                    fill(frame, origin_x + x0, y, (x1 - x0).max(2.0), line_h, color);
                }
                // The selection.
                if !sel.is_empty() && lo.line <= i && hi.line >= i {
                    let x0 = if lo.line == i {
                        m.x_of(line, lo.col)
                    } else {
                        0.0
                    };
                    let x1 = if hi.line == i {
                        m.x_of(line, hi.col)
                    } else {
                        m.x_of(line, line.len()) + advance * 0.6
                    };
                    fill(frame, origin_x + x0, y, x1 - x0, line_h, palette.selection);
                }
                // The text, a run of one colour at a time, past what is out of
                // view sideways.
                for &(s, e, style) in runs.iter() {
                    // Spaces draw nothing: a run is drawn from its first
                    // character that is not one to its last.
                    let piece = &line[s..e];
                    let lead = piece.len() - piece.trim_start().len();
                    let piece = piece.trim();
                    if piece.is_empty() {
                        continue;
                    }
                    let (s, e) = (s + lead, s + lead + piece.len());
                    let x0 = m.x_of(line, s);
                    if origin_x + x0 > text_x + view_w {
                        break;
                    }
                    if e < line.len() && origin_x + m.x_of(line, e) < text_x - TEXT_GAP {
                        continue;
                    }
                    let start_col = motion::visual_col(line, s, tab);
                    let text = frame.copy_text(&expand_tabs(piece, start_col, tab));
                    frame.push_text(TextLine {
                        align: TextAlign::Start,
                        max_lines: 0,
                        ellipsis: false,
                        weight: font.face.weight,
                        family: font.family.clone(),
                        variations: None,
                        spacing: font.face.spacing,
                        x: origin_x + x0,
                        y: y + text_y_pad,
                        text,
                        font_size: size,
                        color: palette.of(style),
                        dirty: true,
                    });
                }
                // Marks, as a wavy line under their text.
                for mark in b.marks_on(i) {
                    let x0 = if mark.start.line == i {
                        m.x_of(line, mark.start.col)
                    } else {
                        0.0
                    };
                    let mut x1 = if mark.end.line == i {
                        m.x_of(line, mark.end.col)
                    } else {
                        m.x_of(line, line.len())
                    };
                    if x1 - x0 < advance {
                        x1 = x0 + advance;
                    }
                    let color = palette.mark(mark.severity);
                    let base = y + text_y_pad + size + 1.0;
                    let mut x = origin_x + x0;
                    let mut up = false;
                    while x < origin_x + x1 {
                        let w = 2.0_f32.min(origin_x + x1 - x);
                        fill(frame, x, if up { base } else { base + 1.5 }, w, 1.2, color);
                        up = !up;
                        x += 2.0;
                    }
                }
            }

            // The caret, or an input method's text being composed at it.
            let line = b.text().line(head.line);
            let caret_x = origin_x + m.x_of(line, head.col);
            let caret_y = rect.y + head.line as f32 * line_h - scroll.1;
            let caret_h = (size * 1.35).min(line_h);
            let mut caret_draw_x = caret_x;
            if let Some(text) = &preedit {
                let w = m.measure(text);
                fill(frame, caret_x, caret_y, w, line_h, palette.selection);
                let shown = frame.copy_text(text);
                frame.push_text(TextLine {
                    align: TextAlign::Start,
                    max_lines: 0,
                    ellipsis: false,
                    weight: font.face.weight,
                    family: font.family.clone(),
                    variations: None,
                    spacing: font.face.spacing,
                    x: caret_x,
                    y: caret_y + text_y_pad,
                    text: shown,
                    font_size: size,
                    color: palette.plain,
                    dirty: true,
                });
                fill(
                    frame,
                    caret_x,
                    caret_y + text_y_pad + size + 1.0,
                    w,
                    1.0,
                    palette.plain,
                );
                caret_draw_x = caret_x + w;
            }
            if caret_shown && head.line >= first && head.line < last.max(first + 1) {
                fill(
                    frame,
                    caret_draw_x - CARET_W / 2.0,
                    caret_y + (line_h - caret_h) / 2.0,
                    CARET_W,
                    caret_h,
                    palette.caret,
                );
            }
            frame.end_clip();

            // Sticky lines: the lines that open the blocks the first line in
            // view is inside, kept at the top over the lines they cover.
            let top = first;
            let under = b.sticky_of(top).len();
            let blocks = b.sticky_of(top + under).to_vec();
            let sticky: Vec<u32> = if sticky_max > 0 && scroll.1 > 0.0 {
                let room = top + blocks.len();
                blocks
                    .into_iter()
                    .filter(|h| (*h as usize) < room && (*h as usize) < b.text().len_lines())
                    .take(sticky_max)
                    .collect()
            } else {
                Vec::new()
            };
            for (k, &h) in sticky.iter().enumerate() {
                let h = h as usize;
                let y = rect.y + k as f32 * line_h;
                fill(frame, rect.x, y, rect.w, line_h, palette.sticky_bg);
                if numbers {
                    let mut digits = [0u8; 20];
                    let label = decimal(h + 1, &mut digits);
                    let x =
                        rect.x + gutter_w - extra - GUTTER_PAD - label.len() as f32 * number_adv;
                    let text = frame.copy_text(label);
                    frame.push_text(TextLine {
                        align: TextAlign::Start,
                        max_lines: 0,
                        ellipsis: false,
                        weight: font.face.weight,
                        family: font.family.clone(),
                        variations: None,
                        spacing: font.face.spacing,
                        x,
                        y: y + (line_h - number_size) / 2.0,
                        text,
                        font_size: number_size,
                        color: palette.gutter,
                        dirty: true,
                    });
                }
                b.line_runs(h, runs);
                let line = b.text().line(h);
                frame.begin_clip(byard_core::frame::Rect::new(text_x, y, view_w, line_h));
                for &(s, e, style) in runs.iter() {
                    let piece = &line[s..e];
                    let lead = piece.len() - piece.trim_start().len();
                    let piece = piece.trim();
                    if piece.is_empty() {
                        continue;
                    }
                    let s = s + lead;
                    let x0 = m.x_of(line, s);
                    if origin_x + x0 > text_x + view_w {
                        break;
                    }
                    let start_col = motion::visual_col(line, s, tab);
                    let text = frame.copy_text(&expand_tabs(piece, start_col, tab));
                    frame.push_text(TextLine {
                        align: TextAlign::Start,
                        max_lines: 0,
                        ellipsis: false,
                        weight: font.face.weight,
                        family: font.family.clone(),
                        variations: None,
                        spacing: font.face.spacing,
                        x: origin_x + x0,
                        y: y + text_y_pad,
                        text,
                        font_size: size,
                        color: palette.of(style),
                        dirty: true,
                    });
                }
                frame.end_clip();
            }
            if !sticky.is_empty() {
                let y = rect.y + sticky.len() as f32 * line_h;
                fill(frame, rect.x, y, rect.w, 1.0, palette.gutter);
            }

            // Scroll bars, thin, over the text.
            if content.1 > view_h {
                let t = thumb(view_h, content.1);
                let y = rect.y + scroll.1 / (content.1 - view_h) * (view_h - t);
                fill(
                    frame,
                    rect.x + rect.w - BAR_W - 2.0,
                    y,
                    BAR_W,
                    t,
                    palette.scrollbar,
                );
            }
            if content.0 > view_w {
                let t = thumb(view_w, content.0);
                let x = text_x + scroll.0 / (content.0 - view_w) * (view_w - t);
                fill(
                    frame,
                    x,
                    rect.y + rect.h - BAR_W - 2.0,
                    t,
                    BAR_W,
                    palette.scrollbar,
                );
            }

            (
                Observed {
                    version: b.version(),
                    modified: b.modified(),
                    sel,
                    scroll,
                    caret_xy: (caret_x - rect.x, caret_y - rect.y),
                    gutter: gutter_w,
                },
                sticky,
            )
        });
        frame.end_clip();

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
            if let Some(idx) = elem_idx {
                self.start_blink(idx);
            }
        }

        self.code_events(attrs, bounds, &key, &doc, observed, line_h, tab);
        let Some(idx) = elem_idx else {
            return;
        };
        self.view_seen(&key, seq);

        // The handlers. The ones written on the element for an event the
        // editor handles itself run inside its own.
        self.register_event_attrs_except(
            attrs,
            hit_rect,
            bounds,
            elem_idx,
            &[
                "change",
                "caret",
                "scroll",
                "hover_at",
                "navigate",
                "text_input",
                "key_down",
                "pointer_down",
                "pointer_up",
                "pointer_move",
            ],
        );
        let mut geom = geom;
        geom.sticky = sticky;
        let handle = CodeHandle {
            doc,
            key,
            state: Rc::clone(&self.code),
            edit: Rc::clone(&self.edit),
            clipboard: self.clipboard.clone(),
            measurer: Rc::clone(&self.text_measurer),
            geom,
            read_only,
            completing,
        };
        let typed = self.field_actions(attrs, bounds, &["text_input"]);
        let keys = self.field_actions(attrs, bounds, &["key_down"]);
        let navigate = self.field_actions(attrs, bounds, &["navigate"]);
        let downs = self.field_actions(attrs, bounds, &["pointer_down"]);
        let ups = self.field_actions(attrs, bounds, &["pointer_up"]);
        let hover = self.field_actions(attrs, bounds, &["hover_at"]);
        let moves = self.field_actions(attrs, bounds, &["pointer_move"]);
        self.router.on(
            idx,
            hit_rect,
            EventKind::TextInput,
            handle.clone().text_input(typed),
        );
        let filter: KeyFilter = Rc::new(move |key, mods| {
            !(completing && COMPLETION_KEYS.contains(&key))
                && Buffer::claims(key, mods, Keymap::here())
        });
        self.router
            .on_filtered_key(idx, hit_rect, filter, handle.clone().key_down(keys));
        self.router.on(
            idx,
            hit_rect,
            EventKind::PointerDown,
            handle.clone().pointer_down(navigate, downs),
        );
        self.router.on(
            idx,
            hit_rect,
            EventKind::PointerDrag,
            handle.clone().pointer_drag(),
        );
        self.router.on(
            idx,
            hit_rect,
            EventKind::PointerUp,
            handle.clone().pointer_up(ups),
        );
        self.router.on(
            idx,
            hit_rect,
            EventKind::PointerMove,
            handle.clone().pointer_move(hover, moves),
        );
        self.wheel_code.push((hit_rect, handle.wheel()));
        self.router.capture_drag(idx);
        let fsig = self.focus_signal(attrs);
        self.router.focusable(idx, hit_rect, fsig);
        self.router.text_entry(idx);
        self.router.keeps_tab(idx);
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
        line_h: f32,
        tab: usize,
    ) {
        let last = {
            let mut state = self.code.borrow_mut();
            let view = state.views.entry(Arc::clone(key)).or_default();
            let last = view.last;
            view.last = Some(now);
            last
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
        let scrolled = last
            .is_none_or(|l| l.scroll != now.scroll || l.gutter.to_bits() != now.gutter.to_bits());
        if scrolled && wrote("scroll") {
            let actions = self.field_actions(attrs, bounds, &["scroll"]);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let first = (now.scroll.1 / line_h).floor().max(0.0) as usize;
            let value = record(&[
                ("x", Value::Float(f64::from(now.scroll.0))),
                ("y", Value::Float(f64::from(now.scroll.1))),
                ("line", int(first + 1)),
                ("gutter", Value::Float(f64::from(now.gutter))),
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
