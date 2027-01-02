//! The `TextField` widget in the paint walk (RFC-0040, RFC-0041).
//!
//! `interp::edit` is the model and `eval::editing` the handlers; this is the
//! widget itself: its box, the value or the placeholder, the selection and
//! the caret while it has focus, and the handlers it registers. Also the IME
//! composition (the preedit drawn at the owning field's caret, never part of
//! its value) and the routing of the platform's composition events.

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation;

use super::paint::{dim_alpha, push_fill};
use super::{Interpreter, editing};
use byard_core::edit::floor_char_boundary;
use byard_core::text::TypeSpacing;

use crate::interp::edit::{FieldFont, Multi, TextUnit, line_of};
use crate::interp::env::Value;
use crate::parser::ast::{Attr, AttrKind, Expr};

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

/// How far a `TextField`'s text sits from its left edge when the field writes
/// no padding.
const FIELD_PAD_X: f32 = 10.0;

/// A placeholder with no `placeholder_color:` is drawn in the field's `color:` at
/// this share of its alpha.
const PLACEHOLDER_ALPHA: f32 = 0.55;

/// Where the caret's left edge sits relative to the boundary it is at, in
/// logical pixels. A little left of it, so a caret between two letters is in
/// the gap and not on the left side of the second one (RFC-0041 §6).
const CARET_DX: f32 = -0.5;

/// A selection is painted in the theme's `primary` at this share of its alpha
/// when the field writes no `selection:` colour (RFC-0041 §6).
pub(super) const SELECTION_ALPHA: f32 = 0.3;

/// What a secret is drawn as, as many as a field shows without allocating.
const DOTS: &str = "••••••••••••••••••••••••••••••••••••••••••••••••••••••••••••••••";

/// A dot for each character of `text`, which is a secret.
pub(super) fn dots_for(text: &str) -> Cow<'static, str> {
    let bytes = text.graphemes(true).count() * '•'.len_utf8();
    match DOTS.get(..bytes) {
        Some(dots) => Cow::Borrowed(dots),
        None => Cow::Owned("•".repeat(bytes / '•'.len_utf8())),
    }
}

/// What is drawn for `text`: itself, or dots for a secret.
fn drawn(text: &str, secret: bool) -> Cow<'_, str> {
    if secret {
        dots_for(text)
    } else {
        Cow::Borrowed(text)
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

/// A selected line break is drawn as this much selection past the end of its
/// line, so an empty line in a selection is not a gap in it.
pub(super) const NEWLINE_STUB: f32 = 5.0;

/// The part of each line in `lo..hi`, as `(line, x0, x1)` from the line's start.
fn spans_in(
    text: &str,
    lines: &[(usize, usize)],
    lo: usize,
    hi: usize,
    measure: &mut dyn FnMut(&str) -> f32,
) -> Vec<(usize, f32, f32)> {
    let mut out = Vec::new();
    for (i, &(start, end)) in lines.iter().enumerate() {
        let (from, to) = (lo.max(start), hi.min(end));
        if to > from {
            out.push((i, measure(&text[start..from]), measure(&text[start..to])));
        }
    }
    out
}

/// What a multiline field is painted from (RFC-0064).
pub(super) struct MultiPaint<'a> {
    pub attrs: &'a [Attr],
    pub rect: crate::interp::intrinsics::Rect,
    /// What is drawn: the value, or the placeholder in its place.
    pub display_text: &'a str,
    /// What the caret indexes into: the value, empty under a placeholder.
    pub value: &'a str,
    pub editing: Option<u32>,
    pub places: Option<editing::PlacesNow>,
    pub elem_idx: Option<u32>,
    pub is_focused: bool,
    pub preedit: Option<(String, Option<(usize, usize)>)>,
    pub text_rgba: [f32; 4],
    pub value_rgba: [f32; 4],
    pub font: &'a FieldFont,
    pub variations: Option<byard_core::frame::Variations>,
    pub transform: byard_core::frame::Transform,
    pub opacity: f32,
    /// `(left and right, top, bottom)`.
    pub pad: (f32, f32, f32),
}

