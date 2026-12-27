//! The `TextField` widget in the paint walk (RFC-0040, RFC-0041).
//!
//! `interp::edit` is the model and `eval::editing` the handlers; this is the
//! widget itself: its box, the value or the placeholder, the selection and
//! the caret while it has focus, and the handlers it registers. Also the IME
//! composition (the preedit drawn at the owning field's caret, never part of
//! its value) and the routing of the platform's composition events.

use super::{Interpreter, editing};
use byard_core::controls;
use byard_core::frame::TextAlign;

use crate::interp::edit::Multi;
use crate::interp::env::Value;
use crate::parser::ast::{Attr, AttrKind};

/// An IME composition (RFC-0040 §1): the preedit, drawn at the caret of the
/// field that owns it, and never part of that field's value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Composition {
    /// The element the composition belongs to. Kept after focus leaves it,
    /// with the preedit cleared, so a platform that commits on blur still
    /// commits into the right field (§6).
    owner: u32,
    /// The text being composed; empty once cleared.
    text: String,
    /// The IME's cursor inside `text`, as a byte range; `None` hides it.
    cursor: Option<(usize, usize)>,
}

impl Composition {
    pub(super) const fn owner(&self) -> u32 {
        self.owner
    }

    pub(super) const fn set_owner(&mut self, owner: u32) {
        self.owner = owner;
    }

    /// The text being composed; empty once cleared.
    #[cfg(feature = "code-editor")]
    pub(super) fn text(&self) -> &str {
        &self.text
    }
}

/// How many lines a `TextField` is (RFC-0064).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FieldLines {
    /// One line: the field it always was.
    Single,
    /// `lines: n`: always `n` lines high.
    Fixed(u32),
    /// `min_lines`/`max_lines`: as tall as its content, between the two.
    Range {
        /// The fewest lines.
        min: u32,
        /// The most lines, `None` for no limit.
        max: Option<u32>,
    },
}

impl Interpreter {
    /// The line count a field's attributes ask for. A field that writes none of
    /// the three is `Single` without evaluating anything. `lines: 1` and
    /// `max_lines: 1` are `Single` too, so a component can forward a default.
    pub(super) fn field_lines(&mut self, attrs: &[Attr]) -> FieldLines {
        if !attrs.iter().any(|a| {
            matches!(a.kind, AttrKind::Prop { .. })
                && matches!(a.name.as_str(), "lines" | "min_lines" | "max_lines")
        }) {
            return FieldLines::Single;
        }
        let count = |this: &mut Self, name: &str| {
            this.eval_int_prop(attrs, name)
                .map(|n| u32::try_from(n.max(1)).unwrap_or(u32::MAX))
        };
        if let Some(n) = count(self, "lines") {
            return if n > 1 {
                FieldLines::Fixed(n)
            } else {
                FieldLines::Single
            };
        }
        let min = count(self, "min_lines");
        let max = count(self, "max_lines");
        if min.unwrap_or(1) > 1 || max.is_some_and(|m| m > 1) {
            let min = min.unwrap_or(1);
            FieldLines::Range {
                min,
                max: max.map(|m| m.max(min)),
            }
        } else {
            FieldLines::Single
        }
    }

    /// Draws a field of several lines (RFC-0064), and says where they are for
    /// its handlers. `elem` is the field when it is not the one being edited,
    /// which keeps where the wheel scrolled it to.
    fn paint_long_field(
        &mut self,
        frame: &mut byard_core::frame::RenderFrame,
        spot: &controls::Spot,
        field: &controls::Field<'_>,
        [top, bottom]: [f32; 2],
        editing: Option<u32>,
        elem: Option<u32>,
    ) -> editing::MultiGeom {
        let font = field.font;
        let line_h = byard_core::text::TypeSpacing::default().line_px(font.size);
        let [x, y, w, h] = spot.rect;
        let width = (w - field.pad * 2.0).max(1.0);
        let geom = editing::MultiGeom {
            text_y: y + top,
            line_h,
            view_h: (h - top - bottom).max(line_h),
        };
        let measurer = std::rc::Rc::clone(&self.text_measurer);
        let mut lines_of = |text: &str| {
            measurer
                .borrow_mut()
                .get_or_insert_with(byard_core::text::TextMeasurer::new)
                .wrap_lines(text, font.size, width, font.face, font.family.as_deref())
        };
        let mut within = Multi {
            font,
            width,
            line_h,
            view_h: geom.view_h,
            lines_of: &mut lines_of,
            measure: &mut |text| self.measure_in(text, font),
        };
        let mut store = self.edit.borrow_mut();
        let mut scrolled = 0.0;
        if let Some(elem) = elem.filter(|_| editing.is_none() && !store.is_empty()) {
            store.touch(elem, self.frame_seq);
            scrolled = store.get(elem).map_or(0.0, |state| state.scroll_y);
        }
        let state = editing.map(|elem| {
            let state = store.state(elem);
            state.seen = self.frame_seq;
            state
        });
        let text = [x + field.pad, geom.text_y];
        controls::long_field(frame, spot, field, text, scrolled, state, &mut within);
        geom
    }

