//! The value controls: `Toggle`, `Checkbox`, `RadioButton` and `Slider`
//! (RFC-0005, RFC-0024).
//!
//! Each one is painted from its bound `var` during the paint walk and registers
//! the handlers that write it back: a tap flips a toggle or checkbox, selects
//! a radio, and a press or drag sets a slider (quantised to its `step`, or to
//! a few decimals without one). The `bind:` and `value:` attributes are
//! resolved to the `var` they name here.

use super::Interpreter;
use crate::interp::env::{SignalId, Value};
use crate::interp::reactive::ReactiveCtx;
use crate::parser::ast::{Attr, AttrKind, Expr};
use byard_core::controls;
use std::cell::RefCell;
use std::rc::Rc;

/// Decimal places a `Slider` without an explicit `step` quantises its value to.
///
/// A continuous slider otherwise emits the full `f64` precision of a
/// pixel-derived ratio (e.g. `0.6035294…`); rounding keeps the bound value
/// readable. Authors who need a specific granularity set `step:` instead.
const SLIDER_DEFAULT_DECIMALS: i32 = 3;

/// The key names a focused checkbox flips on, every spelling of Space.
const SPACE_KEYS: &[&str] = &[" ", "Space", "Spacebar"];

/// The key names a focused radio button picks one with.
const RADIO_KEYS: &[&str] = &[
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "ArrowDown",
    " ",
    "Space",
    "Spacebar",
];

/// The buttons that share a var, in the order they are drawn: the value of each
/// and what picks it.
pub(super) type RadioGroup = Rc<RefCell<Vec<(String, Rc<RefCell<super::events::Action>>)>>>;

/// The key names a focused slider steps on.
const ARROW_KEYS: &[&str] = &["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"];

/// Whether the element wrote a `key_down` of its own. It then claims every key
/// it is sent, as any handler does; without one the built-in control claims
/// only the keys it handles, so other chords reach a shortcut (RFC-0071 §2).
fn has_key_down(attrs: &[Attr]) -> bool {
    attrs
        .iter()
        .any(|a| a.name.as_str() == "key_down" && matches!(a.kind, AttrKind::Event { .. }))
}

/// Decimal places implied by `step`, via its shortest round-trip form
/// (`0.1 → 1`, `0.25 → 2`, `1.0 → 0`). Used so a stepped slider never emits a
/// value with more decimal places than the step itself, e.g. `step: 0.1`
/// landing on `6 × 0.1 = 0.6000000000000001` is rounded back to `0.6`. Capped
/// at 10 places (any real step is far coarser).
fn step_decimals(step: f64) -> i32 {
    match format!("{}", step.abs()).split_once('.') {
        Some((_, frac)) => i32::try_from(frac.len().min(10)).unwrap_or(0),
        None => 0,
    }
}

/// Rounds `val` to `decimals` decimal places (half-away-from-zero).
fn round_to_decimals(val: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    (val * factor).round() / factor
}

/// A step a value can be moved by: zero and less are none.
fn usable(step: Option<f64>) -> Option<f64> {
    step.filter(|step| step.is_finite() && *step > 0.0)
}

/// The value a `Slider` takes when it is asked for `raw`: the nearest of its
/// steps, or one readable without them (`SLIDER_DEFAULT_DECIMALS`), and never
/// outside its range, which the steps may not divide.
fn slider_value(raw: f64, (min, max): (f64, f64), step: Option<f64>) -> f64 {
    let (low, high) = if min <= max { (min, max) } else { (max, min) };
    let near = match usable(step) {
        Some(step) => round_to_decimals((raw / step).round() * step, step_decimals(step)),
        None => round_to_decimals(raw, SLIDER_DEFAULT_DECIMALS),
    };
    near.max(low).min(high)
}

