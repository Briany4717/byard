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

use std::rc::Rc;
use std::sync::Arc;

use byard_core::KeyModifiers;
use byard_core::edit::MULTI_PRESS_MS;
use byard_core::frame::{RenderFrame, Transform};

use crate::code::render::{
    Draw, Drawn, Geom, Glide, Renderer, TEXT_GAP, content_size, look::Bars, paint, thumb, to_mapped,
};

use super::editing::{SharedClipboard, SharedMeasurer};

use super::scroll::WheelTurns;
use super::{Interpreter, WheelHandler};
use crate::code::events::{CaretInfo, Observed};
use crate::code::{Buffer, Document, Documents, Keymap, Outcome, Pos, Selection, motion};
use crate::interp::edit::{EditStore, FieldFont};
use crate::interp::env::Value;
use crate::interp::events::{
    Action, CURRENT_EVENT_MODS, CURRENT_EVENT_POS, CURRENT_EVENT_TIME, EventKind, KeyFilter,
};
use crate::interp::intrinsics::Rect;
use crate::parser::ast::Attr;
use crate::symbol::Symbol;

mod look;
const BAR_HIT: f32 = 12.0;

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
    renderer: Renderer,
    /// The wake hub the documents were last given a wake of.
    hub: usize,
    /// The events this frame's paint found to fire, fired after it.
    pending: Vec<(Vec<Action>, Value)>,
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
fn record<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Record(
        fields
            .into_iter()
            .map(|(k, v)| (Symbol::intern(k), v))
            .collect(),
    )
}

fn int(n: usize) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// What the `caret` event carries.
fn caret_value(b: &Buffer, xy: (f32, f32), line_h: f32, tab: usize) -> Value {
    let caret = CaretInfo::read(b, tab);
    record([
        ("line", int(caret.line)),
        ("column", int(caret.column)),
        ("offset", int(caret.offset)),
        ("selected", int(caret.selected)),
        ("word", Value::Str(caret.word.to_owned())),
        ("before", Value::Str(caret.before.to_owned())),
        ("x", Value::Float(f64::from(xy.0))),
        ("y", Value::Float(f64::from(xy.1))),
        ("height", Value::Float(f64::from(line_h))),
    ])
}

impl CodeHandle {
    /// The pointer of the event being handled, in the editor's own space.
    fn pointer(&self) -> (f32, f32) {
        let pos = CURRENT_EVENT_POS.with(std::cell::Cell::get);
        let (x, y) = crate::interp::events::local_point(self.geom.frame, pos);
        let (dx, dy) = self.geom.scrolled;
        (x - dx, y - dy)
    }

    fn place_at(&self, b: &Buffer, scroll: (f32, f32), xy: (f32, f32)) -> Pos {
        self.state
            .borrow_mut()
            .renderer
            .place_at(&self.geom, &self.measurer, b, scroll, xy)
    }

    fn place_of(&self, b: &Buffer, scroll: (f32, f32), pos: Pos) -> (f32, f32) {
        self.state
            .borrow_mut()
            .renderer
            .place_of(&self.geom, &self.measurer, b, scroll, pos)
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
            let bottom = geom.rect.y + geom.rect.height;
            let shown = geom.feel.bars != Bars::Never;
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
                let value = record([("line", int(pos.line + 1))]);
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
                    record([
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
                let mut m = state.renderer.metrics(&self.geom, &self.measurer);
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
                        record([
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
                    None => record([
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

        let preedit = self
            .composition
            .as_ref()
            .filter(|c| is_focused && elem_idx == Some(c.owner()) && !c.text().is_empty())
            .map(super::text_field::Composition::text);
        let Drawn {
            geom,
            observed,
            tops,
            animating,
        } = {
            let mut state = self.code.borrow_mut();
            let CodeState {
                renderer, views, ..
            } = &mut *state;
            let view = views.entry(Arc::clone(&key)).or_default();
            renderer.draw(
                &doc,
                frame,
                &self.text_measurer,
                &mut view.glide,
                Draw {
                    rect: byard_core::frame::Rect::new(rect.x, rect.y, rect.w, rect.h),
                    transform,
                    input_transform: self.router.current_frame(),
                    scrolled: (bounds.x - rect.x, bounds.y - rect.y),
                    font,
                    line_height: line_h,
                    look: &look,
                    palette: &palette,
                    feel,
                    asked: &asked,
                    focused: is_focused,
                    shows: is_focused && (!look.blink || self.caret_shown()),
                    preedit,
                    clock: (look.glide && self.clock_set && !self.reduced_motion)
                        .then_some(self.now_ms),
                    drop_at: view.carry.filter(|c| c.moved).map(|c| c.to),
                    over: view.over || view.bar.is_some(),
                },
            )
        };
        self.any_active |= animating;
        if let Some(idx) = elem_idx.filter(|_| is_focused && look.blink) {
            self.start_blink(idx);
        }
        let tab = geom.tab;
        self.code_events(attrs, bounds, &key, &doc, observed, tops, line_h, tab);
        let Some(idx) = elem_idx else {
            return;
        };
        self.view_seen(&key, seq);

        // The handlers. The ones written on the element for an event the
        // editor handles itself run inside its own.
        self.register_event_attrs_except(attrs, hit_rect, bounds, elem_idx, OWN_EVENTS);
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
        if feel.bars == Bars::Auto || !enters.is_empty() || !exits.is_empty() {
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
        let events = now.changes_since(last, moved);
        if events.change && wrote("change") {
            let actions = self.field_actions(attrs, bounds, &["change"]);
            let value = record([
                (
                    "version",
                    Value::Int(i64::try_from(now.version).unwrap_or(i64::MAX)),
                ),
                ("modified", Value::Bool(now.modified)),
            ]);
            self.code.borrow_mut().pending.push((actions, value));
        }
        if events.caret && wrote("caret") {
            let actions = self.field_actions(attrs, bounds, &["caret"]);
            let value = doc.read(|b| caret_value(b, now.caret_xy, line_h, tab));
            self.code.borrow_mut().pending.push((actions, value));
        }
        if events.scroll && wrote("scroll") {
            let actions = self.field_actions(attrs, bounds, &["scroll"]);
            let tops = {
                let state = self.code.borrow();
                let tops = state.views.get(key).map_or(&[][..], |v| &v.tops);
                tops.iter().map(|y| Value::Float(f64::from(*y))).collect()
            };
            let value = record([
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
