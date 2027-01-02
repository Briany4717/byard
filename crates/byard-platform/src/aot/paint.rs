//! Paints a placed scene the way the interpreter paints the same one, and
//! keeps what the runtime hit-tests.

use byard_core::access::walk::{Enter, Scope, Walk};
use byard_core::access::{
    AccessActions, AccessFlags, AccessId, AccessNode, AccessRole, AccessSelection, AccessText,
    AccessTree, AccessValue, ActivationKeys,
};
use byard_core::controls::{self, Field, Mark, Preedit, Spot};
use byard_core::edit::{EditStore, FieldFont, access_runs};
use byard_core::frame::{
    BoxInstance, DecoratedBox, FusionSlot, GROUP_FUSE_ALIKE, Gradient, LayerMark,
    MAX_FUSED_ELEMENTS, Rect, RenderFrame, ShapeRecord, TextAlign, TextLine, TextureSampler,
    Transform,
};
use byard_core::light::{Glows, Hand, Scheme, Shine};
use byard_core::text::{TextMeasurer, TypeSpacing};

use super::area::{Event, Kept, Target, Touch};
use super::effects::Motions;
use super::fields::Page;
use super::layers::Layers;
use super::scene::{Item, Kind, Tree};
use super::screens::{Edge, Turned};
use super::scroll::{Along, Placed, Reachable, Scroller, Scrolling, Snap, SnapAlign};
use super::style::{Flow, Lettering, Style};
use super::touch::{Group, Item as Used, Use};
use super::{Composition, Look};

/// What an element takes from the ones it is inside of.
#[derive(Clone, Copy)]
pub(super) struct Under {
    pub group: Option<Group>,
    pub transform: Transform,
    /// Where a press on it lands: where it is drawn, but for its own size and
    /// turn, which a pointer at its edge would go in and out of (RFC-0011).
    pub pressed: Transform,
    /// Overlay displacement applied to hit regions before ancestor effects.
    pub anchor_shift: [f32; 2],
    /// Scroll displacement between the window and this element.
    pub shift: [f32; 2],
    pub opacity: f32,
    /// The box of the one it is directly inside of.
    pub parent: [f32; 4],
    /// Whether the pointer goes through it.
    pub through: bool,
    /// What of the window the ones that scroll it show, when any does.
    pub seen: Option<Rect>,
    /// The innermost of those a person can scroll, among the painter's.
    pub scroller: Option<usize>,
    /// The container of screens it is directly inside of.
    pub turned: Option<Turned>,
}

/// Where the hand of a person is.
#[derive(Clone, Copy, Default)]
pub(super) struct Reach {
    /// Where the pointer was last seen.
    pub pointer: Option<(f32, f32)>,
    /// Where it was pressed, and on what, while it is held.
    pub press: Option<((f32, f32), Target)>,
    pub touch: Touch,
}

impl Reach {
    /// What it does to an element.
    fn on(&self, target: Option<Target>) -> Hand {
        let is = |on: Option<Target>| target.is_some() && on == target;
        Hand {
            pointer: self.pointer,
            held: is(self.touch.pressed),
            from: self.press.filter(|&(_, on)| is(Some(on))).map(|(at, _)| at),
            focus: self.touch.focus_visible && is(self.touch.focused),
        }
    }
}

/// Ink is owned by the target across frames, even after release.
#[derive(Default)]
pub(super) struct Ripples {
    live: Vec<(Target, byard_core::frame::RippleMotion)>,
    now: u32,
    press: Option<u64>,
    launched: Option<(Target, u64)>,
    drawn: bool,
}

impl Ripples {
    pub(super) fn begin(&mut self, now: u32, press: Option<u64>) {
        self.live.retain(|(_, ink)| ink.active(now));
        self.now = now;
        self.press = press;
        self.drawn = false;
    }

    pub(super) fn active(&self) -> bool {
        self.drawn
    }

    fn start(
        &mut self,
        target: Target,
        center_rel: [f32; 2],
        color: [f32; 4],
        effects: &super::effects::Effects,
    ) {
        let Some(press) = self.press else { return };
        if self.launched == Some((target, press)) {
            return;
        }
        self.launched = Some((target, press));
        self.live.push((
            target,
            byard_core::frame::RippleMotion {
                center_rel,
                color,
                start_ms: self.now,
                duration_ms: effects.ripple_duration.max(1.0),
                max_radius: effects.ripple_radius,
            },
        ));
    }

    fn paint(&mut self, target: Target, shape: BoxInstance, opacity: f32, frame: &mut RenderFrame) {
        for (owner, ink) in &self.live {
            if *owner == target {
                frame.push_ripple(ink.sample(self.now, shape, opacity));
                self.drawn = true;
            }
        }
    }
}

/// Combine mode value on [`Style::group_mode`] for fused element backgrounds (RFC-0084).
#[allow(clippy::cast_possible_truncation)]
const FUSE_ALIKE_MODE: u8 = GROUP_FUSE_ALIKE as u8;

/// An open fusing container being painted (RFC-0084 §5).
#[derive(Clone, Copy)]
pub(super) struct OpenFusion {
    slot: FusionSlot,
    k: f32,
    level: u32,
    start: usize,
}

/// Paints a placed scene and records what the runtime hit-tests.
pub(super) struct Painter<'a> {
    pub native: &'a mut super::native::Views,
    pub platform: &'a mut super::platform::Views,
    pub surface: byard_core::SurfaceId,
    pub tree: &'a Tree,
    pub meshes: &'a mut super::canvas::Meshes,
    pub cursors: &'a mut super::cursor::Cursors,
    pub ripples: &'a mut Ripples,
    pub glows: &'a mut Glows,
    pub reach: Reach,
    pub measurer: &'a mut Option<TextMeasurer>,
    pub look: Look,
    /// Nothing is drawn without one: only what can be used is kept.
    pub frame: Option<&'a mut RenderFrame>,
    pub items: &'a mut Vec<Used>,
    pub motions: &'a mut Motions,
    pub scrolling: &'a mut Scrolling,
    pub edges: &'a mut Vec<Edge>,
    pub layers: &'a mut Layers,
    /// Whether what is painted now is out of sight.
    pub out: bool,
    /// Whether it is on its way out, and cannot be used.
    pub inert: bool,
    pub edit: &'a mut EditStore,
    pub composition: Option<&'a Composition>,
    pub focus: Option<Target>,
    /// Whether the window has the keyboard, and so shows the caret.
    pub caret: bool,
    /// What encloses what is painted, for a reader.
    pub walk: &'a mut Walk,
    /// The radio buttons a reader is told of: the place of each in what it is
    /// told, and its group.
    pub radios: &'a mut Vec<(usize, usize)>,
    /// How many there were so far that only a reader is told of.
    pub labels: u32,
    pub seq: u64,
    /// Current node nesting depth for scoping fused-element containers (RFC-0084).
    pub paint_level: u32,
    /// Open fusing containers along the current paint stack.
    pub fusions: Vec<OpenFusion>,
    /// Accumulated member records for open fusing containers.
    pub fusion_members: Vec<ShapeRecord>,
}

