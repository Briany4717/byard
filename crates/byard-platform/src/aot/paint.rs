//! Paints a placed scene the way the interpreter paints the same one, and
//! keeps what the runtime hit-tests.

use byard_core::access::{
    AccessActions, AccessFlags, AccessId, AccessLive, AccessNode, AccessRole, AccessSelection,
    AccessText, AccessValue,
};
use byard_core::controls::{self, Field, Mark, Preedit, Spot};
use byard_core::edit::{EditStore, FieldFont, access_runs};
use byard_core::frame::{
    BoxInstance, DecoratedBox, LayerMark, Rect, RenderFrame, TextAlign, TextLine, Transform,
};
use byard_core::text::{TextMeasurer, TypeSpacing};

use super::scene::{Item, Kind, Tree};
use super::style::{Flow, Lettering, Style};
use super::{
    Composition, FocusItem, FocusKind, FocusTarget, Look, button_access_id, control_access_id,
};

/// What an element takes from the ones it is inside of.
#[derive(Clone, Copy)]
struct Under {
    transform: Transform,
    opacity: f32,
    /// The box of the one it is directly inside of.
    parent: [f32; 4],
    /// Whether it is the label of a button, which says it already.
    said: bool,
}

/// Paints a placed scene and records what the runtime hit-tests.
pub(super) struct Painter<'a> {
    pub tree: &'a Tree,
    pub measurer: &'a mut Option<TextMeasurer>,
    pub look: Look,
    /// Nothing is drawn without one: only what can be used is kept.
    pub frame: Option<&'a mut RenderFrame>,
    pub items: &'a mut Vec<FocusItem>,
    pub edit: &'a mut EditStore,
    pub composition: Option<&'a Composition>,
    pub focus: Option<FocusTarget>,
    /// How many labels there were so far.
    pub labels: u32,
    pub seq: u64,
}

/// The font a field is set in, whose lines are the height its caret and its
/// selection are drawn to.
pub(super) fn field_font(text: &Lettering) -> FieldFont {
    let mut face = text.face();
    face.spacing.line = TypeSpacing::default().line;
    FieldFont {
        size: text.size,
        face,
        family: None,
    }
}

/// How wide `text` is in `font`.
pub(super) fn measure(measurer: &mut Option<TextMeasurer>, font: &FieldFont, text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let measurer = measurer.get_or_insert_with(TextMeasurer::new);
    let family = font.family.as_deref();
    measurer.measure(text, font.size, font.face, family).0
}

fn allow(node: &mut AccessNode, actions: &[AccessActions]) {
    for &action in actions {
        node.actions.insert(action);
    }
}

/// Whether `b` is laid out over `a`, by more than rounding.
fn laid_over(a: [f32; 4], b: [f32; 4]) -> bool {
    let meet = |i: usize| (a[i] + a[i + 2]).min(b[i] + b[i + 2]) - a[i].max(b[i]) > 0.5;
    meet(0) && meet(1)
}

