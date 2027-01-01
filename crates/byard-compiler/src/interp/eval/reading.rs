//! Selecting in a `Text` (`selectable: true`): what is under the pointer, what
//! the keys extend and copy, and the selection behind the letters.
//!
//! A `TextField` keeps a caret for each field that had one. A text that is only
//! read has nothing to keep once the person looks elsewhere, so there is one
//! selection in the program, in the `Text` that has focus, and the glyphs it is
//! found by are kept for that one and dropped with it. A `Text` nobody is
//! selecting in costs the handlers that wait for a press.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use byard_core::TextLine;
use byard_core::frame::{RenderFrame, Transform};
use byard_core::text::TextMeasurer;

use super::Interpreter;
use super::editing::SharedMeasurer;
use super::paint::{dim_alpha, push_fill};
use super::text_field::NEWLINE_STUB;
use crate::interp::edit::{EditState, EditStore, Keymap, Outcome, Picked};
use crate::interp::env::Value;
use crate::interp::events::{
    Action, CURRENT_EVENT_MODS, CURRENT_EVENT_POS, CURRENT_EVENT_TIME, EventKind, local_point,
};
use crate::interp::intrinsics::Rect;
use crate::interp::reactive::{ReactiveCtx, ScopeId};
use crate::parser::ast::Attr;
use byard_core::SharedClipboard;

/// Where a `Text` is drawn.
#[derive(Clone, Copy)]
pub(super) struct Drawn {
    /// Its element.
    pub elem: u32,
    /// The top left corner of its letters, before the transform.
    pub at: [f32; 2],
    /// Everything that moves it from where it was laid out.
    pub transform: Transform,
    /// The width it wraps at, as the letters are drawn.
    pub wrap: Option<f32>,
}

/// What the handlers of one selectable `Text` share.
struct Reading {
    store: Rc<RefCell<EditStore>>,
    clipboard: SharedClipboard,
    measurer: SharedMeasurer,
    content: ScopeId,
    drawn: Drawn,
    /// How it is set, with no text: it is read when a press needs it.
    look: RefCell<TextLine>,
}

/// How `line` is set, with no text in it.
pub(super) fn look_of(line: &TextLine) -> TextLine {
    TextLine {
        text: String::new(),
        family: line.family.as_ref().map(Arc::clone),
        variations: line.variations.as_ref().map(Arc::clone),
        ..*line
    }
}

/// The text the binding `content` holds, as a `Text` shows it.
fn text_of(ctx: &ReactiveCtx, content: ScopeId) -> Cow<'_, str> {
    match ctx.binding_ref(content) {
        Some(Value::Str(text)) => Cow::Borrowed(text),
        Some(other) => Cow::Owned(other.to_text()),
        None => Cow::Borrowed(""),
    }
}

impl Reading {
    /// The pointer, from the corner of the letters, as they are drawn.
    fn pointer(&self) -> (f32, f32) {
        let pos = CURRENT_EVENT_POS.with(std::cell::Cell::get);
        let Drawn { at, transform, .. } = self.drawn;
        let (x, y) = local_point(Some(transform), pos);
        let scale = transform.uniform_scale();
        ((x - at[0]) * scale, (y - at[1]) * scale)
    }

    /// Runs `f` on the selection of this text, which takes the place of any
    /// other when `begin`, and without which nothing is run otherwise.
    fn with(&self, ctx: &ReactiveCtx, begin: bool, f: impl FnOnce(&mut Picked, &str) -> Outcome) {
        let text = text_of(ctx, self.content);
        let mut store = self.store.borrow_mut();
        let store = &mut *store;
        let elem = self.drawn.elem;
        let kept = store.picked.take().filter(|p| p.elem == elem);
        let mut picked = match kept {
            Some(picked) => picked,
            None if begin => {
                let mut look = self.look.borrow_mut();
                look.text.push_str(&text);
                let laid = self
                    .measurer
                    .borrow_mut()
                    .get_or_insert_with(TextMeasurer::new)
                    .lay(&look, self.drawn.wrap);
                look.text = String::new();
                Picked {
                    elem,
                    state: EditState::of_lines(),
                    laid,
                }
            }
            None => return,
        };
        picked.state.follow_text(&text);
        let outcome = f(&mut picked, &text);
        store.note(&outcome);
        store.picked = Some(picked);
    }

    fn press(&self, ctx: &ReactiveCtx) {
        let (x, y) = self.pointer();
        let extend = CURRENT_EVENT_MODS.with(std::cell::Cell::get).shift;
        let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
        self.with(ctx, true, |picked, text| {
            if let Some(whole) = picked.state.third_press(text, now) {
                return whole;
            }
            let at = picked.laid.hit(x, y).offset;
            picked.state.press_on(text, at, extend)
        });
    }

    fn drag(&self, ctx: &ReactiveCtx) {
        let (x, y) = self.pointer();
        self.with(ctx, false, |picked, text| {
            let at = picked.laid.hit(x, y).offset;
            picked.state.drag_on(text, at)
        });
    }

    fn release(&self, ctx: &ReactiveCtx) {
        self.with(ctx, false, |picked, _| {
            picked.state.dragging = false;
            Outcome::None
        });
    }

    fn double_tap(&self, ctx: &ReactiveCtx) {
        let (x, y) = self.pointer();
        let now = CURRENT_EVENT_TIME.with(std::cell::Cell::get);
        self.with(ctx, true, |picked, text| {
            let hit = picked.laid.hit(x, y);
            let under = if hit.after {
                crate::interp::edit::prev_grapheme(text, hit.offset)
            } else {
                hit.offset
            };
            picked.state.word_pressed = Some(now);
            picked.state.select_word_on(text, under)
        });
    }

