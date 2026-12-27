//! The text fields of a native view: what a key, a press and the wheel do in one.

use std::cell::RefCell;

use byard_core::edit::{EditState, FieldFont, Keymap, Multi, Outcome};
use byard_core::text::{TextMeasurer, TypeSpacing};
use byard_core::{InputEvent, KeyModifiers};

use super::area::Target;
use super::paint::measure;
use super::touch::{Item, Use};
use super::{Input, Runtime, View};

/// Where the text of a field of several lines is, and how much of it shows
/// (RFC-0064).
#[derive(Clone, Copy)]
pub(super) struct Page {
    /// Where its first line begins, before any scrolling.
    pub text: [f32; 2],
    width: f32,
    line_h: f32,
    height: f32,
}

impl Page {
    /// That of a field in `rect` whose text is `tall`. The space at its left
    /// is kept at its right too.
    pub fn of(rect: [f32; 4], [top, _, bottom, left]: [f32; 4], tall: f32) -> Self {
        let [x, y, w, h] = rect;
        let line_h = TypeSpacing::default().line_px(tall);
        Self {
            text: [x + left, y + top],
            width: (w - left * 2.0).max(1.0),
            line_h,
            height: (h - top - bottom).max(line_h),
        }
    }

    /// Runs `with` with what works out where the lines of a text break.
    pub fn read<R>(
        self,
        measurer: &mut Option<TextMeasurer>,
        font: &FieldFont,
        with: impl FnOnce(&mut Multi<'_>) -> R,
    ) -> R {
        let measurer = RefCell::new(measurer);
        with(&mut Multi {
            font,
            width: self.width,
            line_h: self.line_h,
            view_h: self.height,
            lines_of: &mut |text| self.lines(&mut measurer.borrow_mut(), font, text),
            measure: &mut |text| measure(&mut measurer.borrow_mut(), font, text),
        })
    }

    /// The lines of `text`, as ranges of its bytes.
    pub fn lines(
        self,
        measurer: &mut Option<TextMeasurer>,
        font: &FieldFont,
        text: &str,
    ) -> Vec<(usize, usize)> {
        let measurer = measurer.get_or_insert_with(TextMeasurer::new);
        let family = font.family.as_deref();
        measurer.wrap_lines(text, font.size, self.width, font.face, family)
    }
}

/// What the program put in a field, and how it is set.
struct Held<'a> {
    value: &'a str,
    font: &'a FieldFont,
    /// Where its lines are, when it has several.
    page: Option<Page>,
    /// Where its text begins in the window, when it has one.
    left: f32,
}

impl Item {
    fn held(&self) -> Option<Held<'_>> {
        let Use::TextField {
            value,
            font,
            padding,
            multi,
        } = &self.kind
        else {
            return None;
        };
        Some(Held {
            value,
            font,
            page: multi.then(|| Page::of(self.rect, *padding, font.size)),
            left: self.rect[0] + padding[3],
        })
    }
}

impl<V: View> Runtime<V> {
    /// Edits what the item `at` holds, with the state of its caret, and tells the
    /// program of a new value. Says whether anything came of it.
    fn edit_field(
        &mut self,
        at: usize,
        edit: impl FnOnce(
            &mut EditState,
            &Held<'_>,
            &mut Option<TextMeasurer>,
            &mut dyn byard_core::Clipboard,
        ) -> Outcome,
    ) -> bool {
        let item = &self.items[at];
        let Target::Control(control) = item.target else {
            return false;
        };
        let (Some(held), Ok(elem), true) = (item.held(), u32::try_from(control), item.enabled)
        else {
            return false;
        };
        let state = self.edit.state(elem);
        state.multiline = held.page.is_some();
        state.sync(held.value);
        let out = edit(state, &held, &mut self.scene.measurer, &mut *self.clipboard);
        self.edit.note(&out);
        match out {
            Outcome::None => return false,
            Outcome::Moved => self.dirty = true,
            Outcome::Value(value) => self.send_input(Input::Text {
                control,
                value: &value,
            }),
        }
        true
    }

    pub(super) fn field_insert(&mut self, control: usize, text: &str, time_ms: u64) {
        if let Some(at) = self.find(Target::Control(control)) {
            self.edit_field(at, |state, held, _, _| {
                state.insert(held.value, text, time_ms)
            });
        }
    }