/// Writes a slider's value to its `var`, which stays of the type it is: an
/// `Int` takes the nearest whole number.
fn set_number(
    ctx: &mut ReactiveCtx,
    sig: SignalId,
    value: f64,
    handlers: &mut [super::events::Action],
) {
    #[allow(clippy::cast_possible_truncation)]
    let value = match ctx.peek_signal(sig) {
        Value::Int(_) => Value::Int(value.round() as i64),
        _ => Value::Float(value),
    };
    for handler in handlers {
        handler(ctx, Some(&value));
    }
    ctx.write_signal(sig, value);
}

/// Where a control laid out at `rect` is drawn.
fn spot(
    rect: crate::interp::intrinsics::Rect,
    transform: byard_core::frame::Transform,
    opacity: f32,
) -> controls::Spot {
    controls::Spot {
        rect: [rect.x, rect.y, rect.w, rect.h],
        transform,
        opacity,
    }
}

impl Interpreter {
    /// Resolves the `bind:` or `value:` attribute of a value widget to a
    /// `SignalId`. Returns `None` if no such attribute exists or it doesn't
    /// name a place that can be written.
    pub(super) fn resolve_bind_sig(&mut self, attrs: &[Attr]) -> Option<SignalId> {
        self.first_bound(attrs, &["bind", "value"])
    }

    /// Resolves *only* the `bind:` attribute of a `RadioButton` (RFC-0018) to the
    /// group `var`'s `SignalId`. Unlike [`resolve_bind_sig`], it never inspects
    /// `value:`, for a radio, `value` is the button's literal identity string,
    /// not a signal binding. Returns `None` if `bind:` is absent or doesn't name
    /// a `var`.
    pub(super) fn resolve_group_bind_sig(&mut self, attrs: &[Attr]) -> Option<SignalId> {
        self.first_bound(attrs, &["bind"])
    }

    /// Puts what a controlled control is given in `sig`, which is what it shows.
    ///
    /// Before anything reads that, so that its layout and its `on checked` are
    /// of what it is given now and not of what it was given a frame ago. One
    /// that is held shows what the hand says, and a slider goes on with that
    /// until it is given something else.
    pub(super) fn follow_source(&mut self, name: &str, attrs: &[Attr], sig: SignalId, uid: u32) {
        let Some(value) = attrs.iter().find_map(|attr| match &attr.kind {
            AttrKind::Prop { value } if attr.name.as_str() == "value" => Some(value),
            _ => None,
        }) else {
            return;
        };
        let source = self.eval_pure(value);
        let held = self
            .index_of_uid(uid)
            .is_some_and(|at| self.router.press_gesture(at).is_some());
        if !held && (name != "Slider" || self.controlled.get(&sig) != Some(&source)) {
            match source {
                Value::Bool(b) => self.ctx.write_signal(sig, Value::Bool(b)),
                Value::Int(n) => self.ctx.write_signal(sig, Value::Int(n)),
                Value::Float(f) => self.ctx.write_signal(sig, Value::Float(f)),
                _ => (),
            }
        }
        self.controlled.insert(sig, source);
    }

    fn first_bound(&mut self, attrs: &[Attr], names: &[&str]) -> Option<SignalId> {
        attrs.iter().find_map(|attr| match &attr.kind {
            AttrKind::Prop { value } if names.contains(&attr.name.as_str()) => {
                self.bound_signal(value)
            }
            _ => None,
        })
    }

    /// The signal a control bound to `target` reads and writes: a `var`'s or a
    /// binding's, the scheme flag of `theme.dark` (RFC-0022 §1), a store's, or
    /// a field of the record one of those holds (`form.name`).
    pub(super) fn bound_signal(&mut self, target: &Expr) -> Option<SignalId> {
        let mut names = Vec::new();
        let mut at = target;
        let whole = loop {
            match at {
                Expr::Ident(name, _) => match self.env.lookup(name) {
                    Some(Value::Signal(sig)) => break *sig,
                    _ => return None,
                },
                Expr::Member { base, field, .. } => {
                    if let Some(sig) = self
                        .resolve_theme_target(at)
                        .or_else(|| self.store_signal(base, field))
                    {
                        break sig;
                    }
                    names.push(field.as_str());
                    at = base;
                }
                _ => return None,
            }
        };
        if names.is_empty() {
            return Some(whole);
        }
        names.reverse();
        self.ctx.field_signal(whole, names.join("."))
    }