    /// Shift with a key that moves extends the selection, and the shortcuts
    /// select it all and copy it.
    fn key(&self, ctx: &ReactiveCtx, key: &str) {
        let mods = CURRENT_EVENT_MODS.with(std::cell::Cell::get);
        let keys = Keymap::here();
        if !keys.reading_key(key, mods) {
            return;
        }
        self.with(ctx, true, |picked, text| {
            let Picked { state, laid, .. } = picked;
            let (x, top, height) = laid.place(state.caret);
            let middle = top + height / 2.0;
            let to = match key {
                "Home" | "ArrowUp" if keys.is_shortcut(mods) => 0,
                "End" | "ArrowDown" if keys.is_shortcut(mods) => text.len(),
                "Home" => laid.hit(f32::MIN, middle).offset,
                "End" => laid.hit(f32::MAX, middle).offset,
                "ArrowUp" => laid.hit(x, middle - height).offset,
                "ArrowDown" => laid.hit(x, middle + height).offset,
                _ => {
                    let mut clipboard = self.clipboard.borrow_mut();
                    return state.on_key_in(text, key, mods, keys, &mut **clipboard, None);
                }
            };
            state.extend_to(text, to)
        });
    }
}

impl Interpreter {
    /// Whether a `Text` can be selected in. Evaluates nothing for one that does
    /// not say.
    pub(super) fn is_selectable(&mut self, attrs: &[Attr]) -> bool {
        attrs.iter().any(|a| a.name.as_str() == "selectable")
            && self.eval_bool_prop(attrs, "selectable") == Some(true)
    }

    /// Paints what is selected in the `Text` about to be drawn as `line`, when
    /// it is the one something is selected in.
    pub(super) fn paint_picked(
        &mut self,
        attrs: &[Attr],
        line: &TextLine,
        drawn: Drawn,
        opacity: f32,
        frame: &mut RenderFrame,
    ) {
        let store = Rc::clone(&self.edit);
        let mut store = store.borrow_mut();
        let Some(picked) = store.picked.as_mut().filter(|p| p.elem == drawn.elem) else {
            return;
        };
        // The selection goes with the focus it is copied by.
        if !picked.state.dragging && !self.router.is_focused(drawn.elem) {
            store.picked = None;
            return;
        }
        picked.state.seen = self.frame_seq;
        picked.state.follow_text(&line.text);
        if !picked.laid.is_of(line, drawn.wrap) {
            picked.laid = self
                .text_measurer
                .borrow_mut()
                .get_or_insert_with(TextMeasurer::new)
                .lay(line, drawn.wrap);
        }
        if !picked.state.has_selection() {
            return;
        }
        let color = dim_alpha(self.selection_color(attrs), opacity);
        let scale = drawn.transform.uniform_scale();
        let (lo, hi) = picked.state.range();
        picked.laid.spans(lo, hi, |span| {
            let past = if span.breaks { NEWLINE_STUB } else { 0.0 };
            push_fill(
                frame,
                byard_core::BoxInstance {
                    rect: [
                        drawn.at[0] + span.x / scale,
                        drawn.at[1] + span.y / scale,
                        span.width / scale + past,
                        span.height / scale,
                    ],
                    color,
                    radii: [0.0; 4],
                    transform: drawn.transform,
                    smooth: 0.0,
                },
            );
        });
    }

    /// Registers what selects in a `Text`: it takes focus from a press, and is
    /// no stop for Tab, which would have to go through every line of a log.
    pub(super) fn register_reading(
        &mut self,
        content: ScopeId,
        look: TextLine,
        drawn: Drawn,
        hit_rect: Rect,
    ) {
        let reading = Rc::new(Reading {
            store: Rc::clone(&self.edit),
            clipboard: SharedClipboard::clone(&self.clipboard),
            measurer: Rc::clone(&self.text_measurer),
            content,
            drawn,
            look: RefCell::new(look),
        });
        let handler = |f: fn(&Reading, &ReactiveCtx)| -> Action {
            let reading = Rc::clone(&reading);
            Box::new(move |ctx, _| f(&reading, ctx))
        };
        let elem = drawn.elem;
        for (kind, f) in [
            (
                EventKind::PointerDown,
                Reading::press as fn(&Reading, &ReactiveCtx),
            ),
            (EventKind::PointerDrag, Reading::drag),
            (EventKind::PointerUp, Reading::release),
            (EventKind::DoubleTap, Reading::double_tap),
        ] {
            self.router.on(elem, hit_rect, kind, handler(f));
        }
        if self.router.is_focused(elem) {
            self.router.on_reading_key(
                elem,
                hit_rect,
                Box::new(move |ctx, payload| {
                    if let Some(Value::Str(key)) = payload {
                        reading.key(ctx, key);
                    }
                }),
            );
        }
        self.router.capture_drag(elem);
        let sink = self.focus_signal(&[]);
        self.router.focusable_by_press(elem, hit_rect, sink);
    }

    /// The colour behind selected text: the element's own `selection:`, or the
    /// theme's `primary`, fainter (RFC-0041 §6).
    pub(super) fn selection_color(&mut self, attrs: &[Attr]) -> [f32; 4] {
        self.eval_color_prop(attrs, "selection").map_or_else(
            || {
                let c = super::intrinsics::color_to_rgba(self.theme.primary(), false);
                [c[0], c[1], c[2], c[3] * super::text_field::SELECTION_ALPHA]
            },
            super::intrinsics::color_rgba_auto,
        )
    }
}
