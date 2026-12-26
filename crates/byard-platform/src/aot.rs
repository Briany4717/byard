//! Window host for compiled Byld views.
//! Only the generated model crosses into the logic thread. All drawing goes
//! through the regular engine and its frame relay.

use crate::WinitHost;
use crate::clipboard::SystemClipboard;
use byard_core::access::{
    AccessAction, AccessActions, AccessFlags, AccessId, AccessLive, AccessNode, AccessRequest,
    AccessRole, AccessSelection, AccessText, AccessValue,
};
use byard_core::edit::{EditStore, FieldFont, Keymap, Outcome, access_runs};
use byard_core::frame::{
    BoxInstance, Rect, RenderFrame, TargetId, TextAlign, TextInputState, TextLine, Transform,
};
use byard_core::{
    ByardError, Clipboard, Engine, EventKind, ImeEvent, InputEvent, InputPayload, KeyModifiers,
    LogicRuntime, MemoryClipboard, PlatformHost, PointerButton, PointerId, PointerState, SurfaceId,
    WindowSize,
};
mod controllers;
pub use byard_core::bridge::{ControllerRegistry, HostValue, contract};
pub use controllers::{Delivery, Order, Reply};
mod look;
mod scene;
use byard_core::text::TypeSpacing;
pub use look::Look;
use look::Palette;
pub use scene::{Align, Column, Justify, Style};
use scene::{BUTTON_INSET, FIELD_INSET, GLYPH, Kind, Scene};

/// Typed input delivered to a compiled control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input<'a> {
    /// Replace a text field's value.
    Text {
        /// Identifier emitted on the text field node.
        control: usize,
        /// Replacement text value.
        value: &'a str,
    },
    /// Submit a text field.
    Submit {
        /// Identifier emitted on the text field node.
        control: usize,
    },
    /// Flip a toggle or checkbox.
    Toggle {
        /// Identifier emitted on the toggle or checkbox node.
        control: usize,
    },
    /// Set a slider's value (clamped to its range and rounded to its step).
    Slide {
        /// Identifier emitted on the slider node.
        control: usize,
        /// Requested numeric value.
        value: f64,
    },
}

/// Result of advancing a compiled view's monotonic clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    /// Whether state changed.
    pub changed: bool,
    /// Source byte range of an overflowing assignment.
    pub overflow: Option<std::ops::Range<u32>>,
}

/// What a view is told of the window it is in, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    /// How wide it is.
    pub width: f64,
    /// How tall it is.
    pub height: f64,
    /// Whether it has the keyboard.
    pub focused: bool,
    /// Whether the system is dark.
    pub system_dark: bool,
    /// Whether the person asked the system for less motion.
    pub reduced_motion: bool,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            focused: true,
            system_dark: false,
            reduced_motion: false,
        }
    }
}

/// Current local wall clock formatted for Byld's `now()` (`YYYY-MM-DDTHH:MM:SS`).
#[must_use]
pub fn local_now() -> String {
    chrono::Local::now()
        .naive_local()
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

/// Implemented by the Rust module emitted by `byard build --emit-window`.
pub trait View: Send + 'static {
    /// Required controller methods, checked before starting the window.
    fn contracts(&self) -> Vec<contract::Interface> {
        Vec::new()
    }
    /// Drain the orders made by the last action.
    fn take_orders(&mut self) -> Vec<Order> {
        Vec::new()
    }
    /// Apply replies from this tick in arrival order.
    fn answer(&mut self, _batch: Vec<Delivery>) -> Option<Update> {
        None
    }

    /// Stream the view tree in source order. Action and control IDs stay stable for the view's lifetime.
    fn draw(&self, column: &mut Column<'_>);
    /// The colours to paint with where the program names none.
    fn look(&self) -> Look {
        Look::default()
    }
    /// Whether what was last drawn is on its way somewhere, and so is drawn
    /// again at the next frame.
    fn animates(&self) -> bool {
        false
    }
    /// Take what is so of the window now. `None` when nothing the view draws
    /// or keeps is by it.
    fn window(&mut self, _window: Window) -> Option<Update> {
        None
    }
    /// Keep a controlled thumb under the pointer while its owner replies.
    fn pressed_slider(&mut self, _control: Option<usize>) {}
    /// Apply a button action, returning the original source span on overflow.
    fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>>;
    /// Apply a control input, returning the original source span on overflow.
    fn input(&mut self, _event: Input<'_>) -> Option<std::ops::Range<u32>> {
        None
    }
    /// Set the exact number requested by assistive technology.
    fn set_number(&mut self, control: usize, value: f64) -> Option<std::ops::Range<u32>> {
        self.input(Input::Slide { control, value })
    }
    /// Earliest monotonic timer deadline in milliseconds since the view's epoch.
    fn next_wake(&self) -> Option<u64> {
        None
    }
    /// Advance the view's monotonic clock to `now_ms`, firing due timers.
    fn advance(&mut self, _now_ms: u64) -> Option<Update> {
        None
    }
}

/// A view without timers waits for input or a platform signal.
const NO_TIMER: std::time::Duration = std::time::Duration::MAX;

const CONTROL_ID_BASE: u32 = 1 << 30;
const BUTTON_ID_BASE: u32 = 1 << 31;
const CONTROL_FONT_SIZE: f32 = 16.0;

fn button_access_id(action: usize) -> Option<AccessId> {
    let action = u32::try_from(action).ok()?;
    (action < BUTTON_ID_BASE).then_some(AccessId(BUTTON_ID_BASE | action))
}

fn control_access_id(control: usize) -> Option<AccessId> {
    let control = u32::try_from(control).ok()?;
    (control < CONTROL_ID_BASE).then_some(AccessId(CONTROL_ID_BASE | control))
}

fn field_font(size: f32) -> FieldFont {
    FieldFont {
        size,
        face: 400.into(),
        family: None,
    }
}

fn measure_text(text: &str, font_size: f32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        text.chars().count() as f32 * font_size * GLYPH
    }
}

fn slider_key_step(min: f64, max: f64, step: Option<f64>) -> f64 {
    step.filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or((max - min) / 10.0)
}