    pub(super) fn field_key(&mut self, control: usize, key: &str, mods: KeyModifiers) {
        let Some(at) = self.find(Target::Control(control)) else {
            return;
        };
        let item = &self.items[at];
        // Enter is a line break in a field of several, and with the shortcut
        // modifier what it is in one of a line.
        let several = matches!(item.kind, Use::TextField { multi: true, .. });
        if key == "Enter" && several == Keymap::here().is_shortcut(mods) {
            if item.enabled {
                self.send_input(Input::Submit { control });
            }
            return;
        }
        let keys = Keymap::here();
        self.edit_field(at, |state, held, measurer, clipboard| match held.page {
            Some(page) => page.read(measurer, held.font, |within| {
                state.on_key_in(held.value, key, mods, keys, clipboard, Some(within))
            }),
            None => state.on_key_in(held.value, key, mods, keys, clipboard, None),
        });
    }

    /// Selects the word that is pressed twice, in a field.
    pub(super) fn select_word(&mut self, event: &InputEvent) {
        let Some(at) = self.press_owner(event.pos) else {
            return;
        };
        let (x, y) = self.items[at].local(event.pos);
        self.edit_field(at, |state, held, measurer, _| {
            state.word_pressed = Some(event.time_ms);
            if let Some(page) = held.page {
                let (x, y) = (x - page.text[0], y - page.text[1] + state.scroll_y);
                page.read(measurer, held.font, |within| {
                    state.select_word_at(held.value, x, y, within)
                })
            } else {
                let x = x - held.left + state.scroll;
                let mut width = |text: &str| measure(measurer, held.font, text);
                state.select_word(held.value, held.font, x, &mut width)
            }
        });
    }

    /// Puts the caret of the field at `at` where it is pressed. The third press in
    /// a row selects the whole of it, or the paragraph.
    pub(super) fn press_field(&mut self, at: usize, event: &InputEvent) {
        let (x, y) = self.items[at].local(event.pos);
        let extends = event.mods.shift;
        self.edit_field(at, |state, held, measurer, _| {
            if let Some(whole) = state.third_press(held.value, event.time_ms) {
                return whole;
            }
            if let Some(page) = held.page {
                let (x, y) = (x - page.text[0], y - page.text[1] + state.scroll_y);
                page.read(measurer, held.font, |within| {
                    state.press_at(held.value, x, y, extends, within)
                })
            } else {
                let x = x - held.left + state.scroll;
                let mut width = |text: &str| measure(measurer, held.font, text);
                state.press(held.value, held.font, x, extends, &mut width)
            }
        });
    }

    /// Selects as far as the pointer, which is at `to`.
    pub(super) fn drag_field(&mut self, control: usize, to: (f32, f32)) {
        let Some(at) = self.find(Target::Control(control)) else {
            return;
        };
        let (x, y) = self.items[at].local(to);
        self.edit_field(at, |state, held, measurer, _| {
            if let Some(page) = held.page {
                let (x, y) = (x - page.text[0], y - page.text[1] + state.scroll_y);
                page.read(measurer, held.font, |within| {
                    state.drag_at(held.value, x, y, within)
                })
            } else {
                let x = x - held.left + state.scroll;
                let mut width = |text: &str| measure(measurer, held.font, text);
                state.drag(held.value, held.font, x, None, &mut width)
            }
        });
    }

    /// Scrolls the text of the field at `pos` by `dy`, when it has several lines
    /// and can still go that way. Says whether it did.
    pub(super) fn wheel_field(&mut self, pos: (f32, f32), dy: f32) -> bool {
        let over = self.items.iter().skip(self.layers.floor).rev();
        let several = |item: &Item| matches!(item.kind, Use::TextField { multi: true, .. });
        let mut over = over.filter(|item| several(item) && item.takes(pos));
        let Some((item, Target::Control(control))) = over.next().map(|item| (item, item.target))
        else {
            return false;
        };
        let (Some(held), Ok(elem)) = (item.held(), u32::try_from(control)) else {
            return false;
        };
        let Some(page) = held.page else {
            return false;
        };
        let state = self.edit.state(elem);
        state.multiline = true;
        state.sync(held.value);
        let before = state.scroll_y;
        page.read(&mut self.scene.measurer, held.font, |within| {
            state.scroll_by_y(-dy, held.value, within);
        });
        let moved = (state.scroll_y - before).abs() > f32::EPSILON;
        self.dirty |= moved;
        moved
    }
}