    /// Resolves the attribute `name`'s value to a writable `var`'s `SignalId`
    /// when it is a bare identifier bound to a `var` (else `None`). Backs
    /// RFC-0021's reflected `page:` prop; a small generalization of
    /// [`resolve_group_bind_sig`](Self::resolve_group_bind_sig).
    pub(super) fn resolve_named_var_sig(
        &self,
        attrs: &[Attr],
        name: &str,
    ) -> Option<super::env::SignalId> {
        for attr in attrs {
            if attr.name.as_str() == name {
                if let AttrKind::Prop {
                    value: Expr::Ident(n, _),
                } = &attr.kind
                {
                    if let Some(super::env::Value::Signal(sig)) = self.env.lookup(n) {
                        return Some(*sig);
                    }
                }
            }
        }
        None
    }

    // ── Widget rendering helpers ─────────────────────────────

    /// Renders a `Toggle` widget: track + thumb, and registers a Tap
    /// handler to flip the bound bool.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_toggle(
        &mut self,
        bound_sig: Option<super::env::SignalId>,
        attrs: &[Attr],
        rect: crate::interp::intrinsics::Rect,
        hit_rect: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
        transform: byard_core::frame::Transform,
        opacity: f32,
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        let is_on = bound_sig.is_some_and(|s| self.ctx.peek_signal(s).as_bool().unwrap_or(false));

        // `bg` is the ON accent (default: theme primary).
        let accent = self
            .eval_color_prop(attrs, "bg")
            .unwrap_or(self.theme.primary());
        // The accent reads as opaque on purpose, here and on every control
        // that owns its visuals: the layered pieces (thumb over track, dot
        // under ring, disc under disc) are composed for an opaque accent and
        // sit on the SolidBox pass. Fading a control is `opacity:`'s job.
        let accent = super::intrinsics::color_to_rgba(accent, false);
        controls::toggle(frame, &spot(rect, transform, opacity), is_on, accent);