fn slider_ratio(value: f64, min: f64, max: f64) -> f32 {
    let span = max - min;
    if span.abs() > f64::EPSILON {
        #[allow(clippy::cast_possible_truncation)]
        {
            ((value - min) / span).clamp(0.0, 1.0) as f32
        }
    } else {
        0.0
    }
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn dim_alpha(color: [f32; 4], enabled: bool) -> [f32; 4] {
    if enabled {
        color
    } else {
        [color[0], color[1], color[2], color[3] * 0.45]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusTarget {
    Button(usize),
    Control(usize),
}

enum FocusKind {
    Button {
        action: usize,
    },
    TextField {
        control: usize,
        value: String,
        font_size: f32,
    },
    Toggle {
        control: usize,
    },
    Checkbox {
        control: usize,
    },
    Slider {
        control: usize,
        value: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
    },
}

struct FocusItem {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    row: u32,
    enabled: bool,
    kind: FocusKind,
}

impl FocusItem {
    fn target(&self) -> FocusTarget {
        match &self.kind {
            FocusKind::Button { action } => FocusTarget::Button(*action),
            FocusKind::TextField { control, .. }
            | FocusKind::Toggle { control }
            | FocusKind::Checkbox { control }
            | FocusKind::Slider { control, .. } => FocusTarget::Control(*control),
        }
    }

    fn access_id(&self) -> Option<AccessId> {
        match &self.kind {
            FocusKind::Button { action } => button_access_id(*action),
            FocusKind::TextField { control, .. }
            | FocusKind::Toggle { control }
            | FocusKind::Checkbox { control }
            | FocusKind::Slider { control, .. } => control_access_id(*control),
        }
    }

    fn contains(&self, x: f32, y: f32, scroll: f32) -> bool {
        x >= self.left
            && x < self.left + self.width
            && y + scroll >= self.top
            && y + scroll < self.top + self.height
    }
}

#[derive(Clone, Copy)]
struct Row {
    top: f32,
    height: f32,
}

struct Composition {
    owner: usize,
    text: String,
    cursor: Option<(usize, usize)>,
}

fn push_stroke_quad(frame: &mut RenderFrame, a: [f32; 2], b: [f32; 2], t: f32, color: [f32; 4]) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = (dx * dx + dy * dy).sqrt();
    let cx = f32::midpoint(a[0], b[0]);
    let cy = f32::midpoint(a[1], b[1]);
    let transform = Transform {
        rotate: dy.atan2(dx),
        origin: [cx, cy],
        ..Transform::IDENTITY
    };
    frame.push_instance(BoxInstance {
        rect: [cx - len / 2.0, cy - t / 2.0, len, t],
        color,
        radii: [t / 2.0; 4],
        transform,
        smooth: 0.0,
    });
}

/// Paints a placed scene and records what the runtime hit-tests.
struct Painter<'a> {
    palette: Palette,
    frame: Option<&'a mut RenderFrame>,
    items: &'a mut Vec<FocusItem>,
    rows: &'a mut Vec<Row>,
    edit: &'a mut EditStore,
    composition: Option<&'a Composition>,
    size: (f32, f32),
    focus: Option<FocusTarget>,
    pressed: Option<FocusTarget>,
    scroll: f32,
    row: u32,
    seq: u64,
}

impl Painter<'_> {
    fn push_access(&mut self, mut node: AccessNode, focused: bool) {
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        if !frame.access_wanted() {
            return;
        }
        let Some(tree) = frame.access_mut() else {
            return;
        };
        if focused {
            tree.focus = Some(node.id);
            node.flags.insert(AccessFlags::FOCUSED);
        }
        tree.nodes.push(node);
    }

    fn visible(&self, y: f32, height: f32) -> bool {
        y < self.size.1 && y + height > 0.0
    }

    fn node(&mut self, scene: &Scene, id: usize) {
        let item = &scene.items[id];
        let [x, top, width, height] = scene.rects[id];
        let y = top - self.scroll;
        match item.kind {
            Kind::Spacer => {}
            Kind::Container => {
                if let (Some(bg), Some(frame)) = (item.style.bg, self.frame.as_deref_mut())
                    && width > 0.0
                    && height > 0.0
                    && y < self.size.1
                    && y + height > 0.0
                {
                    frame.push_instance(BoxInstance {
                        rect: [x, y, width, height],
                        color: bg,
                        radii: item.style.radius.map(|r| r.max(0.0)),
                        transform: Transform::IDENTITY,
                        smooth: 0.0,
                    });
                }
                for &child in &item.children {
                    self.node(scene, child);
                }
            }
            Kind::Text | Kind::Button(_) => self.label(item, [x, top, width, height]),
            Kind::TextField { control, enabled } => {
                self.text_field(item, control, enabled, [x, top, width, height]);
            }
            Kind::Toggle {
                control,
                checked,
                enabled,
            } => self.toggle(control, checked, enabled, [x, top, width, height]),
            Kind::Checkbox {
                control,
                checked,
                indeterminate,
                enabled,
            } => self.checkbox(
                item,
                control,
                checked,
                indeterminate,
                enabled,
                [x, top, width, height],
            ),
            Kind::Slider {
                control,
                value,
                min,
                max,
                step,
                enabled,
            } => self.slider(
                control,
                value,
                min,
                max,
                step,
                enabled,
                [x, top, width, height],
            ),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn label(&mut self, item: &scene::Item, [x, top, width, height]: [f32; 4]) {
        let action = match item.kind {
            Kind::Button(action) => Some(action),
            _ => None,
        };
        let row = self.row;
        self.row = self.row.saturating_add(1);
        self.rows.push(Row { top, height });
        let y = top - self.scroll;
        if let Some(id) = action {
            self.items.push(FocusItem {
                top,
                left: x,
                width,
                height,
                row,
                enabled: true,
                kind: FocusKind::Button { action: id },
            });
        }
        if let Some(id) = action.map_or(Some(AccessId(row)), button_access_id) {
            let mut text = String::with_capacity(item.label.len());
            text.push_str(&item.label);
            let mut actions = AccessActions::SCROLL_INTO_VIEW;
            let mut flags = AccessFlags::empty();
            if action.is_some() {
                flags.insert(AccessFlags::FOCUSABLE);
                actions.insert(AccessActions::PRESS);
                actions.insert(AccessActions::FOCUS);
            }
            let focused = action.is_some() && self.focus == action.map(FocusTarget::Button);
            self.push_access(
                AccessNode {
                    id,
                    parent: None,
                    role: if action.is_some() {
                        AccessRole::Button
                    } else {
                        AccessRole::Label
                    },
                    name: Some(text),
                    description: None,
                    value: None,
                    text: None,
                    bounds: Rect::new(x, y, width, height),
                    flags,
                    actions,
                    live: AccessLive::Off,
                    described_by: None,
                    foreign: None,
                },
                focused,
            );
        }
        if !self.visible(y, height) || width <= 0.0 {
            return;
        }
        let pressed = self.pressed;
        let focus = self.focus;
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        if let Some(id) = action {
            let target = FocusTarget::Button(id);
            let color = if pressed == Some(target) {
                self.palette.pressed
            } else if focus == Some(target) {
                self.palette.focus
            } else {
                item.style.bg.unwrap_or(self.palette.look.accent)
            };
            frame.push_instance(BoxInstance {
                rect: [x, y, width, height],
                color,
                radii: item.style.radius.map(|r| r.max(0.0)),
                transform: Transform::IDENTITY,
                smooth: 0.0,
            });
        }
        let inset = if action.is_some() { BUTTON_INSET } else { 0.0 };
        if width <= 2.0 * inset {
            return;
        }
        let size = item.style.size.unwrap_or(17.0);
        let mut text = frame.text_buffer();
        text.push_str(&item.label);
        frame.push_text_wrapped(
            TextLine {
                x: x + inset,
                y: y + ((height - TypeSpacing::default().line_px(size)) / 2.0).max(0.0),
                text,
                font_size: size,
                weight: if action.is_some() { 600 } else { 400 },
                family: None,
                variations: None,
                spacing: TypeSpacing::default(),
                color: if let Some(color) = item.style.color {
                    color
                } else if action.is_some() {
                    self.palette.mark
                } else {
                    self.palette.look.ink
                },
                align: if action.is_some() {
                    TextAlign::Center
                } else {
                    TextAlign::Start
                },
                max_lines: 1,
                ellipsis: true,
                dirty: true,
            },
            Some(width - 2.0 * inset),
        );
    }

    #[allow(clippy::too_many_lines)]
    fn text_field(
        &mut self,
        item: &scene::Item,
        control: usize,
        enabled: bool,
        [x, top, width, height]: [f32; 4],
    ) {
        let row = self.row;
        self.row = self.row.saturating_add(1);
        self.rows.push(Row { top, height });
        let y = top - self.scroll;
        let font_size = item.style.size.unwrap_or(CONTROL_FONT_SIZE).max(1.0);
        let mut stored_value = String::with_capacity(item.label.len());
        stored_value.push_str(&item.label);
        self.items.push(FocusItem {
            top,
            left: x,
            width,
            height,
            row,
            enabled,
            kind: FocusKind::TextField {
                control,
                value: stored_value,
                font_size,
            },
        });
        let focused = enabled && self.focus == Some(FocusTarget::Control(control));
        let key = u32::try_from(control).ok();
        let preedit = self
            .composition
            .filter(|c| focused && c.owner == control && !c.text.is_empty());

        let mut caret_rel = 0.0_f32;
        let mut selection: Option<(f32, f32)> = None;
        let mut scroll_x = 0.0_f32;
        let mut caret_at = item.label.len();
        let mut preedit_w = 0.0_f32;
        let mut preedit_cursor: Option<(f32, f32)> = None;
        let view_w = (width - FIELD_INSET * 2.0).max(1.0);
        let font = field_font(font_size);
        let mut measure = |t: &str| measure_text(t, font_size);

        if let Some(elem) = key {
            if focused {
                if let Some(comp) = preedit {
                    preedit_w = measure(&comp.text);
                    preedit_cursor = comp.cursor.map(|(b, e)| {
                        let at = |upto: usize| {
                            measure(&comp.text[..floor_char_boundary(&comp.text, upto)])
                        };
                        (at(b), at(e))
                    });
                }
                let state = self.edit.state(elem);
                state.multiline = false;
                state.sync_and_select(&item.label);
                state.seen = self.seq;
                caret_at = state.caret;
                caret_rel = state.x_of(&item.label, &font, state.caret, &mut measure);
                let total_w = state.x_of(&item.label, &font, item.label.len(), &mut measure);
                if state.has_selection() && preedit.is_none() {
                    let (lo, hi) = state.range();
                    selection = Some((
                        state.x_of(&item.label, &font, lo, &mut measure),
                        state.x_of(&item.label, &font, hi, &mut measure),
                    ));
                }
                let cursor_x = caret_rel + preedit_cursor.map_or(preedit_w, |(_, e)| e);
                state.follow_caret(cursor_x, total_w + preedit_w, view_w);
                scroll_x = state.scroll;
            } else if !self.edit.is_empty() {
                self.edit.touch(elem, self.seq);
            }
        }

        if let Some(id) = control_access_id(control) {
            let mut flags = AccessFlags::empty();
            let mut actions = AccessActions::SCROLL_INTO_VIEW;
            if enabled {
                flags.insert(AccessFlags::FOCUSABLE);
                actions.insert(AccessActions::FOCUS);
                actions.insert(AccessActions::SET_VALUE);
                actions.insert(AccessActions::SET_SELECTION);
            } else {
                flags.insert(AccessFlags::DISABLED);
            }
            let mut access_text = AccessText {
                runs: access_runs(&item.label, &[0]),
                selection: None,
            };
            if let Some(elem) = key
                && let Some((anchor, caret)) = self.edit.get(elem).map(|s| s.ends_in(&item.label))
            {
                access_text.selection = Some(AccessSelection {
                    anchor: access_text.point(anchor),
                    focus: access_text.point(caret),
                });
            }
            let name = (!item.placeholder.is_empty()).then(|| {
                let mut hint = String::with_capacity(item.placeholder.len());
                hint.push_str(&item.placeholder);
                hint
            });
            let mut value_copy = String::with_capacity(item.label.len());
            value_copy.push_str(&item.label);
            self.push_access(
                AccessNode {
                    id,
                    parent: None,
                    role: AccessRole::TextInput,
                    name,
                    description: None,
                    value: Some(AccessValue::Text(value_copy)),
                    text: Some(access_text),
                    bounds: Rect::new(x, y, width, height),
                    flags,
                    actions,
                    live: AccessLive::Off,
                    described_by: None,
                    foreign: None,
                },
                focused,
            );
        }

        if !self.visible(y, height) || width <= 0.0 {
            return;
        }
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        let border_color = if focused {
            self.palette.focus
        } else {
            dim_alpha(self.palette.muted, enabled)
        };
        frame.push_instance(BoxInstance {
            rect: [x, y, width, height],
            color: border_color,
            radii: [6.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        let bg = if enabled {
            self.palette.field
        } else {
            self.palette.field_off
        };
        frame.push_instance(BoxInstance {
            rect: [
                x + 1.5,
                y + 1.5,
                (width - 3.0).max(0.0),
                (height - 3.0).max(0.0),
            ],
            color: bg,
            radii: [5.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        if focused {
            frame.push_instance(BoxInstance {
                rect: [x, y + height - 2.0, width, 2.0],
                color: self.palette.look.accent,
                radii: [0.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            });
        }
        let text_x = x + FIELD_INSET;
        let origin_x = text_x - scroll_x;
        let text_y = y + ((height - font_size) / 2.0).max(0.0);
        let line_y = y + ((height - TypeSpacing::default().line_px(font_size)) / 2.0).max(0.0);
        frame.begin_clip(Rect::new(text_x, y, view_w, height));
        if let Some((x0, x1)) = selection.filter(|(a, b)| b > a) {
            frame.push_instance(BoxInstance {
                rect: [origin_x + x0, text_y - 1.0, x1 - x0, font_size + 2.0],
                color: self.palette.selection,
                radii: [0.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            });
        }
        let is_placeholder = item.label.is_empty() && preedit.is_none();
        let value_color = dim_alpha(item.style.color.unwrap_or(self.palette.look.ink), enabled);
        let text_color = if is_placeholder {
            [
                value_color[0],
                value_color[1],
                value_color[2],
                value_color[3] * 0.55,
            ]
        } else {
            value_color
        };
        let push_run = |frame: &mut RenderFrame, run_x: f32, content: &str, color: [f32; 4]| {
            if !content.is_empty() {
                let mut buf = frame.text_buffer();
                buf.push_str(content);
                frame.push_text(TextLine {
                    x: run_x,
                    y: line_y,
                    text: buf,
                    font_size,
                    weight: 400,
                    family: None,
                    variations: None,
                    spacing: TypeSpacing::default(),
                    color,
                    align: TextAlign::Start,
                    max_lines: 1,
                    ellipsis: false,
                    dirty: true,
                });
            }
        };
        if let Some(comp) = preedit {
            let split = caret_at.min(item.label.len());
            let (head, tail) = item.label.split_at(split);
            push_run(frame, origin_x, head, text_color);
            push_run(frame, origin_x + caret_rel, &comp.text, text_color);
            push_run(frame, origin_x + caret_rel + preedit_w, tail, text_color);
            frame.push_instance(BoxInstance {
                rect: [
                    origin_x + caret_rel,
                    line_y + font_size + 1.0,
                    preedit_w,
                    1.0,
                ],
                color: text_color,
                radii: [0.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            });
            if let Some((b, e)) = preedit_cursor.filter(|(b, e)| e > b) {
                frame.push_instance(BoxInstance {
                    rect: [
                        origin_x + caret_rel + b,
                        line_y + font_size + 1.0,
                        e - b,
                        2.0,
                    ],
                    color: text_color,
                    radii: [0.0; 4],
                    transform: Transform::IDENTITY,
                    smooth: 0.0,
                });
            }
        } else if is_placeholder {
            push_run(frame, origin_x, &item.placeholder, text_color);
        } else {
            push_run(frame, origin_x, &item.label, text_color);
        }
        if focused {
            let caret_x = origin_x + caret_rel + preedit_cursor.map_or(preedit_w, |(_, e)| e) - 0.5;
            let caret_visible = preedit.is_none_or(|c| c.cursor.is_some());
            if caret_visible {
                frame.push_instance(BoxInstance {
                    rect: [caret_x, text_y, 1.5, font_size],
                    color: value_color,
                    radii: [0.0; 4],
                    transform: Transform::IDENTITY,
                    smooth: 0.0,
                });
            }
            frame.set_text_input(TextInputState {
                caret: Rect::new(caret_x, text_y, 1.5, font_size),
            });
        }
        frame.end_clip();
    }

    fn toggle(
        &mut self,
        control: usize,
        checked: bool,
        enabled: bool,
        [x, top, width, height]: [f32; 4],
    ) {
        let row = self.row;
        self.row = self.row.saturating_add(1);
        self.rows.push(Row { top, height });
        let y = top - self.scroll;
        self.items.push(FocusItem {
            top,
            left: x,
            width,
            height,
            row,
            enabled,
            kind: FocusKind::Toggle { control },
        });
        let focused = enabled && self.focus == Some(FocusTarget::Control(control));
        if let Some(id) = control_access_id(control) {
            let mut flags = AccessFlags::empty();
            let mut actions = AccessActions::SCROLL_INTO_VIEW;
            if enabled {
                flags.insert(AccessFlags::FOCUSABLE);
                actions.insert(AccessActions::PRESS);
                actions.insert(AccessActions::FOCUS);
            } else {
                flags.insert(AccessFlags::DISABLED);
            }
            self.push_access(
                AccessNode {
                    id,
                    parent: None,
                    role: AccessRole::Switch,
                    name: None,
                    description: None,
                    value: Some(AccessValue::Toggled(checked)),
                    text: None,
                    bounds: Rect::new(x, y, width, height),
                    flags,
                    actions,
                    live: AccessLive::Off,
                    described_by: None,
                    foreign: None,
                },
                focused,
            );
        }
        if !self.visible(y, height) || width <= 0.0 {
            return;
        }
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        let track_color = if checked {
            if focused {
                self.palette.focus
            } else {
                self.palette.look.accent
            }
        } else {
            self.palette.muted
        };
        let radius = height / 2.0;
        frame.push_instance(BoxInstance {
            rect: [x, y, width, height],
            color: dim_alpha(track_color, enabled),
            radii: [radius; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        let pad = (height * 0.12).max(2.0);
        let thumb_size = (height - pad * 2.0).max(2.0);
        let thumb_x = if checked {
            x + width - thumb_size - pad
        } else {
            x + pad
        };
        frame.push_instance(BoxInstance {
            rect: [thumb_x, y + pad, thumb_size, thumb_size],
            color: dim_alpha([1.0; 4], enabled),
            radii: [thumb_size / 2.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
    }

    #[allow(clippy::too_many_lines)]
    fn checkbox(
        &mut self,
        item: &scene::Item,
        control: usize,
        checked: Option<bool>,
        indeterminate: bool,
        enabled: bool,
        [x, top, width, height]: [f32; 4],
    ) {
        let row = self.row;
        self.row = self.row.saturating_add(1);
        self.rows.push(Row { top, height });
        let y = top - self.scroll;
        let interactive = checked.is_some();
        let checked = checked.unwrap_or(false);
        if interactive {
            self.items.push(FocusItem {
                top,
                left: x,
                width,
                height,
                row,
                enabled,
                kind: FocusKind::Checkbox { control },
            });
        }
        let focused = interactive && enabled && self.focus == Some(FocusTarget::Control(control));
        if let Some(id) = control_access_id(control) {
            let mut flags = AccessFlags::empty();
            let mut actions = AccessActions::empty();
            if interactive {
                actions.insert(AccessActions::SCROLL_INTO_VIEW);
            }
            if checked {
                flags.insert(AccessFlags::CHECKED);
            }
            if indeterminate {
                flags.insert(AccessFlags::MIXED);
            }
            if interactive && enabled {
                flags.insert(AccessFlags::FOCUSABLE);
                actions.insert(AccessActions::PRESS);
                actions.insert(AccessActions::FOCUS);
            } else if !enabled {
                flags.insert(AccessFlags::DISABLED);
            }
            self.push_access(
                AccessNode {
                    id,
                    parent: None,
                    role: AccessRole::CheckBox,
                    name: None,
                    description: None,
                    value: None,
                    text: None,
                    bounds: Rect::new(x, y, width, height),
                    flags,
                    actions,
                    live: AccessLive::Off,
                    described_by: None,
                    foreign: None,
                },
                focused,
            );
        }
        if !self.visible(y, height) || width <= 0.0 {
            return;
        }
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        let side = width.min(height);
        let ox = x + (width - side) / 2.0;
        let oy = y + (height - side) / 2.0;
        let filled = checked || indeterminate;
        let fill = if filled {
            item.style.bg.unwrap_or(if focused {
                self.palette.focus
            } else {
                self.palette.look.accent
            })
        } else {
            self.palette.muted
        };
        frame.push_instance(BoxInstance {
            rect: [ox, oy, side, side],
            color: dim_alpha(fill, enabled),
            radii: [(side * 0.18).max(2.0); 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        let mark_color = dim_alpha(item.style.color.unwrap_or(self.palette.mark), enabled);
        if indeterminate {
            let bar_w = side * 0.5;
            let bar_h = (side * 0.12).max(2.0);
            frame.push_instance(BoxInstance {
                rect: [
                    ox + (side - bar_w) / 2.0,
                    oy + (side - bar_h) / 2.0,
                    bar_w,
                    bar_h,
                ],
                color: mark_color,
                radii: [bar_h / 2.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            });
        } else if checked {
            let t = (side * 0.13).max(2.0);
            push_stroke_quad(
                frame,
                [ox + side * 0.26, oy + side * 0.52],
                [ox + side * 0.44, oy + side * 0.70],
                t,
                mark_color,
            );
            push_stroke_quad(
                frame,
                [ox + side * 0.41, oy + side * 0.70],
                [ox + side * 0.76, oy + side * 0.32],
                t,
                mark_color,
            );
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn slider(
        &mut self,
        control: usize,
        value: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
        enabled: bool,
        [x, top, width, height]: [f32; 4],
    ) {
        let row = self.row;
        self.row = self.row.saturating_add(1);
        self.rows.push(Row { top, height });
        let y = top - self.scroll;
        self.items.push(FocusItem {
            top,
            left: x,
            width,
            height,
            row,
            enabled,
            kind: FocusKind::Slider {
                control,
                value,
                min,
                max,
                step,
            },
        });
        let focused = enabled && self.focus == Some(FocusTarget::Control(control));
        if let Some(id) = control_access_id(control) {
            let mut flags = AccessFlags::empty();
            let mut actions = AccessActions::SCROLL_INTO_VIEW;
            if enabled {
                flags.insert(AccessFlags::FOCUSABLE);
                actions.insert(AccessActions::FOCUS);
                actions.insert(AccessActions::SET_VALUE);
                actions.insert(AccessActions::INCREMENT);
                actions.insert(AccessActions::DECREMENT);
            } else {
                flags.insert(AccessFlags::DISABLED);
            }
            self.push_access(
                AccessNode {
                    id,
                    parent: None,
                    role: AccessRole::Slider,
                    name: None,
                    description: None,
                    value: Some(AccessValue::Number {
                        value,
                        min,
                        max,
                        step,
                    }),
                    text: None,
                    bounds: Rect::new(x, y, width, height),
                    flags,
                    actions,
                    live: AccessLive::Off,
                    described_by: None,
                    foreign: None,
                },
                focused,
            );
        }
        if !self.visible(y, height) || width <= 0.0 {
            return;
        }
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        let t = slider_ratio(value, min, max);
        let accent = if focused {
            self.palette.focus
        } else {
            self.palette.look.accent
        };
        let track_h = (height * 0.28).clamp(4.0, 8.0);
        let track_y = y + (height - track_h) / 2.0;
        let track_r = track_h / 2.0;
        frame.push_instance(BoxInstance {
            rect: [x, track_y, width, track_h],
            color: dim_alpha(self.palette.muted, enabled),
            radii: [track_r; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        let fill_w = t * width;
        if fill_w > 0.0 {
            frame.push_instance(BoxInstance {
                rect: [x, track_y, fill_w, track_h],
                color: dim_alpha(accent, enabled),
                radii: [track_r; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            });
        }
        let thumb_size = (height * 0.85).clamp(14.0, 22.0);
        let thumb_x = x + t * (width - thumb_size);
        let thumb_y = y + (height - thumb_size) / 2.0;
        frame.push_instance(BoxInstance {
            rect: [thumb_x, thumb_y, thumb_size, thumb_size],
            color: dim_alpha(accent, enabled),
            radii: [thumb_size / 2.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        let inner = (thumb_size - 5.0).max(2.0);
        frame.push_instance(BoxInstance {
            rect: [thumb_x + 2.5, thumb_y + 2.5, inner, inner],
            color: dim_alpha([1.0; 4], enabled),
            radii: [inner / 2.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
    }
}

/// Logic-thread state for a compiled view. Use [`LogicRuntime::evaluate_tick`]
/// directly to drive the same model and frame builder without a window.
pub struct Runtime<V> {
    controllers: Option<controllers::Controllers>,
    view: V,
    size: (f32, f32),
    window: Window,
    items: Vec<FocusItem>,
    rows: Vec<Row>,
    edit: EditStore,
    clipboard: Box<dyn Clipboard>,
    composition: Option<Composition>,
    scroll: f32,
    content_height: f32,
    pressed: Option<(PointerId, FocusTarget)>,
    dragging_field: Option<(PointerId, usize)>,
    dragging_slider: Option<(PointerId, usize)>,
    focus: Option<FocusTarget>,
    dirty: bool,
    seq: u64,
    epoch: std::time::Instant,
    now_ms: u64,
}

impl<V: View> Runtime<V> {
    /// Set the initial viewport in logical pixels.
    pub fn new(view: V, size: (f32, f32)) -> Self {
        Self::within(view, size, Window::default())
    }

    /// [`new`](Self::new), with what is known already of what is around it.
    fn within(mut view: V, size: (f32, f32), window: Window) -> Self {
        let window = Window {
            width: f64::from(size.0),
            height: f64::from(size.1),
            ..window
        };
        if let Some(update) = view.window(window) {
            Self::report_overflow(update.overflow);
        }
        Self {
            controllers: None,
            view,
            size,
            window,
            items: Vec::new(),
            rows: Vec::new(),
            edit: EditStore::default(),
            clipboard: Box::new(MemoryClipboard::new()),
            composition: None,
            scroll: 0.0,
            content_height: 0.0,
            pressed: None,
            dragging_field: None,
            dragging_slider: None,
            focus: None,
            dirty: true,
            seq: 0,
            epoch: std::time::Instant::now(),
            now_ms: 0,
        }
    }

    fn elapsed_ms(&mut self, now: std::time::Instant) -> u64 {
        let ms = u64::try_from(now.saturating_duration_since(self.epoch).as_millis())
            .unwrap_or(u64::MAX);
        self.now_ms = self.now_ms.max(ms);
        self.now_ms
    }

    fn deadline(&self) -> Option<std::time::Instant> {
        self.view
            .next_wake()
            .map(|ms| self.epoch + std::time::Duration::from_millis(ms))
    }

    #[cfg(test)]
    fn evaluate_tick_at(
        &mut self,
        frame: &mut RenderFrame,
        events: &[InputEvent],
        now: std::time::Instant,
    ) {
        let _ = self.advance_timers(now);
        self.evaluate_tick_inner(frame, events);
    }

    /// Supply the clipboard used for copy, cut and paste inside text fields.
    pub fn set_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.clipboard = clipboard;
    }

    fn hit(&self, (x, y): (f32, f32)) -> Option<usize> {
        if x < 0.0 || y < 0.0 || y >= self.size.1 {
            return None;
        }
        self.items
            .iter()
            .position(|item| item.enabled && item.contains(x, y, self.scroll))
    }

    fn find_target(&self, target: FocusTarget) -> Option<usize> {
        self.items.iter().position(|item| item.target() == target)
    }

    fn reveal(&mut self, row: u32) {
        let Some(bounds) = self.rows.get(row as usize) else {
            return;
        };
        let prev = self.scroll;
        if bounds.top < self.scroll {
            self.scroll = bounds.top;
        } else if bounds.top + bounds.height > self.scroll + self.size.1 {
            self.scroll = bounds.top + bounds.height - self.size.1;
        }
        self.scroll = self
            .scroll
            .clamp(0.0, (self.content_height - self.size.1).max(0.0));
        if (self.scroll - prev).abs() > f32::EPSILON {
            self.dirty = true;
        }
    }

    fn focus_item(&mut self, index: usize) {
        let Some(item) = self.items.get(index) else {
            return;
        };
        if !item.enabled {
            return;
        }
        let target = item.target();
        let row = item.row;
        if self.focus != Some(target) {
            self.focus = Some(target);
            self.dirty = true;
        }
        self.reveal(row);
    }

    fn report_overflow(span: Option<std::ops::Range<u32>>) {
        if let Some(span) = span {
            eprintln!(
                "Byld integer overflow at bytes {}..{}",
                span.start, span.end
            );
        }
    }

    fn activate_button(&mut self, id: usize) {
        if !self
            .items
            .iter()
            .any(|item| item.target() == FocusTarget::Button(id))
        {
            return;
        }
        Self::report_overflow(self.view.activate(id));
        self.dirty = true;
        self.refresh_rows();
    }

    fn send_input(&mut self, event: Input<'_>) {
        Self::report_overflow(self.view.input(event));
        self.dirty = true;
        self.refresh_rows();
    }

    fn refresh_rows(&mut self) {
        self.seq = self.seq.wrapping_add(1);
        self.items.clear();
        self.rows.clear();
        self.view
            .pressed_slider(self.dragging_slider.map(|(_, id)| id));
        let scene = Scene::build(self.size, |column| self.view.draw(column));
        let mut painter = Painter {
            palette: self.view.look().into(),
            frame: None,
            items: &mut self.items,
            rows: &mut self.rows,
            edit: &mut self.edit,
            composition: self.composition.as_ref(),
            size: self.size,
            focus: self.focus,
            pressed: None,
            scroll: self.scroll,
            row: 0,
            seq: self.seq,
        };
        painter.node(&scene, scene.root);
        self.edit.sweep(self.seq);
        self.content_height = scene.rects[scene.root][3];
        self.scroll = self
            .scroll
            .clamp(0.0, (self.content_height - self.size.1).max(0.0));
        if self
            .focus
            .is_some_and(|t| !self.items.iter().any(|i| i.enabled && i.target() == t))
        {
            self.focus = None;
            self.drop_unfocused_preedit();
            self.dirty = true;
        }
        if self
            .pressed
            .is_some_and(|(_, t)| !self.items.iter().any(|i| i.enabled && i.target() == t))
        {
            self.pressed = None;
        }
        if self.dragging_field.is_some_and(|(_, id)| {
            !self
                .items
                .iter()
                .any(|i| i.enabled && i.target() == FocusTarget::Control(id))
        }) {
            self.dragging_field = None;
        }
        if self.dragging_slider.is_some_and(|(_, id)| {
            !self
                .items
                .iter()
                .any(|i| i.enabled && i.target() == FocusTarget::Control(id))
        }) {
            self.dragging_slider = None;
        }
    }

    fn cycle_focus(&mut self, reverse: bool) {
        let focusable: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| item.enabled.then_some(i))
            .collect();
        if focusable.is_empty() {
            return;
        }
        let current = self
            .focus
            .and_then(|t| focusable.iter().position(|&i| self.items[i].target() == t));
        let n = focusable.len();
        let next = if reverse {
            (current.unwrap_or(0) + n - 1) % n
        } else {
            current.map_or(0, |i| (i + 1) % n)
        };
        self.focus_item(focusable[next]);
    }

    fn composing(&self) -> bool {
        self.composition.as_ref().is_some_and(|c| {
            !c.text.is_empty() && self.focus == Some(FocusTarget::Control(c.owner))
        })
    }

    fn drop_unfocused_preedit(&mut self) {
        if let Some(comp) = self.composition.as_mut()
            && self.focus != Some(FocusTarget::Control(comp.owner))
            && !comp.text.is_empty()
        {
            comp.text.clear();
            comp.cursor = None;
            self.dirty = true;
        }
    }

    fn slider_at(&mut self, control: usize, x: f32) {
        let Some(item) = self.find_target(FocusTarget::Control(control)) else {
            return;
        };
        let FocusKind::Slider { min, max, .. } = self.items[item].kind else {
            return;
        };
        let left = self.items[item].left;
        let width = self.items[item].width;
        if width <= 0.0 {
            return;
        }
        let t = f64::from(((x - left) / width).clamp(0.0, 1.0));
        let raw = min + t * (max - min);
        self.send_input(Input::Slide {
            control,
            value: raw,
        });
    }

    fn field_insert(&mut self, control: usize, text: &str, time_ms: u64) {
        let Some(index) = self.find_target(FocusTarget::Control(control)) else {
            return;
        };
        if !self.items[index].enabled {
            return;
        }
        let Ok(elem) = u32::try_from(control) else {
            return;
        };
        let Some(current) = (match &self.items[index].kind {
            FocusKind::TextField { value, .. } => Some(value.as_str()),
            _ => None,
        }) else {
            return;
        };
        let outcome = {
            let state = self.edit.state(elem);
            state.multiline = false;
            state.sync(current);
            state.insert(current, text, time_ms)
        };
        self.edit.note(&outcome);
        match outcome {
            Outcome::None => {}
            Outcome::Moved => self.dirty = true,
            Outcome::Value(new) => self.send_input(Input::Text {
                control,
                value: &new,
            }),
        }
    }

    fn field_key(&mut self, control: usize, key: &str, mods: KeyModifiers) {
        let Some(index) = self.find_target(FocusTarget::Control(control)) else {
            return;
        };
        if !self.items[index].enabled {
            return;
        }
        let Ok(elem) = u32::try_from(control) else {
            return;
        };
        let Some(current) = (match &self.items[index].kind {
            FocusKind::TextField { value, .. } => Some(value.as_str()),
            _ => None,
        }) else {
            return;
        };
        if key == "Enter" && !Keymap::here().is_shortcut(mods) {
            self.send_input(Input::Submit { control });
            return;
        }
        let outcome = {
            let state = self.edit.state(elem);
            state.multiline = false;
            state.sync(current);
            state.on_key_in(
                current,
                key,
                mods,
                Keymap::here(),
                &mut *self.clipboard,
                None,
            )
        };
        self.edit.note(&outcome);
        match outcome {
            Outcome::None => {}
            Outcome::Moved => self.dirty = true,
            Outcome::Value(new) => self.send_input(Input::Text {
                control,
                value: &new,
            }),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn access_action(&mut self, event: &InputEvent) {
        let Some(InputPayload::Access { element, action }) = &event.payload else {
            return;
        };
        let target_index = self
            .items
            .iter()
            .position(|item| item.access_id() == Some(AccessId(*element)));
        match action {
            AccessAction::Press => {
                if let Some(index) = target_index
                    && self.items[index].enabled
                {
                    let target = self.items[index].target();
                    let row = self.items[index].row;
                    self.focus = Some(target);
                    self.reveal(row);
                    match target {
                        FocusTarget::Button(id) => self.activate_button(id),
                        FocusTarget::Control(control) => {
                            if matches!(
                                self.items[index].kind,
                                FocusKind::Toggle { .. } | FocusKind::Checkbox { .. }
                            ) {
                                self.send_input(Input::Toggle { control });
                            }
                        }
                    }
                }
            }
            AccessAction::Focus => {
                if let Some(index) = target_index {
                    self.focus_item(index);
                }
            }
            AccessAction::SetText(text) => {
                if let Some(index) = target_index
                    && self.items[index].enabled
                    && let FocusKind::TextField { control, .. } = self.items[index].kind
                {
                    self.send_input(Input::Text {
                        control,
                        value: text,
                    });
                }
            }
            AccessAction::SetNumber(value) => {
                if let Some(index) = target_index
                    && self.items[index].enabled
                    && let FocusKind::Slider { control, .. } = self.items[index].kind
                {
                    Self::report_overflow(self.view.set_number(control, *value));
                    self.dirty = true;
                    self.refresh_rows();
                }
            }
            AccessAction::Increment | AccessAction::Decrement => {
                if let Some(index) = target_index
                    && self.items[index].enabled
                    && let FocusKind::Slider {
                        control,
                        value,
                        min,
                        max,
                        step,
                    } = self.items[index].kind
                {
                    let dir = if matches!(action, AccessAction::Increment) {
                        1.0
                    } else {
                        -1.0
                    };
                    self.send_input(Input::Slide {
                        control,
                        value: value + dir * slider_key_step(min, max, step),
                    });
                }
            }
            AccessAction::SetSelection(sel) => {
                if let Some(index) = target_index
                    && self.items[index].enabled
                    && let FocusKind::TextField { control, value, .. } = &self.items[index].kind
                    && let Ok(elem) = u32::try_from(*control)
                {
                    let access_text = AccessText {
                        runs: access_runs(value, &[0]),
                        selection: None,
                    };
                    let anchor = access_text.offset(sel.anchor).unwrap_or(value.len());
                    let caret = access_text.offset(sel.focus).unwrap_or(value.len());
                    self.edit.state(elem).requested = Some((anchor, caret));
                    let target = FocusTarget::Control(*control);
                    let row = self.items[index].row;
                    self.focus = Some(target);
                    self.reveal(row);
                    self.dirty = true;
                }
            }
            AccessAction::ScrollIntoView => {
                if let Some(index) = target_index {
                    let row = self.items[index].row;
                    self.reveal(row);
                } else if *element < CONTROL_ID_BASE {
                    self.reveal(*element);
                }
            }
        }
    }

    /// Tells the view of its window, if anything is new.
    fn tell(&mut self, window: Window) {
        if std::mem::replace(&mut self.window, window) == window {
            return;
        }
        if let Some(update) = self.view.window(window) {
            Self::report_overflow(update.overflow);
            self.dirty |= update.changed;
        }
    }

    #[allow(clippy::too_many_lines)]
    fn input_event(&mut self, event: &InputEvent) {
        if let Some(InputPayload::Bool(is)) = event.payload {
            let mut window = self.window;
            let said = match event.kind {
                EventKind::SystemScheme => Some(&mut window.system_dark),
                EventKind::ReducedMotion => Some(&mut window.reduced_motion),
                EventKind::WindowFocus => Some(&mut window.focused),
                _ => None,
            };
            if let Some(said) = said {
                *said = is;
                self.tell(window);
            }
        }
        match event.kind {
            EventKind::SurfaceResized => {
                self.size = event.pos;
                self.tell(Window {
                    width: f64::from(event.pos.0),
                    height: f64::from(event.pos.1),
                    ..self.window
                });
                self.dirty = true;
                self.refresh_rows();
                self.pressed = None;
                self.dragging_field = None;
                self.dragging_slider = None;
                if let Some(target) = self.focus
                    && let Some(index) = self.find_target(target)
                {
                    let row = self.items[index].row;
                    self.reveal(row);
                }
            }
            EventKind::Scroll | EventKind::Wheel => {
                let scale = if event.kind == EventKind::Wheel
                    && !matches!(
                        event.payload,
                        Some(InputPayload::Wheel { precise: true, .. })
                    ) {
                    40.0
                } else {
                    1.0
                };
                let prev = self.scroll;
                self.scroll = (self.scroll - event.delta.1 * scale)
                    .clamp(0.0, (self.content_height - self.size.1).max(0.0));
                if (self.scroll - prev).abs() > f32::EPSILON {
                    self.dirty = true;
                }
            }
            EventKind::AccessAction => self.access_action(event),
            EventKind::WindowFocus if matches!(event.payload, Some(InputPayload::Bool(false))) => {
                if self.pressed.is_some()
                    || self.focus.is_some()
                    || self.dragging_field.is_some()
                    || self.dragging_slider.is_some()
                {
                    self.dirty = true;
                }
                self.pressed = None;
                self.dragging_field = None;
                self.dragging_slider = None;
                self.focus = None;
                self.drop_unfocused_preedit();
            }
            EventKind::Composition => {
                let Some(InputPayload::Preedit { text, cursor }) = &event.payload else {
                    return;
                };
                if text.is_empty() {
                    if let Some(comp) = self.composition.as_mut() {
                        comp.text.clear();
                        comp.cursor = None;
                        self.dirty = true;
                    }
                } else if let Some(FocusTarget::Control(owner)) = self.focus
                    && self
                        .find_target(FocusTarget::Control(owner))
                        .is_some_and(|i| matches!(self.items[i].kind, FocusKind::TextField { .. }))
                {
                    let mut owned = String::with_capacity(text.len());
                    owned.push_str(text);
                    self.composition = Some(Composition {
                        owner,
                        text: owned,
                        cursor: *cursor,
                    });
                    self.dirty = true;
                }
            }
            EventKind::CompositionCommit => {
                let target = self
                    .composition
                    .take()
                    .map(|c| c.owner)
                    .or(match self.focus {
                        Some(FocusTarget::Control(id)) => Some(id),
                        _ => None,
                    });
                if let (Some(control), Some(InputPayload::Key(text))) = (target, &event.payload) {
                    self.field_insert(control, text, event.time_ms);
                    self.dirty = true;
                }
            }
            EventKind::CompositionEnd => {
                if self.composition.take().is_some() {
                    self.dirty = true;
                }
            }
            EventKind::TextInput => {
                if Keymap::here().is_shortcut(event.mods) {
                    return;
                }
                if let (Some(FocusTarget::Control(control)), Some(InputPayload::Key(text))) =
                    (self.focus, &event.payload)
                {
                    self.field_insert(control, text, event.time_ms);
                }
            }
            EventKind::PointerDown
                if self.pressed.is_none()
                    && self.dragging_field.is_none()
                    && self.dragging_slider.is_none()
                    && event.button == Some(PointerButton::Left) =>
            {
                let hit = self.hit(event.pos);
                let next_focus = hit.map(|i| self.items[i].target());
                if next_focus != self.focus {
                    self.focus = next_focus;
                    self.dirty = true;
                    self.drop_unfocused_preedit();
                }
                if let Some(index) = hit {
                    match &self.items[index].kind {
                        FocusKind::Button { action } => {
                            self.pressed = Some((event.pointer, FocusTarget::Button(*action)));
                            self.dirty = true;
                        }
                        FocusKind::Toggle { control } | FocusKind::Checkbox { control } => {
                            self.pressed = Some((event.pointer, FocusTarget::Control(*control)));
                            self.dirty = true;
                        }
                        FocusKind::Slider { control, .. } => {
                            let control = *control;
                            self.dragging_slider = Some((event.pointer, control));
                            self.slider_at(control, event.pos.0);
                        }
                        FocusKind::TextField {
                            control,
                            value,
                            font_size,
                        } => {
                            let control = *control;
                            let left = self.items[index].left;
                            let font_size = *font_size;
                            self.dragging_field = Some((event.pointer, control));
                            if let Ok(elem) = u32::try_from(control) {
                                let font = field_font(font_size);
                                let state = self.edit.state(elem);
                                state.multiline = false;
                                state.sync(value);
                                let at = event.pos.0 - (left + FIELD_INSET) + state.scroll;
                                let out =
                                    state.press(value, &font, at, event.mods.shift, &mut |t| {
                                        measure_text(t, font_size)
                                    });
                                if !matches!(out, Outcome::None) {
                                    self.dirty = true;
                                }
                            }
                        }
                    }
                }
            }
            EventKind::PointerMove => {
                if let Some((pointer, control)) = self.dragging_slider
                    && pointer == event.pointer
                {
                    self.slider_at(control, event.pos.0);
                } else if let Some((pointer, control)) = self.dragging_field
                    && pointer == event.pointer
                    && let Some(index) = self.find_target(FocusTarget::Control(control))
                    && let FocusKind::TextField {
                        value, font_size, ..
                    } = &self.items[index].kind
                    && let Ok(elem) = u32::try_from(control)
                {
                    let left = self.items[index].left;
                    let font_size = *font_size;
                    let font = field_font(font_size);
                    let state = self.edit.state(elem);
                    state.sync(value);
                    let at = event.pos.0 - (left + FIELD_INSET) + state.scroll;
                    let out =
                        state.drag(value, &font, at, None, &mut |t| measure_text(t, font_size));
                    if !matches!(out, Outcome::None) {
                        self.dirty = true;
                    }
                }
            }
            EventKind::PointerUp if event.button == Some(PointerButton::Left) => {
                if let Some((pointer, _)) = self.dragging_slider
                    && pointer == event.pointer
                {
                    self.dragging_slider = None;
                }
                if let Some((pointer, control)) = self.dragging_field
                    && pointer == event.pointer
                {
                    self.dragging_field = None;
                    if let Ok(elem) = u32::try_from(control)
                        && let Some(state) = self.edit.get_mut(elem)
                    {
                        state.dragging = false;
                    }
                }
                if let Some((pointer, target)) = self.pressed
                    && pointer == event.pointer
                {
                    self.pressed = None;
                    self.dirty = true;
                    if self.hit(event.pos).map(|i| self.items[i].target()) == Some(target) {
                        match target {
                            FocusTarget::Button(id) => self.activate_button(id),
                            FocusTarget::Control(control) => {
                                self.send_input(Input::Toggle { control });
                            }
                        }
                    }
                }
            }
            EventKind::KeyDown => {
                let Some(InputPayload::Key(key)) = &event.payload else {
                    return;
                };
                if self.composing()
                    && matches!(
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
                    )
                {
                    return;
                }
                if key == "Tab" && !event.mods.ctrl && !event.mods.alt && !event.mods.meta {
                    if !event.repeat {
                        self.cycle_focus(event.mods.shift);
                        self.drop_unfocused_preedit();
                    }
                    return;
                }
                let Some(target) = self.focus else {
                    return;
                };
                match target {
                    FocusTarget::Button(id)
                        if !event.repeat
                            && !event.mods.ctrl
                            && !event.mods.alt
                            && !event.mods.meta
                            && matches!(key.as_str(), "Enter" | "Space" | " ") =>
                    {
                        self.activate_button(id);
                    }
                    FocusTarget::Control(control) => {
                        let Some(index) = self.find_target(target) else {
                            return;
                        };
                        match self.items[index].kind {
                            FocusKind::TextField { .. } => {
                                self.field_key(control, key, event.mods);
                            }
                            FocusKind::Toggle { .. } | FocusKind::Checkbox { .. }
                                if !event.repeat
                                    && !event.mods.ctrl
                                    && !event.mods.alt
                                    && !event.mods.meta
                                    && matches!(
                                        key.as_str(),
                                        "Enter" | "Space" | " " | "Spacebar"
                                    ) =>
                            {
                                self.send_input(Input::Toggle { control });
                            }
                            FocusKind::Slider {
                                value,
                                min,
                                max,
                                step,
                                ..
                            } if !event.mods.ctrl && !event.mods.alt && !event.mods.meta => {
                                let dir = match key.as_str() {
                                    "ArrowRight" | "ArrowUp" => 1.0,
                                    "ArrowLeft" | "ArrowDown" => -1.0,
                                    _ => return,
                                };
                                self.send_input(Input::Slide {
                                    control,
                                    value: value + dir * slider_key_step(min, max, step),
                                });
                            }
                            _ => {}
                        }
                    }
                    FocusTarget::Button(_) => {}
                }
            }
            _ => {}
        }
    }
}

impl<V: View> Runtime<V> {
    fn dispatch(&mut self) {
        if let Some(c) = &mut self.controllers {
            c.dispatch(self.view.take_orders());
        }
    }

    fn evaluate_tick_inner(&mut self, frame: &mut RenderFrame, events: &[InputEvent]) {
        let mut saw_access = false;
        for event in events {
            if matches!(event.kind, EventKind::AccessAction) {
                saw_access = true;
            }
            self.input_event(event);
            self.dispatch();
        }
        let needs_draw =
            self.dirty || saw_access || self.view.animates() || frame.instances().is_empty();
        if !needs_draw {
            return;
        }
        self.dirty = false;
        self.seq = self.seq.wrapping_add(1);
        self.items.clear();
        self.rows.clear();
        frame.request_full_redraw();
        if frame.access_wanted() {
            frame.begin_access();
        }
        self.view
            .pressed_slider(self.dragging_slider.map(|(_, id)| id));
        let scene = Scene::build(self.size, |column| self.view.draw(column));
        // Read once the view has drawn, which is what moves its colours on.
        let look = self.view.look();
        frame.push_instance(BoxInstance {
            rect: [0.0, 0.0, self.size.0, self.size.1],
            color: look.ground,
            radii: [0.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        let mut painter = Painter {
            palette: look.into(),
            frame: Some(frame),
            items: &mut self.items,
            rows: &mut self.rows,
            edit: &mut self.edit,
            composition: self.composition.as_ref(),
            size: self.size,
            focus: self.focus,
            pressed: self.pressed.map(|(_, t)| t),
            scroll: self.scroll,
            row: 0,
            seq: self.seq,
        };
        painter.node(&scene, scene.root);
        self.edit.sweep(self.seq);
        self.content_height = scene.rects[scene.root][3];
        self.scroll = self
            .scroll
            .clamp(0.0, (self.content_height - self.size.1).max(0.0));
    }
}

impl<V: View> LogicRuntime for Runtime<V> {
    fn apply_io_results(&mut self, results: Vec<byard_core::relay::IoResult>) -> bool {
        let Some(c) = &mut self.controllers else {
            return false;
        };
        let replies = c.replies(results);
        let Some(update) = self.view.answer(replies) else {
            return false;
        };
        self.dispatch();
        Self::report_overflow(update.overflow);
        self.dirty |= update.changed;
        update.changed
    }

    fn next_wake(&self) -> Option<std::time::Instant> {
        self.deadline()
    }

    fn advance_timers(&mut self, now: std::time::Instant) -> bool {
        let ms = self.elapsed_ms(now);
        let update = self.view.advance(ms);
        self.dispatch();
        let Some(update) = update else {
            return false;
        };
        Self::report_overflow(update.overflow);
        if update.changed {
            self.dirty = true;
        }
        update.changed
    }

    fn wants_another_frame(&self) -> bool {
        self.view.animates()
    }

    fn at_rest(&self) -> Option<std::time::Duration> {
        if self.dirty || self.view.animates() {
            return None;
        }
        let Some(at) = self.deadline() else {
            // Nothing but a signal can change it.
            return Some(NO_TIMER);
        };
        let left = at.saturating_duration_since(std::time::Instant::now());
        (!left.is_zero()).then_some(left)
    }

    fn evaluate_tick(
        &mut self,
        frame: &mut RenderFrame,
        events: &[InputEvent],
        _dirty: &[TargetId],
    ) {
        let _ = self.advance_timers(std::time::Instant::now());
        self.evaluate_tick_inner(frame, events);
    }
}

/// Run a compiled view on the main thread.
///
/// # Errors
/// Returns platform, GPU initialization or event loop failures.
pub fn run(
    title: &str,
    width: u32,
    height: u32,
    view: impl View,
    registry: ControllerRegistry,
) -> Result<(), ByardError> {
    controllers::check(&view, &registry)?;
    byard_core::telemetry::limit_heap_arenas();
    let host = Host {
        engine: None,
        view: Some(view),
        registry,
        asked: Window::default(),
        mods: KeyModifiers::default(),
    };
    // As `App::run` does: Byard's own backend in a Wayland session, which winit
    // is built without, and winit anywhere else.
    if let crate::Backend::Shell { connection, .. } = crate::choose_backend(false) {
        let mut shell = crate::ShellHost::new(title, app_id())
            .with_size(width, height)
            .windows_only();
        if let Some(connection) = connection {
            shell = shell.with_connection(connection);
        }
        return shell.run(host);
    }
    WinitHost::new(title, width, height).run(host)
}

/// The id a desktop tells the window by: the program's own name, as for an app
/// that is not bundled.
fn app_id() -> String {
    let exe = std::env::current_exe().ok();
    let name = exe.as_deref().and_then(std::path::Path::file_stem);
    let name = name.map_or("app".into(), std::ffi::OsStr::to_string_lossy);
    format!("dev.byard.{name}")
}

struct Host<V> {
    registry: ControllerRegistry,
    engine: Option<Engine>,
    view: Option<V>,
    /// What the system said, before there is a window as well.
    asked: Window,
    mods: KeyModifiers,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn logical(size: WindowSize) -> (f32, f32) {
    (
        size.width as f32 / size.scale_factor as f32,
        size.height as f32 / size.scale_factor as f32,
    )
}

impl<V> Host<V> {
    fn send(&self, event: InputEvent) {
        if let Some(engine) = &self.engine {
            engine.push_input(event);
        }
    }
}

impl<V: View> PlatformHost for Host<V> {
    fn wants_frames(&self) -> bool {
        false
    }

    fn next_wake_deadline(&self) -> Option<std::time::Instant> {
        self.engine.as_ref()?.next_wake()
    }

    fn on_surface_visibility(
        &mut self,
        surface: SurfaceId,
        visibility: byard_core::SurfaceVisibility,
    ) {
        if let Some(engine) = &mut self.engine {
            engine.set_surface_visibility(surface, visibility);
        }
    }

    fn next_release_deadline(&self) -> Option<std::time::Instant> {
        self.engine.as_ref()?.next_release_deadline()
    }

    fn release_idle_surfaces(&mut self, now: std::time::Instant) {
        if let Some(engine) = &mut self.engine {
            engine.release_idle_surfaces(now);
        }
    }

    fn on_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
        if let Some(engine) = &mut self.engine {
            engine.on_memory_pressure(level);
        }
    }

    fn on_access_active(&mut self, active: bool) {
        if let Some(engine) = &self.engine {
            engine.set_access_active(active);
        }
    }

    fn access_frame(&self, surface: SurfaceId) -> Option<std::sync::Arc<RenderFrame>> {
        self.engine.as_ref()?.latest_frame_for(surface)
    }

    fn on_access_request(&mut self, surface: SurfaceId, request: AccessRequest) {
        let Some(engine) = &self.engine else { return };
        let Some(frame) = engine.latest_frame_for(surface) else {
            return;
        };
        let Some(tree) = frame.access() else { return };
        if request.to_events_on(surface, tree, 0).is_empty() {
            return;
        }
        // Keep the target identity when the requested row is outside the viewport.
        engine.push_input(InputEvent {
            surface,
            kind: EventKind::AccessAction,
            payload: Some(InputPayload::Access {
                element: request.target.0,
                action: request.action,
            }),
            ..Default::default()
        });
    }

    fn on_scroll(&mut self, surface: SurfaceId, dx: f32, dy: f32, x: f32, y: f32) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Scroll,
            pos: (x, y),
            delta: (dx, dy),
            ..Default::default()
        });
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the platform callback supplies each wheel component"
    )]
    fn on_wheel(
        &mut self,
        surface: SurfaceId,
        dx: f32,
        dy: f32,
        x: f32,
        y: f32,
        phase: byard_core::GesturePhase,
        precise: bool,
    ) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Wheel,
            pos: (x, y),
            delta: (dx, dy),
            payload: Some(InputPayload::Wheel { phase, precise }),
            ..Default::default()
        });
    }

    fn on_resume(
        &mut self,
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        size: WindowSize,
        waker: byard_core::relay::FrameWaker,
    ) -> Result<(), ByardError> {
        let Some(view) = self.view.take() else {
            return Ok(());
        };
        let mut engine = pollster::block_on(Engine::init(
            instance,
            surface,
            size.width,
            size.height,
            size.scale_factor,
        ))?;
        engine.set_frame_waker(waker);
        let dispatcher = (!self.registry.is_empty())
            .then(|| engine.dispatcher(std::mem::take(&mut self.registry)));
        let asked = self.asked;
        engine.start_logic_from_view(move |_| {
            let mut runtime = Runtime::within(view, logical(size), asked);
            runtime.controllers = dispatcher.map(controllers::Controllers::new);
            runtime.dispatch();
            runtime.set_clipboard(Box::new(SystemClipboard::new()));
            Box::new(runtime)
        })?;
        self.engine = Some(engine);
        Ok(())
    }
    fn on_resize(&mut self, surface: SurfaceId, size: WindowSize) {
        if let Some(engine) = &mut self.engine {
            engine.on_resize(size.width, size.height, size.scale_factor);
            engine.push_input(InputEvent {
                kind: EventKind::SurfaceResized,
                surface,
                pos: logical(size),
                ..Default::default()
            });
        }
    }
    fn on_redraw(&mut self, _: SurfaceId) -> Result<(), ByardError> {
        if let Some(engine) = &mut self.engine {
            engine.render_latest()?;
        }
        Ok(())
    }
    fn on_pointer_input(
        &mut self,
        surface: SurfaceId,
        button: PointerButton,
        state: PointerState,
        x: f32,
        y: f32,
        pointer: PointerId,
    ) {
        let kind = match state {
            PointerState::Pressed => EventKind::PointerDown,
            PointerState::Released => EventKind::PointerUp,
        };
        self.send(InputEvent {
            surface,
            kind,
            button: Some(button),
            pointer,
            pos: (x, y),
            ..Default::default()
        });
    }
    fn on_pointer_moved(&mut self, surface: SurfaceId, x: f32, y: f32, pointer: PointerId) {
        self.send(InputEvent {
            surface,
            kind: EventKind::PointerMove,
            pointer,
            pos: (x, y),
            ..Default::default()
        });
    }
    fn on_modifiers(&mut self, mods: KeyModifiers) {
        self.mods = mods;
    }
    fn on_key(
        &mut self,
        surface: SurfaceId,
        key: &str,
        pressed: bool,
        _: byard_core::PhysicalKey,
        repeat: bool,
    ) {
        if pressed {
            self.send(InputEvent {
                surface,
                kind: EventKind::KeyDown,
                mods: self.mods,
                repeat,
                payload: Some(InputPayload::Key(key.to_owned())),
                ..Default::default()
            });
        }
    }
    fn on_text(&mut self, surface: SurfaceId, text: &str) {
        self.send(InputEvent {
            surface,
            kind: EventKind::TextInput,
            mods: self.mods,
            payload: Some(InputPayload::Key(text.to_owned())),
            ..Default::default()
        });
    }
    fn on_ime(&mut self, surface: SurfaceId, event: ImeEvent) {
        if let Some(mut input) = event.into_input(0) {
            input.surface = surface;
            self.send(input);
        }
    }
    fn text_input(&self, _surface: SurfaceId) -> Option<TextInputState> {
        self.engine.as_ref()?.text_input()
    }
    fn on_system_scheme(&mut self, dark: bool) {
        self.asked.system_dark = dark;
        self.send(InputEvent {
            kind: EventKind::SystemScheme,
            payload: Some(InputPayload::Bool(dark)),
            ..Default::default()
        });
    }
    fn on_reduced_motion(&mut self, reduced: bool) {
        // Asked again each time the window comes to the front.
        if std::mem::replace(&mut self.asked.reduced_motion, reduced) == reduced {
            return;
        }
        self.send(InputEvent {
            kind: EventKind::ReducedMotion,
            payload: Some(InputPayload::Bool(reduced)),
            ..Default::default()
        });
    }
    fn on_window_focus(&mut self, surface: SurfaceId, focused: bool) {
        if !focused {
            self.mods = KeyModifiers::default();
        }
        self.send(InputEvent {
            surface,
            kind: EventKind::WindowFocus,
            payload: Some(InputPayload::Bool(focused)),
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestView {
        activated: Vec<usize>,
    }

    impl View for TestView {
        fn draw(&self, column: &mut Column<'_>) {
            column.open(&Style {
                padding: Some([10.0; 4]),
                gap: Some(5.0),
                ..Style::default()
            });
            column.text(format_args!("Counter"), &Style::default());
            let small = Style {
                width: Some(100.0),
                height: Some(30.0),
                bg: Some([0.1, 0.2, 0.3, 1.0]),
                radius: [6.0; 4],
                ..Style::default()
            };
            column.button(format_args!("First"), 0, &small);
            if self.activated.is_empty() {
                column.button(format_args!("Conditional"), 1, &Style::default());
            }
            column.button(format_args!("Last"), 2, &Style::default());
            column.close();
        }

        fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>> {
            self.activated.push(action);
            None
        }
    }

    fn runtime() -> Runtime<TestView> {
        Runtime::new(
            TestView {
                activated: Vec::new(),
            },
            (200.0, 75.0),
        )
    }

    #[test]
    fn a_button_uses_its_background_and_still_shows_focus_and_press() {
        let mut runtime = runtime();
        let palette = Palette::from(Look::default());
        let target = FocusTarget::Button(0);
        for (focus, pressed, expected) in [
            (None, None, [0.1, 0.2, 0.3, 1.0]),
            (Some(target), None, palette.focus),
            (
                Some(target),
                Some((PointerId::default(), target)),
                palette.pressed,
            ),
        ] {
            runtime.focus = focus;
            runtime.pressed = pressed;
            let mut frame = RenderFrame::new();
            runtime.evaluate_tick(&mut frame, &[], &[]);
            let button = frame
                .instances()
                .iter()
                .find(|item| item.radii.map(f32::to_bits) == [6.0_f32.to_bits(); 4])
                .unwrap();
            assert_eq!(button.color.map(f32::to_bits), expected.map(f32::to_bits));
        }
    }

    #[test]
    fn keyboard_focus_reveals_rows_below_viewport() {
        let mut runtime = runtime();
        runtime.refresh_rows();
        runtime.focus_item(2);
        assert_eq!(runtime.focus, Some(FocusTarget::Button(2)));
        assert!(runtime.scroll > 0.0);
        let last = &runtime.items[2];
        assert_eq!(
            runtime.hit((last.left + 1.0, last.top - runtime.scroll + 1.0)),
            Some(2)
        );
    }

    #[test]
    fn removed_buttons_cannot_be_activated_by_stale_actions() {
        let mut runtime = runtime();
        runtime.refresh_rows();
        runtime.activate_button(0);
        runtime.input_event(&InputEvent {
            kind: EventKind::AccessAction,
            payload: Some(InputPayload::Access {
                element: BUTTON_ID_BASE | 1,
                action: AccessAction::Press,
            }),
            ..Default::default()
        });
        assert_eq!(runtime.view.activated, vec![0]);
    }

    #[test]
    fn accessibility_tree_names_rows_and_preserves_button_identity() {
        let mut runtime = runtime();
        let mut frame = RenderFrame::new();
        frame.set_access_wanted(true);
        runtime.evaluate_tick(&mut frame, &[], &[]);
        let tree = frame.access().expect("accessibility tree");
        assert_eq!(tree.nodes.len(), 4);
        assert_eq!(
            tree.node(AccessId(BUTTON_ID_BASE | 2))
                .and_then(|n| n.name.as_deref()),
            Some("Last")
        );
    }

    struct ControlsView {
        text: String,
        submitted: Vec<String>,
        switch_on: bool,
        checked: bool,
        slider: f64,
        disabled_field: bool,
    }

    impl View for ControlsView {
        fn draw(&self, column: &mut Column<'_>) {
            column.open(&Style {
                padding: Some([10.0; 4]),
                gap: Some(6.0),
                ..Style::default()
            });
            column.text_field(
                &self.text,
                format_args!("Search"),
                !self.disabled_field,
                0,
                &Style::default(),
            );
            column.toggle(self.switch_on, true, 1, &Style::default());
            column.checkbox_sample(
                true,
                true,
                4,
                &Style {
                    bg: Some([0.25, 0.5, 0.75, 1.0]),
                    ..Style::default()
                },
            );
            column.checkbox(self.checked, false, true, 2, &Style::default());
            column.slider(
                self.slider,
                0.0,
                10.0,
                Some(0.5),
                true,
                3,
                &Style::default(),
            );
            column.button(format_args!("Done"), 0, &Style::default());
            column.close();
        }

        fn activate(&mut self, _action: usize) -> Option<std::ops::Range<u32>> {
            None
        }

        fn input(&mut self, event: Input<'_>) -> Option<std::ops::Range<u32>> {
            match event {
                Input::Text { control: 0, value } if !self.disabled_field => {
                    self.text.clear();
                    self.text.push_str(value);
                }
                Input::Submit { control: 0 } if !self.disabled_field => {
                    let mut copy = String::with_capacity(self.text.len());
                    copy.push_str(&self.text);
                    self.submitted.push(copy);
                }
                Input::Toggle { control: 1 } => self.switch_on = !self.switch_on,
                Input::Toggle { control: 2 } => self.checked = !self.checked,
                Input::Slide { control: 3, value } => {
                    let clamped = value.clamp(0.0, 10.0);
                    self.slider = (clamped / 0.5).round() * 0.5;
                }
                _ => {}
            }
            None
        }
    }

    fn controls_runtime() -> Runtime<ControlsView> {
        Runtime::new(
            ControlsView {
                text: String::new(),
                submitted: Vec::new(),
                switch_on: false,
                checked: false,
                slider: 2.0,
                disabled_field: false,
            },
            (320.0, 320.0),
        )
    }

    fn key_event(key: &str, mods: KeyModifiers) -> InputEvent {
        InputEvent {
            kind: EventKind::KeyDown,
            mods,
            payload: Some(InputPayload::Key(key.to_owned())),
            ..Default::default()
        }
    }

    fn text_event(text: &str) -> InputEvent {
        InputEvent {
            kind: EventKind::TextInput,
            payload: Some(InputPayload::Key(text.to_owned())),
            ..Default::default()
        }
    }

    fn tick(runtime: &mut Runtime<ControlsView>, events: &[InputEvent]) -> RenderFrame {
        let mut frame = RenderFrame::new();
        frame.set_access_wanted(true);
        runtime.evaluate_tick(&mut frame, events, &[]);
        frame
    }

    #[test]
    fn text_field_supports_typing_navigation_selection_clipboard_ime_and_submit() {
        let mut runtime = controls_runtime();
        let _ = tick(&mut runtime, &[]);
        let _ = tick(&mut runtime, &[key_event("Tab", KeyModifiers::default())]);
        assert_eq!(runtime.focus, Some(FocusTarget::Control(0)));
        let _ = tick(&mut runtime, &[text_event("hello world")]);
        assert_eq!(runtime.view.text, "hello world");

        // Backspace, ArrowLeft, Delete, Home, End
        let _ = tick(
            &mut runtime,
            &[
                key_event("Backspace", KeyModifiers::default()),
                key_event("Home", KeyModifiers::default()),
                key_event("Delete", KeyModifiers::default()),
                key_event("End", KeyModifiers::default()),
            ],
        );
        assert_eq!(runtime.view.text, "ello worl");

        // Select all, copy, end, paste
        let shortcut = if Keymap::here().mac {
            KeyModifiers {
                meta: true,
                ..KeyModifiers::default()
            }
        } else {
            KeyModifiers {
                ctrl: true,
                ..KeyModifiers::default()
            }
        };
        let _ = tick(
            &mut runtime,
            &[
                key_event("a", shortcut),
                key_event("c", shortcut),
                key_event("End", KeyModifiers::default()),
                key_event("v", shortcut),
            ],
        );
        assert_eq!(runtime.view.text, "ello worlello worl");

        // IME preedit does not alter bound value; commit inserts it
        let _ = tick(
            &mut runtime,
            &[InputEvent {
                kind: EventKind::Composition,
                payload: Some(InputPayload::Preedit {
                    text: "か".to_owned(),
                    cursor: Some((0, 3)),
                }),
                ..Default::default()
            }],
        );
        assert_eq!(runtime.view.text, "ello worlello worl");
        let _ = tick(
            &mut runtime,
            &[InputEvent {
                kind: EventKind::CompositionCommit,
                payload: Some(InputPayload::Key("!".to_owned())),
                ..Default::default()
            }],
        );
        assert_eq!(runtime.view.text, "ello worlello worl!");

        // Submit fires Submit with current value
        let _ = tick(&mut runtime, &[key_event("Enter", KeyModifiers::default())]);
        assert_eq!(runtime.view.submitted, vec!["ello worlello worl!"]);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn focus_order_toggles_sliders_and_accessibility_actions_work() {
        let mut runtime = controls_runtime();
        let frame = tick(&mut runtime, &[]);
        let Some(tree) = frame.access() else {
            panic!("accessibility tree");
        };
        let Some(field) = tree.node(AccessId(CONTROL_ID_BASE)) else {
            panic!("field node");
        };
        assert_eq!(field.role, AccessRole::TextInput);
        assert_eq!(field.name.as_deref(), Some("Search"));
        assert_eq!(field.value, Some(AccessValue::Text(String::new())));
        assert!(field.actions.contains(AccessActions::SET_VALUE));
        assert!(field.actions.contains(AccessActions::SET_SELECTION));

        let Some(toggle) = tree.node(AccessId(CONTROL_ID_BASE | 1)) else {
            panic!("toggle node");
        };
        assert_eq!(toggle.role, AccessRole::Switch);
        assert_eq!(toggle.value, Some(AccessValue::Toggled(false)));

        let Some(check) = tree.node(AccessId(CONTROL_ID_BASE | 2)) else {
            panic!("checkbox node");
        };
        let sample = tree.node(AccessId(CONTROL_ID_BASE | 4)).unwrap();
        assert!(sample.flags.contains(AccessFlags::MIXED));
        assert!(!sample.flags.contains(AccessFlags::FOCUSABLE));
        assert!(!sample.flags.contains(AccessFlags::DISABLED));
        assert!(sample.actions.is_empty());
        assert!(
            frame.instances().iter().any(
                |item| item.color.map(f32::to_bits) == [0.25, 0.5, 0.75, 1.0].map(f32::to_bits)
            )
        );
        assert_eq!(check.role, AccessRole::CheckBox);
        assert!(!check.flags.contains(AccessFlags::CHECKED));

        let Some(slider) = tree.node(AccessId(CONTROL_ID_BASE | 3)) else {
            panic!("slider node");
        };
        assert_eq!(slider.role, AccessRole::Slider);
        assert_eq!(
            slider.value,
            Some(AccessValue::Number {
                value: 2.0,
                min: 0.0,
                max: 10.0,
                step: Some(0.5),
            })
        );

        // Tab through field -> toggle -> checkbox -> slider -> button
        let tab = || key_event("Tab", KeyModifiers::default());
        let space = || key_event("Space", KeyModifiers::default());
        let _ = tick(&mut runtime, &[tab(), tab(), space()]);
        assert!(runtime.view.switch_on);
        let _ = tick(&mut runtime, &[tab(), space()]);
        assert!(runtime.view.checked);

        // Arrow keys on slider
        let _ = tick(
            &mut runtime,
            &[
                tab(),
                key_event("ArrowRight", KeyModifiers::default()),
                key_event("ArrowUp", KeyModifiers::default()),
                key_event("ArrowLeft", KeyModifiers::default()),
            ],
        );
        assert!((runtime.view.slider - 2.5).abs() < f64::EPSILON);

        // Drag on slider to right edge
        let slider_item = &runtime.items[3];
        let sl = slider_item.left + 1.0;
        let sy = slider_item.top + slider_item.height / 2.0;
        let sx = slider_item.left + slider_item.width;
        let _ = tick(
            &mut runtime,
            &[
                InputEvent {
                    kind: EventKind::PointerDown,
                    button: Some(PointerButton::Left),
                    pos: (sl, sy),
                    ..Default::default()
                },
                InputEvent {
                    kind: EventKind::PointerMove,
                    pos: (sx, sy),
                    ..Default::default()
                },
                InputEvent {
                    kind: EventKind::PointerUp,
                    button: Some(PointerButton::Left),
                    pos: (sx, sy),
                    ..Default::default()
                },
            ],
        );
        assert!((runtime.view.slider - 10.0).abs() < f64::EPSILON);

        // AccessAction::SetText, Press, Decrement
        let _ = tick(
            &mut runtime,
            &[
                InputEvent {
                    kind: EventKind::AccessAction,
                    payload: Some(InputPayload::Access {
                        element: CONTROL_ID_BASE,
                        action: AccessAction::SetText("hi".to_owned()),
                    }),
                    ..Default::default()
                },
                InputEvent {
                    kind: EventKind::AccessAction,
                    payload: Some(InputPayload::Access {
                        element: CONTROL_ID_BASE | 2,
                        action: AccessAction::Press,
                    }),
                    ..Default::default()
                },
                InputEvent {
                    kind: EventKind::AccessAction,
                    payload: Some(InputPayload::Access {
                        element: CONTROL_ID_BASE | 3,
                        action: AccessAction::Decrement,
                    }),
                    ..Default::default()
                },
            ],
        );
        assert_eq!(runtime.view.text, "hi");
        assert!(!runtime.view.checked);
        assert!((runtime.view.slider - 9.5).abs() < f64::EPSILON);
    }

    #[test]
    fn runtime_stays_idle_when_nothing_changes() {
        let mut runtime = controls_runtime();
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, &[], &[]);
        let before = frame.instances().len();
        assert!(before > 0);
        // Unrelated pointer move without pressing or dragging should not repaint.
        let mut second = RenderFrame::new();
        second.push_instance(BoxInstance {
            rect: [0.0, 0.0, 1.0, 1.0],
            color: [0.0; 4],
            radii: [0.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        });
        runtime.evaluate_tick(
            &mut second,
            &[InputEvent {
                kind: EventKind::PointerMove,
                pos: (5.0, 5.0),
                ..Default::default()
            }],
            &[],
        );
        assert_eq!(second.instances().len(), 1);
        assert!(!runtime.wants_another_frame());
        assert!(runtime.next_wake().is_none());
    }

    struct TimerView {
        due: Option<u64>,
        period: Option<u64>,
        ticks: u64,
        last_now: u64,
        noop: bool,
    }

    impl View for TimerView {
        fn draw(&self, column: &mut Column<'_>) {
            column.open(&Style::default());
            column.text(format_args!("ticks={}", self.ticks), &Style::default());
            column.close();
        }

        fn activate(&mut self, _action: usize) -> Option<std::ops::Range<u32>> {
            None
        }

        fn next_wake(&self) -> Option<u64> {
            self.due
        }

        fn advance(&mut self, now_ms: u64) -> Option<Update> {
            if now_ms < self.last_now {
                return None;
            }
            self.last_now = now_ms;
            let due = self.due?;
            if due > now_ms {
                return None;
            }
            self.due = self.period.map(|p| now_ms.saturating_add(p));
            if self.noop {
                return Some(Update {
                    changed: false,
                    overflow: None,
                });
            }
            self.ticks += 1;
            Some(Update {
                changed: true,
                overflow: None,
            })
        }
    }

    #[test]
    fn host_stays_idle_without_timers_and_sets_no_deadline() {
        let host = Host::<TimerView> {
            registry: ControllerRegistry::new(),
            engine: None,
            view: None,
            asked: Window::default(),
            mods: KeyModifiers::default(),
        };
        assert!(!host.wants_frames());
        assert!(host.next_wake_deadline().is_none());

        let mut runtime = Runtime::new(
            TimerView {
                due: None,
                period: None,
                ticks: 0,
                last_now: 0,
                noop: false,
            },
            (200.0, 200.0),
        );
        let epoch = runtime.epoch;
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick_at(&mut frame, &[], epoch);
        assert!(!runtime.wants_another_frame());
        assert!(runtime.next_wake().is_none());
        assert_eq!(runtime.at_rest(), Some(NO_TIMER));
        assert!(!runtime.advance_timers(epoch + std::time::Duration::from_secs(5)));
    }

    #[test]
    fn host_wakes_at_deadline_and_keeps_clock_monotonic() {
        let mut runtime = Runtime::new(
            TimerView {
                due: Some(200),
                period: Some(200),
                ticks: 0,
                last_now: 0,
                noop: false,
            },
            (200.0, 200.0),
        );
        let epoch = runtime.epoch;
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick_at(&mut frame, &[], epoch);
        assert!(!runtime.wants_another_frame());
        assert_eq!(
            runtime.next_wake(),
            Some(epoch + std::time::Duration::from_millis(200))
        );

        // Before deadline: no state change and no frame requested.
        assert!(!runtime.advance_timers(epoch + std::time::Duration::from_millis(199)));
        assert_eq!(runtime.view.ticks, 0);

        // At deadline: advances once and reschedules relative to current time.
        assert!(runtime.advance_timers(epoch + std::time::Duration::from_millis(250)));
        assert_eq!(runtime.view.ticks, 1);
        assert_eq!(
            runtime.next_wake(),
            Some(epoch + std::time::Duration::from_millis(450))
        );
        assert!(!runtime.wants_another_frame());

        // An earlier instant never moves the monotonic clock backwards.
        assert!(!runtime.advance_timers(epoch + std::time::Duration::from_millis(100)));
        assert_eq!(runtime.now_ms, 250);
        assert_eq!(runtime.view.last_now, 250);

        // A timer that changes nothing does not request a repaint.
        runtime.view.noop = true;
        assert!(!runtime.advance_timers(epoch + std::time::Duration::from_millis(450)));
        assert_eq!(
            runtime.next_wake(),
            Some(epoch + std::time::Duration::from_millis(650))
        );
    }

    #[test]
    fn local_now_formats_iso_seconds() {
        let text = local_now();
        let bytes = text.as_bytes();
        assert_eq!(bytes.len(), 19, "{text}");
        assert_eq!(bytes[4], b'-', "{text}");
        assert_eq!(bytes[7], b'-', "{text}");
        assert_eq!(bytes[10], b'T', "{text}");
        assert_eq!(bytes[13], b':', "{text}");
        assert_eq!(bytes[16], b':', "{text}");
        assert!(
            bytes
                .iter()
                .enumerate()
                .all(|(i, b)| matches!(i, 4 | 7 | 10 | 13 | 16) || b.is_ascii_digit()),
            "{text}"
        );
    }

    #[test]
    fn text_field_leaving_screen_loses_focus_and_clears_preedit() {
        struct TwoScreenView {
            second: bool,
            text: String,
        }
        impl View for TwoScreenView {
            fn draw(&self, column: &mut Column<'_>) {
                if self.second {
                    column.text(format_args!("Second"), &Style::default());
                } else {
                    column.text_field(&self.text, format_args!("Name"), true, 0, &Style::default());
                }
                column.button(format_args!("Switch"), 1, &Style::default());
            }
            fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>> {
                if action == 1 {
                    self.second = !self.second;
                }
                None
            }
            fn input(&mut self, event: Input<'_>) -> Option<std::ops::Range<u32>> {
                if let Input::Text { control: 0, value } = event {
                    self.text.clear();
                    self.text.push_str(value);
                }
                None
            }
        }
        let mut runtime = Runtime::new(
            TwoScreenView {
                second: false,
                text: String::new(),
            },
            (320.0, 200.0),
        );
        let epoch = runtime.epoch;
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick_at(&mut frame, &[], epoch);
        runtime.focus = Some(FocusTarget::Control(0));
        runtime.composition = Some(Composition {
            owner: 0,
            text: "ni".into(),
            cursor: Some((0, 2)),
        });
        assert!(runtime.composing());

        // Switch away: the text field leaves the screen, so focus and preedit clear.
        runtime.activate_button(1);
        assert_eq!(runtime.focus, None);
        assert!(!runtime.composing());
        assert!(
            runtime
                .composition
                .as_ref()
                .is_none_or(|c| c.text.is_empty())
        );
    }
}