    /// `size:` first, then the `typo:` token's size, as a `Text` does.
    pub(super) fn field_font_size(&mut self, attrs: &[Attr]) -> f32 {
        let typo_size = self.eval_typo_size(attrs);
        self.eval_px_prop(attrs, "size")
            .or(typo_size.map(|size| size as f32))
            .unwrap_or(16.0)
    }

    /// The height of one line of a field's text: 1.2 times its size, as a
    /// `Text`'s.
    pub(super) fn field_line_height(&mut self, attrs: &[Attr]) -> f32 {
        self.field_font_size(attrs) * 1.2
    }

    /// A multiline field's padding: `(left and right, top, bottom)`. What it
    /// writes (`p`, `pl`, `pt`, `pb`), else 10 across and 8 above and below.
    /// Layout and paint both ask, so the box and the text agree.
    pub(super) fn field_pads(&mut self, attrs: &[Attr]) -> (f32, f32, f32) {
        let writes = |names: &[&str]| attrs.iter().any(|a| names.contains(&a.name.as_str()));
        let any = writes(&[
            "p",
            "padding",
            "pl",
            "padding_left",
            "padding-left",
            "pt",
            "padding_top",
            "padding-top",
            "pb",
            "padding_bottom",
            "padding-bottom",
        ]);
        let style = any.then(|| self.eval_container_style("Box", attrs).padding);
        let x = if writes(&["p", "padding", "pl", "padding_left", "padding-left"]) {
            style.map_or(controls::PAD, |p| p.left)
        } else {
            controls::PAD
        };
        let top = if writes(&["p", "padding", "pt", "padding_top", "padding-top"]) {
            style.map_or(controls::PAD_Y, |p| p.top)
        } else {
            controls::PAD_Y
        };
        let bottom = if writes(&["p", "padding", "pb", "padding_bottom", "padding-bottom"]) {
            style.map_or(controls::PAD_Y, |p| p.bottom)
        } else {
            controls::PAD_Y
        };
        (x, top, bottom)
    }

    /// Renders a `TextField` widget: background box + text/placeholder, and,
    /// while it has focus, the selection and the caret (RFC-0041 §6). Registers
    /// the handlers that edit it.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_text_field(
        &mut self,
        bound_sig: Option<super::env::SignalId>,
        attrs: &[Attr],
        rect: crate::interp::intrinsics::Rect,
        hit_rect: crate::interp::intrinsics::Rect,
        bounds: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
        transform: byard_core::frame::Transform,
        opacity: f32,
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        use super::events::EventKind as Kind;
        let placeholder = self.eval_str_prop(attrs, "placeholder").unwrap_or_default();
        let cur_text = bound_sig
            .map(|s| match self.ctx.peek_signal(s) {
                Value::Str(t) => t,
                _ => String::new(),
            })
            .unwrap_or_default();

        let is_focused = elem_idx.is_some_and(|i| self.router.is_focused(i));
        // RFC-0041: the field being edited, if it is the focused one and is
        // bound to a `var` there is something to edit in.
        let editing = elem_idx.filter(|_| is_focused && bound_sig.is_some());
        // RFC-0040: the preedit this field owns, drawn at the caret and never
        // part of the value.
        let preedit = self
            .composition
            .as_ref()
            .filter(|c| is_focused && elem_idx == Some(c.owner) && !c.text.is_empty())
            .map(|c| (c.text.clone(), c.cursor));

        let (display_text, is_placeholder) = if cur_text.is_empty() && preedit.is_none() {
            (placeholder, true)
        } else {
            (cur_text, false)
        };
        // What the caret and the selection index into: the value, which is
        // empty while a placeholder is showing in its place.
        let value: &str = if is_placeholder { "" } else { &display_text };