/// A multiline field's padding above and below its text when it writes none.
const FIELD_PAD_Y: f32 = 8.0;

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
        if self.is_secret(attrs) {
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

    /// Whether a field's value is a secret, drawn as dots (`secret: true`).
    pub(super) fn is_secret(&mut self, attrs: &[Attr]) -> bool {
        self.eval_bool_prop(attrs, "secret") == Some(true)
    }

    /// Where the program keeps a field's caret: the `caret:` it writes, one
    /// place for a caret, or two for what is selected and the caret at its end.
    fn caret_places(&mut self, attrs: &[Attr]) -> Option<editing::CaretPlaces> {
        let value = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == "caret" => Some(value),
            _ => None,
        })?;
        let (from, to) = match value {
            Expr::Tuple(ends, _) => match ends.as_slice() {
                [from, to] => (
                    Some(self.caret_end(&from.value)?),
                    self.caret_end(&to.value)?,
                ),
                _ => return None,
            },
            at => (None, self.caret_end(at)?),
        };
        let unit = if self.counts_graphemes(value.span()) {
            TextUnit::Grapheme
        } else {
            TextUnit::Char
        };
        Some(editing::CaretPlaces { from, to, unit })
    }

    /// The `var` an end of `caret:` is, or the value it has.
    fn caret_end(&mut self, value: &Expr) -> Option<editing::CaretEnd> {
        if let Some(sig) = self.bound_signal(value) {
            return Some(editing::CaretEnd::Var(sig));
        }
        match self.eval_pure(value) {
            Value::Int(place) => Some(editing::CaretEnd::At(place)),
            _ => None,
        }
    }

    /// Paints a multiline field's text, selection and caret (RFC-0064), and
    /// says where its lines are for the handlers.
    ///
    /// The text is one wrapped run at the content width, moved up by the
    /// scroll and clipped to the content box. The caret and the selection come
    /// from the same wrapped lines the editing model uses, which the shared
    /// measurer works out by shaping the value as the run is shaped.
    #[allow(clippy::too_many_lines)]
    pub(super) fn paint_multiline(
        &mut self,
        paint: &MultiPaint<'_>,
        frame: &mut byard_core::frame::RenderFrame,
    ) -> editing::MultiGeom {
        let font = paint.font;
        let (pad_x, pad_top, pad_bottom) = paint.pad;
        let line_h = font.size * 1.2;
        let text_x = paint.rect.x + pad_x;
        let text_top = paint.rect.y + pad_top;
        let view_w = (paint.rect.w - pad_x * 2.0).max(1.0);
        let view_h = (paint.rect.h - pad_top - pad_bottom).max(line_h);
        let geom = editing::MultiGeom {
            text_y: text_top,
            line_h,
            view_h,
        };

        // Where the caret and the selection are, in lines and pixels.
        let mut caret: Option<(usize, f32)> = None;
        // Where a screen reader moved it, for the program to know.
        let mut led = None;
        // `(line, x0, x1)` per selected line.
        let mut selection: Vec<(usize, f32, f32)> = Vec::new();
        let mut scroll_y = 0.0_f32;
        // The text with an input method's preedit in it, at the caret, so the
        // text after the caret wraps and moves out of its way (RFC-0040 §1).
        let mut composed: Option<String> = None;
        // `(line, x0, x1, thickness)` of the preedit's underlines.
        let mut marks: Vec<(usize, f32, f32, f32)> = Vec::new();
        if let Some(idx) = paint.editing {
            let store = std::rc::Rc::clone(&self.edit);
            let measurer = std::rc::Rc::clone(&self.text_measurer);
            let seq = self.frame_seq;
            let mut measure = |t: &str| self.measure_in(t, font);
            let mut lines_of = |t: &str| {
                measurer
                    .borrow_mut()
                    .get_or_insert_with(byard_core::text::TextMeasurer::new)
                    .wrap_lines(t, font.size, view_w, font.face, font.family.as_deref())
            };
            let mut ctx = Multi {
                font,
                width: view_w,
                line_h,
                view_h,
                lines_of: &mut lines_of,
                measure: &mut measure,
            };
            let mut store = store.borrow_mut();
            let state = store.state(idx);
            state.multiline = true;
            let asked = state.sync_and_select(paint.value);
            if let Some(places) = paint.places {
                led = places.meet(state, paint.value, asked);
            }
            state.seen = seq;
            let (lines, line, along, value_len) = if let Some((ptext, cursor)) = &paint.preedit {
                let at = state.caret.min(paint.value.len());
                let text = format!("{}{}{}", &paint.value[..at], ptext, &paint.value[at..]);
                let lines = (ctx.lines_of)(&text);
                // The IME's cursor inside the preedit, else its end.
                let (cb, ce) = cursor.map_or((ptext.len(), ptext.len()), |(b, e)| {
                    (floor_char_boundary(ptext, b), floor_char_boundary(ptext, e))
                });
                let spans = |lo: usize, hi: usize, ctx: &mut Multi<'_>| {
                    spans_in(&text, &lines, at + lo, at + hi, &mut *ctx.measure)
                };
                for (i, x0, x1) in spans(0, ptext.len(), &mut ctx) {
                    marks.push((i, x0, x1, 1.0));
                }
                if ce > cb {
                    for (i, x0, x1) in spans(cb, ce, &mut ctx) {
                        marks.push((i, x0, x1, 2.0));
                    }
                }
                let end = at + ce;
                let line = line_of(&lines, end);
                let along = (ctx.measure)(&text[lines[line].0..end]);
                let len = text.len();
                composed = Some(text);
                (lines, line, along, len)
            } else {
                let lines = state.lines(paint.value, &mut ctx).to_vec();
                let (line, along) = state.caret_line(paint.value, &mut ctx);
                (lines, line, along, paint.value.len())
            };
            caret = Some((line, along));
            if state.has_selection() && paint.preedit.is_none() {
                let (lo, hi) = state.range();
                for (i, &(start, end)) in lines.iter().enumerate() {
                    let (a, b) = (lo.max(start), hi.min(end));
                    let breaks = lines.get(i + 1).is_some_and(|n| n.0 > end);
                    let stub = if breaks && lo <= end && hi > end {
                        NEWLINE_STUB
                    } else {
                        0.0
                    };
                    if b <= a && stub == 0.0 {
                        continue;
                    }
                    let x0 = if b > a {
                        (ctx.measure)(&paint.value[start..a])
                    } else {
                        (ctx.measure)(&paint.value[start..end])
                    };
                    let x1 = if b > a {
                        (ctx.measure)(&paint.value[start..b])
                    } else {
                        x0
                    };
                    selection.push((i, x0, x1 + stub));
                }
            }
            state.follow_caret_y(line, lines.len(), line_h, view_h, value_len);
            scroll_y = state.scroll_y;
            drop(store);
            if let (Some(places), Some(at)) = (paint.places, led) {
                places.tell(&mut self.ctx, at);
            }
        } else if let Some(idx) = paint.elem_idx {
            let seq = self.frame_seq;
            let mut store = self.edit.borrow_mut();
            if !store.is_empty() {
                store.touch(idx, seq);
                // A field the wheel scrolled keeps where it was scrolled to.
                scroll_y = store.get(idx).map_or(0.0, |s| s.scroll_y);
            }
        }

        let top = text_top - scroll_y;
        // A pixel more than the lines, for the rounding layout does.
        let cut = frame
            .upright(paint.transform)
            .bounds_of(byard_core::frame::Rect::new(
                text_x - 2.0,
                text_top,
                view_w + 4.0,
                view_h + 1.0,
            ));
        frame.begin_clip(cut);
        if !selection.is_empty() {
            let color = self.selection_color(paint.attrs);
            for (line, x0, x1) in selection {
                push_fill(
                    frame,
                    byard_core::BoxInstance {
                        rect: [text_x + x0, top + line as f32 * line_h, x1 - x0, line_h],
                        color: dim_alpha(color, paint.opacity),
                        radii: [0.0; 4],
                        transform: paint.transform,
                        smooth: 0.0,
                    },
                );
            }
        }
        let scale = paint.transform.uniform_scale();
        let line_at = |text: &str, [x, y]: [f32; 2], color: [f32; 4]| byard_core::TextLine {
            align: byard_core::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            weight: font.face.weight,
            family: font.family.clone(),
            variations: paint.variations.clone(),
            spacing: font.face.spacing,
            x,
            y,
            text: text.to_string(),
            font_size: font.size * scale,
            color,
            dirty: true,
        };
        let shown = composed.as_deref().unwrap_or(paint.display_text);
        if !shown.is_empty() {
            frame.push_text_wrapped(
                line_at(
                    shown,
                    paint.transform.apply_point([text_x, top]),
                    dim_alpha(paint.text_rgba, paint.opacity),
                ),
                Some(view_w * scale),
            );
        }
        if paint.is_focused {
            let (line, along) = caret.unwrap_or((0, 0.0));
            let line_top = top + line as f32 * line_h;
            let caret_x = text_x + along + CARET_DX;
            // §5: the whole preedit thinly underlined, the IME's cursor range
            // thickly.
            let color = dim_alpha(paint.text_rgba, paint.opacity);
            for &(line, x0, x1, thick) in &marks {
                frame.push_instance(byard_core::BoxInstance {
                    rect: [
                        text_x + x0,
                        top + line as f32 * line_h + font.size + 1.0,
                        x1 - x0,
                        thick,
                    ],
                    color,
                    radii: [0.0; 4],
                    transform: paint.transform,
                    smooth: 0.0,
                });
            }
            let caret_visible = paint.preedit.as_ref().is_none_or(|(_, c)| c.is_some());
            if let Some(idx) = paint.editing {
                self.start_blink(idx);
            }
            if caret_visible && self.caret_shown() {
                frame.push_instance(byard_core::BoxInstance {
                    rect: [caret_x, line_top, 1.5, font.size],
                    color: dim_alpha(paint.value_rgba, paint.opacity),
                    radii: [0.0; 4],
                    transform: paint.transform,
                    smooth: 0.0,
                });
            }
            let from = paint.transform.apply_point([caret_x, line_top]);
            let to = paint
                .transform
                .apply_point([caret_x + 1.5, line_top + font.size]);
            frame.set_text_input(byard_core::frame::TextInputState {
                caret: byard_core::frame::Rect::new(
                    from[0].min(to[0]),
                    from[1].min(to[1]),
                    (to[0] - from[0]).abs(),
                    (to[1] - from[1]).abs(),
                ),
                secret: false,
            });
        }
        frame.end_clip();
        geom
    }

    /// `size:` first, then the `typo:` token's size, as a `Text` does.
    pub(super) fn field_font_size(&mut self, attrs: &[Attr]) -> f32 {
        let typo_size = self.eval_typo_size(attrs);
        self.eval_int_prop(attrs, "size")
            .or(typo_size)
            .unwrap_or(16) as f32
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
            style.map_or(FIELD_PAD_X, |p| p.left)
        } else {
            FIELD_PAD_X
        };
        let top = if writes(&["p", "padding", "pt", "padding_top", "padding-top"]) {
            style.map_or(FIELD_PAD_Y, |p| p.top)
        } else {
            FIELD_PAD_Y
        };
        let bottom = if writes(&["p", "padding", "pb", "padding_bottom", "padding-bottom"]) {
            style.map_or(FIELD_PAD_Y, |p| p.bottom)
        } else {
            FIELD_PAD_Y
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

        let secret = self.is_secret(attrs);
        let places = self
            .caret_places(attrs)
            .map(|places| places.now(&mut self.ctx));
        let is_focused = elem_idx.is_some_and(|i| self.router.is_focused(i));
        // RFC-0041: the field being edited, if it is the focused one and is
        // bound to a `var` there is something to edit in.
        // One whose caret the program moves shows where it is without focus too.
        let editing = elem_idx.filter(|_| (is_focused || places.is_some()) && bound_sig.is_some());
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
        // A secret is drawn as dots, and so is what is being composed in it.
        let masks = secret && !is_placeholder;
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
                text_rgba[3] *= PLACEHOLDER_ALPHA;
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
        if is_focused && indicator != Some("none") {
            let bar_h = 2.0_f32;
            frame.push_instance(byard_core::BoxInstance {
                rect: [rect.x, rect.y + rect.h - bar_h, rect.w, bar_h],
                color: dim_alpha(
                    super::intrinsics::color_to_rgba(self.theme.primary(), false),
                    opacity,
                ),
                radii: [0.0; 4],
                transform,
                smooth: 0.0,
            });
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
            FIELD_PAD_X
        };
        let text_x = rect.x + pad_x;
        // The caret and the selection are as tall as the letters' size; the line
        // the letters stand in is taller. Both are centred in the field.
        let text_y = rect.y + (rect.h - font_size) / 2.0;
        let line_y = rect.y + (rect.h - TypeSpacing::default().line_px(font_size)) / 2.0;
        // The content box the text lives in; a longer text scrolls inside it.
        let view_w = (rect.w - pad_x * 2.0).max(1.0);
        // Glyphs carry no transform of their own (RFC-0011), so the field's text
        // and its clip are put where the transform takes them, as a `Text` is:
        // it follows a scroll, an anchored overlay and a scale with its box.
        let glyphs = font_size * transform.uniform_scale();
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

        // RFC-0064: a field of several lines is drawn by its own pass. The
        // single line below is the field it always was, untouched.
        let multiline = self.field_lines(attrs) != FieldLines::Single;
        // RFC-0067: how far `text_align` moves the text of a one-line field
        // from the start of its content box. Worked out below, once the width
        // of what is drawn is known, and `0` for `start`, which is nearly
        // every field.
        let mut align_dx = 0.0_f32;
        let multi_geom = if multiline {
            let (pad_x, pad_top, pad_bottom) = self.field_pads(attrs);
            Some(self.paint_multiline(
                &MultiPaint {
                    attrs,
                    rect,
                    display_text: &display_text,
                    value,
                    editing,
                    places,
                    elem_idx,
                    is_focused,
                    preedit: preedit.clone(),
                    text_rgba,
                    value_rgba,
                    font: &font,
                    variations: variations.clone(),
                    transform,
                    opacity,
                    pad: (pad_x, pad_top, pad_bottom),
                },
                frame,
            ))
        } else {
            None
        };
        if !multiline {
            // RFC-0041: where the caret and the selection are, in pixels from the
            // start of the text, and how far the text has scrolled to keep the
            // caret in view. Measured through the shared measurer, whose cache
            // makes a prefix that was measured last frame free this frame.
            let mut caret_rel = 0.0_f32;
            let mut value_w = 0.0_f32;
            let mut selection: Option<(f32, f32)> = None;
            let mut scroll = 0.0_f32;
            // Where a screen reader moved the caret, for the program to know.
            let mut led = None;
            // The preedit's width, and the IME's cursor inside it, as x ranges.
            let mut preedit_w = 0.0_f32;
            let mut preedit_cursor: Option<(f32, f32)> = None;
            if let Some(idx) = editing {
                let store = std::rc::Rc::clone(&self.edit);
                let seq = self.frame_seq;
                let mut measure = |t: &str| self.measure_in(&drawn(t, secret), &font);
                if let Some((text, cursor)) = &preedit {
                    preedit_w = measure(text);
                    preedit_cursor = cursor.map(|(b, e)| {
                        let at = |upto: usize| measure(&text[..floor_char_boundary(text, upto)]);
                        (at(b), at(e))
                    });
                }
                let mut store = store.borrow_mut();
                let state = store.state(idx);
                state.set_secret(secret);
                let asked = state.sync_and_select(value);
                if let Some(places) = places {
                    led = places.meet(state, value, asked);
                }
                state.seen = seq;
                caret_rel = state.x_of(value, &font, state.caret, &mut measure);
                value_w = state.x_of(value, &font, value.len(), &mut measure);
                if state.has_selection() && preedit.is_none() {
                    let (lo, hi) = state.range();
                    selection = Some((
                        state.x_of(value, &font, lo, &mut measure),
                        state.x_of(value, &font, hi, &mut measure),
                    ));
                }
                let cursor_x = caret_rel + preedit_cursor.map_or(preedit_w, |(_, e)| e);
                state.follow_caret(cursor_x, value_w + preedit_w, view_w);
                scroll = state.scroll;
                drop(store);
                if let (Some(places), Some(at)) = (places, led) {
                    places.tell(&mut self.ctx, at);
                }
            } else if let Some(idx) = elem_idx {
                // A field that is not focused keeps its state while it is on
                // screen and loses it with its element (§1).
                let seq = self.frame_seq;
                let mut store = self.edit.borrow_mut();
                if !store.is_empty() {
                    store.touch(idx, seq);
                }
            }
            if !multiline {
                let word = Self::enum_prop(attrs, "text_align");
                if matches!(word, Some("center" | "end")) {
                    // What is drawn is the value, or the placeholder in its
                    // place, and the preedit after the caret.
                    let drawn = if editing.is_some() && !is_placeholder {
                        value_w + preedit_w
                    } else {
                        self.measure_in(&drawn(&display_text, masks), &font) + preedit_w
                    };
                    let free = (view_w - drawn).max(0.0);
                    align_dx = if word == Some("center") {
                        free / 2.0
                    } else {
                        free
                    };
                }
            }
            let origin_x = text_x + align_dx - scroll;
            // The text is clipped to the content box when it overflows it, which is
            // the only time it can reach outside.
            // A field that is not being edited does not scroll, so what it shows
            // (its placeholder, or a value longer than it) is cut at the content
            // box instead of drawing past the field.
            let clipped = if editing.is_some() {
                value_w + preedit_w > view_w
            } else {
                !display_text.is_empty()
                    && self.measure_in(&drawn(&display_text, masks), &font) > view_w
            };
            if clipped {
                let cut = frame
                    .upright(transform)
                    .bounds_of(byard_core::frame::Rect::new(text_x, rect.y, view_w, rect.h));
                frame.begin_clip(cut);
            }

            // The selection, behind the text: the theme's `primary` at 30 %, or the
            // field's own `selection:` colour.
            if let Some((x0, x1)) = selection.filter(|(a, b)| b > a) {
                let color = self.selection_color(attrs);
                push_fill(
                    frame,
                    byard_core::BoxInstance {
                        rect: [origin_x + x0, text_y - 1.0, x1 - x0, font_size + 2.0],
                        color: dim_alpha(color, opacity),
                        radii: [0.0; 4],
                        transform,
                        smooth: 0.0,
                    },
                );
            }

            // The value's text. A preedit is drawn at the caret, so the part of the
            // value after the caret moves out of its way (RFC-0040 §1).
            let caret_at = editing
                .and_then(|_| self.edit.borrow().get(elem_idx?).map(|s| s.caret))
                .unwrap_or(value.len());
            let split = preedit.is_some() && caret_at < value.len();
            let push_value = |frame: &mut byard_core::frame::RenderFrame, x: f32, text: &str| {
                if !text.is_empty() {
                    let at = transform.apply_point([x, line_y]);
                    frame.push_text(byard_core::TextLine {
                        align: byard_core::frame::TextAlign::Start,
                        max_lines: 0,
                        ellipsis: false,
                        weight: face.weight,
                        family: family.clone(),
                        variations: variations.clone(),
                        spacing: face.spacing,
                        x: at[0],
                        y: at[1],
                        text: text.to_string(),
                        font_size: glyphs,
                        color: dim_alpha(text_rgba, opacity),
                        dirty: true,
                    });
                }
            };
            if split {
                let (head, tail) = value.split_at(caret_at);
                push_value(frame, origin_x, &drawn(head, masks));
                push_value(frame, origin_x + caret_rel + preedit_w, &drawn(tail, masks));
            } else {
                push_value(frame, origin_x, &drawn(&display_text, masks));
            }

            // The caret, in the field's own text colour: at the caret's place in
            // the value, or at the IME's cursor inside the preedit while composing
            // (RFC-0040).
            if is_focused {
                let mut caret_x = origin_x + caret_rel + CARET_DX;
                if let Some((text, _)) = &preedit {
                    let color = dim_alpha(text_rgba, opacity);
                    let start = origin_x + caret_rel;
                    let at = transform.apply_point([start, line_y]);
                    frame.push_text(byard_core::TextLine {
                        align: byard_core::frame::TextAlign::Start,
                        max_lines: 0,
                        ellipsis: false,
                        weight: face.weight,
                        family: family.clone(),
                        variations: variations.clone(),
                        spacing: face.spacing,
                        x: at[0],
                        y: at[1],
                        text: drawn(text, secret).into_owned(),
                        font_size: glyphs,
                        color,
                        dirty: true,
                    });
                    // §5: the whole preedit thinly underlined, the IME's cursor
                    // range, the active clause on IMEs that use it, thickly.
                    let underline_y = line_y + font_size + 1.0;
                    let mut bar = |x: f32, w: f32, h: f32| {
                        frame.push_instance(byard_core::BoxInstance {
                            rect: [x, underline_y, w, h],
                            color,
                            radii: [0.0; 4],
                            transform,
                            smooth: 0.0,
                        });
                    };
                    bar(start, preedit_w, 1.0);
                    if let Some((b, e)) = preedit_cursor.filter(|(b, e)| e > b) {
                        bar(start + b, e - b, 2.0);
                    }
                    caret_x = start + preedit_cursor.map_or(preedit_w, |(_, e)| e) + CARET_DX;
                }
                // `None` from the IME hides its cursor; the caret rectangle is
                // still reported, since the candidate window needs a place.
                let caret_visible = preedit.as_ref().is_none_or(|(_, c)| c.is_some());
                // The blink (RFC-0041 §6): one timer wake per phase, started by the
                // first frame that draws the caret and stopped when it stops being
                // drawn.
                if let Some(idx) = editing {
                    self.start_blink(idx);
                }
                if caret_visible && self.caret_shown() {
                    frame.push_instance(byard_core::BoxInstance {
                        rect: [caret_x, text_y, 1.5, font_size],
                        color: dim_alpha(value_rgba, opacity),
                        radii: [0.0; 4],
                        transform,
                        smooth: 0.0,
                    });
                }
                // RFC-0040 §4: where the platform puts its candidate window, in
                // viewport space, so through the field's transform.
                let a = transform.apply_point([caret_x, text_y]);
                let b = transform.apply_point([caret_x + 1.5, text_y + font_size]);
                frame.set_text_input(byard_core::frame::TextInputState {
                    caret: byard_core::frame::Rect::new(
                        a[0].min(b[0]),
                        a[1].min(b[1]),
                        (b[0] - a[0]).abs(),
                        (b[1] - a[1]).abs(),
                    ),
                    secret,
                });
            }
            if clipped {
                frame.end_clip();
            }
        }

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
                    scrolled: (bounds.x - rect.x, bounds.y - rect.y),
                    font,
                    text_x: text_x + align_dx,
                    view_w,
                    frame: self.router.current_frame(),
                    multi: multi_geom,
                    secret,
                    places: places.map(|p| p.places),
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
                let turns = super::scroll::WheelTurns::Field(Box::new(handle));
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