        // Tap handler to flip the bool.
        if let (Some(sig), Some(idx)) = (bound_sig, elem_idx) {
            let mut flip = self.composed(
                attrs,
                "change",
                super::events::EventKind::Change,
                rect,
                super::events::write_back_action(sig),
            );
            let flip: super::events::Action = Box::new(move |ctx, _| {
                let cur = ctx.peek_signal(sig).as_bool().unwrap_or(false);
                flip(ctx, Some(&Value::Bool(!cur)));
            });
            self.register_event_attrs_except(attrs, hit_rect, rect, elem_idx, &["tap"]);
            let flip = self.composed(attrs, "tap", super::events::EventKind::Tap, rect, flip);
            self.router
                .on(idx, hit_rect, super::events::EventKind::Tap, flip);

            // Focus target, and Space or Enter flips it like a tap does
            // (WAI-ARIA switch pattern): Tab and a click both reach it.
            let fsig = self.focus_signal(attrs);
            self.router.focusable(idx, hit_rect, fsig);
            self.router
                .activate_on_key(idx, super::events::ActivationKeys::Both);
        } else {
            self.register_event_attrs(attrs, hit_rect, rect, elem_idx);
            self.register_focusable(attrs, hit_rect, elem_idx);
        }
    }

    /// Renders a `Checkbox` widget (RFC-0018): a rounded square that fills with
    /// the accent colour and shows an engine-drawn checkmark when checked, a
    /// muted filled slot when unchecked, and a horizontal dash for the
    /// `indeterminate` mixed state, all borderless SolidBoxes (a 2px ring reads
    /// as a heavy dark outline at control sizes). Registers Tap + Space (KeyDown)
    /// to flip the bound bool, a `change` write-back (RFC-0003 E1), and a focus
    /// target so Tab and click reach it. Like `Toggle`, it owns its visuals,
    /// `bg` is the checked accent, never a full-rect slab.
    ///
    /// The checkmark is drawn as two rounded stroke quads rotated to each
    /// segment's angle through the paint-transform system, so it stays crisp at
    /// any size/DPI and needs no atlas asset for the leaf mark. (RFC-0018's
    /// resolved MSDF-baked checkmark is a rendering refinement tracked for the
    /// vector subsystem; the geometry and interaction contract here are final.)
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_checkbox(
        &mut self,
        bound_sig: Option<super::env::SignalId>,
        attrs: &[Attr],
        rect: crate::interp::intrinsics::Rect,
        hit_rect: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
        transform: byard_core::frame::Transform,
        opacity: f32,
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        let is_on = bound_sig.is_some_and(|s| self.ctx.peek_signal(s).as_bool().unwrap_or(false));
        let indeterminate = self.eval_bool_prop(attrs, "indeterminate").unwrap_or(false);
        let mark = match (indeterminate, is_on) {
            (true, _) => controls::Mark::Mixed,
            (false, true) => controls::Mark::On,
            (false, false) => controls::Mark::Off,
        };

        // It can carry a `border` (RFC-0024 lets a style set `border`/`on checked
        // { border }`): unchecked, that is an outlined box with nothing inside
        // (the M3 look).
        let bg = self.eval_color_prop(attrs, "bg");
        let border = self.eval_color_prop(attrs, "border");
        let border_width = if border.is_some() {
            self.eval_float_prop(attrs, "border_width")
                .map_or(2.0, |v| v as f32)
        } else {
            0.0
        };
        // A border is a plain stroke on the blended pass, so its alpha byte
        // counts, as on any `Box`.
        let border = border.map(|c| (border_width, super::intrinsics::color_rgba_auto(c)));
        // Opaque accent, as for `Toggle`.
        let accent = bg.unwrap_or_else(|| self.theme.primary());
        let accent = super::intrinsics::color_to_rgba(accent, false);
        // Resolve the ink of the mark only when there is one.
        let ink = if mark == controls::Mark::Off {
            None
        } else {
            self.eval_color_prop(attrs, "color").or_else(|| {
                if bg.is_none() {
                    self.theme.color("onPrimary", self.theme.active_dark)
                } else {
                    None
                }
            })
        };
        let ink = ink.map(super::intrinsics::color_rgba_auto);
        let spot = spot(rect, transform, opacity);
        controls::checkbox(frame, &spot, mark, accent, border, ink);

        // Handlers: Tap + Space flip the bool; `change` write-back; focusable.
        if let (Some(sig), Some(idx)) = (bound_sig, elem_idx) {
            let mut flip = self.composed(
                attrs,
                "change",
                super::events::EventKind::Change,
                rect,
                super::events::write_back_action(sig),
            );
            let flip: super::events::Action = Box::new(move |ctx, _| {
                let cur = ctx.peek_signal(sig).as_bool().unwrap_or(false);
                flip(ctx, Some(&Value::Bool(!cur)));
            });
            self.register_event_attrs_except(
                attrs,
                hit_rect,
                rect,
                elem_idx,
                &["tap", "key_down", "change"],
            );
            let flip = self.composed(attrs, "tap", super::events::EventKind::Tap, rect, flip);
            self.router
                .on(idx, hit_rect, super::events::EventKind::Tap, flip);

            // Space toggles when focused (WAI-ARIA checkbox keyboard pattern).
            let mut flip = self.composed(
                attrs,
                "change",
                super::events::EventKind::Change,
                rect,
                super::events::write_back_action(sig),
            );
            let key_flip: super::events::Action = Box::new(move |ctx, payload| {
                if let Some(Value::Str(key)) = payload {
                    if matches!(key.as_str(), " " | "Space" | "Spacebar") {
                        let cur = ctx.peek_signal(sig).as_bool().unwrap_or(false);
                        flip(ctx, Some(&Value::Bool(!cur)));
                    }
                }
            });
            let key_flip = self.composed(
                attrs,
                "key_down",
                super::events::EventKind::KeyDown,
                rect,
                key_flip,
            );
            if has_key_down(attrs) {
                self.router
                    .on(idx, hit_rect, super::events::EventKind::KeyDown, key_flip);
            } else {
                self.router
                    .on_named_key(idx, hit_rect, SPACE_KEYS, key_flip);
            }

            // Change write-back from the platform (RFC-0003 E1).
            let change = self.composed(
                attrs,
                "change",
                super::events::EventKind::Change,
                rect,
                super::events::write_back_action(sig),
            );
            self.router
                .on(idx, hit_rect, super::events::EventKind::Change, change);

            // Focus target so Tab and click reach the box. Uses the element's own
            // `focused:` var when given, else the shared sink.
            let fsig = self.focus_signal(attrs);
            self.router.focusable(idx, hit_rect, fsig);
        } else {
            self.register_event_attrs(attrs, hit_rect, rect, elem_idx);
            self.register_focusable(attrs, hit_rect, elem_idx);
        }
    }

    /// Renders a `RadioButton` widget (RFC-0018): an outer ring plus an inner
    /// filled dot when selected. Selection is `bind == value`: the bound group
    /// `var`'s current string equals this button's `value`. A tap, or Space,
    /// writes this button's `value` to the group var, so the previously selected
    /// sibling deselects reactively (automatic mutual exclusion, every radio in
    /// the group reads the same var), and tells its `change`. Registers the group
    /// ordering for arrow-key navigation, a Tap handler, a KeyDown handler (the
    /// arrows move the selection within the group, wrapping), a `change`
    /// write-back (RFC-0003 E1), and a focus target so Tab/click reach it. Owns its visuals, `bg` is the selected
    /// accent. The ring is the radio's defining affordance (unlike `Checkbox`,
    /// whose square border was dropped); its interior is transparent so the dot
    /// shows through and it composes over any background.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_radio(
        &mut self,
        bound_sig: Option<super::env::SignalId>,
        attrs: &[Attr],
        rect: crate::interp::intrinsics::Rect,
        hit_rect: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
        transform: byard_core::frame::Transform,
        opacity: f32,
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        let value = self.eval_str_prop(attrs, "value").unwrap_or_default();
        let selected = bound_sig.is_some_and(|s| match self.ctx.peek_signal(s) {
            Value::Str(v) => v == value,
            _ => false,
        });

        let accent = self
            .eval_color_prop(attrs, "bg")
            .unwrap_or(self.theme.primary());
        // Opaque accent, as for `Toggle`.
        let accent_rgba = super::intrinsics::color_to_rgba(accent, false);
        let spot = spot(rect, transform, opacity);
        controls::radio(frame, &spot, selected, accent_rgba);

        // ── Group registration + handlers ────────────────────────────────────
        if let (Some(sig), Some(idx)) = (bound_sig, elem_idx) {
            // Picks this button: what is written for a `change` hears of it, and
            // its value goes to the group's var. Nothing when it is the one
            // picked already.
            let mut told = self.composed(
                attrs,
                "change",
                super::events::EventKind::Change,
                rect,
                super::events::write_back_action(sig),
            );
            let mine = Value::Str(String::clone(&value));
            let pick: super::events::Action = Box::new(move |ctx, _| {
                if ctx.peek_signal(sig) != mine {
                    told(ctx, Some(&mine));
                }
            });
            let pick = Rc::new(RefCell::new(pick));
            // The buttons of the group, in the order they are drawn. The arrows
            // see all of them, as they are pressed when the drawing is over, and
            // go past one that takes no input.
            let group = Rc::clone(self.radio_groups.entry(sig).or_default());
            if self.eval_bool_prop(attrs, "disabled") != Some(true) {
                group.borrow_mut().push((value, Rc::clone(&pick)));
            }

            self.register_event_attrs_except(
                attrs,
                hit_rect,
                rect,
                elem_idx,
                &["tap", "key_down", "change"],
            );
            let space = Rc::clone(&pick);
            let select: super::events::Action = Box::new(move |ctx, _| {
                (pick.borrow_mut())(ctx, None);
            });
            let select = self.composed(attrs, "tap", super::events::EventKind::Tap, rect, select);
            self.router
                .on(idx, hit_rect, super::events::EventKind::Tap, select);

            // The arrows pick the next button or the one before, and Space the
            // one that has the keyboard (WAI-ARIA radio group).
            let keys: super::events::Action = Box::new(move |ctx, payload| {
                let Some(Value::Str(key)) = payload else {
                    return;
                };
                let forward = match key.as_str() {
                    "ArrowDown" | "ArrowRight" => true,
                    "ArrowUp" | "ArrowLeft" => false,
                    " " | "Space" | "Spacebar" => {
                        (space.borrow_mut())(ctx, None);
                        return;
                    }
                    _ => return,
                };
                let buttons = group.borrow();
                let picked = ctx.peek_signal(sig);
                let picked = buttons
                    .iter()
                    .position(|(value, _)| matches!(&picked, Value::Str(now) if now == value));
                let next = controls::next_radio(picked, buttons.len(), forward);
                if let Some((_, pick)) = next.map(|at| &buttons[at]) {
                    (pick.borrow_mut())(ctx, None);
                }
            });
            let keys = self.composed(
                attrs,
                "key_down",
                super::events::EventKind::KeyDown,
                rect,
                keys,
            );
            if has_key_down(attrs) {
                self.router
                    .on(idx, hit_rect, super::events::EventKind::KeyDown, keys);
            } else {
                self.router.on_named_key(idx, hit_rect, RADIO_KEYS, keys);
            }

            // Change write-back from the platform (RFC-0003 E1).
            let change = self.composed(
                attrs,
                "change",
                super::events::EventKind::Change,
                rect,
                super::events::write_back_action(sig),
            );
            self.router
                .on(idx, hit_rect, super::events::EventKind::Change, change);

            // Focus target so Tab and click reach the button.
            let fsig = self.focus_signal(attrs);
            self.router.focusable(idx, hit_rect, fsig);
        } else {
            self.register_event_attrs(attrs, hit_rect, rect, elem_idx);
            self.register_focusable(attrs, hit_rect, elem_idx);
        }
    }

    /// The `step` of a `Slider`, which on an `Int` is a whole one at least.
    pub(super) fn slider_step(&mut self, attrs: &[Attr], bound: Option<SignalId>) -> Option<f64> {
        let step = self.eval_float_prop(attrs, "step");
        match bound.map(|sig| self.ctx.peek_signal(sig)) {
            Some(Value::Int(_)) => Some(step.unwrap_or(1.0).max(1.0)),
            _ => step,
        }
    }

    /// Renders a `Slider` widget: track + fill + thumb, and registers
    /// PointerDown + PointerDrag handlers to write the value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_slider(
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
        // Keep the authored `f64` values for the value-write path: computing the
        // emitted value in `f64` avoids the `f32`→`f64` widening artifact (a drag
        // landing on 0.6 was stored as `f64::from(0.6_f32)` =
        // 0.6000000238418579). The `f32` casts below are only for pixel-space
        // visual layout (track/fill/thumb), where the noise is invisible.
        let min_f = self.eval_float_prop(attrs, "min").unwrap_or(0.0);
        let max_f = self.eval_float_prop(attrs, "max").unwrap_or(1.0);
        let step_f = self.slider_step(attrs, bound_sig);
        let min = min_f as f32;
        let max = max_f as f32;
        let cur_val = bound_sig.map_or(min, |s| match self.ctx.peek_signal(s) {
            Value::Float(f) => f as f32,
            Value::Int(n) => n as f32,
            _ => min,
        });
        let along = controls::along(cur_val, min, max);

        // `bg` is the fill accent (default: theme primary); the unfilled track
        // is a muted tint.
        let accent = self
            .eval_color_prop(attrs, "bg")
            .unwrap_or(self.theme.primary());
        // Opaque accent, as for `Toggle`.
        let accent_rgba = super::intrinsics::color_to_rgba(accent, false);

        let spot = spot(rect, transform, opacity);
        controls::slider(frame, &spot, along, accent_rgba);

        // Handlers: PointerDown + PointerDrag.
        if let (Some(sig), Some(idx)) = (bound_sig, elem_idx) {
            let track_x = bounds.x;
            let track_w = bounds.w;
            let drawn = self.router.current_frame();
            let changes = self.field_actions(attrs, bounds, &["change"]);
            let drag_changes = self.field_actions(attrs, bounds, &["change"]);
            let mut key_changes = self.field_actions(attrs, bounds, &["change"]);
            let make_drag_action = |min: f64,
                                    max: f64,
                                    step: Option<f64>,
                                    mut handlers: Vec<super::events::Action>|
             -> super::events::Action {
                Box::new(move |ctx, _| {
                    let pos = super::events::CURRENT_EVENT_POS.with(std::cell::Cell::get);
                    let pos = super::events::local_point(drawn, pos);
                    // Pixel positions are `f32`; widen before the value math so
                    // the stored value never carries `f32` rounding noise.
                    let t = ((f64::from(pos.0) - f64::from(track_x)) / f64::from(track_w))
                        .clamp(0.0, 1.0);
                    let raw = min + t * (max - min);
                    set_number(ctx, sig, slider_value(raw, (min, max), step), &mut handlers);
                })
            };
            // RFC-0063 §3: what the element wrote runs too, and for the kinds
            // the slider handles itself it runs first, from the one handler
            // the router fires per kind.
            self.register_event_attrs_except(
                attrs,
                hit_rect,
                bounds,
                elem_idx,
                &["pointer_down", "key_down", "change"],
            );
            let down = self.composed(
                attrs,
                "pointer_down",
                super::events::EventKind::PointerDown,
                bounds,
                make_drag_action(min_f, max_f, step_f, changes),
            );
            self.router
                .on(idx, hit_rect, super::events::EventKind::PointerDown, down);
            self.router.on(
                idx,
                hit_rect,
                super::events::EventKind::PointerDrag,
                make_drag_action(min_f, max_f, step_f, drag_changes),
            );
            // Change write-back (RFC-0003 E1), as the other value widgets
            // have: the way a value set from outside the pointer, an
            // assistive technology (RFC-0042), reaches the `var`.
            let (low, high) = if min_f <= max_f {
                (min_f, max_f)
            } else {
                (max_f, min_f)
            };
            let mut access_changes = self.field_actions(attrs, bounds, &["change"]);
            let change: super::events::Action = Box::new(move |ctx, payload| {
                #[allow(clippy::cast_precision_loss)]
                let asked = match payload {
                    Some(Value::Float(asked)) => *asked,
                    Some(Value::Int(asked)) => *asked as f64,
                    _ => return,
                };
                set_number(ctx, sig, asked.clamp(low, high), &mut access_changes);
            });
            self.router
                .on(idx, hit_rect, super::events::EventKind::Change, change);

            // Arrow keys step the value while it has focus (WAI-ARIA slider
            // pattern): by `step:`, or a tenth of the range without one.
            let key_step = usable(step_f).unwrap_or((max_f - min_f) / 10.0);
            let arrows: super::events::Action = Box::new(move |ctx, payload| {
                let Some(Value::Str(key)) = payload else {
                    return;
                };
                let direction = match key.as_str() {
                    "ArrowRight" | "ArrowUp" => 1.0,
                    "ArrowLeft" | "ArrowDown" => -1.0,
                    _ => return,
                };
                let current = match ctx.peek_signal(sig) {
                    Value::Float(f) => f,
                    #[allow(clippy::cast_precision_loss)]
                    Value::Int(n) => n as f64,
                    _ => min_f,
                };
                let next = current + direction * key_step;
                set_number(
                    ctx,
                    sig,
                    slider_value(next, (min_f, max_f), step_f),
                    &mut key_changes,
                );
            });
            let arrows = self.composed(
                attrs,
                "key_down",
                super::events::EventKind::KeyDown,
                bounds,
                arrows,
            );
            if has_key_down(attrs) {
                self.router
                    .on(idx, hit_rect, super::events::EventKind::KeyDown, arrows);
            } else {
                self.router.on_named_key(idx, hit_rect, ARROW_KEYS, arrows);
            }

            // Focus target, so Tab and a click reach it.
            let fsig = self.focus_signal(attrs);
            self.router.focusable(idx, hit_rect, fsig);
        } else {
            self.register_event_attrs(attrs, hit_rect, bounds, elem_idx);
            self.register_focusable(attrs, hit_rect, elem_idx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::Span;
    use crate::symbol::Symbol;

    #[test]
    fn slider_value_clamps_stepped_bounds() {
        assert_eq!(
            slider_value(1.0, (0.0, 1.0), Some(0.4)).to_bits(),
            1.0_f64.to_bits()
        );
        assert_eq!(
            slider_value(0.0, (0.0, 1.0), Some(0.4)).to_bits(),
            0.0_f64.to_bits()
        );
        assert_eq!(
            slider_value(6.0, (1.0, 6.0), Some(4.0)).to_bits(),
            6.0_f64.to_bits()
        );
    }

    #[test]
    fn slider_value_ignores_non_usable_steps() {
        for bad in [0.0, -0.5, f64::NAN, f64::INFINITY] {
            assert_eq!(
                slider_value(0.12345, (0.0, 1.0), Some(bad)).to_bits(),
                0.123_f64.to_bits()
            );
        }
    }

    #[test]
    fn slider_value_handles_inverted_bounds() {
        assert_eq!(
            slider_value(1.0, (1.0, 0.0), Some(0.4)).to_bits(),
            1.0_f64.to_bits()
        );
        assert_eq!(
            slider_value(-0.5, (1.0, 0.0), Some(0.4)).to_bits(),
            0.0_f64.to_bits()
        );
        assert_eq!(
            slider_value(1.5, (1.0, 0.0), Some(0.4)).to_bits(),
            1.0_f64.to_bits()
        );
    }

    #[test]
    fn write_number_preserves_signal_type() {
        let mut ctx = ReactiveCtx::new();
        let int_sig = ctx.create_signal(Value::Int(0));
        let float_sig = ctx.create_signal(Value::Float(0.0));

        set_number(&mut ctx, int_sig, 2.6, &mut []);
        assert_eq!(ctx.peek_signal(int_sig), Value::Int(3));

        set_number(&mut ctx, float_sig, 2.6, &mut []);
        assert_eq!(ctx.peek_signal(float_sig), Value::Float(2.6));
    }

    #[test]
    fn slider_step_enforces_whole_step_for_int_signal() {
        let mut interp = Interpreter::new();
        let int_sig = interp.ctx.create_signal(Value::Int(0));
        assert_eq!(interp.slider_step(&[], Some(int_sig)), Some(1.0));

        let step_attr = Attr {
            name: Symbol::intern("step"),
            axis: None,
            kind: AttrKind::Prop {
                value: Expr::FloatLit(0.25, Span::new(0, 0)),
            },
            span: Span::new(0, 0),
        };
        assert_eq!(interp.slider_step(&[step_attr], Some(int_sig)), Some(1.0));
    }
}