        // The field's own `color:` for what is typed, and the same colour
        // fainter for the placeholder. Unwritten, it is the theme's, as a
        // `Text`'s is.
        let value_rgba = super::intrinsics::color_rgba_auto(
            self.eval_color_prop(attrs, "color")
                .unwrap_or(self.theme.on_surface()),
        );
        let mut text_rgba = value_rgba;
        if is_placeholder {
            if let Some(own) = self.eval_color_prop(attrs, "placeholder_color") {
                text_rgba = super::intrinsics::color_rgba_auto(own);
            } else {
                text_rgba[3] *= controls::PLACEHOLDER_ALPHA;
            }
        }
        // `size:` first, then the `typo:` token's size, as a `Text` does.
        let typo_size = self.eval_typo_size(attrs);
        let font_size = self
            .eval_int_prop(attrs, "size")
            .or(typo_size)
            .unwrap_or(16) as f32;

        // Focus underline (Material-style): a thin accent bar along the bottom
        // edge when the field holds focus. `indicator: none` leaves it out, for
        // a design that draws its own.
        let indicator = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == "indicator" => Self::enum_token(value),
            _ => None,
        });
        let spot = controls::Spot {
            rect: [rect.x, rect.y, rect.w, rect.h],
            transform,
            opacity,
        };
        if is_focused && indicator != Some("none") {
            let accent = super::intrinsics::color_to_rgba(self.theme.primary(), false);
            controls::indicator(frame, &spot, accent);
        }

        // The text starts at the field's left padding when it writes one.
        let pads = attrs.iter().any(|a| {
            matches!(
                a.name.as_str(),
                "p" | "padding" | "pl" | "padding_left" | "padding-left"
            )
        });
        let pad_x = if pads {
            self.eval_container_style("Box", attrs).padding.left
        } else {
            controls::PAD
        };
        let text_x = rect.x + pad_x;
        // The content box the text lives in; a longer text scrolls inside it.
        let view_w = (rect.w - pad_x * 2.0).max(1.0);
        // The field's own type properties, which it accepts from the
        // intrinsic catalogue and, until now, ignored: a field set in a
        // declared family rendered in the system font, which is the shape of
        // defect this whole change exists to remove.
        let face = self.field_face(attrs);
        let family = self.resolve_family(attrs);
        let variations = self.resolve_variations(attrs);
        let font = super::edit::FieldFont {
            size: font_size,
            face,
            family: family.clone(),
        };

        // The blink (RFC-0041 §6): one timer wake per phase, started by the
        // first frame that draws the caret and stopped when it stops being
        // drawn.
        if let Some(idx) = editing {
            self.start_blink(idx);
        }
        // RFC-0064: a field of several lines has a padding above and below.
        let multiline = self.field_lines(attrs) != FieldLines::Single;
        let (pad, pad_y) = if multiline {
            let (x, top, bottom) = self.field_pads(attrs);
            (x, [top, bottom])
        } else {
            (pad_x, [0.0; 2])
        };
        // The selection is the theme's `primary` at 30 %, or the field's
        // own `selection:` colour.
        let selection = editing.map_or([0.0; 4], |_| {
            self.eval_color_prop(attrs, "selection").map_or_else(
                || {
                    let c = super::intrinsics::color_to_rgba(self.theme.primary(), false);
                    [c[0], c[1], c[2], c[3] * controls::SELECTION_ALPHA]
                },
                super::intrinsics::color_rgba_auto,
            )
        });
        let field = controls::Field {
            value,
            placeholder: if is_placeholder { &display_text } else { "" },
            preedit: preedit.as_ref().map(|(text, cursor)| controls::Preedit {
                text,
                cursor: *cursor,
            }),
            font: &font,
            variations,
            ink: value_rgba,
            hint: text_rgba,
            selection,
            pad,
            align: match Self::enum_prop(attrs, "text_align") {
                Some("center") => TextAlign::Center,
                Some("end") => TextAlign::End,
                _ => TextAlign::Start,
            },
            focused: is_focused,
            caret: self.caret_shown(),
        };
        let multi_geom = multiline
            .then(|| self.paint_long_field(frame, &spot, &field, pad_y, editing, elem_idx));
        let align_dx = if multi_geom.is_none() {
            let store = std::rc::Rc::clone(&self.edit);
            let mut store = store.borrow_mut();
            let seq = self.frame_seq;
            // A field that is not focused keeps its state while it is on
            // screen and loses it with its element (RFC-0041 §1).
            if let Some(idx) = elem_idx.filter(|_| editing.is_none() && !store.is_empty()) {
                store.touch(idx, seq);
            }
            let state = editing.map(|idx| {
                let state = store.state(idx);
                state.seen = seq;
                state
            });
            let mut measure = |t: &str| self.measure_in(t, &font);
            controls::field(frame, &spot, &field, state, &mut measure)
        } else {
            0.0
        };

        // The field's own events. The router runs one handler per event kind
        // on the focused element, the last one registered, so the handlers
        // written on the field are registered first (pointer events, focus,
        // blur, key_up reach them as on any element) and the ones that share
        // a kind with the field's own editing are folded into it below.
        self.register_event_attrs(attrs, hit_rect, bounds, elem_idx);
        let on_edit = self.field_actions(attrs, bounds, &["input", "change"]);
        let on_typed = self.field_actions(attrs, bounds, &["text_input"]);
        let on_key = self.field_actions(attrs, bounds, &["key_down"]);
        // With no `key_down` of its own, the field claims only its editing
        // keys, so every other chord still reaches a shortcut (RFC-0071 §2).
        let only_editing = on_key.is_empty();
        let on_submit = self.field_actions(attrs, bounds, &["submit"]);

        // Handlers: typing and the keys edit the value at the caret, the
        // pointer places it and selects (RFC-0041).
        if let (Some(sig), Some(idx)) = (bound_sig, elem_idx) {
            let handle = self.field_handle(
                sig,
                idx,
                editing::FieldGeom {
                    font,
                    text_x: text_x + align_dx,
                    view_w,
                    frame: self.router.current_frame(),
                    scrolled: (bounds.x - rect.x, bounds.y - rect.y),
                    multi: multi_geom,
                },
            );
            // `input` and `change` see the value already written.
            let edited = self.field_actions(attrs, bounds, &["input", "change"]);
            let events = [
                (Kind::TextInput, handle.clone().text_input(on_typed, edited)),
                (
                    Kind::KeyDown,
                    handle.clone().key_down(on_key, on_edit, on_submit),
                ),
                (
                    Kind::PointerDown,
                    handle.clone().pointer_down(self.field_actions(
                        attrs,
                        bounds,
                        &["pointer_down"],
                    )),
                ),
                (Kind::PointerDrag, handle.clone().pointer_drag()),
                (
                    Kind::PointerUp,
                    handle
                        .clone()
                        .pointer_up(self.field_actions(attrs, bounds, &["pointer_up"])),
                ),
                (
                    Kind::DoubleTap,
                    handle
                        .clone()
                        .double_tap(self.field_actions(attrs, bounds, &["double_tap"])),
                ),
            ];
            for (kind, action) in events {
                if kind == Kind::KeyDown && only_editing {
                    if multiline {
                        self.router.on_text_key(idx, hit_rect, action);
                    } else {
                        self.router.on_single_line_key(idx, hit_rect, action);
                    }
                } else {
                    self.router.on(idx, hit_rect, kind, action);
                }
            }
            // RFC-0064: a multiline field scrolls with the wheel and a
            // trackpad, ahead of what is around it; `dispatch_events` asks it.
            if multi_geom.is_some() {
                let turns = super::scroll::WheelTurns::Field(handle);
                self.note_wheel(self.hit_area(hit_rect), turns);
            }
            // A selection that starts in the field goes on past its edge.
            self.router.capture_drag(idx);

            // Change event: write-back from platform (E1).
            self.router.on(
                idx,
                hit_rect,
                super::events::EventKind::Change,
                super::events::write_back_action(sig),
            );

            // Register as focusable so Tab and click steal focus.
            // TextField uses its own focused-var if provided via `focused:` attr;
            // otherwise the shared sink the registry needs a signal for.
            let fsig = self.focus_signal(attrs);
            self.router.focusable(idx, hit_rect, fsig);
            // A field shows its focus however it was reached (RFC-0052 §4).
            self.router.text_entry(idx);
        }
    }

    /// The signal a focusable registers with: its own `focused:` `var` when it
    /// binds one, else the one shared by every focusable that does not (see
    /// `focus_sink`).
    pub(super) fn focus_signal(&mut self, attrs: &[Attr]) -> super::env::SignalId {
        if let Some(sig) = self.resolve_focused_sig(attrs) {
            return sig;
        }
        if let Some(sig) = self.focus_sink {
            return sig;
        }
        let sig = self.ctx.create_signal(Value::Bool(false));
        self.focus_sink = Some(sig);
        sig
    }

    /// Resolves the `focused:` attribute to a `SignalId`, if present.
    pub(super) fn resolve_focused_sig(&self, attrs: &[Attr]) -> Option<super::env::SignalId> {
        use crate::parser::ast::Expr;
        for attr in attrs {
            if attr.name.as_str() == "focused" {
                if let AttrKind::Prop {
                    value: Expr::Ident(name, _),
                } = &attr.kind
                {
                    if let Some(Value::Signal(sig)) = self.env.lookup(name) {
                        return Some(*sig);
                    }
                }
            }
        }
        None
    }

    /// Applies this tick's IME events to the composition, and marks them, and
    /// any editing key the IME owns, as consumed (RFC-0040 §3, §6).
    ///
    /// - A preedit belongs to the focused field and replaces the last one; an
    ///   empty preedit clears the text but keeps the owner, because winit
    ///   sends one right before every commit.
    /// - A commit goes to the owner, which is not always the focused field,
    ///   through the same `TextInput` handler typing uses: committed text and
    ///   typed text are the same thing once they reach the field.
    /// - The IME turning off ends the composition, with nothing committed.
    /// - Backspace, Delete, Enter and the keys that move the caret are the
    ///   IME's while a preedit is showing, so they never also edit the
    ///   committed value or move the caret out from under the preedit.
    pub(super) fn apply_composition(
        &mut self,
        events: &[byard_core::InputEvent],
        consumed: &mut [bool],
    ) {
        use byard_core::platform::{EventKind as CoreKind, InputPayload};
        for (i, ev) in events.iter().enumerate() {
            // A native view with focus took this one (RFC-0069 §10c), so the
            // text field's composition must not also act on it.
            if consumed[i] {
                continue;
            }
            match ev.kind {
                CoreKind::Composition => {
                    consumed[i] = true;
                    let Some(InputPayload::Preedit { text, cursor }) = &ev.payload else {
                        continue;
                    };
                    if text.is_empty() {
                        if let Some(c) = self.composition.as_mut() {
                            c.text.clear();
                            c.cursor = None;
                        }
                    } else if let Some(owner) = self.router.focused() {
                        self.composition = Some(Composition {
                            owner,
                            text: text.clone(),
                            cursor: *cursor,
                        });
                    }
                }
                CoreKind::CompositionCommit => {
                    consumed[i] = true;
                    let target = self
                        .composition
                        .take()
                        .map(|c| c.owner)
                        .or_else(|| self.router.focused());
                    if let (Some(target), Some(InputPayload::Key(text))) = (target, &ev.payload) {
                        // No key is down for a commit: it must not inherit the
                        // modifiers of the last one (RFC-0041 §1).
                        Self::clear_event_context(ev.time_ms);
                        self.router.fire_event(
                            &mut self.ctx,
                            target,
                            super::events::EventKind::TextInput,
                            Some(&Value::Str(text.clone())),
                        );
                    }
                }
                CoreKind::CompositionEnd => {
                    consumed[i] = true;
                    self.composition = None;
                }
                CoreKind::KeyDown | CoreKind::KeyUp if self.composing() => {
                    if let Some(InputPayload::Key(key)) = &ev.payload {
                        if matches!(
                            key.as_str(),
                            "Backspace"
                                | "Delete"
                                | "Enter"
                                | "ArrowLeft"
                                | "ArrowUp"
                                | "ArrowDown"
                                | "ArrowRight"
                                | "Home"
                                | "End"
                        ) {
                            consumed[i] = true;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether a preedit is showing in the focused field.
    fn composing(&self) -> bool {
        self.composition
            .as_ref()
            .is_some_and(|c| !c.text.is_empty() && self.router.is_focused(c.owner))
    }

    /// The text of the pending preedit, if any. Test-facing: what the IME has
    /// composed and not yet committed.
    #[must_use]
    pub fn composition_text(&self) -> Option<&str> {
        self.composition
            .as_ref()
            .map(|c| c.text.as_str())
            .filter(|t| !t.is_empty())
    }

    /// Discards the preedit of a field that has lost focus (RFC-0040 §6).
    ///
    /// The engine never commits it: it does not know the IME's conversion
    /// state, and a platform that commits on blur would then insert the text
    /// twice. The owner is kept so that platform's commit still lands in the
    /// field the text was typed into.
    pub(super) fn drop_unfocused_preedit(&mut self) {
        if let Some(c) = self.composition.as_mut() {
            if !self.router.is_focused(c.owner) {
                c.text.clear();
                c.cursor = None;
            }
        }
    }
}