impl Painter<'_> {
    /// Paints what is in a window of `size`.
    pub fn window(&mut self, size: (f32, f32)) {
        let tree = self.tree;
        let under = Under {
            transform: Transform::IDENTITY,
            opacity: 1.0,
            parent: [0.0, 0.0, size.0, size.1],
            said: false,
        };
        for at in tree.siblings(0, tree.items.len()) {
            self.node(at, &under);
        }
    }

    fn node(&mut self, at: usize, under: &Under) {
        let tree = self.tree;
        let item = &tree.items[at];
        let spot = Spot {
            rect: item.rect,
            transform: under.transform,
            opacity: under.opacity * item.style.opacity.clamp(0.0, 1.0),
        };
        match item.kind {
            Kind::Spacer => {}
            Kind::Container => self.container(at, spot),
            Kind::Button { action, enabled } => {
                self.button(item, &spot, under, (action, enabled));
                self.container(at, spot);
            }
            Kind::Text => self.text(item, &spot, under),
            Kind::TextField { control, enabled } => {
                self.text_field(item, &spot, under, control, enabled);
            }
            Kind::Toggle {
                control,
                checked,
                enabled,
            } => {
                let kind = FocusKind::Toggle { control };
                let value = Some(AccessValue::Toggled(checked));
                self.control(&spot, under, kind, enabled, AccessRole::Switch, value);
                let accent = self.accent(&item.style);
                if let Some(frame) = self.frame.as_deref_mut() {
                    controls::toggle(frame, &spot, checked, accent);
                }
            }
            Kind::Checkbox {
                control,
                checked,
                indeterminate,
                enabled,
            } => {
                let mark = match (indeterminate, checked) {
                    (true, _) => Mark::Mixed,
                    (false, Some(true)) => Mark::On,
                    (false, _) => Mark::Off,
                };
                self.checkbox(item, &spot, under, (control, enabled), checked, mark);
            }
            Kind::Slider {
                control,
                value,
                min,
                max,
                step,
                enabled,
            } => {
                let kind = FocusKind::Slider {
                    control,
                    value,
                    min,
                    max,
                    step,
                };
                let range = Some(AccessValue::Number {
                    value,
                    min,
                    max,
                    step,
                });
                self.control(&spot, under, kind, enabled, AccessRole::Slider, range);
                let accent = self.accent(&item.style);
                if let Some(frame) = self.frame.as_deref_mut() {
                    #[allow(clippy::cast_possible_truncation)]
                    let along = controls::along(value as f32, min as f32, max as f32);
                    controls::slider(frame, &spot, along, accent);
                }
            }
        }
    }

    /// The colour a control is on in. It is opaque on purpose: its pieces are
    /// composed for it, and fading a control is `opacity`'s job.
    fn accent(&self, style: &Style) -> [f32; 4] {
        let [r, g, b, _] = style.bg.unwrap_or(self.look.accent);
        [r, g, b, 1.0]
    }

    /// The box of a container and what is in it. What it holds is faded with
    /// it as one picture, so two things that cross are not each seen through
    /// the other (RFC-0011).
    fn container(&mut self, at: usize, spot: Spot) {
        let tree = self.tree;
        let item = &tree.items[at];
        let mut spot = spot;
        let faded = (spot.opacity - 1.0).abs() > f32::EPSILON;
        let grouped = faded
            && !item.style.carries
            && item.end > at + 1
            && self
                .frame
                .as_deref_mut()
                .is_some_and(|frame| frame.begin_group(spot.opacity));
        if grouped {
            spot.opacity = 1.0;
        }
        if let Some(frame) = self.frame.as_deref_mut() {
            surface(frame, &spot, &item.style);
            if let Some(corners) = item.style.cut {
                let [sx, sy] = spot.transform.scale;
                let [x, y, w, h] = spot.rect;
                let [left, top] = spot.transform.apply_point([x, y]);
                let edge = Rect::new(left, top, w * sx, h * sy);
                frame.begin_clip_rounded(edge, corners.map(|r| r * sx));
            }
        }
        let inside = Under {
            transform: spot.transform,
            opacity: spot.opacity,
            parent: spot.rect,
            said: matches!(item.kind, Kind::Button { .. }),
        };
        // What a stack holds is over one another, and so are two whose boxes
        // meet, by a negative margin.
        let stacked = matches!(item.style.flow, Flow::Stack(_));
        let start = self.cursor();
        let mut before = None;
        for child in tree.children(at) {
            let from = self.cursor();
            self.node(child, &inside);
            let place = tree.items[child].rect;
            if from != start
                && (stacked || before.is_some_and(|before| laid_over(before, place)))
                && let Some(frame) = self.frame.as_deref_mut()
            {
                frame.layer_if_over(start, from);
            }
            before = Some(place);
        }
        if item.style.cut.is_some()
            && let Some(frame) = self.frame.as_deref_mut()
        {
            frame.end_clip();
        }
        if grouped && let Some(frame) = self.frame.as_deref_mut() {
            frame.end_group();
        }
    }

    fn cursor(&self) -> LayerMark {
        self.frame
            .as_deref()
            .map_or_else(LayerMark::default, RenderFrame::cursor)
    }

    /// Where `rect` is seen, once what it is inside of has moved it.
    fn seen(spot: &Spot) -> [f32; 4] {
        let [x, y, w, h] = spot.rect;
        let [left, top] = spot.transform.apply_point([x, y]);
        let [right, bottom] = spot.transform.apply_point([x + w, y + h]);
        [left, top, right - left, bottom - top]
    }

    /// Keeps an element for the pointer and the keyboard.
    fn keep(&mut self, spot: &Spot, under: &Under, kind: FocusKind, enabled: bool) {
        let around = Spot {
            rect: under.parent,
            ..*spot
        };
        let rect = Self::seen(spot);
        self.items.push(FocusItem {
            rect,
            area: controls::hit_area(rect, Self::seen(&around)),
            enabled,
            kind,
        });
    }

    fn button(
        &mut self,
        item: &Item,
        spot: &Spot,
        under: &Under,
        (action, enabled): (usize, bool),
    ) {
        self.keep(spot, under, FocusKind::Button { action }, enabled);
        let Some(id) = button_access_id(action) else {
            return;
        };
        let name = self.tree.text(item.label);
        self.say(spot, id, AccessRole::Button, |node| {
            node.name = Some(name.to_owned());
            if enabled {
                node.flags = AccessFlags::FOCUSABLE;
                allow(node, &[AccessActions::PRESS, AccessActions::FOCUS]);
            } else {
                node.flags = AccessFlags::DISABLED;
            }
        });
    }

    /// Adds an element to what an assistive technology is told, when one
    /// listens.
    fn say(
        &mut self,
        spot: &Spot,
        id: AccessId,
        role: AccessRole,
        more: impl FnOnce(&mut AccessNode),
    ) {
        let focus = self.focus;
        let Some(tree) = self
            .frame
            .as_deref_mut()
            .filter(|frame| frame.access_wanted())
            .and_then(RenderFrame::access_mut)
        else {
            return;
        };
        let [x, y, w, h] = Self::seen(spot);
        let mut node = AccessNode {
            id,
            parent: None,
            role,
            name: None,
            description: None,
            value: None,
            text: None,
            bounds: Rect::new(x, y, w, h),
            flags: AccessFlags::empty(),
            actions: AccessActions::SCROLL_INTO_VIEW,
            live: AccessLive::Off,
            described_by: None,
            foreign: None,
        };
        more(&mut node);
        if focus.and_then(FocusTarget::access_id) == Some(id) {
            tree.focus = Some(id);
            node.flags.insert(AccessFlags::FOCUSED);
        }
        tree.nodes.push(node);
    }

    /// Keeps a value control and says what it holds.
    fn control(
        &mut self,
        spot: &Spot,
        under: &Under,
        kind: FocusKind,
        enabled: bool,
        role: AccessRole,
        value: Option<AccessValue>,
    ) {
        let id = kind.target().access_id();
        let used: &[_] = match kind {
            FocusKind::Slider { .. } => &[
                AccessActions::SET_VALUE,
                AccessActions::INCREMENT,
                AccessActions::DECREMENT,
            ],
            _ => &[AccessActions::PRESS],
        };
        self.keep(spot, under, kind, enabled);
        let Some(id) = id else {
            return;
        };
        self.say(spot, id, role, |node| {
            node.value = value;
            if enabled {
                node.flags = AccessFlags::FOCUSABLE;
                allow(node, &[AccessActions::FOCUS]);
                allow(node, used);
            } else {
                node.flags = AccessFlags::DISABLED;
            }
        });
    }

    fn checkbox(
        &mut self,
        item: &Item,
        spot: &Spot,
        under: &Under,
        (control, enabled): (usize, bool),
        checked: Option<bool>,
        mark: Mark,
    ) {
        let bound = checked.is_some();
        if bound {
            self.keep(spot, under, FocusKind::Checkbox { control }, enabled);
        }
        if let Some(id) = control_access_id(control) {
            self.say(spot, id, AccessRole::CheckBox, |node| {
                if !bound {
                    node.actions = AccessActions::empty();
                }
                for (flag, is) in [
                    (AccessFlags::CHECKED, checked == Some(true)),
                    (AccessFlags::MIXED, mark == Mark::Mixed),
                    (AccessFlags::DISABLED, !enabled),
                ] {
                    if is {
                        node.flags.insert(flag);
                    }
                }
                if bound && enabled {
                    node.flags.insert(AccessFlags::FOCUSABLE);
                    allow(node, &[AccessActions::PRESS, AccessActions::FOCUS]);
                }
            });
        }
        let style = &item.style;
        let border = style.border.map(|color| (style.border_width, color));
        let ours = self.look.on_accent.filter(|_| style.bg.is_none());
        let ink = style.text.color.or(ours);
        let accent = self.accent(style);
        if let Some(frame) = self.frame.as_deref_mut() {
            controls::checkbox(frame, spot, mark, accent, border, ink);
        }
    }

    fn text(&mut self, item: &Item, spot: &Spot, under: &Under) {
        let (style, text) = (&item.style, &item.style.text);
        let label = self.tree.text(item.label);
        if !under.said {
            let id = AccessId(self.labels);
            self.labels = self.labels.saturating_add(1);
            self.say(spot, id, AccessRole::Label, |node| {
                node.name = Some(label.to_owned());
            });
        }
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        let transform = spot.transform;
        let [x, y, w, h] = spot.rect;
        let [top, right, bottom, left] = style.padding.map(|side| side.max(0.0));
        let scale = transform.uniform_scale();
        let room = (w - left - right).max(0.0);
        let face = text.face();
        // A single line given a width is a cell of that width: what does not
        // fit is cut at its edge, not drawn over its neighbour. One that is
        // not at the start of its cell is shaped to the cell's width, as its
        // first and only line.
        let clipped = !text.wrap && style.width.is_some();
        let placed = !text.wrap
            && text.align != TextAlign::Start
            && (clipped || {
                let measurer = self.measurer.get_or_insert_with(TextMeasurer::new);
                measurer.measure(label, text.size, face, None).0 + 0.5 < room
            });
        if clipped {
            let [cx, cy] = transform.apply_point([x, y]);
            let [sx, sy] = transform.scale;
            frame.begin_clip(Rect::new(cx, cy, w * sx, h * sy));
        }
        if let Some(bg) = style.bg {
            let fill = BoxInstance {
                rect: spot.rect,
                color: spot.color(bg),
                radii: style.radius,
                transform,
                smooth: 0.0,
            };
            controls::push_fill(frame, fill);
        }
        let [tx, ty] = transform.apply_point([x + left, y + top]);
        let words = frame.copy_text(label);
        frame.push_text_wrapped(
            TextLine {
                align: text.align,
                max_lines: if placed { 1 } else { text.max_lines },
                ellipsis: text.max_lines > 0 && !text.clip,
                x: tx,
                y: ty,
                text: words,
                font_size: text.size * scale,
                weight: face.weight,
                spacing: face.spacing,
                family: None,
                variations: None,
                color: spot.color(text.color.unwrap_or(self.look.ink)),
                dirty: true,
            },
            (text.wrap || placed).then_some(room * scale),
        );
        let tall = (h - top - bottom).max(0.0);
        frame.size_last_text(room * scale, tall * scale);
        if clipped {
            frame.end_clip();
        }
    }

    fn text_field(
        &mut self,
        item: &Item,
        spot: &Spot,
        under: &Under,
        control: usize,
        enabled: bool,
    ) {
        let style = &item.style;
        let value = self.tree.text(item.label);
        let placeholder = self.tree.text(item.placeholder);
        let font = field_font(&style.text);
        let [.., pad] = style.padding;
        let kind = FocusKind::TextField {
            control,
            value: value.to_owned(),
            font: field_font(&style.text),
            pad,
        };
        self.keep(spot, under, kind, enabled);
        let key = u32::try_from(control).ok();
        let focused = enabled && self.focus == Some(FocusTarget::Control(control));
        if let Some(id) = control_access_id(control) {
            let mut text = AccessText {
                runs: access_runs(value, &[0]),
                selection: None,
            };
            if let Some((anchor, caret)) = key
                .and_then(|elem| self.edit.get(elem))
                .map(|state| state.ends_in(value))
            {
                text.selection = Some(AccessSelection {
                    anchor: text.point(anchor),
                    focus: text.point(caret),
                });
            }
            self.say(spot, id, AccessRole::TextInput, |node| {
                node.name = (!placeholder.is_empty()).then(|| placeholder.to_owned());
                node.value = Some(AccessValue::Text(value.to_owned()));
                node.text = Some(text);
                if enabled {
                    node.flags = AccessFlags::FOCUSABLE;
                    allow(
                        node,
                        &[
                            AccessActions::FOCUS,
                            AccessActions::SET_VALUE,
                            AccessActions::SET_SELECTION,
                        ],
                    );
                } else {
                    node.flags = AccessFlags::DISABLED;
                }
            });
        }
        if let Some(elem) = key.filter(|_| !focused && !self.edit.is_empty()) {
            self.edit.touch(elem, self.seq);
        }
        let Some(frame) = self.frame.as_deref_mut() else {
            // Its selection stays while it is on screen, drawn or not.
            if let Some(elem) = key.filter(|_| focused) {
                self.edit.state(elem).seen = self.seq;
            }
            return;
        };
        surface(frame, spot, style);
        if focused && style.indicator {
            controls::indicator(frame, spot, self.look.accent);
        }
        let ink = style.text.color.unwrap_or(self.look.ink);
        let [r, g, b, a] = self.look.accent;
        let preedit = self
            .composition
            .filter(|c| focused && c.owner == control)
            .map(|c| Preedit {
                text: &c.text,
                cursor: c.cursor,
            });
        let field = Field {
            value,
            placeholder,
            preedit,
            font: &font,
            variations: None,
            ink,
            hint: style.hint.unwrap_or([
                ink[0],
                ink[1],
                ink[2],
                ink[3] * controls::PLACEHOLDER_ALPHA,
            ]),
            selection: style
                .selection
                .unwrap_or([r, g, b, a * controls::SELECTION_ALPHA]),
            pad,
            align: style.text.align,
            focused,
            caret: true,
        };
        let state = key.filter(|_| focused).map(|elem| {
            let state = self.edit.state(elem);
            state.multiline = false;
            state.seen = self.seq;
            state
        });
        let measurer = &mut *self.measurer;
        controls::field(frame, spot, &field, state, &mut |text| {
            measure(measurer, &font, text)
        });
    }
}

/// The fill and the border of a box.
fn surface(frame: &mut RenderFrame, spot: &Spot, style: &Style) {
    if style.bg.is_none() && style.border.is_none() {
        return;
    }
    let base = BoxInstance {
        rect: spot.rect,
        color: style.bg.unwrap_or_default(),
        radii: style.radius,
        transform: spot.transform,
        smooth: style.smooth.clamp(0.0, 1.0),
    };
    let edge = DecoratedBox {
        base,
        border_width: style.border.map_or(0.0, |_| style.border_width),
        border_color: style.border.unwrap_or_default(),
        opacity: spot.opacity,
        dirty: true,
        ..Default::default()
    };
    let faded = (spot.opacity - 1.0).abs() > f32::EPSILON;
    if faded || base.color[3] < 1.0 {
        // One that is seen through is blended as one piece.
        frame.push_decorated(edge);
        return;
    }
    // An opaque fill goes on the solid pass, which is drawn first, so it stays
    // behind what is in the box; its border is only the line.
    frame.push_instance(base);
    if style.border.is_some() {
        frame.push_decorated(DecoratedBox {
            base: BoxInstance {
                color: [0.0; 4],
                ..base
            },
            opacity: 1.0,
            ..edge
        });
    }
}