/// The font a field is set in, whose lines are the height its caret and its
/// selection are drawn to.
fn field_font(text: &Lettering, tree: &Tree) -> FieldFont {
    let mut face = text.face();
    face.spacing.line = TypeSpacing::default().line;
    FieldFont {
        size: text.size,
        face,
        family: tree.family(text).map(std::sync::Arc::clone),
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

/// What an element that can be used is to a reader.
#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct Usable {
    enabled: bool,
    focusable: bool,
    focused: bool,
    /// Whether a press on it does something.
    taps: bool,
    /// Whether it holds a value that can be set.
    changes: bool,
}

impl Usable {
    fn tell(self, node: &mut AccessNode) {
        for (flag, is) in [
            (AccessFlags::DISABLED, !self.enabled),
            (AccessFlags::FOCUSED, self.focused),
            (AccessFlags::FOCUSABLE, self.focusable),
        ] {
            if is {
                node.flags.insert(flag);
            }
        }
        let steps = matches!(node.role, AccessRole::Slider | AccessRole::SpinButton);
        let holds = steps || node.role == AccessRole::TextInput;
        for (action, can) in [
            (AccessActions::FOCUS, self.focusable),
            (AccessActions::PRESS, self.taps),
            (AccessActions::SET_VALUE, self.changes && holds),
            (AccessActions::INCREMENT, self.changes && steps),
            (AccessActions::DECREMENT, self.changes && steps),
        ] {
            if can && self.enabled {
                node.actions.insert(action);
            }
        }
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
        if let Some(told) = self.told() {
            told.nodes.clear();
            self.walk.begin();
            self.radios.clear();
            self.scrolling.reachable.clear();
        }
        self.scrolling.scrollers.clear();
        let under = Under::window(size);
        self.edges.clear();
        self.layers.begin();
        self.cursors.clear();
        for at in tree.siblings(0, tree.items.len()) {
            if !tree.is_layer(at) {
                self.node(at, &under);
            }
        }
        for &at in &tree.layers {
            self.layer(at, size);
        }
        let radios = std::mem::take(self.radios);
        if let Some(told) = self.told() {
            byard_core::access::radios::group(told, &radios);
        }
        *self.radios = radios;
        let focus = self.focus.and_then(Target::access_id);
        if let Some(told) = self.told() {
            told.focus = focus.filter(|&id| told.nodes.iter().any(|node| node.id == id));
        }
    }

    /// Paints what is only drawn: nobody can use it, and a reader is not told of it.
    pub(super) fn leaving(&mut self, paint: impl FnOnce(&mut Self)) {
        self.inert = true;
        self.walk.hide();
        paint(self);
        self.walk.unhide();
        self.inert = false;
    }

    pub(super) fn node(&mut self, at: usize, under: &Under) {
        let tree = self.tree;
        let item = &tree.items[at];
        // One on its way out is drawn, and that is all.
        if item.leaves != 0 && !self.inert {
            return self.leaving(|this| this.node(at, under));
        }
        let extra = item.extra.map(|extra| &tree.extras[extra]);
        let own = extra.map(|extra| extra.effects.transform(item.rect));
        // A screen is where it has got to in what holds it.
        let screen = extra.and_then(|extra| extra.screen).zip(under.turned);
        let mut under = *under;
        under.turned = None;
        if let Some((arrives, turned)) = screen {
            let [_, _, width, height] = under.parent;
            let motion = turned.screen(arrives, width, height);
            under.transform.translate[0] += motion.dx * under.transform.scale[0];
            under.transform.translate[1] += motion.dy * under.transform.scale[1];
            under.opacity *= motion.opacity;
        }
        let under = &under;
        let mut pressed = under.transform;
        if let Some(own) = own {
            pressed = pressed.compose(&Transform {
                translate: own.translate,
                ..Transform::IDENTITY
            });
        }
        let spot = Spot {
            rect: item.rect,
            transform: own.map_or(under.transform, |own| under.transform.compose(&own)),
            opacity: under.opacity * item.style.opacity.clamp(0.0, 1.0),
        };
        if item.moves && !self.out {
            self.motions.seen(item.leaves);
        }
        let area = item.area.map(|area| &tree.areas[area]);
        let under = &Under {
            through: under.through || area.is_some_and(|area| area.through),
            pressed,
            ..*under
        };
        if !under.through && !self.inert && !self.out {
            self.cursors.register(
                item,
                area,
                extra.and_then(|e| e.effects.cursor),
                &spot,
                under.seen,
            );
        }
        self.paint_level = self.paint_level.saturating_add(1);
        self.paint_item(at, spot, under);
        self.paint_level = self.paint_level.saturating_sub(1);
    }

    fn image(&mut self, at: usize, spot: Spot, under: &Under) {
        let item = &self.tree.items[at];

        let used = self.element(at, &spot, under);
        let scope = self.tell(at, &spot, under, Some(AccessRole::Image), used, |_| {});
        self.untell(scope);
        if let Some(frame) = self.frame.as_deref_mut() {
            let src_val = self.tree.text(item.label);
            let src = if byard_core::imaging::source::handles(src_val)
                && src_val.starts_with("icon:")
                && src_val.ends_with("-symbolic")
                && let Some(rgba) = item.style.text.color
            {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let ch = |c: f32| {
                    (byard_core::color::linear_to_srgb(c.clamp(0.0, 1.0)) * 255.0).round() as u32
                };
                let rgb = (ch(rgba[0]) << 16) | (ch(rgba[1]) << 8) | ch(rgba[2]);
                format!("{src_val}#{rgb:06x}")
            } else {
                src_val.to_owned()
            };
            let [x, y, w, h] = spot.rect;
            let tl = spot.transform.apply_point([x, y]);
            frame.push_texture(TextureSampler {
                rect: [
                    tl[0],
                    tl[1],
                    w * spot.transform.scale[0],
                    h * spot.transform.scale[1],
                ],
                src,
                fit: item.style.fit,
                radii: item.style.radius,
                smooth: item.style.smooth,
                opacity: spot.opacity,
                dirty: true,
            });
        }
    }
    fn paint_item(&mut self, at: usize, spot: Spot, under: &Under) {
        let item = &self.tree.items[at];
        match item.kind {
            Kind::Spacer | Kind::Gap => {}
            Kind::Container | Kind::Canvas => self.boxed(at, spot, under),
            Kind::Button { .. } => {
                let used = self.element(at, &spot, under);
                let scope = self.tell(at, &spot, under, Some(AccessRole::Button), used, |_| {});
                self.container(at, spot, under);
                self.untell(scope);
            }
            Kind::Vector(index) => {
                let used = self.element(at, &spot, under);
                let scope = self.tell(at, &spot, under, Some(AccessRole::Image), used, |_| {});
                self.untell(scope);
                if let Some(frame) = self.frame.as_deref_mut() {
                    let tint = spot.color(item.style.text.color.unwrap_or(self.look.ink));
                    let [x, y, w, h] = spot.rect;
                    let transform = spot.transform;
                    let [x, y] = transform.apply_point([x, y]);
                    let rect = byard_core::frame::Rect::new(
                        x,
                        y,
                        w * transform.scale[0],
                        h * transform.scale[1],
                    );
                    super::vectors::draw(frame, self.tree.vectors[index], rect, tint);
                }
            }
            Kind::Image => self.image(at, spot, under),
            Kind::Text => self.turned_text(at, &spot, under),
            Kind::TextField {
                control,
                lines,
                interactive,
                enabled,
            } => {
                let control = interactive.then_some(control);
                self.text_field(at, &spot, under, (control, enabled), lines);
            }
            Kind::Toggle {
                control,
                checked,
                enabled,
            } => {
                self.toggle(at, &spot, under, (control, enabled), checked);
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
                self.checkbox(at, &spot, under, (control, enabled), checked, mark);
            }
            Kind::Radio {
                control,
                group,
                picked,
                enabled,
            } => {
                self.radio(at, &spot, under, (control, enabled), group, picked);
            }
            Kind::Slider {
                control,
                value,
                min,
                max,
                step,
                enabled,
            } => {
                let range = (min, max, step);
                self.slider(at, &spot, under, (control, enabled), value, range);
            }
        }
    }

    /// A text, turned as a picture when it is turned, which its letters cannot be.
    fn turned_text(&mut self, at: usize, spot: &Spot, under: &Under) {
        let tree = self.tree;
        let item = &tree.items[at];
        self.element(at, spot, under);
        let turned = item.extra.map(|extra| tree.extras[extra].effects.rotate);
        let turned = turned.is_some_and(|rotate| rotate.abs() > f32::EPSILON);
        let grouped = turned && self.group(1.0, &spot.transform);
        self.text(item, spot, under);
        if grouped && let Some(frame) = self.frame.as_deref_mut() {
            frame.end_group();
        }
    }

    #[cfg(feature = "code-editor")]
    fn editor(&mut self, at: usize, spot: &Spot, under: &Under, key: usize, used: Option<Usable>) {
        let tree = self.tree;
        let item = &tree.items[at];
        self.surface(at, spot, under, false);
        let focused = used.is_some_and(|u| u.focused && u.enabled) && self.caret;
        if let Some(frame) = self.frame.as_deref_mut()
            && let Some(editor) = self.native.editors.get(key)
        {
            editor.paint(
                frame,
                spot,
                field_font(&item.style.text, tree),
                self.measurer,
                focused,
            );
        }
        let scope = self.tell(at, spot, under, Some(AccessRole::TextInput), used, |_| {});
        self.untell(scope);
    }

    /// A container or a canvas, and what is in it.
    fn boxed(&mut self, at: usize, spot: Spot, under: &Under) {
        let tree = self.tree;
        let item = &tree.items[at];
        let extra = item.extra.map(|extra| &tree.extras[extra]);
        let used = self.element(at, &spot, under);
        if let Some(key) = extra.and_then(|e| e.native) {
            let rect = Self::bounds(&spot);
            if !under.through
                && item
                    .area
                    .is_none_or(|i| tree.areas[i].enabled && !tree.areas[i].through)
            {
                self.native.target(key, rect, under.seen, self.items.len());
            }
            #[cfg(feature = "code-editor")]
            if self.native.editors.contains(key) {
                self.editor(at, &spot, under, key, used);
                return;
            }
            if let Some(frame) = self.frame.as_deref_mut() {
                self.native.paint(
                    key,
                    frame,
                    rect,
                    used.is_some_and(|u| u.focused && u.enabled),
                );
            }
            let desc = self
                .told()
                .is_some()
                .then(|| self.native.describe(key, rect))
                .flatten();
            let role = desc.as_ref().map_or(
                AccessRole::Group,
                byard_core::access::NativeAccessible::role,
            );
            let scope = self.tell(at, &spot, under, Some(role), used, |node| {
                if let Some(d) = desc {
                    if node.name.is_none() {
                        node.name = d.name().map(str::to_owned);
                    }
                    if node.description.is_none() {
                        node.description = d.description().map(str::to_owned);
                    }
                    if node.value.is_none() {
                        node.value = d.value().cloned();
                    }
                    node.flags.insert(d.flags());
                    node.actions.insert(d.actions());
                }
            });
            self.untell(scope);
            return;
        }
        if let Some(leaf) = extra.and_then(|extra| extra.platform.as_deref()) {
            let rect = Self::bounds(&spot);
            let view = self.frame.as_deref_mut().and_then(|frame| {
                self.platform.paint(
                    leaf,
                    self.surface,
                    frame,
                    rect,
                    spot.opacity,
                    self.look.ink,
                    tree.family(&item.style.text),
                )
            });
            let scope = self.tell(at, &spot, under, Some(AccessRole::Group), used, |node| {
                if node.name.is_none() {
                    node.name = Some(leaf.access_label());
                }
                node.foreign = view.map(byard_core::access::AccessForeign::Platform);
            });
            self.untell(scope);
            return;
        }
        let scrolls = extra.and_then(|extra| extra.scroll.as_ref());
        let base = match (item.kind, scrolls) {
            (_, Some(_)) => Some(AccessRole::ScrollView),
            (Kind::Canvas, None) => None,
            (_, None) => used
                .is_some_and(|used| used.taps)
                .then_some(AccessRole::Button),
        };
        let most = scrolls.map_or([0.0; 2], |placed| most(placed, item));
        let scope = self.tell(at, &spot, under, base, used, |node| {
            if let Some(placed) = scrolls
                && node.role == AccessRole::ScrollView
            {
                node.value = Some(AccessValue::Scroll {
                    x: placed.at[0],
                    y: placed.at[1],
                    max_x: most[0],
                    max_y: most[1],
                });
            }
        });
        self.container(at, spot, under);
        self.untell(scope);
    }

    fn toggle(
        &mut self,
        at: usize,
        spot: &Spot,
        under: &Under,
        (control, enabled): (usize, bool),
        checked: bool,
    ) {
        let kind = (AccessRole::Switch, Use::Toggle);
        let used = self.control(at, spot, under, (control, enabled), kind);
        let scope = self.tell(
            at,
            spot,
            under,
            Some(AccessRole::Switch),
            Some(used),
            |node| {
                node.value = Some(AccessValue::Toggled(checked));
            },
        );
        self.untell(scope);
        let accent = self.accent(&self.tree.items[at].style);
        self.veil(at, spot, under);
        if let Some(frame) = self.frame.as_deref_mut() {
            controls::toggle(frame, spot, checked, accent);
        }
    }

    fn slider(
        &mut self,
        at: usize,
        spot: &Spot,
        under: &Under,
        (control, enabled): (usize, bool),
        value: f64,
        (min, max, step): (f64, f64, Option<f64>),
    ) {
        let kind = Use::Slider {
            value,
            min,
            max,
            step,
        };
        let kind = (AccessRole::Slider, kind);
        let used = self.control(at, spot, under, (control, enabled), kind);
        let scope = self.tell(
            at,
            spot,
            under,
            Some(AccessRole::Slider),
            Some(used),
            |node| {
                node.value = Some(AccessValue::Number {
                    value,
                    min,
                    max,
                    step,
                });
            },
        );
        self.untell(scope);
        let accent = self.accent(&self.tree.items[at].style);
        self.veil(at, spot, under);
        if let Some(frame) = self.frame.as_deref_mut() {
            #[allow(clippy::cast_possible_truncation)]
            let along = controls::along(value as f32, min as f32, max as f32);
            controls::slider(frame, spot, along, accent);
        }
    }

    /// The colour a control is on in. It is opaque on purpose: its pieces are
    /// composed for it, and fading a control is `opacity`'s job.
    fn accent(&self, style: &Style) -> [f32; 4] {
        let [r, g, b, _] = style.bg.unwrap_or(self.look.accent);
        [r, g, b, 1.0]
    }

    /// Draw the pinned header last so the body passes underneath it.
    fn paint_children(&mut self, at: usize, inside: Under, stacked: bool, header_pin: Option<f32>) {
        let tree = self.tree;
        let start = self.cursor();
        let mut before = None;
        let mut children = tree.flow(at);
        let pinned = header_pin.and_then(|pin| children.next().map(|child| (pin, child)));
        for child in children {
            let from = self.cursor();
            if !self.scrolling.read && !self.out && self.is_out(child, &inside) {
                // It is still there for the keyboard, and to be scrolled to.
                let frame = self.frame.take();
                self.out = true;
                self.node(child, &inside);
                self.out = false;
                self.frame = frame;
                continue;
            }
            self.node(child, &inside);
            let place = tree.items[child].rect;
            // Navigation paints its two screens in transition order. Only
            // actual siblings inside a screen need overlap boundaries.
            if from != start
                && tree.extra(child).is_none_or(|e| e.screen.is_none())
                && (stacked || before.is_some_and(|before| laid_over(before, place)))
                && let Some(frame) = self.frame.as_deref_mut()
            {
                frame.layer_if_over(start, from);
            }
            before = Some(place);
        }
        if let Some((pin, header)) = pinned {
            let mut header_inside = inside;
            header_inside.transform.translate[1] += pin * header_inside.transform.scale[1];
            header_inside.pressed.translate[1] += pin * header_inside.pressed.scale[1];
            header_inside.shift[1] += pin;
            let over = self.cursor();
            if !self.scrolling.read && !self.out && self.is_out(header, &header_inside) {
                let frame = self.frame.take();
                self.out = true;
                self.node(header, &header_inside);
                self.out = false;
                self.frame = frame;
            } else {
                self.node(header, &header_inside);
                if over != start
                    && let Some(frame) = self.frame.as_deref_mut()
                {
                    frame.layer_if_over(start, over);
                }
            }
        }
    }

    /// The box of a container and what is in it. What it holds is faded with
    /// it as one picture, so two things that cross are not each seen through
    /// the other (RFC-0011).
    fn container(&mut self, at: usize, spot: Spot, under: &Under) {
        let tree = self.tree;
        let item = &tree.items[at];
        let first = self.cursor();
        let mut spot = spot;
        let faded = (spot.opacity - 1.0).abs() > f32::EPSILON;
        // One that is turned is drawn upright and turned as a picture, so its
        // text, which cannot be, turns with it.
        let turned = is_turned(&spot.transform);
        // A screen is no element of the program: what is in it fades each by itself.
        let screen = item.extra.and_then(|extra| tree.extras[extra].screen);
        let grouped = (faded && !item.style.carries || turned)
            && screen.is_none()
            && item.end > at + 1
            && self.group(spot.opacity, &spot.transform);
        if grouped {
            spot.opacity = 1.0;
        }
        self.surface(at, &spot, under, grouped);
        let scrolls = item
            .extra
            .and_then(|extra| tree.extras[extra].scroll.as_ref());
        let turned = item.extra.and_then(|extra| tree.extras[extra].turned);
        // What scrolls is cut at its corners, as its background is, and a screen on
        // its way at the edge of what holds it.
        let cut = match (scrolls, turned) {
            (Some(_), _) => Some(item.style.radius),
            (_, Some(_)) => Some([0.0; 4]),
            _ => item.style.cut,
        };
        self.drawings(at, &spot);
        if let (Some(corners), Some(frame)) = (cut, self.frame.as_deref_mut()) {
            let [x, y, w, h] = spot.rect;
            // Where its content is stored, which is upright.
            let stored = frame.upright(spot.transform);
            let edge = stored.bounds_of(Rect::new(x, y, w, h));
            frame.begin_clip_rounded(edge, corners.map(|r| r * stored.scale[0]));
        }
        let mask = item.extra.and_then(|extra| tree.extras[extra].clip_mask);
        let masked = self.mask(&spot, mask);
        let inside = self.inside(at, &spot, under);
        let fuse_k = (item.kind == Kind::Container
            && item.end > at + 1
            && item.style.group_mode == FUSE_ALIKE_MODE
            && item.style.group_param.is_finite()
            && item.style.group_param >= 0.0)
            .then_some(item.style.group_param);
        let stacked = matches!(item.style.flow, Flow::Stack(_));
        let fusion = fuse_k.and_then(|k| self.open_fusion(k));
        let header_pin = scrolls
            .filter(|placed| placed.scroll.collapse_header)
            .map(|placed| placed.at[1]);
        self.paint_children(at, inside, stacked, header_pin);
        if let Some(open) = fusion {
            self.close_fusion(open);
        }
        if masked && let Some(frame) = self.frame.as_deref_mut() {
            frame.end_clip();
        }
        if cut.is_some()
            && let Some(frame) = self.frame.as_deref_mut()
        {
            frame.end_clip();
        }
        if let Some(frame) = self.frame.as_deref_mut() {
            if grouped {
                frame.end_group();
            }
            // One out of its place may be over anything drawn before it.
            if inside.transform != under.transform {
                frame.layer_if_over(LayerMark::default(), first);
            }
        }
        if let (Some(Turned { turning, .. }), Some(rect)) = (turned, inside.seen)
            && !self.inert
        {
            self.edges.push(Edge {
                id: turning.id,
                how: turning.how,
                rect,
                back: turning.back,
            });
        }
    }

    /// Cuts what is drawn next to `mask`, the shape of the clip at `spot`. Says
    /// whether it did, which a shape with nothing inside does not.
    fn mask(&mut self, spot: &Spot, mask: Option<(usize, usize, bool)>) -> bool {
        let (Some((start, end, even_odd)), Some(frame)) = (mask, self.frame.as_deref_mut()) else {
            return false;
        };
        let commands = &self.tree.commands[start..end];
        let corner = [spot.rect[0], spot.rect[1]];
        let stored = frame.upright(spot.transform);
        let mask = self.meshes.mask(commands, corner, &stored, even_odd);
        mask.map(|mask| frame.begin_clip_path(mask)).is_some()
    }

    /// What the canvas at `at` holds.
    fn drawings(&mut self, at: usize, spot: &Spot) {
        let tree = self.tree;
        let extra = tree.items[at].extra.map(|extra| &tree.extras[extra]);
        let (Some(extra), Some(frame)) = (extra, self.frame.as_deref_mut()) else {
            return;
        };
        let start = frame.cursor();
        let style = &tree.items[at].style;
        let placement = (spot.transform, [spot.rect[0], spot.rect[1]]);
        if style.group_mode != 0 {
            let how = (u32::from(style.group_mode), style.group_param);
            let shapes = &tree.paths[extra.paths.start..extra.paths.end];
            super::canvas::draw_group(shapes, placement, how, spot.opacity, frame);
            return;
        }
        for i in extra.paths.start..extra.paths.end {
            let before = frame.cursor();
            match &tree.paths[i] {
                super::scene::CanvasItem::Path(range, paint) => {
                    let commands = &tree.commands[range.start..range.end];
                    self.meshes
                        .draw(i, commands, *paint, placement, spot.opacity, frame);
                }
                super::scene::CanvasItem::Text(words, set) => {
                    let measurer = self.measurer.get_or_insert_with(TextMeasurer::new);
                    let family = set.family.and_then(|family| tree.fonts.faces().get(family));
                    let family = family.map(|face| &face.resolved);
                    set.draw(tree.text(*words), family, measurer, spot, frame);
                }
                super::scene::CanvasItem::Vector(index, fill, opacity) => {
                    let mut color = *fill;
                    color[3] *= opacity.clamp(0.0, 1.0);
                    let tint = spot.color(color);
                    let [x, y, w, h] = spot.rect;
                    let transform = spot.transform;
                    let [x, y] = transform.apply_point([x, y]);
                    let rect = byard_core::frame::Rect::new(
                        x,
                        y,
                        w * transform.scale[0],
                        h * transform.scale[1],
                    );
                    super::vectors::draw(frame, tree.vectors[*index], rect, tint);
                }
            }
            if before != start {
                frame.layer_if_over(start, before);
            }
        }
    }

    /// What the elements in the one at `at` take from it, which moves them when
    /// it scrolls.
    fn inside(&mut self, at: usize, spot: &Spot, under: &Under) -> Under {
        let tree = self.tree;
        let item = &tree.items[at];
        let scrolls = item
            .extra
            .and_then(|extra| tree.extras[extra].scroll.as_ref());
        let mut transform = spot.transform;
        let mut shift = under.shift;
        let (mut seen, mut scroller) = (under.seen, under.scroller);
        let turned = item.extra.and_then(|extra| tree.extras[extra].turned);
        if turned.is_some() {
            let view = Self::bounds(spot);
            seen = Some(seen.map_or(view, |around| view.intersect(around)));
        }
        if let Some(placed) = scrolls {
            let view = Self::bounds(spot);
            let shown = seen.map_or(view, |around| view.intersect(around));
            seen = Some(shown);
            for (i, at) in placed.at.into_iter().enumerate() {
                transform.translate[i] -= at * transform.scale[i];
                shift[i] -= at;
            }
            let pull = self
                .scrolling
                .pull_distance
                .get(&placed.scroll.id)
                .copied()
                .unwrap_or(0.0);
            if pull > 0.0 {
                transform.translate[1] += pull * transform.scale[1];
                shift[1] += pull;
                if let Some(frame) = self.frame.as_deref_mut() {
                    super::scroll::push_pull_indicator(
                        frame,
                        shown,
                        pull * spot.transform.scale[1],
                        (pull / super::scroll::PULL_THRESHOLD).clamp(0.0, 1.0),
                        false,
                    );
                }
            }
            let most = most(placed, item);
            let item_bounds = if placed.scroll.snap == Snap::Item {
                item_snap_bounds(tree, at, item.rect, most, placed.scroll.snap_align)
            } else {
                [Vec::new(), Vec::new()]
            };
            if let Some(new) = Scroller::new(placed, most, [view, shown], scroller, item_bounds)
                && !self.inert
            {
                scroller = Some(self.scrolling.scrollers.len());
                self.scrolling.scrollers.push(new);
            }
        }
        Under {
            transform,
            pressed: transform,
            anchor_shift: under.anchor_shift,
            shift,
            seen,
            scroller,
            turned,
            opacity: spot.opacity,
            parent: spot.rect,
            through: under.through,
            group: (item.area.and_then(|i| tree.areas[i].role))
                .and_then(|role| Group::of(role, at))
                .or(under.group),
        }
    }

    /// Whether the item at `at` is wholly out of what shows of what it is in.
    fn is_out(&self, at: usize, under: &Under) -> bool {
        let Some(seen) = under.seen else {
            return false;
        };
        let item = &self.tree.items[at];
        let [left, top, width, height] = item.rect;
        let extra = item.extra.map(|extra| &self.tree.extras[extra]);
        let own = extra.map(|extra| extra.effects.transform(item.rect));
        let drawn = own.map_or(under.transform, |own| under.transform.compose(&own));
        let place = drawn.bounds_of(Rect::new(left, top, width, height));
        place.x + place.width <= seen.x
            || place.x >= seen.x + seen.width
            || place.y + place.height <= seen.y
            || place.y >= seen.y + seen.height
    }

    /// Draws all that comes until its end as one picture, faded and turned.
    fn group(&mut self, opacity: f32, transform: &Transform) -> bool {
        let pivot = [0, 1].map(|i| transform.origin[i] + transform.translate[i]);
        let turn = if is_turned(transform) {
            transform.rotate
        } else {
            0.0
        };
        let frame = self.frame.as_deref_mut();
        frame.is_some_and(|frame| frame.begin_group_rotated(opacity, turn, pivot))
    }

    /// Opens a fusing container's group before its children are walked.
    fn open_fusion(&mut self, k: f32) -> Option<OpenFusion> {
        let frame = self.frame.as_deref_mut()?;
        let open = OpenFusion {
            slot: frame.reserve_fusion(),
            k,
            level: self.paint_level.saturating_add(1),
            start: self.fusion_members.len(),
        };
        self.fusions.push(open);
        Some(open)
    }

    /// Closes a fusing container's group after its children have been walked.
    fn close_fusion(&mut self, open: OpenFusion) {
        let closed = self.fusions.pop();
        debug_assert!(
            closed.is_some_and(|c| c.slot == open.slot),
            "fusing containers close in the order they open"
        );
        let start = open.start.min(self.fusion_members.len());
        if let Some(frame) = self.frame.as_deref_mut() {
            frame.fill_fusion(open.slot, open.k, &self.fusion_members[start..]);
        }
        self.fusion_members.truncate(start);
    }

    /// The box of an item, and what goes over it and under what is in it.
    fn surface(&mut self, at: usize, spot: &Spot, under: &Under, grouped: bool) {
        if self.frame.is_some() {
            let item = &self.tree.items[at];
            let style = &item.style;
            let extra = item.extra.map(|extra| &self.tree.extras[extra]);
            let gradient = extra.and_then(|extra| extra.effects.gradient);
            let has_shadows = extra.is_some_and(|extra| extra.shadows.start != extra.shadows.end);
            let has_blur = extra.is_some_and(|extra| extra.effects.blur > 0.0);
            if style.bg.is_some() || style.border.is_some() || gradient.is_some() {
                let bg = style.bg.unwrap_or_default();
                let base = BoxInstance {
                    color: bg,
                    ..shape(spot, style)
                };
                let translucent = (spot.opacity - 1.0).abs() > f32::EPSILON
                    || (style.bg.is_some() && bg[3] < 1.0);
                let border_color = style.border.unwrap_or_default();
                let border_width = style.border.map_or(0.0, |_| style.border_width);
                let fused = !self.fusions.is_empty()
                    && style.bg.is_some()
                    && !translucent
                    && !grouped
                    && gradient.is_none()
                    && !has_shadows
                    && !is_turned(&spot.transform)
                    && !has_blur
                    && take_fusion_member(
                        &self.fusions,
                        &mut self.fusion_members,
                        self.paint_level,
                        fused_record(&base, border_color, border_width),
                    );
                if !fused && let Some(frame) = self.frame.as_deref_mut() {
                    // The first of them is over the rest, so it is the last drawn.
                    let cast = extra
                        .map(|extra| &self.tree.shadows[extra.shadows.start..extra.shadows.end]);
                    for shadow in cast.unwrap_or_default().iter().rev() {
                        frame.push_decorated(shadow.cast(base, spot.opacity));
                    }
                    fill(frame, base, gradient, spot.opacity, style);
                }
            }
        }
        self.veil(at, spot, under);
    }

    /// What goes over the box of an item and under what is in it.
    fn veil(&mut self, at: usize, spot: &Spot, under: &Under) {
        let tree = self.tree;
        let item = &tree.items[at];
        let Some(extra) = item.extra.map(|extra| &tree.extras[extra]) else {
            return;
        };
        let Some(frame) = self.frame.as_deref_mut() else {
            return;
        };
        let shape = shape(spot, &item.style);
        extra.effects.draw(frame, shape, spot.opacity);
        if extra.glow.is_none() && extra.effects.ripple.is_none() {
            return;
        }
        let area = item.area.map(|area| &tree.areas[area]);
        let (target, enabled) = match item.kind {
            Kind::TextField {
                control, enabled, ..
            }
            | Kind::Toggle {
                control, enabled, ..
            }
            | Kind::Checkbox {
                control, enabled, ..
            }
            | Kind::Radio {
                control, enabled, ..
            }
            | Kind::Slider {
                control, enabled, ..
            } => (Some(Target::Control(control)), enabled),
            _ => (
                area.and_then(|area| area.id).map(Target::Action),
                area.is_none_or(|area| area.enabled),
            ),
        };
        let hand = if enabled {
            let mut hand = self.reach.on(target);
            if self.layers.obscured && self.layers.floor == 0 {
                hand.pointer = None;
            }
            hand
        } else {
            Hand::default()
        };
        if let Some(glow) = &extra.glow {
            let look = &self.look;
            let scheme = Scheme {
                dark: look.dark,
                colors: |shine| match shine {
                    Shine::Hand => look.light,
                    Shine::Aurora => look.aurora,
                },
            };
            self.glows
                .paint(glow, shape, spot.opacity, &hand, &scheme, frame);
        }
        if let (Some(target), Some(color)) = (target, extra.effects.ripple) {
            if !self.inert
                && extra.effects.ripple_active
                && let Some((x, y)) = hand.from
            {
                let [left, top, w, h] = shape.rect;
                let center = [
                    (x - under.shift[0] - left).clamp(0.0, w),
                    (y - under.shift[1] - top).clamp(0.0, h),
                ];
                self.ripples.start(target, center, color, &extra.effects);
            }
            self.ripples.paint(target, shape, spot.opacity, frame);
        }
    }

    fn cursor(&self) -> LayerMark {
        self.frame
            .as_deref()
            .map_or_else(LayerMark::default, RenderFrame::cursor)
    }

    /// Keeps an element that answers to something, or that only shows it is
    /// under the pointer.
    fn element(&mut self, at: usize, spot: &Spot, under: &Under) -> Option<Usable> {
        let tree = self.tree;
        let item = &tree.items[at];
        let area = &tree.areas[item.area?];
        let target = Target::Action(area.id?);
        let on = tree.handlers.get(area.on.start..area.on.end)?;
        let has = |what| on.iter().any(|(event, _)| *event == what);
        let taps = has(Event::Tap);
        // One with something to press takes the keyboard when it is a button
        // or is called something that does.
        let button = matches!(item.kind, Kind::Button { .. });
        let called = button || area.role.is_some_and(AccessRole::takes_focus);
        let asks =
            has(Event::Focus) || has(Event::Blur) || has(Event::Chord) || area.focused.is_some();
        // A text is what it says, and shows no more than that.
        let text = item.kind == Kind::Text;
        let focusable = !text
            && (asks
                || (taps && called)
                || tree.extra(at).is_some_and(|e| {
                    e.platform.is_some() || e.native.is_some_and(|key| self.native.focusable(key))
                }));
        self.keep(
            at,
            spot,
            under,
            Used {
                target,
                kind: Use::Actions,
                rect: [0.0; 4],
                area: [0.0; 4],
                drawn: Transform::IDENTITY,
                enabled: area.enabled,
                within: 0..0,
                seen: None,
                scroller: None,
                on: area.on.start..area.on.end,
                focusable,
                tracked: !text && area.tracked,
                drop_accept: area.drop_accept,
                drag_region: area.drag_region,
                through: false,
                layer: 0,
                group: match area.role {
                    Some(
                        AccessRole::RadioButton
                        | AccessRole::Tab
                        | AccessRole::GridCell
                        | AccessRole::MenuItem,
                    ) => under.group.map(|group| (group, area.chosen())),
                    _ => None,
                },
                keys: if button {
                    ActivationKeys::Both
                } else {
                    ActivationKeys::of(area.role)
                },
            },
        );
        Some(Usable {
            enabled: area.enabled,
            focusable,
            focused: self.focus == Some(target),
            taps,
            changes: false,
        })
    }

    /// Keeps what can be used, with where it is.
    fn keep(&mut self, at: usize, spot: &Spot, under: &Under, mut item: Used) {
        if self.inert {
            return;
        }
        item.rect = spot.rect;
        item.area = controls::hit_area(spot.rect, under.parent);
        item.drawn = under.pressed;
        // The interpreter moves the hit rect before applying its frame. Painting
        // already includes the anchor translation, so move the pivot back to
        // apply the scale and rotation to that displacement exactly once.
        item.drawn.origin[0] -= under.anchor_shift[0];
        item.drawn.origin[1] -= under.anchor_shift[1];
        item.within = at..self.tree.items[at].end;
        item.through = under.through;
        item.layer = self.layers.at;
        (item.seen, item.scroller) = (under.seen, under.scroller);
        if item.enabled
            && item.focusable
            && self.tree.items[at]
                .area
                .is_some_and(|id| self.tree.areas[id].autofocus)
        {
            self.layers.autofocus.push((self.items.len(), item.target));
        }
        self.items.push(item);
    }

    /// Keeps a value control.
    fn control(
        &mut self,
        at: usize,
        spot: &Spot,
        under: &Under,
        (control, enabled): (usize, bool),
        (role, kind): (AccessRole, Use),
    ) -> Usable {
        let target = Target::Control(control);
        let taps = matches!(kind, Use::Toggle | Use::Radio { .. });
        let tree = self.tree;
        let area = tree.items[at].area.map(|area| &tree.areas[area]);
        self.keep(
            at,
            spot,
            under,
            Used {
                target,
                kind,
                rect: [0.0; 4],
                area: [0.0; 4],
                drawn: Transform::IDENTITY,
                enabled,
                within: 0..0,
                seen: None,
                scroller: None,
                on: area.map_or(0..0, |area| area.on.start..area.on.end),
                focusable: true,
                tracked: area.is_some_and(|area| area.tracked),
                drop_accept: area.map_or([false; 4], |a| a.drop_accept),
                drag_region: area.is_some_and(|a| a.drag_region),
                through: false,
                layer: 0,
                group: None,
                keys: ActivationKeys::of(Some(role)),
            },
        );
        Usable {
            enabled,
            focusable: true,
            focused: self.focus == Some(target),
            taps,
            changes: !taps,
        }
    }

    /// What a reader is told, when one listens.
    pub(super) fn told(&mut self) -> Option<&mut AccessTree> {
        self.frame
            .as_deref_mut()
            .filter(|frame| frame.access_wanted())
            .and_then(RenderFrame::access_mut)
    }

    /// Tells a reader of an element and of what is in it, until
    /// [`untell`](Self::untell). One with no role of its own is only what is
    /// in it.
    fn tell(
        &mut self,
        at: usize,
        spot: &Spot,
        under: &Under,
        base: Option<AccessRole>,
        used: Option<Usable>,
        more: impl FnOnce(&mut AccessNode),
    ) -> Scope {
        let tree = self.tree;
        let item = &tree.items[at];
        let area = item.area.map(|area| &tree.areas[area]);
        if self.told().is_none() || self.walk.is_hidden() {
            return Scope::default();
        }
        if area.is_some_and(|area| area.hidden) {
            return self.walk.enter_hidden();
        }
        let role = area.and_then(|area| area.role).or(base);
        let node = role.map(|role| {
            let id = match item.kind {
                Kind::TextField { control, .. }
                | Kind::Toggle { control, .. }
                | Kind::Checkbox { control, .. }
                | Kind::Radio { control, .. }
                | Kind::Slider { control, .. } => Some(Target::Control(control)),
                _ => area.and_then(|area| area.id).map(Target::Action),
            };
            let id = id.and_then(Target::access_id);
            let id = id.unwrap_or_else(|| self.number());
            let mut node = self
                .walk
                .leaf(role, id, self.name(area), Self::bounds(spot));
            if self.layers.is_dialog(role) {
                node.flags.insert(AccessFlags::MODAL);
            }
            more(&mut node);
            if let Some(used) = used.filter(|_| node.role != AccessRole::ScrollView) {
                used.tell(&mut node);
            }
            if node.role == AccessRole::SpinButton
                && !node.actions.contains(AccessActions::SET_VALUE)
                && node.flags.contains(AccessFlags::FOCUSABLE)
                && area.is_some_and(|area| {
                    tree.handlers[area.on.start..area.on.end]
                        .iter()
                        .any(|(event, _)| *event == Event::KeyDown)
                })
            {
                node.actions.insert(AccessActions::INCREMENT);
                node.actions.insert(AccessActions::DECREMENT);
            }
            if let Some(view) = under.scroller {
                let (id, rect) = (node.id, node.bounds);
                self.scrolling.reachable.push(Reachable { id, rect, view });
            }
            if let Some(area) = area {
                let own = !matches!(item.kind, Kind::Container);
                node.declare(area.declared(tree), own);
            }
            node
        });
        let scrolls = item.extra.and_then(|extra| tree.extras[extra].scroll);
        let moved = |along: &Along| matches!(along, Along::Own | Along::Kept(..));
        let how = Enter {
            row: item.style.labels,
            scroller: node
                .as_ref()
                .is_some_and(|n| n.role == AccessRole::ScrollView)
                && scrolls.is_some_and(|placed| placed.scroll.along.iter().any(moved)),
            apart: area.is_some_and(|area| area.apart),
        };
        let told = self.frame.as_deref_mut().and_then(RenderFrame::access_mut);
        self.walk.enter(told, node, how)
    }

    pub(super) fn untell(&mut self, scope: Scope) {
        let told = self.frame.as_deref_mut().and_then(RenderFrame::access_mut);
        self.walk.leave(told, scope);
    }

    /// The name an author gave it.
    pub(super) fn name(&self, area: Option<&Kept>) -> Option<String> {
        let label = self.tree.text(area?.label?);
        (!label.is_empty()).then(|| label.to_owned())
    }

    /// The number of what nothing else numbers.
    pub(super) fn number(&mut self) -> AccessId {
        let id = AccessId(self.labels);
        self.labels = self.labels.saturating_add(1);
        id
    }

    fn bounds(spot: &Spot) -> Rect {
        let [x, y, w, h] = spot.rect;
        spot.transform.bounds_of(Rect::new(x, y, w, h))
    }

    /// Tells a reader what a text says: as a word of the name of the button it
    /// is in, or by itself.
    fn tell_text(&mut self, item: &Item, spot: &Spot, under: &Under) {
        let tree = self.tree;
        let label = tree.text(item.label);
        let area = item.area.map(|area| &tree.areas[area]);
        if self.told().is_none()
            || self.walk.is_hidden()
            || label.is_empty()
            || area.is_some_and(|area| area.hidden)
            || self.walk.takes_text(label)
        {
            return;
        }
        let name = self.name(area).unwrap_or_else(|| label.to_owned());
        let role = area.and_then(|area| area.role).unwrap_or(AccessRole::Label);
        let id = self.number();
        let mut node = self.walk.leaf(role, id, Some(name), Self::bounds(spot));
        if let Some(area) = area {
            node.declare(area.declared(tree), false);
        }
        if let Some(view) = under.scroller {
            let rect = node.bounds;
            self.scrolling.reachable.push(Reachable { id, rect, view });
        }
        let told = self.frame.as_deref_mut().and_then(RenderFrame::access_mut);
        if let Some(told) = told {
            self.walk.push(told, node);
        }
    }

    fn checkbox(
        &mut self,
        at: usize,
        spot: &Spot,
        under: &Under,
        (control, enabled): (usize, bool),
        checked: Option<bool>,
        mark: Mark,
    ) {
        let used = if checked.is_some() {
            self.control(
                at,
                spot,
                under,
                (control, enabled),
                (AccessRole::CheckBox, Use::Toggle),
            )
        } else {
            Usable {
                enabled,
                focusable: false,
                focused: false,
                taps: false,
                changes: false,
            }
        };
        let scope = self.tell(
            at,
            spot,
            under,
            Some(AccessRole::CheckBox),
            Some(used),
            |node| {
                for (flag, is) in [
                    (AccessFlags::CHECKED, checked == Some(true)),
                    (AccessFlags::MIXED, mark == Mark::Mixed),
                ] {
                    if is {
                        node.flags.insert(flag);
                    }
                }
            },
        );
        self.untell(scope);
        let item = &self.tree.items[at];
        let style = &item.style;
        let border = style.border.map(|color| (style.border_width, color));
        let ours = self.look.on_accent.filter(|_| style.bg.is_none());
        let ink = style.text.color.or(ours);
        let accent = self.accent(style);
        self.veil(at, spot, under);
        if let Some(frame) = self.frame.as_deref_mut() {
            controls::checkbox(frame, spot, mark, accent, border, ink);
        }
    }

    fn radio(
        &mut self,
        at: usize,
        spot: &Spot,
        under: &Under,
        (control, enabled): (usize, bool),
        group: usize,
        picked: bool,
    ) {
        let kind = (AccessRole::RadioButton, Use::Radio { group, picked });
        let used = self.control(at, spot, under, (control, enabled), kind);
        let place = self.told().map(|tree| tree.nodes.len());
        let scope = self.tell(
            at,
            spot,
            under,
            Some(AccessRole::RadioButton),
            Some(used),
            |node| {
                if picked {
                    node.flags.insert(AccessFlags::CHECKED);
                }
            },
        );
        self.untell(scope);
        let told = place.filter(|&place| self.told().is_some_and(|tree| tree.nodes.len() > place));
        if let Some(place) = told {
            self.radios.push((place, group));
        }
        let accent = self.accent(&self.tree.items[at].style);
        self.veil(at, spot, under);
        if let Some(frame) = self.frame.as_deref_mut() {
            controls::radio(frame, spot, picked, accent);
        }
    }

    fn text(&mut self, item: &Item, spot: &Spot, under: &Under) {
        let (style, text) = (&item.style, &item.style.text);
        let label = self.tree.text(item.label);
        self.tell_text(item, spot, under);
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
                measurer
                    .measure(
                        label,
                        text.size,
                        face,
                        self.tree.family(text).map(AsRef::as_ref),
                    )
                    .0
                    + 0.5
                    < room
            });
        if clipped {
            let cut = frame.upright(transform).bounds_of(Rect::new(x, y, w, h));
            frame.begin_clip(cut);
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
                family: self.tree.family(text).map(std::sync::Arc::clone),
                variations: text.axes(),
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

    /// Where the selection of the field `elem` begins and ends in its `value`. It has
    /// one from the first time it is drawn with the keyboard.
    fn selected(&mut self, elem: u32, focused: bool, value: &str) -> Option<(usize, usize)> {
        if focused && self.frame.is_some() {
            return Some(self.edit.state(elem).ends_in(value));
        }
        Some(self.edit.get(elem)?.ends_in(value))
    }

    /// Tells a reader of the field `elem` at `at`, set in `font`, whose lines are
    /// those of `page` when it has several.
    fn tell_field(
        &mut self,
        at: usize,
        (spot, under): (&Spot, &Under),
        used: Usable,
        elem: Option<u32>,
        page: Option<Page>,
        font: &FieldFont,
    ) {
        let tree = self.tree;
        let item = &tree.items[at];
        let (value, placeholder) = (tree.text(item.label), tree.text(item.placeholder));
        let selected = elem.and_then(|elem| self.selected(elem, used.focused, value));
        // The text a reader walks is the field's own; one the program put
        // another value on has none to walk.
        let walked = item.area.is_none_or(|area| !tree.areas[area].says_value());
        let starts = match page.filter(|_| walked && self.told().is_some()) {
            Some(page) => {
                let lines = page.lines(self.measurer, font, value);
                lines.into_iter().map(|(start, _)| start).collect()
            }
            None => vec![0],
        };
        let role = Some(AccessRole::TextInput);
        let scope = self.tell(at, spot, under, role, Some(used), |node| {
            let hint = (!placeholder.is_empty()).then(|| placeholder.to_owned());
            if node.name.is_none() {
                node.name = hint;
            } else if hint != node.name {
                node.description = hint;
            }
            node.value = Some(AccessValue::Text(value.to_owned()));
            if page.is_some() {
                node.flags.insert(AccessFlags::MULTILINE);
            }
            if walked {
                node.text = Some(field_text(value, selected, &starts));
                if elem.is_some() && used.enabled {
                    node.actions.insert(AccessActions::SET_SELECTION);
                }
            }
        });
        self.untell(scope);
    }

    /// A field between two numbers of `lines`, which edits nothing when it has no
    /// `control`.
    fn text_field(
        &mut self,
        at: usize,
        spot: &Spot,
        under: &Under,
        (control, enabled): (Option<usize>, bool),
        lines: [u16; 2],
    ) {
        let tree = self.tree;
        let item = &tree.items[at];
        let style = &item.style;
        let (value, placeholder) = (tree.text(item.label), tree.text(item.placeholder));
        let font = field_font(&style.text, self.tree);
        let [.., pad] = style.padding;
        let used = if let Some(control) = control {
            let kind = Use::TextField {
                value: value.to_owned(),
                font: field_font(&style.text, self.tree),
                padding: style.padding,
                multi: lines != [1, 1],
            };
            self.control(
                at,
                spot,
                under,
                (control, enabled),
                (AccessRole::TextInput, kind),
            )
        } else {
            Usable {
                enabled,
                focusable: false,
                focused: false,
                taps: false,
                changes: false,
            }
        };
        let key = control.and_then(|control| u32::try_from(control).ok());
        let focused = enabled && used.focused;
        let used = Usable { focused, ..used };
        let page = (lines != [1, 1]).then(|| Page::of(spot.rect, style.padding, font.size));
        self.tell_field(at, (spot, under), used, key, page, &font);
        if let Some(elem) = key.filter(|_| !focused && !self.edit.is_empty()) {
            self.edit.touch(elem, self.seq);
        }
        self.surface(at, spot, under, false);
        let Some(frame) = self.frame.as_deref_mut() else {
            // Its selection stays while it is on screen, drawn or not.
            if let Some(elem) = key.filter(|_| focused) {
                self.edit.touch(elem, self.seq);
            }
            return;
        };
        if focused && style.indicator {
            controls::indicator(frame, spot, self.look.accent);
        }
        let ink = style.text.color.unwrap_or(self.look.ink);
        let [r, g, b, a] = self.look.accent;
        let preedit = self
            .composition
            .filter(|c| focused && Some(c.owner) == control)
            .map(|c| Preedit {
                text: &c.text,
                cursor: c.cursor,
            });
        let field = Field {
            value,
            placeholder,
            preedit,
            font: &font,
            variations: style.text.axes(),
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
            caret: self.caret,
        };
        // One that was scrolled keeps where it was, while it is on screen.
        let scrolled = key.and_then(|elem| self.edit.get(elem));
        let scrolled = scrolled.map_or(0.0, |state| state.scroll_y);
        let state = key.filter(|_| focused).map(|elem| {
            let state = self.edit.state(elem);
            state.multiline = page.is_some();
            state.seen = self.seq;
            state
        });
        let measurer = &mut *self.measurer;
        if let Some(page) = page {
            page.read(measurer, &font, |within| {
                controls::long_field(frame, spot, &field, page.text, scrolled, state, within);
            });
            return;
        }
        controls::field(frame, spot, &field, state, &mut |text| {
            measure(measurer, &font, text)
        });
    }
}

/// What a reader walks in a field that holds `value`.
fn field_text(value: &str, selected: Option<(usize, usize)>, starts: &[usize]) -> AccessText {
    let mut text = AccessText {
        runs: access_runs(value, starts),
        selection: None,
    };
    text.selection = selected.map(|(anchor, caret)| AccessSelection {
        anchor: text.point(anchor),
        focus: text.point(caret),
    });
    text
}

/// How far each axis of an item that scrolls goes: by what of its content does
/// not fit, along the ones it scrolls or that something moves.
fn most(placed: &Placed, item: &Item) -> [f32; 2] {
    std::array::from_fn(|i| {
        if item.style.scrolls[i] || matches!(placed.scroll.along[i], Along::Kept(..)) {
            (placed.content[i] - item.rect[i + 2]).max(0.0)
        } else {
            0.0
        }
    })
}

/// Child rest offsets relative to `sv_rect`, aligned per `snap_align` and
/// sorted ascending per scrollable axis for `Snap::Item`. Mirrors the
/// interpreter's single-wrapper descent.
fn item_snap_bounds(
    tree: &Tree,
    at: usize,
    sv_rect: [f32; 4],
    most: [f32; 2],
    align: SnapAlign,
) -> [Vec<f32>; 2] {
    let direct: Vec<usize> = tree.flow(at).collect();
    let items: Vec<usize> = match direct.as_slice() {
        [only] => {
            let inner: Vec<usize> = tree.flow(*only).collect();
            if inner.is_empty() { direct } else { inner }
        }
        _ => direct,
    };
    std::array::from_fn(|i| {
        if most[i] <= 0.0 {
            return Vec::new();
        }
        let vp = sv_rect[i + 2];
        let mut offsets: Vec<f32> = items
            .iter()
            .map(|&child| {
                let rect = tree.items[child].rect;
                let start = rect[i] - sv_rect[i];
                let extent = rect[i + 2];
                let aligned = match align {
                    SnapAlign::Start => start,
                    SnapAlign::Center => start - (vp - extent) / 2.0,
                    SnapAlign::End => start - (vp - extent),
                };
                aligned.clamp(0.0, most[i])
            })
            .collect();
        offsets.sort_by(f32::total_cmp);
        offsets
    })
}

fn is_turned(transform: &Transform) -> bool {
    transform.rotate.abs() > f32::EPSILON
}

/// The shape of the box of an item, with no colour.
fn shape(spot: &Spot, style: &Style) -> BoxInstance {
    BoxInstance {
        rect: spot.rect,
        color: [0.0; 4],
        radii: style.radius,
        transform: spot.transform,
        smooth: style.smooth.clamp(0.0, 1.0),
    }
}

/// Takes a child's background into the innermost open fusing container when it
/// belongs directly to that container and the cap has not been reached.
fn take_fusion_member(
    fusions: &[OpenFusion],
    members: &mut Vec<ShapeRecord>,
    level: u32,
    record: ShapeRecord,
) -> bool {
    let Some(open) = fusions.last().filter(|o| o.level == level) else {
        return false;
    };
    if members.len() - open.start >= MAX_FUSED_ELEMENTS {
        return false;
    }
    members.push(record);
    true
}

/// Converts a box's screen-space geometry, fill and border into a fused member record.
fn fused_record(base: &BoxInstance, border: [f32; 4], border_width: f32) -> ShapeRecord {
    let [left, top, width, height] = base.rect;
    let start = base.transform.apply_point([left, top]);
    let end = base.transform.apply_point([left + width, top + height]);
    let (x0, x1) = (start[0].min(end[0]), start[0].max(end[0]));
    let (y0, y1) = (start[1].min(end[1]), start[1].max(end[1]));
    let scale = base.transform.scale[0]
        .abs()
        .min(base.transform.scale[1].abs());
    ShapeRecord::fused_box(
        [x0, y0, x1 - x0, y1 - y0],
        base.radii.map(|r| r * scale),
        base.smooth,
        base.color,
        border,
        border_width * scale,
    )
}

fn fill(
    frame: &mut RenderFrame,
    base: BoxInstance,
    gradient: Option<Gradient>,
    opacity: f32,
    style: &Style,
) {
    let edge = DecoratedBox {
        base,
        border_width: style.border.map_or(0.0, |_| style.border_width),
        border_color: style.border.unwrap_or_default(),
        border_gap: style.border.map_or([0.0; 2], |_| style.border_gap),
        opacity,
        gradient,
        dirty: true,
        ..Default::default()
    };
    let faded = (opacity - 1.0).abs() > f32::EPSILON;
    if faded || gradient.is_some() || base.color[3] < 1.0 {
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

#[cfg(test)]
mod tests {
    use byard_core::access::AccessRole;
    use byard_core::frame::{ImageFit, RenderFrame};

    use crate::aot::{Area, Column, Details, Runtime, Style, View};

    struct Images {
        dynamic: String,
    }

    impl View for Images {
        fn draw(&self, column: &mut Column<'_>) {
            column.open(&Style::default());
            column.area(
                &Area {
                    label: Some(format_args!("Hero")),
                    ..Area::default()
                },
                [],
            );
            let sized = Style {
                width: Some(120.0),
                height: Some(80.0),
                fit: ImageFit::Cover,
                radius: [12.0; 4],
                smooth: 0.6,
                opacity: 0.5,
                ..Style::default()
            };
            column.image(format_args!("assets/photo.png"), &sized);
            column.area(
                &Area {
                    hidden: true,
                    ..Area::default()
                },
                [],
            );
            column.image(format_args!("{}", self.dynamic), &Style::default());
            column.close();
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
    }

    #[test]
    fn images_emit_textures_layout_and_accessibility() {
        let mut runtime = Runtime::new(
            Images {
                dynamic: "avatar.png".to_owned(),
            },
            (300.0, 300.0),
        );
        let mut frame = RenderFrame::new();
        frame.set_access_wanted(true);
        frame.begin_access();
        runtime.visit(Some(&mut frame));

        let textures = frame.textures();
        assert_eq!(textures.len(), 2);
        assert_eq!(textures[0].src, "assets/photo.png");
        assert_eq!(textures[0].rect, [0.0, 0.0, 120.0, 80.0]);
        assert_eq!(textures[0].fit, ImageFit::Cover);
        assert_eq!(textures[0].radii, [12.0; 4]);
        assert_eq!(textures[0].smooth, 0.6);
        assert_eq!(textures[0].opacity, 0.5);
        assert!(textures[0].dirty);

        assert_eq!(textures[1].src, "avatar.png");
        assert_eq!(textures[1].rect, [0.0, 80.0, 100.0, 100.0]);
        assert_eq!(textures[1].fit, ImageFit::Fill);
        assert_eq!(textures[1].opacity, 1.0);

        let tree = frame.access().expect("access tree requested");
        let image_nodes: Vec<_> = tree
            .nodes
            .iter()
            .filter(|n| n.role == AccessRole::Image)
            .collect();
        assert_eq!(image_nodes.len(), 1);
        assert_eq!(image_nodes[0].name.as_deref(), Some("Hero"));
        assert_eq!(image_nodes[0].bounds.width, 120.0);
        assert_eq!(image_nodes[0].bounds.height, 80.0);
    }

    #[test]
    fn item_snap_bounds_respect_snap_align() {
        use super::{Item, Kind, SnapAlign, Tree, item_snap_bounds};
        use crate::aot::scene::Words;
        let mut tree = Tree::default();
        let mut add = |rect, end| {
            tree.items.push(Item {
                rect,
                end,
                kind: Kind::Container,
                style: Style::default(),
                label: Words::default(),
                placeholder: Words::default(),
                area: None,
                extra: None,
                moves: false,
                leaves: 0,
            });
        };
        let sv = 0;
        add([0.0, 0.0, 300.0, 100.0], 5);
        add([0.0, 0.0, 520.0, 100.0], 5);
        add([0.0, 0.0, 120.0, 100.0], 3);
        add([130.0, 0.0, 180.0, 100.0], 4);
        add([320.0, 0.0, 200.0, 100.0], 5);
        let most = [220.0, 0.0];
        assert_eq!(
            item_snap_bounds(&tree, sv, tree.items[sv].rect, most, SnapAlign::Start)[0],
            vec![0.0, 130.0, 220.0]
        );
        // Item 1: 130 - (300 - 180) / 2 = 70.
        assert_eq!(
            item_snap_bounds(&tree, sv, tree.items[sv].rect, most, SnapAlign::Center)[0],
            vec![0.0, 70.0, 220.0]
        );
        // Item 1: 130 - (300 - 180) = 10.
        assert_eq!(
            item_snap_bounds(&tree, sv, tree.items[sv].rect, most, SnapAlign::End)[0],
            vec![0.0, 10.0, 220.0]
        );
    }

    struct FusedView<F>(F);

    impl<F: Fn(&mut Column<'_>) + Send + 'static> View for FusedView<F> {
        fn draw(&self, column: &mut Column<'_>) {
            (self.0)(column);
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
    }

    fn fused_frame(draw: impl Fn(&mut Column<'_>) + Send + 'static) -> RenderFrame {
        let mut runtime = Runtime::new(FusedView(draw), (400.0, 300.0));
        let mut frame = RenderFrame::new();
        runtime.visit(Some(&mut frame));
        frame
    }

    fn fusion_heads(frame: &RenderFrame) -> Vec<&byard_core::frame::CanvasShape> {
        frame
            .canvas_shapes()
            .iter()
            .filter(|s| s.group_mode == byard_core::frame::GROUP_FUSE_ALIKE)
            .collect()
    }

    #[test]
    fn fuse_container_groups_direct_child_backgrounds_and_borders() {
        let frame = fused_frame(|column| {
            column.open(&Style {
                flow: crate::aot::Flow::Row,
                gap: 8.0,
                group_mode: super::FUSE_ALIKE_MODE,
                group_param: 12.0,
                ..Style::default()
            });
            column.open(&Style {
                width: Some(60.0),
                height: Some(40.0),
                bg: Some([0.95, 0.94, 0.92, 1.0]),
                border: Some([0.8, 0.78, 0.73, 1.0]),
                border_width: 1.0,
                ..Style::default()
            });
            column.text(format_args!("Hola"), &Style::default());
            column.close();
            column.open(&Style {
                width: Some(60.0),
                height: Some(40.0),
                bg: Some([0.95, 0.94, 0.92, 1.0]),
                ..Style::default()
            });
            column.close();
            column.close();
        });
        let heads = fusion_heads(&frame);
        assert_eq!(heads.len(), 1);
        let head = heads[0];
        assert_eq!(head.group_count, 2);
        assert!((head.group_param - 12.0).abs() < f32::EPSILON);
        let records = &frame.shape_records()[head.group_first as usize..][..2];
        let box_kind = byard_core::frame::ShapeRecord::fused_box(
            [0.0; 4], [0.0; 4], 0.0, [0.0; 4], [0.0; 4], 0.0,
        )
        .misc[0];
        assert!(
            records
                .iter()
                .all(|r| (r.misc[0] - box_kind).abs() < f32::EPSILON)
        );
        assert!((records[0].misc[2] - 1.0).abs() < f32::EPSILON);
        assert!(records[0].stroke_color[3] > 0.99);
        assert!((records[1].misc[2]).abs() < f32::EPSILON);
        assert!((records[1].params0[0] - 68.0).abs() < 0.5);
        assert!(frame.instances().is_empty());
        assert!(frame.decorated().is_empty());
        assert!(frame.text_depths()[0] < frame.canvas_depths()[0]);
    }

    #[test]
    fn fuse_skips_grandchildren_and_unfusables_and_caps_members() {
        let frame = fused_frame(|column| {
            column.open(&Style {
                group_mode: super::FUSE_ALIKE_MODE,
                group_param: 10.0,
                ..Style::default()
            });
            // Eligible, with a grandchild that must draw on its own.
            column.open(&Style {
                width: Some(80.0),
                height: Some(40.0),
                bg: Some([1.0, 1.0, 1.0, 1.0]),
                ..Style::default()
            });
            column.open(&Style {
                width: Some(20.0),
                height: Some(20.0),
                bg: Some([0.1, 0.1, 0.1, 1.0]),
                ..Style::default()
            });
            column.close();
            column.close();
            // Translucent fill.
            column.open(&Style {
                width: Some(40.0),
                height: Some(40.0),
                bg: Some([1.0, 1.0, 1.0, 0.5]),
                ..Style::default()
            });
            column.close();
            // Shadow.
            column.shadows(
                None,
                [crate::aot::Shadow {
                    dx: 0.0,
                    dy: 2.0,
                    blur: 6.0,
                    spread: 0.0,
                    color: [0.0, 0.0, 0.0, 0.3],
                }],
            );
            column.open(&Style {
                width: Some(40.0),
                height: Some(40.0),
                bg: Some([1.0, 1.0, 1.0, 1.0]),
                ..Style::default()
            });
            column.close();
            // Blur.
            column.effects(crate::aot::Effects {
                blur: 8.0,
                ..crate::aot::Effects::default()
            });
            column.open(&Style {
                width: Some(40.0),
                height: Some(40.0),
                bg: Some([1.0, 1.0, 1.0, 1.0]),
                ..Style::default()
            });
            column.close();
            // Rotated.
            column.effects(crate::aot::Effects {
                rotate: 0.25,
                ..crate::aot::Effects::default()
            });
            column.open(&Style {
                width: Some(40.0),
                height: Some(40.0),
                bg: Some([1.0, 1.0, 1.0, 1.0]),
                ..Style::default()
            });
            column.close();
            column.close();
        });
        assert_eq!(fusion_heads(&frame)[0].group_count, 1);
        assert!(!frame.instances().is_empty());
        assert!(!frame.decorated().is_empty());

        let capped = fused_frame(|column| {
            column.open(&Style {
                group_mode: super::FUSE_ALIKE_MODE,
                group_param: 4.0,
                ..Style::default()
            });
            for _ in 0..(byard_core::frame::MAX_FUSED_ELEMENTS + 2) {
                column.open(&Style {
                    width: Some(10.0),
                    height: Some(10.0),
                    bg: Some([1.0, 1.0, 1.0, 1.0]),
                    ..Style::default()
                });
                column.close();
            }
            column.close();
        });
        assert_eq!(
            fusion_heads(&capped)[0].group_count as usize,
            byard_core::frame::MAX_FUSED_ELEMENTS
        );
        assert_eq!(capped.instances().len(), 2);
    }

    #[test]
    fn fuse_allows_zero_and_ignores_negative_radius() {
        let zero = fused_frame(|column| {
            column.open(&Style {
                group_mode: super::FUSE_ALIKE_MODE,
                group_param: 0.0,
                ..Style::default()
            });
            column.open(&Style {
                width: Some(20.0),
                height: Some(20.0),
                bg: Some([1.0, 1.0, 1.0, 1.0]),
                ..Style::default()
            });
            column.close();
            column.close();
        });
        assert_eq!(fusion_heads(&zero).len(), 1);
        assert_eq!(fusion_heads(&zero)[0].group_count, 1);
        assert!(zero.instances().is_empty());

        let negative = fused_frame(|column| {
            column.open(&Style {
                group_mode: super::FUSE_ALIKE_MODE,
                group_param: -5.0,
                ..Style::default()
            });
            column.open(&Style {
                width: Some(20.0),
                height: Some(20.0),
                bg: Some([1.0, 1.0, 1.0, 1.0]),
                ..Style::default()
            });
            column.close();
            column.close();
        });
        assert_eq!(
            fusion_heads(&negative),
            [] as [&byard_core::frame::CanvasShape; 0]
        );
        assert_eq!(negative.instances().len(), 1);
    }
}
