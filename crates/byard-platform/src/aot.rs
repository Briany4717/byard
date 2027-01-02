//! Window host for compiled Byld views.
//! Only the generated model crosses into the logic thread. All drawing goes
//! through the regular engine and its frame relay.

use crate::clipboard::SystemClipboard;
pub use byard_core::KeyModifiers;
use byard_core::access::walk::Walk;
use byard_core::access::{AccessAction, AccessId, AccessRequest, AccessText};
use byard_core::edit::{EditStore, Keymap, access_runs};
use byard_core::frame::{PaintDigest, RenderFrame, TargetId, TextInputState};
pub use byard_core::i18n::LayoutDirection;
pub use byard_core::render::Shared;
use byard_core::{
    ByardError, Clipboard, Engine, EventKind, GesturePhase, ImeEvent, InputEvent, InputPayload,
    LogicRuntime, MemoryClipboard, PlatformHost, PointerButton, PointerId, PointerState, SurfaceId,
    SwipeDirection, WindowSize,
};
use rustc_hash::FxHashMap;
mod app;
mod area;
mod canvas;
pub use byard_core::canvas::{PathCommand, Primitive};
pub use canvas::{CanvasPaint, CanvasText};
mod controllers;
mod cursor;
#[cfg(feature = "code-editor")]
mod editor;
#[cfg(feature = "code-editor")]
pub use byard_core::code::render::properties::Theme as EditorTheme;
#[cfg(feature = "code-editor")]
pub use editor::CodeEditor;
mod effects;
mod fields;
mod layers;
pub use byard_core::bridge::{ControllerRegistry, HostValue, contract};
pub use byard_core::{KeyChord, menu};
pub use controllers::{Delivery, Order, Reply, check as check_contracts};
mod look;
mod menus;
mod native;
mod paint;
mod platform;
pub use platform::PlatformCommand;
mod scene;
mod screens;
mod shared;
pub use byard_core::{ScreenInfo, SurfaceSpec, Titlebar};

/// Build a layer surface from the portable view's top, right, bottom and left edges.
#[must_use]
pub fn panel_spec(
    namespace: String,
    edges: [bool; 4],
    modes: [&str; 4],
    margins: [i32; 4],
) -> SurfaceSpec {
    use byard_core::surface::{
        Exclusive, InputMode, KeyboardMode,
        placement::{Anchors, Layer, Margin},
    };
    let mut spec = SurfaceSpec::panel(namespace);
    if modes[0] == "Lock" {
        if let Some(layer) = &mut spec.layer {
            *layer =
                byard_core::surface::LayerSpec::lock(std::mem::take(&mut layer.namespace), None);
        }
        return spec;
    }
    if let Some(layer) = &mut spec.layer {
        for (on, side) in
            edges
                .into_iter()
                .zip([Anchors::TOP, Anchors::RIGHT, Anchors::BOTTOM, Anchors::LEFT])
        {
            if on {
                layer.anchors = layer.anchors | side;
            }
        }
        let [level, keyboard, input, reserve] = modes;
        layer.layer = match level {
            "Background" => Layer::Background,
            "Bottom" => Layer::Bottom,
            "Overlay" => Layer::Overlay,
            _ => Layer::Top,
        };
        layer.keyboard = match keyboard {
            "Exclusive" => KeyboardMode::Exclusive,
            "OnDemand" => KeyboardMode::OnDemand,
            _ => KeyboardMode::None,
        };
        layer.input = match input {
            "All" => InputMode::All,
            "None" => InputMode::None,
            _ => InputMode::Auto,
        };
        layer.exclusive = match reserve {
            "Thickness" => Exclusive::Thickness,
            "Ignore" => Exclusive::Ignore,
            _ => Exclusive::Off,
        };
        let [top, right, bottom, left] = margins;
        layer.margin = Margin {
            top,
            right,
            bottom,
            left,
        };
    }
    spec
}
pub use shared::{SharedProgram, WindowModel};
mod scroll;
mod style;
mod touch;
mod vectors;
mod windows;
pub mod words;
pub use app::{App, services};
pub use area::{Area, Details, Event, Target, Touch};
pub use byard_core::CursorIcon;
pub use byard_core::MemoryPressure;
pub use byard_core::controls::overlay::Anchor;
pub use byard_core::frame::{
    FontFace, FontTable, Gradient, GradientKind, MotionCurve, Shadow, Stops,
};
pub use byard_core::light::Glow;
pub use effects::{Effects, Moving, Plays, Start};
pub use layers::Overlay;
pub use look::Look;
use paint::{Painter, Reach};
use scene::Scene;
pub use scene::{AnchorAlign, AnchorEdge, AnchorTo, Column};
pub use screens::{NavTransition, Turn, Turning};
use scroll::Scrolling;
pub use scroll::{Along, Scroll, Snap, SnapAlign};
pub use style::{
    Align, Flow, GridItemPlacement, ImageFit, Justify, Lettering, StackAlign, Style, TextAlign,
};
use touch::{Item, LastTap, Press, Use};
pub use windows::{WindowProgram, WindowRuntime};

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
    /// Flip a toggle or checkbox, or pick a radio button.
    Toggle {
        /// Identifier emitted on the node of the control.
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
    /// Space reserved for system controls, in logical pixels, in the order
    /// top, left, bottom, right. Zero when the controls cover no content.
    pub safe_insets: [f64; 4],
}

impl Default for Window {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            focused: true,
            system_dark: false,
            reduced_motion: false,
            safe_insets: [0.0; 4],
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
    /// Take an outgoing drag offer once, after a drag leaves the viewport.
    fn take_drag_out(&mut self) -> Option<(&'static str, String)> {
        None
    }

    /// Resume an action after a native widget command.
    fn native_result(
        &mut self,
        _action: usize,
        _value: byard_core::bridge::HostValue,
    ) -> Option<Update> {
        None
    }
    /// Drain platform commands before routing the next event.
    fn take_platform_commands(&mut self) -> Vec<PlatformCommand> {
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
    /// Current desktop menu. Item IDs use the same action numbers as buttons.
    fn menu_bar(&self) -> Option<byard_core::menu::MenuBarDesc> {
        None
    }

    /// Native context menu for a secondary press. Returning None draws it in the view.
    fn context_menu(&self, _owner: usize) -> Option<byard_core::menu::ContextMenuDesc> {
        None
    }

    /// Faces carried by the view for measurement and rendering.
    fn fonts(&self) -> FontTable {
        FontTable::default()
    }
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
    /// Update the focused element and its containing elements in the same layer.
    fn focus_path(&mut self, _path: &mut dyn Iterator<Item = Target>) -> bool {
        false
    }
    /// Keep which elements the pointer and the keyboard are on, and say whether
    /// the view is drawn by it.
    fn touched(&mut self, _touch: Touch) -> bool {
        false
    }
    /// Say whether a screen goes over another on its way in, or is there at once.
    /// Until this is said it is there at once.
    fn turns(&mut self, _moves: bool) {}
    /// Take what became of the screens of a navigation container. `None` when it
    /// has none by that number.
    fn turn(&mut self, _id: usize, _turn: Turn) -> Option<Update> {
        None
    }
    /// Let go of the branches that [`Column::leaving`] was told were on their way out,
    /// once nothing in them moves. `None` when the view keeps none.
    fn leave(&mut self, _gone: &[usize]) -> Option<Update> {
        None
    }
    /// Keep a controlled thumb under the pointer while its owner replies.
    fn pressed_slider(&mut self, _control: Option<usize>) {}
    /// Take any integer overflow span reported during initial mount effects.
    fn take_init_overflow(&mut self) -> Option<std::ops::Range<u32>> {
        None
    }
    /// Apply an action with what its event hands over, returning the original
    /// source span on overflow.
    fn activate(&mut self, action: usize, with: &Details<'_>) -> Option<std::ops::Range<u32>>;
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
    /// Deliver a system memory-pressure signal to mounted `on memory_pressure` handlers.
    fn memory_pressure(&mut self, _level: MemoryPressure) -> Option<Update> {
        None
    }
    /// Deliver a clicked notification's `id` to mounted `on notification_click` handlers.
    fn notification_click(&mut self, _id: &str) -> Option<Update> {
        None
    }
    /// Deliver the OS item after URL routing, including plain file paths.
    fn open(&mut self, _url: Option<&str>, _path: Option<&str>) -> Option<Update> {
        None
    }

    /// Whether any navigation stack in this view accepts OS URL intents (`deep_link: true`).
    fn accepts_deep_links(&self) -> bool {
        false
    }
    /// Deliver an OS URL intent to mounted `deep_link: true` navigation stacks.
    /// Returns `Some(update)` when at least one mounted stack accepted the link.
    fn deep_link(&mut self, _url: &str) -> Option<Update> {
        None
    }
    /// Fire the innermost mounted, enabled shortcut matching `(mods, key)`.
    /// Returns `Some(update)` when a shortcut handled the key (including repeat
    /// suppression), or `None` when no shortcut matched.
    fn shortcut(&mut self, _mods: KeyModifiers, _key: &str) -> Option<Update> {
        None
    }
    /// Release a key from the shortcut repeat-suppression set.
    fn shortcut_key_up(&mut self, _key: &str) {}
    /// Clear held keys from the shortcut repeat-suppression set.
    fn clear_shortcut_held(&mut self) {}
}

/// A view without timers waits for input or a platform signal.
const NO_TIMER: std::time::Duration = std::time::Duration::MAX;

fn slider_key_step(min: f64, max: f64, step: Option<f64>) -> f64 {
    step.filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or((max - min) / 10.0)
}

/// A width, a height and a place, by their bits.
type Place = [u32; 4];

/// What the elements that ask for their size know of it.
#[derive(Default)]
struct Sizes {
    /// What each was last told, by its action, and the frame that saw it.
    last: FxHashMap<usize, (Place, u64)>,
    /// Whether the last frame told one, and what came of it is to be drawn.
    told: bool,
}

struct Composition {
    owner: usize,
    text: String,
    cursor: Option<(usize, usize)>,
}

/// Logic-thread state for a compiled view. Use [`LogicRuntime::evaluate_tick`]
/// directly to drive the same model and frame builder without a window.
#[allow(clippy::struct_excessive_bools)]
pub struct Runtime<V> {
    menu: Option<Box<menus::Bar>>,
    platform: platform::Views,
    /// Commands from mount wait for the first frame to attach native targets.
    startup_commands: Vec<PlatformCommand>,
    menu_dirty: bool,
    context: Option<Box<menus::Context>>,
    transparent: bool,
    surface: SurfaceId,
    controllers: Option<controllers::Controllers>,
    view: V,
    size: (f32, f32),
    window: Window,
    scene: Scene,
    vectors: vectors::Uploads,
    /// What the last frame painted, to tell what the next one changes.
    paint: PaintDigest,
    items: Vec<Item>,
    sizes: Sizes,
    /// What a reader is told as the view is painted.
    walk: Walk,
    /// The radio buttons it is told of, to be put in their groups.
    radios: Vec<(usize, usize)>,
    scrolling: Scrolling,
    /// The navigation containers, the inner ones first, and the finger that goes
    /// back in one.
    edges: Vec<screens::Edge>,
    swiping: Option<screens::Swipe>,
    /// What the layers over the window let through, and the ones that have the
    /// keyboard, the topmost last.
    layers: layers::Layers,
    open: Vec<layers::Open>,
    /// Whether the last thing the person did was press a key.
    by_key: bool,
    /// What the view is told has gone before the next frame.
    gone: Vec<usize>,
    edit: EditStore,
    clipboard: Box<dyn Clipboard>,
    composition: Option<Composition>,
    press: Option<Press>,
    /// What a key that is held is pressing.
    held: Option<Target>,
    /// Where the pointer was last seen.
    pointer: Option<(f32, f32)>,
    drop_hover: Option<Target>,
    window_origin: (f32, f32),
    last_tap: LastTap,
    hovered: Option<Target>,
    /// What the view was last told of these.
    touch: Touch,
    dragging_field: Option<(PointerId, usize)>,
    dragging_slider: Option<(PointerId, usize)>,
    focus: Option<Target>,
    /// Whether what has the keyboard shows it.
    focus_visible: bool,
    hidden: bool,
    dirty: bool,
    seq: u64,
    epoch: std::time::Instant,
    now_ms: u64,
    /// Whether the clock only moves when it is told to.
    told_time: bool,
}

impl<V: View> Runtime<V> {
    /// Whether this runtime's surface is currently hidden.
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Number of laid-out items in the latest scene tree.
    #[must_use]
    pub fn scene_item_count(&self) -> usize {
        self.scene.tree.items.len()
    }

    /// Attach a controller dispatcher after contract checks and run startup calls.
    #[must_use]
    pub fn with_dispatcher(mut self, dispatcher: byard_core::bridge::Dispatcher) -> Self {
        self.controllers = Some(controllers::Controllers::new(dispatcher));
        self.dispatch();
        self
    }

    pub(super) fn handle_memory_pressure(&mut self, level: MemoryPressure, notify_view: bool) {
        if let Some(measurer) = self.scene.measurer.as_mut() {
            measurer.trim_pressure(level);
        }
        if notify_view && let Some(update) = self.view.memory_pressure(level) {
            Self::report_overflow(update.overflow);
            self.dirty |= update.changed;
        }
        self.scene.native.on_memory_pressure(level);
        if level == MemoryPressure::Critical {
            byard_core::telemetry::request_heap_trim();
        }
    }

    /// Set the initial viewport in logical pixels.
    pub fn new(view: V, size: (f32, f32)) -> Self {
        Self::for_surface(view, size, SurfaceId::MAIN)
    }

    /// Drive one compiled view from a batch shared by several surfaces.
    /// Only the named surface receives its local input. System appearance
    /// and reduced motion apply to every surface.
    pub fn for_surface(view: V, size: (f32, f32), surface: SurfaceId) -> Self {
        Self::within(view, size, Window::default(), surface, Shared::new())
    }

    /// Mount a compiled view with the app's handles available on first attach.
    pub fn new_with_shared(view: V, size: (f32, f32), shared: Shared) -> Self {
        Self::within(view, size, Window::default(), SurfaceId::MAIN, shared)
    }

    /// Leave the ground clear on panels and transparent windows.
    pub fn set_transparent(&mut self, transparent: bool) {
        self.transparent = transparent;
        self.dirty = true;
    }

    /// Resolve content-sized axes. An axis stretched by the compositor stays zero on the wire.
    #[must_use]
    pub fn panel_request(&self, asked: (f32, f32), stretched: (bool, bool)) -> (f32, f32) {
        let auto = (
            asked.0 == 0.0 && !stretched.0,
            asked.1 == 0.0 && !stretched.1,
        );
        if !auto.0 && !auto.1 {
            return asked;
        }
        let axis = |stretch: bool, request: f32, host: f32| {
            let n = if stretch { host } else { request };
            (n > 0.0).then_some(n)
        };
        let known = (
            axis(stretched.0, asked.0, self.size.0),
            axis(stretched.1, asked.1, self.size.1),
        );
        let measured = Scene::with_fonts(self.view.fonts())
            .measure(known, |column| self.view.draw(column))
            .unwrap_or_default();
        (
            if auto.0 { measured.0 } else { asked.0 },
            if auto.1 { measured.1 } else { asked.1 },
        )
    }

    /// [`new`](Self::new), with what is known already of what is around it.
    fn within(
        mut view: V,
        size: (f32, f32),
        window: Window,
        surface: SurfaceId,
        shared: Shared,
    ) -> Self {
        let window = Window {
            width: f64::from(size.0),
            height: f64::from(size.1),
            ..window
        };
        Self::report_overflow(view.take_init_overflow());
        if let Some(update) = view.window(window) {
            Self::report_overflow(update.overflow);
        }
        view.turns(!window.reduced_motion);
        let mut scene = Scene::with_fonts(view.fonts());
        scene.native.shared = shared;
        Self {
            surface,
            menu: None,
            startup_commands: Vec::new(),
            platform: platform::Views::default(),
            menu_dirty: true,
            context: None,
            transparent: false,
            controllers: None,
            vectors: vectors::Uploads::default(),
            view,
            size,
            window,
            scene,
            paint: PaintDigest::default(),
            items: Vec::new(),
            sizes: Sizes::default(),
            walk: Walk::default(),
            radios: Vec::new(),
            scrolling: Scrolling::default(),
            edges: Vec::new(),
            swiping: None,
            layers: layers::Layers::default(),
            open: Vec::new(),
            by_key: false,
            gone: Vec::new(),
            edit: EditStore::default(),
            clipboard: Box::new(MemoryClipboard::new()),
            composition: None,
            press: None,
            held: None,
            pointer: None,
            drop_hover: None,
            window_origin: (0.0, 0.0),
            last_tap: None,
            hovered: None,
            touch: Touch::default(),
            dragging_field: None,
            dragging_slider: None,
            focus: None,
            focus_visible: false,
            hidden: false,
            dirty: true,
            seq: 0,
            epoch: std::time::Instant::now(),
            now_ms: 0,
            told_time: false,
        }
    }

    /// Moves the view's clock to `ms` after it was made, and fires the timers
    /// due by then. From the first call on the clock moves no other way, so a
    /// test says what time it is.
    pub fn set_now_ms(&mut self, ms: u64) -> bool {
        self.told_time = true;
        self.now_ms = self.now_ms.max(ms);
        self.advance_view()
    }

    /// Fires what is due by now, and says whether anything changed.
    fn advance_view(&mut self) -> bool {
        self.hold();
        let update = self.view.advance(self.now_ms);
        self.dispatch();
        let Some(update) = update else {
            return false;
        };
        Self::report_overflow(update.overflow);
        self.dirty |= update.changed;
        update.changed
    }

    fn read_clock(&mut self, now: std::time::Instant) {
        if self.told_time {
            return;
        }
        let ms = u64::try_from(now.saturating_duration_since(self.epoch).as_millis())
            .unwrap_or(u64::MAX);
        self.now_ms = self.now_ms.max(ms);
    }

    fn deadline(&self) -> Option<std::time::Instant> {
        let wakes = [self.view.next_wake(), self.long_press_at()];
        let next = wakes.into_iter().flatten().min();
        next.map(|ms| self.epoch + std::time::Duration::from_millis(ms))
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

    fn report_overflow(span: Option<std::ops::Range<u32>>) {
        if let Some(span) = span {
            eprintln!(
                "Byld integer overflow at bytes {}..{}",
                span.start, span.end
            );
        }
    }

    fn send_input(&mut self, event: Input<'_>) {
        Self::report_overflow(self.view.input(event));
        self.dirty = true;
        self.refresh_rows();
    }

    /// Lets go of what the last frame drew on its way out and nothing moves any more.
    fn let_go(&mut self) {
        if self.gone.is_empty() {
            return;
        }
        let gone = std::mem::take(&mut self.gone);
        if let Some(update) = self.view.leave(&gone) {
            self.dispatch();
            Self::report_overflow(update.overflow);
            self.dirty = true;
        }
        // Its room is used again.
        self.gone = gone;
        self.gone.clear();
    }

    /// Whether something is on its way to where it goes.
    fn moves(&self) -> bool {
        let glows = &self.scene.glows;
        !self.scene.tree.leaving.is_empty()
            || self.scene.native.repaint
            || self.view.animates()
            || self.scene.motions.active()
            || self.scene.turns.active()
            || self.scene.ripples.active()
            || glows.travels()
            || glows.is_endless()
    }

    /// Visits the view again and places it, and with a frame paints it too.
    fn visit(&mut self, mut frame: Option<&mut RenderFrame>) {
        self.seq = self.seq.wrapping_add(1);
        self.items.clear();
        self.view
            .pressed_slider(self.dragging_slider.map(|(_, id)| id));
        let view = &self.view;
        let calm = self.window.reduced_motion;
        let reach = Reach {
            pointer: self.pointer,
            press: self
                .press
                .as_ref()
                .and_then(|press| Some((press.pos, press.on?))),
            touch: self.touch_now(),
        };
        self.scene.motions.begin(self.now_ms, calm);
        self.scene.turns.begin(self.now_ms);
        self.scene
            .update_measured(self.size, frame.is_some(), |column| view.draw(column));
        self.scene.turns.end();
        // Read once the view has drawn, which is what moves its colours on.
        let look = view.look();
        if let Some(frame) = frame.as_deref_mut() {
            let now = u32::try_from(self.now_ms).unwrap_or(u32::MAX);
            self.scene.glows.begin(self.seq, Some(now), calm);
            let press = self
                .press
                .as_ref()
                .filter(|_| !calm)
                .map(|press| press.time_ms);
            self.scene.ripples.begin(now, press);
            let [r, g, b, _] = look.ground;
            if !self.scene.tree.fonts.faces().is_empty() {
                frame.set_fonts(std::sync::Arc::clone(&self.scene.tree.fonts));
            }
            self.vectors.send(frame, &self.scene.tree.vectors);
            if !self.transparent {
                frame.set_ground([r, g, b].map(byard_core::color::linear_to_srgb));
            }
            self.scrolling.read = frame.access_wanted();
        }
        if frame.is_some() {
            self.scene.native.repaint = false;
        }
        Painter {
            native: &mut self.scene.native,
            platform: &mut self.platform,
            surface: self.surface,
            tree: &self.scene.tree,
            meshes: &mut self.scene.meshes,
            glows: &mut self.scene.glows,
            cursors: &mut self.scene.cursors,
            ripples: &mut self.scene.ripples,
            reach,
            measurer: &mut self.scene.measurer,
            look,
            frame: frame.as_deref_mut(),
            items: &mut self.items,
            motions: &mut self.scene.motions,
            scrolling: &mut self.scrolling,
            edges: &mut self.edges,
            layers: &mut self.layers,
            out: false,
            inert: false,
            edit: &mut self.edit,
            composition: self.composition.as_ref(),
            focus: self.focus,
            caret: self.window.focused,
            walk: &mut self.walk,
            radios: &mut self.radios,
            labels: 0,
            seq: self.seq,
            paint_level: 0,
            fusions: Vec::new(),
            fusion_members: Vec::new(),
        }
        .window(self.size);
        if let Some(frame) = frame {
            self.scene.native.sweep(frame);
            self.platform.sweep(&self.scene.tree, frame);
        }
        self.edit.sweep(self.seq);
        // Layout changes can reparent the focused control without changing its ID.
        if self.focus.is_some() {
            self.dirty |= self.sync_focus_path();
        }
    }

    fn refresh_rows(&mut self) {
        self.visit(None);
        self.forget_gone();
    }

    fn sync_focus(&mut self) {
        let mut want_focus = None;
        let mut clear_focus = false;
        for item in &self.scene.tree.items {
            let Some(area) = item.area.map(|area| &self.scene.tree.areas[area]) else {
                continue;
            };
            let Some(desired) = area.focused else {
                continue;
            };
            let Some(id) = area.id else {
                continue;
            };
            let target = Target::Action(id);
            if desired && self.focus != Some(target) {
                want_focus = Some(target);
            } else if !desired && self.focus == Some(target) {
                clear_focus = true;
            }
        }
        if let Some(target) = want_focus {
            self.give_focus(Some(target), false);
        } else if clear_focus {
            self.give_focus(None, false);
        }
    }

    fn fire_shortcut(&mut self, mods: KeyModifiers, key: &str) -> bool {
        let Some(update) = self.view.shortcut(mods, key) else {
            return self.menu_shortcut(mods, key);
        };
        Self::report_overflow(update.overflow);
        if update.changed {
            self.dirty = true;
            self.refresh_rows();
        }
        true
    }

    /// Tells the elements that ask for their size of it, where it is not what
    /// they were told last (RFC-0038). What they do with it is drawn at the next
    /// frame.
    fn measure(&mut self) {
        self.sizes.told = false;
        let seq = self.seq;
        // The ones that hear it for the first time, and the others.
        let mut news = [Vec::new(), Vec::new()];
        for (at, item) in self.scene.tree.items.iter().enumerate() {
            let area = item.area.map(|area| &self.scene.tree.areas[area]);
            let Some(action) = area.and_then(|area| area.measured) else {
                continue;
            };
            let [_, _, width, height] = item.rect;
            let (x, y) = self.scene.offset(at).unwrap_or_default();
            let place = [width, height, x, y].map(f32::to_bits);
            let last = self.sizes.last.insert(action, (place, seq));
            if last.is_none_or(|(last, _)| last != place) {
                let [x, y, width, height] = [x, y, width, height].map(f64::from);
                let size = Details {
                    x,
                    y,
                    width,
                    height,
                    ..Details::default()
                };
                news[usize::from(last.is_some())].push((action, size));
            }
        }
        self.sizes.last.retain(|_, (_, seen)| *seen == seq);
        for (told, first) in news.into_iter().zip([true, false]) {
            if told.is_empty() {
                continue;
            }
            for (action, size) in told {
                Self::report_overflow(self.view.activate(action, &size));
            }
            (self.dirty, self.sizes.told) = (true, true);
            self.scene.motions.settle(first);
            self.refresh_rows();
        }
        self.scene.motions.show();
    }

    fn composing(&self) -> bool {
        self.composition
            .as_ref()
            .is_some_and(|c| !c.text.is_empty() && self.focus == Some(Target::Control(c.owner)))
    }

    fn drop_unfocused_preedit(&mut self) {
        if let Some(comp) = self.composition.as_mut()
            && self.focus != Some(Target::Control(comp.owner))
            && !comp.text.is_empty()
        {
            comp.text.clear();
            comp.cursor = None;
            self.dirty = true;
        }
    }

    fn slider_at(&mut self, control: usize, at: (f32, f32)) {
        let Some(item) = self.find(Target::Control(control)) else {
            return;
        };
        let Use::Slider { min, max, .. } = self.items[item].kind else {
            return;
        };
        let ([left, _, width, _], (x, _)) = (self.items[item].rect, self.items[item].local(at));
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

    #[allow(clippy::too_many_lines)]
    fn access_action(&mut self, event: &InputEvent) {
        let Some(InputPayload::Access { element, action }) = &event.payload else {
            return;
        };
        let id = Some(AccessId(*element));
        if matches!(action, AccessAction::ScrollIntoView) {
            self.show_told(AccessId(*element));
            return;
        }
        let named = |item: &Item| item.target.access_id() == id;
        let Some(index) = self.items.iter().position(named) else {
            return;
        };
        if !self.items[index].enabled {
            return;
        }
        let target = self.items[index].target;
        match action {
            AccessAction::Press => {
                if self.items[index].focusable {
                    self.give_focus(Some(target), true);
                }
                if let Some(index) = self.find(target) {
                    self.happen(index, Event::Tap);
                }
            }
            AccessAction::Focus => {
                if self.items[index].focusable {
                    self.give_focus(Some(target), true);
                }
            }
            AccessAction::SetText(text) => {
                if let (Use::TextField { .. }, Target::Control(control)) =
                    (&self.items[index].kind, target)
                {
                    let value = text;
                    self.send_input(Input::Text { control, value });
                }
            }
            AccessAction::SetNumber(value) => {
                if let (Use::Slider { .. }, Target::Control(control)) =
                    (&self.items[index].kind, target)
                {
                    Self::report_overflow(self.view.set_number(control, *value));
                    self.dirty = true;
                    self.refresh_rows();
                }
            }
            AccessAction::Increment | AccessAction::Decrement => {
                if let (
                    &Use::Slider {
                        value,
                        min,
                        max,
                        step,
                    },
                    Target::Control(control),
                ) = (&self.items[index].kind, target)
                {
                    let up = matches!(action, AccessAction::Increment);
                    let by = slider_key_step(min, max, step);
                    let value = if up { value + by } else { value - by };
                    self.send_input(Input::Slide { control, value });
                }
            }
            AccessAction::SetSelection(selection) => {
                if let (Use::TextField { value, .. }, Target::Control(control)) =
                    (&self.items[index].kind, target)
                    && let Ok(elem) = u32::try_from(control)
                {
                    let text = AccessText {
                        runs: access_runs(value, &[0]),
                        selection: None,
                    };
                    let [anchor, caret] = [selection.anchor, selection.focus]
                        .map(|end| text.offset(end).unwrap_or(value.len()));
                    self.edit.state(elem).requested = Some((anchor, caret));
                    self.give_focus(Some(target), true);
                    self.dirty = true;
                }
            }
            AccessAction::ScrollIntoView => {}
        }
    }

    /// Tells the view of its window, if anything is new.
    fn tell(&mut self, window: Window) {
        if std::mem::replace(&mut self.window, window) == window {
            return;
        }
        self.view.turns(!window.reduced_motion);
        if let Some(update) = self.view.window(window) {
            Self::report_overflow(update.overflow);
            self.dirty |= update.changed;
        }
    }

    #[allow(clippy::too_many_lines)]
    fn input_event(&mut self, event: &InputEvent) {
        if event.kind == EventKind::PlatformEvent {
            if let Some(InputPayload::Platform {
                view,
                event: name,
                value,
            }) = &event.payload
                && let Some(action) = self.platform.handler(&self.scene.tree, *view, name)
                && let Some(update) = self.view.native_result(action, value.clone())
            {
                Self::report_overflow(update.overflow);
                self.dirty |= update.changed;
            }
            return;
        }
        if event.kind == EventKind::PointerDown {
            self.dismiss_outside(event.pos);
        }
        let handled = self.native_input(event);
        if event.kind == EventKind::KeyUp
            && let Some(InputPayload::Key(key)) = &event.payload
        {
            self.release_key(key);
            self.view.shortcut_key_up(key);
            if let Some(bar) = &mut self.menu {
                bar.held.remove(key);
            }
        }
        if handled {
            self.dirty = true;
            return;
        }
        if matches!(
            event.kind,
            EventKind::DragOver | EventKind::Drop | EventKind::DragLeave
        ) {
            self.receive_drop(event);
            return;
        }
        if event.kind == EventKind::Wheel || event.kind.is_gesture() {
            self.gesture(event);
        }
        if event.kind.is_positional() && !event.kind.is_gesture() {
            self.pointer = Some(event.pos);
            self.dirty |= self.scene.glows.stirs(event.pos);
        }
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
                if event.kind == EventKind::WindowFocus && !is {
                    self.view.clear_shortcut_held();
                    if let Some(bar) = &mut self.menu {
                        bar.held.clear();
                    }
                    if self.held.take().is_some() {
                        self.touched();
                    }
                }
                self.tell(window);
            }
        }
        match event.kind {
            EventKind::MenuCommand => {
                if let Some(InputPayload::Menu(command)) = &event.payload {
                    self.menu_command(command);
                }
            }
            EventKind::WindowPosition => self.window_origin = event.pos,
            EventKind::SafeInsets => {
                if let Some(InputPayload::Insets(edges)) = &event.payload {
                    self.tell(Window {
                        safe_insets: [edges.top, edges.left, edges.bottom, edges.right]
                            .map(f64::from),
                        ..self.window
                    });
                }
            }
            EventKind::SurfaceResized => {
                self.size = event.pos;
                self.tell(Window {
                    width: f64::from(event.pos.0),
                    height: f64::from(event.pos.1),
                    ..self.window
                });
                self.dirty = true;
                self.refresh_rows();
                self.press = None;
                self.scrolling.drag = None;
                self.dragging_field = None;
                self.dragging_slider = None;
            }
            EventKind::Wheel | EventKind::Scroll => self.wheel(event),
            EventKind::Swipe => {
                if let Some(InputPayload::Swipe {
                    direction,
                    phase,
                    progress,
                }) = event.payload
                    && (phase != GesturePhase::Began || direction == SwipeDirection::Right)
                {
                    self.swipe_with(event.pos, phase, progress);
                }
            }
            EventKind::AccessAction => self.access_action(event),
            EventKind::SurfaceVisibility => {
                if let Some(InputPayload::Bool(visible)) = event.payload {
                    let hidden = !visible;
                    if self.hidden != hidden {
                        self.hidden = hidden;
                        if !hidden {
                            self.paint = PaintDigest::default();
                            self.dirty = true;
                        }
                        self.scene.native.set_visibility(visible);
                    }
                }
            }
            EventKind::MemoryPressure => {
                if let Some(InputPayload::MemoryPressure(level)) = event.payload {
                    self.handle_memory_pressure(level, true);
                }
            }
            EventKind::NotificationClick => {
                if let Some(InputPayload::NotificationClick(id)) = &event.payload
                    && let Some(update) = self.view.notification_click(id)
                {
                    Self::report_overflow(update.overflow);
                    self.dirty |= update.changed;
                }
            }
            EventKind::Open => {
                if let Some(InputPayload::Open(item)) = &event.payload {
                    for update in open_item(&mut self.view, item).into_iter().flatten() {
                        Self::report_overflow(update.overflow);
                        self.dirty |= update.changed;
                    }
                }
            }
            EventKind::WindowFocus if matches!(event.payload, Some(InputPayload::Bool(false))) => {
                // What has the keyboard has it again when the window does.
                if self.press.is_some()
                    || self.focus.is_some()
                    || self.dragging_field.is_some()
                    || self.dragging_slider.is_some()
                {
                    self.dirty = true;
                }
                self.press = None;
                self.scrolling.drag = None;
                self.dragging_field = None;
                self.dragging_slider = None;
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
                } else if let Some(Target::Control(owner)) = self.focus
                    && self
                        .find(Target::Control(owner))
                        .is_some_and(|i| matches!(self.items[i].kind, Use::TextField { .. }))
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
                        Some(Target::Control(id)) => Some(id),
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
                if let (Some(Target::Control(control)), Some(InputPayload::Key(text))) =
                    (self.focus, &event.payload)
                {
                    self.field_insert(control, text, event.time_ms);
                }
            }
            EventKind::PointerDown
                if event.button == Some(PointerButton::Right)
                    || (cfg!(target_os = "macos")
                        && event.mods.ctrl
                        && event.button == Some(PointerButton::Left)) =>
            {
                self.secondary(event.pos);
            }
            EventKind::PointerDown
                if self.press.is_none() && event.button == Some(PointerButton::Left) =>
            {
                self.by_key = false;
                self.pointer_down(event);
            }
            EventKind::PointerMove => self.pointer_move(event),
            EventKind::PointerUp if event.button == Some(PointerButton::Left) => {
                self.pointer_up(event);
            }
            EventKind::KeyUp => {
                if let Some(InputPayload::Key(key)) = &event.payload {
                    self.tell_key(Event::KeyUp, key);
                }
            }
            EventKind::KeyDown => {
                let Some(InputPayload::Key(key)) = &event.payload else {
                    return;
                };
                if key == "Escape" && self.escape() {
                    return;
                }
                self.by_key = true;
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
                    }
                    return;
                }
                if !(event.mods.ctrl || event.mods.alt || event.mods.meta)
                    && matches!(
                        key.as_str(),
                        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End"
                    )
                    && self.group_key(key)
                {
                    return;
                }
                if self.press_key(key) {
                    return;
                }
                let Some(Target::Control(control)) = self.focus else {
                    if self.has_chord_handler() {
                        if !matches!(
                            key.as_str(),
                            "Shift" | "Control" | "Alt" | "Meta" | "Super" | "AltGraph"
                        ) {
                            let written = KeyChord {
                                mods: event.mods,
                                key: key.clone(),
                            }
                            .written();
                            self.tell_key(Event::Chord, &written);
                        }
                        return;
                    }
                    if self.tell_key(Event::KeyDown, key) {
                        return;
                    }
                    self.fire_shortcut(event.mods, key);
                    return;
                };
                // A key handler observes editing keys as well. Resolve the
                // control again, since a handler may unmount its own field.
                let claimed =
                    self.tell_key(Event::KeyDown, key) && !event.mods.ctrl && !event.mods.meta;
                if self.focus != Some(Target::Control(control)) {
                    return;
                }
                let Some(index) = self.find(Target::Control(control)) else {
                    self.fire_shortcut(event.mods, key);
                    return;
                };
                match self.items[index].kind {
                    Use::TextField { multi, .. } => {
                        let plain_vertical = !(multi
                            || self.composing()
                            || event.mods.shift
                            || event.mods.ctrl
                            || event.mods.alt
                            || event.mods.meta)
                            && matches!(key.as_str(), "ArrowUp" | "ArrowDown");
                        if !claimed && plain_vertical && self.fire_shortcut(event.mods, key) {
                            return;
                        }
                        let editing = Keymap::here().editing_key(key, event.mods).is_some();
                        if claimed || editing || !self.fire_shortcut(event.mods, key) {
                            self.field_key(control, key, event.mods);
                        }
                    }
                    Use::Slider {
                        value,
                        min,
                        max,
                        step,
                    } if !event.mods.ctrl && !event.mods.alt && !event.mods.meta => {
                        let by = slider_key_step(min, max, step);
                        let value = match key.as_str() {
                            "ArrowRight" | "ArrowUp" => value + by,
                            "ArrowLeft" | "ArrowDown" => value - by,
                            _ => {
                                if !claimed {
                                    self.fire_shortcut(event.mods, key);
                                }
                                return;
                            }
                        };
                        self.send_input(Input::Slide { control, value });
                    }
                    Use::Radio { group, .. }
                        if !event.mods.ctrl && !event.mods.alt && !event.mods.meta =>
                    {
                        self.radio_key(group, key);
                    }
                    Use::Slider { .. } | Use::Toggle | Use::Radio { .. } | Use::Actions => {
                        if !claimed {
                            self.fire_shortcut(event.mods, key);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl<V: View> Runtime<V> {
    fn dispatch(&mut self) {
        #[cfg(feature = "code-editor")]
        self.scene.native.editors.deliver(|id, value| {
            if let Some(update) = self.view.native_result(id, value) {
                Self::report_overflow(update.overflow);
                self.dirty |= update.changed;
            }
        });
        // Bound re-entrant command handlers just as the interpreter does.
        for _ in 0..1024 {
            let commands = if self.seq != 0 && !self.startup_commands.is_empty() {
                std::mem::take(&mut self.startup_commands)
            } else {
                self.view.take_platform_commands()
            };
            if commands.is_empty() {
                break;
            }
            if self.seq == 0
                && (commands.iter().any(|command| command.native.is_some())
                    || !self.startup_commands.is_empty())
            {
                self.startup_commands.extend(commands);
                break;
            }
            for command in commands {
                let Some([ok, err]) = command.native else {
                    self.platform.command(&self.scene.tree, command);
                    continue;
                };
                let (action, value) = match self.scene.native.command(command) {
                    Ok(value) => (ok, value),
                    Err(error) => (err, error),
                };
                self.dirty = true;
                if let Some(action) = action
                    && let Some(update) = self.view.native_result(action, value)
                {
                    Self::report_overflow(update.overflow);
                }
            }
        }
        if let Some(c) = &mut self.controllers {
            c.dispatch(self.view.take_orders());
        }
    }

    fn evaluate_tick_inner(&mut self, frame: &mut RenderFrame, events: &[InputEvent]) {
        let mut saw_access = false;
        // A wheel that says how far in pixels comes as a scroll too, for what
        // still listens to that.
        let surface = self.surface;
        let local = events.iter().filter(|event| {
            event.surface == surface
                || matches!(
                    event.kind,
                    EventKind::SystemScheme | EventKind::ReducedMotion
                )
        });
        let precise = events.iter().any(|event| {
            event.surface == surface
                && matches!(
                    event.payload,
                    Some(InputPayload::Wheel { precise: true, .. })
                )
        });
        let mut received = false;
        for event in local {
            received = true;
            if precise && event.kind == EventKind::Scroll {
                continue;
            }
            if matches!(event.kind, EventKind::AccessAction) {
                saw_access = true;
            }
            self.input_event(event);
            self.dispatch();
        }
        self.arrive();
        self.let_go();
        if self.hidden {
            self.sizes.told = false;
            return;
        }
        let captured = self.press.as_ref().and_then(|press| press.cursor);
        let needs_draw = self.dirty
            || self.scene.native.dirty()
            || self.platform.dirty()
            || saw_access
            || self.moves()
            || self.scrolling.is_settling()
            || frame.ground()[3] <= 0.0;
        if !needs_draw {
            if received {
                frame.set_pointer_cursor(self.scene.cursors.resolve(self.pointer, captured));
            }
            self.sizes.told = false;
            return;
        }
        self.menu_dirty |= self.dirty;
        self.dirty = false;
        if frame.access_wanted() {
            frame.begin_access();
        }
        self.visit(Some(&mut *frame));
        self.dirty |= !self.startup_commands.is_empty();
        #[cfg(feature = "code-editor")]
        if !self.scene.native.editors.is_empty() {
            self.dispatch();
            self.scene.native.repaint |= self.dirty;
        }
        if let Some(c) = &mut self.controllers {
            self.scene.native.dispatch(c);
        }
        let previous_focus = self.focus;
        self.sync_focus();
        frame.set_pointer_cursor(self.scene.cursors.resolve(self.pointer, captured));
        self.paint.apply(frame);
        self.publish_window_regions(frame);
        self.settle_offsets();
        self.sync_page_offsets();
        self.advance_snap_anims();
        self.advance_pull_anims();
        self.settle_snaps();
        self.fire_end_reached();
        // Measurement handlers may rebuild the tree. Settle focus for the
        // layers actually painted, before those handlers change their scopes.
        let moved = self.settle_layers() || previous_focus != self.focus;
        self.measure();
        let motions = &self.scene.motions;
        let leaving = (1..).zip(&self.scene.tree.leaving);
        let gone = leaving.filter(|&(group, _)| !motions.keeps(group));
        self.gone.extend(gone.map(|(_, &id)| id));
        if moved {
            self.sizes.told = true;
            // A reader is told at once, and the frame that shows it comes next.
            if let Some(told) = frame.access_mut() {
                told.focus = (self.focus.and_then(Target::access_id))
                    .filter(|&id| told.nodes.iter().any(|node| node.id == id));
            }
        }
    }
}

impl<V: View> LogicRuntime for Runtime<V> {
    fn take_menu_changes(&mut self) -> Vec<byard_core::MenuChange> {
        self.menu_changes().collect()
    }

    fn take_drag_out(&mut self) -> Option<byard_core::DragOutRequest> {
        let (kind, value) = self.view.take_drag_out()?;
        Some(byard_core::DragOutRequest {
            surface: self.surface,
            kind: byard_core::DragOutKind::from_keyword(kind)?,
            value,
        })
    }

    fn apply_io_results(&mut self, results: Vec<byard_core::relay::IoResult>) -> bool {
        let Some(c) = &mut self.controllers else {
            return false;
        };
        let mut results = results;
        let changed = self.scene.native.replies(&mut results);
        self.dirty |= changed;
        if results.is_empty() {
            return changed;
        }
        let replies = c.replies(results);
        let Some(update) = self.view.answer(replies) else {
            return changed;
        };
        self.dispatch();
        Self::report_overflow(update.overflow);
        self.dirty |= update.changed;
        changed || update.changed
    }

    fn next_wake(&self) -> Option<std::time::Instant> {
        self.deadline()
    }

    fn advance_timers(&mut self, now: std::time::Instant) -> bool {
        self.read_clock(now);
        self.advance_view()
    }

    fn is_surface_hidden(&self) -> bool {
        self.hidden
    }

    fn on_texture_lost(&mut self, lost: &[byard_core::render::TextureLost]) {
        self.scene.native.on_texture_lost(lost);
    }

    fn wants_another_frame(&self) -> bool {
        if self.hidden {
            return false;
        }
        self.scene.native.dirty()
            || self.sizes.told
            || self.scrolling.corrected
            || self.scrolling.is_settling()
            || self.moves()
    }

    fn at_rest(&self) -> Option<std::time::Duration> {
        if !self.hidden
            && (self.dirty
                || self.moves()
                || self.scrolling.is_settling()
                || self.scene.native.dirty()
                || self.sizes.told
                || self.scrolling.corrected)
        {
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

type StartWindows = Box<
    dyn FnOnce(
            Window,
            byard_core::bridge::Dispatcher,
            Option<platform::Channels>,
            std::sync::Arc<byard_core::relay::WakeHub>,
        ) -> Box<dyn LogicRuntime>
        + Send,
>;

enum Launch<V> {
    Single(Option<V>, Shared),
    Windows(Option<StartWindows>),
}

struct Host<V> {
    presenter: Option<crate::PlatformViewsShared>,
    vector_acks: Option<crossbeam_channel::Sender<u64>>,
    registry: ControllerRegistry,
    engine: Option<Engine>,
    launch: Launch<V>,
    /// What the system said, before there is a window as well.
    asked: Window,
    mods: KeyModifiers,
    /// Notification clicks received before the engine starts (including launch args).
    pending_notification_clicks: Vec<String>,
    /// Deep-link URLs received before the engine starts (including launch args).
    pending_opens: Vec<byard_core::OpenItem>,
    /// What the time of each event is counted from.
    started: std::time::Instant,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn logical(size: WindowSize) -> (f32, f32) {
    (
        size.width as f32 / size.scale_factor as f32,
        size.height as f32 / size.scale_factor as f32,
    )
}

impl<V> Host<V> {
    fn deliver_launch_events(&mut self) {
        for id in std::mem::take(&mut self.pending_notification_clicks) {
            self.send(InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::NotificationClick,
                payload: Some(InputPayload::NotificationClick(id)),
                ..Default::default()
            });
        }
        for item in std::mem::take(&mut self.pending_opens) {
            self.send(InputEvent {
                surface: SurfaceId::MAIN,
                kind: EventKind::Open,
                payload: Some(InputPayload::Open(item)),
                ..Default::default()
            });
        }
    }

    fn send(&self, mut event: InputEvent) {
        if let Some(engine) = &self.engine {
            let ms = self.started.elapsed().as_millis();
            event.time_ms = u64::try_from(ms).unwrap_or(u64::MAX);
            engine.push_input(event);
        }
    }
}

impl<V: View> PlatformHost for Host<V> {
    fn is_multi_surface(&self) -> bool {
        matches!(self.launch, Launch::Windows(_))
    }

    fn on_start(&mut self, waker: byard_core::relay::FrameWaker) -> Result<(), ByardError> {
        let Launch::Windows(start) = &mut self.launch else {
            return Ok(());
        };
        let Some(start) = start.take() else {
            return Ok(());
        };
        let mut engine = Engine::without_surface()?;
        engine.set_frame_waker(waker);
        let defaults = self.asked;
        let dispatcher = engine.dispatcher(std::mem::take(&mut self.registry));
        let channels = platform::channels(&mut engine, self.presenter.take());
        let hub = engine.view_wake_hub();
        engine.start_logic_from_view(move |_| start(defaults, dispatcher, channels, hub))?;
        self.engine = Some(engine);
        Ok(())
    }

    fn take_menu_changes(&mut self) -> Vec<byard_core::MenuChange> {
        self.engine
            .as_ref()
            .map(|e| e.drain_menu_changes().collect())
            .unwrap_or_default()
    }
    fn on_menu_command(&mut self, surface: SurfaceId, command: byard_core::MenuCommand) {
        self.send(InputEvent {
            surface,
            kind: EventKind::MenuCommand,
            payload: Some(InputPayload::Menu(command)),
            ..Default::default()
        });
    }

    fn take_surface_changes(&mut self) -> Vec<byard_core::SurfaceChange> {
        self.engine
            .as_ref()
            .map(|e| e.drain_surface_changes().collect())
            .unwrap_or_default()
    }

    fn on_surface_created(
        &mut self,
        instance: &wgpu::Instance,
        surface: SurfaceId,
        target: wgpu::Surface<'static>,
        size: WindowSize,
        transparent: bool,
    ) -> Result<(), ByardError> {
        let Some(engine) = &mut self.engine else {
            return Ok(());
        };
        if engine.has_surface() {
            engine.add_surface(
                surface,
                target,
                size.width,
                size.height,
                size.scale_factor,
                transparent,
            )?;
        } else {
            pollster::block_on(engine.attach_first_surface(
                instance,
                surface,
                target,
                (size.width, size.height, size.scale_factor),
                transparent,
            ))?;
        }
        self.send(InputEvent {
            surface,
            kind: EventKind::SurfaceResized,
            pos: logical(size),
            ..Default::default()
        });
        Ok(())
    }

    fn on_surface_close(&mut self, surface: SurfaceId) {
        self.send(InputEvent {
            surface,
            kind: EventKind::CloseRequest,
            ..Default::default()
        });
    }

    fn on_surface_destroyed(&mut self, surface: SurfaceId) {
        if let Some(engine) = &mut self.engine {
            engine.drop_surface(surface);
        }
    }

    fn on_redraw_round(&mut self, surfaces: &[SurfaceId]) -> Result<(), ByardError> {
        self.deliver_launch_events();
        if let Some(engine) = &mut self.engine {
            engine.render_surfaces(surfaces)?;
        }
        Ok(())
    }

    #[cfg(all(target_os = "linux", feature = "wayland"))]
    fn redraw_with_hook(
        &mut self,
        ids: &[SurfaceId],
        hook: &mut dyn FnMut(SurfaceId),
    ) -> Result<(), ByardError> {
        self.deliver_launch_events();
        if let Some(engine) = &mut self.engine {
            engine.render_with_hook(ids, hook)?;
        }
        Ok(())
    }

    fn take_presented(&mut self) -> Option<Vec<SurfaceId>> {
        self.engine.as_mut().map(Engine::take_presented)
    }

    fn frame_version(&self, surface: SurfaceId) -> Option<u64> {
        Some(self.engine.as_ref()?.latest_frame_for(surface)?.version())
    }

    fn cursor(&self, surface: SurfaceId) -> byard_core::CursorIcon {
        self.engine
            .as_ref()
            .and_then(|e| e.latest_frame_for(surface))
            .map_or(byard_core::CursorIcon::Default, |f| f.pointer_cursor())
    }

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

    fn take_drag_out(&mut self) -> Option<byard_core::DragOutRequest> {
        self.engine.as_ref()?.take_drag_out()
    }

    fn on_open(&mut self, item: byard_core::OpenItem) {
        if self.engine.is_none() {
            self.pending_opens.push(item);
            return;
        }
        self.send(InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::Open,
            payload: Some(InputPayload::Open(item)),
            ..Default::default()
        });
    }

    fn on_notification_click(&mut self, id: String) {
        if self.engine.is_none() {
            self.pending_notification_clicks.push(id);
            return;
        }
        self.send(InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::NotificationClick,
            payload: Some(InputPayload::NotificationClick(id)),
            ..Default::default()
        });
    }

    fn on_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
        if let Some(engine) = &mut self.engine {
            engine.on_memory_pressure(level);
            if matches!(level, byard_core::MemoryPressure::Critical)
                && let Some(tx) = &self.vector_acks
            {
                // The encoder dropped cells outside the last working set.
                let _ = tx.send(vectors::INVALIDATE);
            }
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

    fn on_pinch(&mut self, surface: SurfaceId, scale: f64, phase: GesturePhase, x: f32, y: f32) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Pinch,
            pos: (x, y),
            payload: Some(InputPayload::Pinch { scale, phase }),
            ..Default::default()
        });
    }

    fn on_rotate(&mut self, surface: SurfaceId, angle: f64, phase: GesturePhase, x: f32, y: f32) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Rotate,
            pos: (x, y),
            payload: Some(InputPayload::Rotate { angle, phase }),
            ..Default::default()
        });
    }

    fn on_smart_zoom(&mut self, surface: SurfaceId, x: f32, y: f32) {
        self.send(InputEvent {
            surface,
            kind: EventKind::SmartZoom,
            pos: (x, y),
            payload: Some(InputPayload::SmartZoom { at: (x, y) }),
            ..Default::default()
        });
    }

    fn on_swipe(
        &mut self,
        surface: SurfaceId,
        direction: SwipeDirection,
        phase: GesturePhase,
        progress: f64,
        x: f32,
        y: f32,
    ) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Swipe,
            pos: (x, y),
            payload: Some(InputPayload::Swipe {
                direction,
                phase,
                progress,
            }),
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
        let Launch::Single(view, shared) = &mut self.launch else {
            return Ok(());
        };
        let Some(view) = view.take() else {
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
        let (tx, rx) = crossbeam_channel::unbounded();
        self.vector_acks = Some(crossbeam_channel::Sender::clone(&tx));
        engine.set_vector_ack_sender(tx);
        let channels = platform::channels(&mut engine, self.presenter.take());
        let hub = engine.view_wake_hub();
        let shared = std::mem::take(shared);
        engine.start_logic_from_view(move |_| {
            let mut runtime = Runtime::within(view, logical(size), asked, SurfaceId::MAIN, shared);
            runtime.scene.native.hub = Some(hub);
            runtime.platform.channels = channels;
            runtime.vectors.acks = Some(rx);
            runtime.controllers = dispatcher.map(controllers::Controllers::new);
            runtime.dispatch();
            runtime.set_clipboard(Box::new(SystemClipboard::new()));
            Box::new(runtime)
        })?;
        self.engine = Some(engine);
        self.deliver_launch_events();
        Ok(())
    }
    fn window_drag_at(&self, surface: SurfaceId, x: f32, y: f32) -> bool {
        self.engine
            .as_ref()
            .and_then(|engine| engine.latest_frame_for(surface))
            .is_some_and(|frame| frame.starts_window_drag(x, y))
    }

    fn on_window_moved(&mut self, surface: SurfaceId, x: f64, y: f64) {
        #[allow(clippy::cast_possible_truncation)]
        let pos = (x as f32, y as f32);
        self.send(InputEvent {
            surface,
            kind: EventKind::WindowPosition,
            pos,
            ..Default::default()
        });
    }

    fn on_screens(&mut self, screens: Vec<ScreenInfo>) {
        self.send(InputEvent {
            kind: EventKind::Screens,
            payload: Some(InputPayload::Screens(screens)),
            ..Default::default()
        });
    }

    fn on_safe_insets(&mut self, surface: SurfaceId, insets: byard_core::SafeInsets) {
        if surface == SurfaceId::MAIN && self.engine.is_none() {
            self.asked.safe_insets =
                [insets.top, insets.left, insets.bottom, insets.right].map(f64::from);
            return;
        }
        self.send(InputEvent {
            surface,
            kind: EventKind::SafeInsets,
            payload: Some(InputPayload::Insets(insets)),
            ..Default::default()
        });
    }

    fn on_resize(&mut self, surface: SurfaceId, size: WindowSize) {
        if let Some(engine) = &mut self.engine {
            if matches!(self.launch, Launch::Windows(_)) {
                engine.resize_surface(surface, size.width, size.height, size.scale_factor);
            } else {
                engine.on_resize(size.width, size.height, size.scale_factor);
            }
            engine.push_input(InputEvent {
                kind: EventKind::SurfaceResized,
                surface,
                pos: logical(size),
                ..Default::default()
            });
        }
    }
    fn on_redraw(&mut self, surface: SurfaceId) -> Result<(), ByardError> {
        if let Some(engine) = &mut self.engine {
            if matches!(self.launch, Launch::Windows(_)) {
                engine.render_surface(surface)?;
            } else {
                engine.render_latest()?;
            }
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
    fn on_drag_entered(&mut self, surface: SurfaceId, data: byard_core::DropData) {
        self.send(InputEvent {
            surface,
            kind: EventKind::DragOver,
            pos: data.at,
            payload: Some(InputPayload::Drop(data)),
            ..Default::default()
        });
    }
    fn on_drag_left(&mut self, surface: SurfaceId) {
        self.send(InputEvent {
            surface,
            kind: EventKind::DragLeave,
            ..Default::default()
        });
    }
    fn on_drop(&mut self, surface: SurfaceId, data: byard_core::DropData) {
        self.send(InputEvent {
            surface,
            kind: EventKind::Drop,
            pos: data.at,
            payload: Some(InputPayload::Drop(data)),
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
        let kind = if pressed {
            EventKind::KeyDown
        } else {
            EventKind::KeyUp
        };
        self.send(InputEvent {
            surface,
            kind,
            mods: self.mods,
            repeat,
            payload: Some(InputPayload::Key(key.to_owned())),
            ..Default::default()
        });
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
    fn text_input(&self, surface: SurfaceId) -> Option<TextInputState> {
        let engine = self.engine.as_ref()?;
        if self.is_multi_surface() {
            engine.latest_frame_for(surface)?.text_input()
        } else {
            engine.text_input()
        }
    }
    fn surrounding_text(
        &self,
        surface: SurfaceId,
    ) -> Option<std::sync::Arc<byard_core::frame::SurroundingText>> {
        self.engine
            .as_ref()?
            .latest_frame_for(surface)?
            .surrounding()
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

fn open_item(view: &mut impl View, item: &byard_core::OpenItem) -> [Option<Update>; 2] {
    let url = item.url.as_deref();
    [
        url.and_then(|url| view.deep_link(url)),
        view.open(url, item.path.as_deref()),
    ]
}

#[cfg(test)]
mod tests {
    use super::touch::{BUTTON_ID_BASE, CONTROL_ID_BASE};
    use super::*;
    use byard_core::access::{AccessActions, AccessFlags, AccessRole, AccessValue};

    struct TestView {
        activated: Vec<usize>,
    }

    impl View for TestView {
        fn draw(&self, column: &mut Column<'_>) {
            column.open(&Style {
                padding: [10.0; 4],
                gap: 5.0,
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
            column.button(format_args!("First"), true, 0, &small);
            if self.activated.is_empty() {
                column.button(format_args!("Conditional"), true, 1, &Style::default());
            }
            column.button(format_args!("Last"), true, 2, &Style::default());
            column.close();
        }

        fn activate(&mut self, action: usize, _with: &Details<'_>) -> Option<std::ops::Range<u32>> {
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
    fn a_button_is_drawn_as_it_is_written_whoever_has_the_keyboard() {
        let mut runtime = runtime();
        let mut shown = |focus| {
            runtime.focus = focus;
            runtime.dirty = true;
            let mut frame = RenderFrame::new();
            runtime.evaluate_tick(&mut frame, &[], &[]);
            let [button] = frame.instances() else {
                panic!("only the first button has a background");
            };
            assert_eq!(button.radii.map(f32::to_bits), [6.0_f32.to_bits(); 4]);
            button.color.map(f32::to_bits)
        };
        let written = [0.1, 0.2, 0.3, 1.0_f32].map(f32::to_bits);
        assert_eq!(shown(None), written);
        assert_eq!(shown(Some(Target::Action(0))), written);
    }

    #[test]
    fn a_press_beside_a_small_button_is_on_it_and_one_on_another_is_not() {
        let mut runtime = runtime();
        runtime.refresh_rows();
        let [first, next, _] = runtime.items.as_slice() else {
            panic!("three buttons");
        };
        let ([x, y, _, h], [_, below, ..]) = (first.rect, next.rect);
        assert!(h < 44.0 && below > y + h);
        assert_eq!(runtime.hit((x + 1.0, y - 2.0)), Some(0));
        assert_eq!(runtime.hit((x + 1.0, below + 1.0)), Some(1));
        assert_eq!(runtime.hit((x + 1.0, y + h - 1.0)), Some(0));
    }

    #[test]
    fn removed_buttons_cannot_be_activated_by_stale_actions() {
        let mut runtime = runtime();
        runtime.refresh_rows();
        runtime.run(0, &Details::default());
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
                padding: [10.0; 4],
                gap: 6.0,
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
            column.button(format_args!("Done"), true, 0, &Style::default());
            column.close();
        }

        fn activate(
            &mut self,
            _action: usize,
            _with: &Details<'_>,
        ) -> Option<std::ops::Range<u32>> {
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
        assert_eq!(runtime.focus, Some(Target::Control(0)));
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
            frame
                .decorated()
                .iter()
                .any(|item| item.base.color.map(f32::to_bits)
                    == [0.25, 0.5, 0.75, 1.0].map(f32::to_bits))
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
        let let_go = || InputEvent {
            kind: EventKind::KeyUp,
            ..space()
        };
        let _ = tick(&mut runtime, &[tab(), tab(), space(), let_go()]);
        assert!(runtime.view.switch_on);
        let _ = tick(&mut runtime, &[tab(), space(), let_go()]);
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
        let [left, top, width, height] = slider_item.rect;
        let (sl, sx) = (left + 1.0, left + width);
        let sy = top + height / 2.0;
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
        second.set_ground([1.0; 3]);
        runtime.evaluate_tick(
            &mut second,
            &[InputEvent {
                kind: EventKind::PointerMove,
                pos: (5.0, 5.0),
                ..Default::default()
            }],
            &[],
        );
        assert!(second.instances().is_empty());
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

        fn activate(
            &mut self,
            _action: usize,
            _with: &Details<'_>,
        ) -> Option<std::ops::Range<u32>> {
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
            presenter: None,
            pending_notification_clicks: Vec::new(),
            pending_opens: Vec::new(),
            registry: ControllerRegistry::new(),
            vector_acks: None,
            engine: None,
            launch: Launch::Single(None, Shared::new()),
            asked: Window::default(),
            mods: KeyModifiers::default(),
            started: std::time::Instant::now(),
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
                column.button(format_args!("Switch"), true, 1, &Style::default());
            }
            fn activate(
                &mut self,
                action: usize,
                _with: &Details<'_>,
            ) -> Option<std::ops::Range<u32>> {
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
        runtime.focus = Some(Target::Control(0));
        runtime.composition = Some(Composition {
            owner: 0,
            text: "ni".into(),
            cursor: Some((0, 2)),
        });
        assert!(runtime.composing());

        // Switch away: the text field leaves the screen, so focus and preedit clear.
        runtime.run(1, &Details::default());
        assert_eq!(runtime.focus, None);
        assert!(!runtime.composing());
        assert!(
            runtime
                .composition
                .as_ref()
                .is_none_or(|c| c.text.is_empty())
        );
    }

    /// A list of twenty rows in a window that has room for three, each with a
    /// box that comes and goes for ever: in how it is drawn, or in how tall it is.
    struct Loops {
        laid: bool,
        /// The only row that has one.
        at: usize,
        windowed: bool,
        asked: std::cell::RefCell<std::ops::Range<usize>>,
    }

    impl View for Loops {
        fn draw(&self, column: &mut Column<'_>) {
            column.scroll(&Scroll {
                id: 1,
                along: [Along::Still, Along::Own],
                snap: Snap::None,
                ..Scroll::default()
            });
            column.open(&Style {
                width: Some(100.0),
                height: Some(60.0),
                scrolls: [false, true],
                ..Style::default()
            });
            column.open(&Style::default());
            let mut shown = 0..20;
            if self.windowed {
                column.rows(Some(20.0), Some(60.0), &mut shown);
            }
            for row in shown.start..shown.end {
                let mut seen = [1.0];
                if row == self.at {
                    let plays = Plays {
                        times: None,
                        back: true,
                        wait: 0.0,
                        waits_again: false,
                        again: None,
                        from: Start::Numbers(&[0.0]),
                        whole: true,
                    };
                    let curve = MotionCurve {
                        kind: MotionCurve::LINEAR,
                        params: [1000.0, 0.0, 0.0],
                    };
                    let value = Moving::Numbers(&mut seen);
                    column.go(7, self.laid, curve, Some(&plays), value);
                }
                column.open(&Style {
                    height: Some(20.0),
                    opacity: seen[0],
                    bg: Some([0.1, 0.2, 0.3, 1.0]),
                    ..Style::default()
                });
                column.close();
            }
            column.close();
            column.close();
            self.asked.replace(shown);
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
    }

    fn loops(laid: bool, at: usize, windowed: bool) -> Runtime<Loops> {
        let asked = std::cell::RefCell::new(0..0);
        let mut runtime = Runtime::new(
            Loops {
                laid,
                at,
                windowed,
                asked,
            },
            (200.0, 100.0),
        );
        runtime.set_now_ms(0);
        for _ in 0..2 {
            runtime.evaluate_tick(&mut RenderFrame::new(), &[], &[]);
        }
        runtime
    }

    fn wheel(lines: f32) -> InputEvent {
        InputEvent {
            kind: EventKind::Wheel,
            pos: (50.0, 30.0),
            delta: (0.0, lines),
            ..Default::default()
        }
    }

    #[test]
    fn what_moves_out_of_sight_asks_for_no_frames() {
        assert!(loops(false, 1, false).wants_another_frame());
        let mut away = loops(false, 15, false);
        assert!(!away.wants_another_frame());
        // It goes on from where it would be once it is scrolled to.
        away.evaluate_tick(&mut RenderFrame::new(), &[wheel(-6.5)], &[]);
        away.evaluate_tick(&mut RenderFrame::new(), &[], &[]);
        assert!(away.wants_another_frame());
        // One that moves what is around it is never out of sight.
        assert!(loops(true, 15, false).wants_another_frame());
    }

    #[test]
    fn a_long_list_visits_only_the_rows_in_view() {
        let mut runtime = loops(false, 99, true);
        assert_eq!(*runtime.view.asked.borrow(), 0..8);
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, &[wheel(-5.0)], &[]);
        // Two hundred pixels down: rows 10 to 13, and two on either side.
        assert_eq!(*runtime.view.asked.borrow(), 8..16);
        assert_eq!(frame.instances().len(), 3, "and draws the ones it shows");
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, &[wheel(-90.0)], &[]);
        let last = frame.instances().last().map(|row| {
            let bottom = row.rect[1] + row.rect[3] + row.transform.translate[1];
            bottom.round().to_bits()
        });
        assert_eq!(
            last,
            Some(60.0_f32.to_bits()),
            "it ends where the last one does"
        );
    }

    struct LifecycleEvents {
        pressure: Vec<MemoryPressure>,
        clicks: Vec<String>,
        draws: usize,
    }

    impl View for LifecycleEvents {
        fn draw(&self, column: &mut Column<'_>) {
            let _ = column;
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }

        fn memory_pressure(&mut self, level: MemoryPressure) -> Option<Update> {
            self.pressure.push(level);
            self.draws += 1;
            Some(Update {
                changed: true,
                overflow: None,
            })
        }

        fn notification_click(&mut self, id: &str) -> Option<Update> {
            self.clicks.push(id.to_string());
            self.draws += 1;
            Some(Update {
                changed: true,
                overflow: None,
            })
        }
    }

    #[test]
    fn runtime_delivers_memory_pressure_and_notification_click_events() {
        let mut runtime = Runtime::new(
            LifecycleEvents {
                pressure: Vec::new(),
                clicks: Vec::new(),
                draws: 0,
            },
            (200.0, 100.0),
        );
        let events = [
            InputEvent {
                kind: EventKind::MemoryPressure,
                payload: Some(InputPayload::MemoryPressure(MemoryPressure::Moderate)),
                ..Default::default()
            },
            InputEvent {
                kind: EventKind::MemoryPressure,
                payload: Some(InputPayload::MemoryPressure(MemoryPressure::Critical)),
                ..Default::default()
            },
            InputEvent {
                kind: EventKind::NotificationClick,
                payload: Some(InputPayload::NotificationClick("dl-42".to_string())),
                ..Default::default()
            },
        ];
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, &events, &[]);
        assert_eq!(
            runtime.view.pressure,
            vec![MemoryPressure::Moderate, MemoryPressure::Critical]
        );
        assert_eq!(runtime.view.clicks, vec!["dl-42".to_string()]);
        assert_eq!(runtime.view.draws, 3);
    }

    #[test]
    fn host_buffers_notification_clicks_before_engine_starts() {
        let mut host = Host {
            presenter: None,
            vector_acks: None,
            registry: ControllerRegistry::new(),
            engine: None,
            launch: Launch::Single(
                Some(LifecycleEvents {
                    pressure: Vec::new(),
                    clicks: Vec::new(),
                    draws: 0,
                }),
                Shared::new(),
            ),
            asked: Window::default(),
            mods: KeyModifiers::default(),
            pending_notification_clicks: Vec::new(),
            pending_opens: Vec::new(),
            started: std::time::Instant::now(),
        };
        host.on_notification_click("early-1".to_string());
        host.on_notification_click("early-2".to_string());
        assert_eq!(
            host.pending_notification_clicks,
            vec!["early-1".to_string(), "early-2".to_string()]
        );
    }

    struct DeepLinkEvents {
        urls: Vec<String>,
        draws: usize,
        accept: bool,
    }

    impl View for DeepLinkEvents {
        fn draw(&self, _: &mut Column<'_>) {}
        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
        fn accepts_deep_links(&self) -> bool {
            self.accept
        }
        fn deep_link(&mut self, url: &str) -> Option<Update> {
            self.urls.push(url.to_string());
            if !self.accept {
                return None;
            }
            self.draws += 1;
            Some(Update {
                changed: true,
                overflow: None,
            })
        }
    }

    #[test]
    fn runtime_delivers_open_url_deep_links() {
        let mut runtime = Runtime::new(
            DeepLinkEvents {
                urls: Vec::new(),
                draws: 0,
                accept: true,
            },
            (200.0, 100.0),
        );
        let events = [
            InputEvent {
                kind: EventKind::Open,
                payload: Some(InputPayload::Open(byard_core::OpenItem::path(
                    "/tmp/doc.txt",
                ))),
                ..Default::default()
            },
            InputEvent {
                kind: EventKind::Open,
                payload: Some(InputPayload::Open(byard_core::OpenItem::url(
                    "byard://detail/7",
                ))),
                ..Default::default()
            },
        ];
        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, &events, &[]);
        assert_eq!(runtime.view.urls, vec!["byard://detail/7".to_string()]);
        assert_eq!(runtime.view.draws, 1);
    }

    #[test]
    fn host_buffers_open_urls_before_engine_starts() {
        let mut host = Host {
            presenter: None,
            vector_acks: None,
            registry: ControllerRegistry::new(),
            engine: None,
            launch: Launch::Single(
                Some(DeepLinkEvents {
                    urls: Vec::new(),
                    draws: 0,
                    accept: true,
                }),
                Shared::new(),
            ),
            asked: Window::default(),
            mods: KeyModifiers::default(),
            pending_notification_clicks: Vec::new(),
            pending_opens: Vec::new(),
            started: std::time::Instant::now(),
        };
        host.on_open(byard_core::OpenItem::path("/tmp/doc.txt"));
        host.on_open(byard_core::OpenItem::url("byard://detail/1"));
        host.on_open(byard_core::OpenItem::url("https://app.example/detail/2"));
        assert_eq!(
            host.pending_opens,
            vec![
                byard_core::OpenItem::path("/tmp/doc.txt"),
                byard_core::OpenItem::url("byard://detail/1"),
                byard_core::OpenItem::url("https://app.example/detail/2"),
            ]
        );
    }

    #[derive(Default)]
    struct ShortcutHost {
        fired: Vec<(KeyModifiers, String)>,
        released: Vec<String>,
        cleared: usize,
        chords: Vec<String>,
        capture: bool,
    }

    impl View for ShortcutHost {
        fn draw(&self, column: &mut Column<'_>) {
            column.open(&Style {
                width: Some(120.0),
                height: Some(60.0),
                ..Style::default()
            });
            column.area(
                &Area {
                    id: Some(0),
                    focused: Some(self.capture),
                    ..Area::default()
                },
                [(Event::Chord, 0)],
            );
            column.open(&Style {
                width: Some(100.0),
                height: Some(40.0),
                ..Style::default()
            });
            column.close();
            column.close();
        }

        fn activate(&mut self, action: usize, with: &Details<'_>) -> Option<std::ops::Range<u32>> {
            if action == 0 {
                self.chords.push(with.key.to_owned());
            }
            None
        }

        fn shortcut(&mut self, mods: KeyModifiers, key: &str) -> Option<Update> {
            self.fired.push((mods, key.to_owned()));
            Some(Update {
                changed: true,
                overflow: None,
            })
        }

        fn shortcut_key_up(&mut self, key: &str) {
            self.released.push(key.to_owned());
        }

        fn clear_shortcut_held(&mut self) {
            self.cleared += 1;
        }
    }

    #[test]
    fn shortcut_dispatches_and_clears_held_on_key_up_and_blur() {
        let mut runtime = Runtime::new(ShortcutHost::default(), (120.0, 60.0));
        runtime.evaluate_tick(&mut RenderFrame::new(), &[], &[]);
        let mods = KeyModifiers::default_shortcut();
        runtime.evaluate_tick(
            &mut RenderFrame::new(),
            &[
                key_event("t", mods),
                InputEvent {
                    kind: EventKind::KeyUp,
                    mods,
                    payload: Some(InputPayload::Key("t".to_owned())),
                    ..Default::default()
                },
                InputEvent {
                    kind: EventKind::WindowFocus,
                    payload: Some(InputPayload::Bool(false)),
                    ..Default::default()
                },
            ],
            &[],
        );
        assert_eq!(runtime.view.fired, vec![(mods, "t".to_owned())]);
        assert_eq!(runtime.view.released, vec!["t".to_owned()]);
        assert_eq!(runtime.view.cleared, 1);
    }

    #[test]
    fn chord_handler_claims_keys_and_formats_chord() {
        let mut runtime = Runtime::new(
            ShortcutHost {
                capture: true,
                ..ShortcutHost::default()
            },
            (120.0, 60.0),
        );
        runtime.evaluate_tick(&mut RenderFrame::new(), &[], &[]);
        let mods = KeyModifiers::default_shortcut();
        runtime.evaluate_tick(
            &mut RenderFrame::new(),
            &[key_event("Control", mods), key_event("s", mods)],
            &[],
        );
        assert_eq!(runtime.view.fired.len(), 0);
        assert_eq!(runtime.view.chords, vec!["mod+s".to_owned()]);
    }

    struct PagingView {
        offset: f32,
        page: i64,
        page_count: i64,
        spring: Option<MotionCurve>,
    }

    impl PagingView {
        const OFFSET_CTRL: usize = 0;
        const PAGE_CTRL: usize = 1;
    }

    impl View for PagingView {
        fn draw(&self, column: &mut Column<'_>) {
            column.scroll(&Scroll {
                id: 7,
                along: [Along::Kept(self.offset, Self::OFFSET_CTRL), Along::Still],
                snap: Snap::Page,
                snap_align: SnapAlign::Start,
                snap_spring: self.spring,
                page: Some((self.page, Self::PAGE_CTRL)),
                page_count: Some(self.page_count),
                end_threshold: None,
                end_reached: None,
                pull_refresh: false,
                refresh: None,
                collapse_header: false,
                collapse_min: None,
            });
            column.open(&Style {
                width: Some(300.0),
                height: Some(200.0),
                scrolls: [true, false],
                ..Style::default()
            });
            column.open(&Style {
                width: Some(1200.0),
                height: Some(200.0),
                ..Style::default()
            });
            column.close();
            column.close();
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
        fn input(&mut self, input: Input<'_>) -> Option<std::ops::Range<u32>> {
            match input {
                #[allow(clippy::cast_possible_truncation)]
                Input::Slide {
                    control: Self::OFFSET_CTRL,
                    value,
                } => self.offset = value as f32,
                #[allow(clippy::cast_possible_truncation)]
                Input::Slide {
                    control: Self::PAGE_CTRL,
                    value,
                } => self.page = value.round() as i64,
                _ => {}
            }
            None
        }
    }

    #[test]
    fn paging_spring_settles_frame_by_frame_and_syncs_page() {
        let spring = MotionCurve {
            kind: MotionCurve::SPRING,
            params: [320.0, 26.0, 0.0],
        };
        let mut runtime = Runtime::new(
            PagingView {
                offset: 0.0,
                page: 0,
                page_count: 4,
                spring: Some(spring),
            },
            (300.0, 200.0),
        );
        // Initial frame seeds `page_last` to 0 at rest.
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(!runtime.scrolling.is_settling());

        // Move off a page boundary and confirm a spring glide starts.
        runtime.view.offset = 180.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.scrolling.is_settling());
        // Destination page leads the glide.
        assert_eq!(runtime.view.page, 1);
        // Spring starts at the current offset rather than jumping immediately.
        assert!((runtime.view.offset - 180.0).abs() < f32::EPSILON);

        // Advance the clock mid-glide and confirm an intermediate frame.
        runtime.set_now_ms(60);
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.view.offset > 180.0 && runtime.view.offset < 300.0);
        assert!(runtime.scrolling.is_settling());

        // Advance past settle time and confirm exact pin to page 1.
        runtime.set_now_ms(1200);
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!((runtime.view.offset - 300.0).abs() < f32::EPSILON);
        assert_eq!(runtime.view.page, 1);
        assert!(!runtime.scrolling.is_settling());
    }

    #[test]
    fn external_page_change_moves_offset_and_cancels_active_snap() {
        let mut runtime = Runtime::new(
            PagingView {
                offset: 0.0,
                page: 0,
                page_count: 4,
                spring: None,
            },
            (300.0, 200.0),
        );
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        runtime.view.offset = 180.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.scrolling.is_settling());

        // Simulate tapping dot 3 (`tap => page = 3`).
        runtime.view.page = 3;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!((runtime.view.offset - 900.0).abs() < f32::EPSILON);
        assert_eq!(runtime.view.page, 3);
        assert!(!runtime.scrolling.is_settling());
    }

    #[test]
    fn reduced_motion_snaps_immediately() {
        let mut runtime = Runtime::new(
            PagingView {
                offset: 0.0,
                page: 0,
                page_count: 4,
                spring: None,
            },
            (300.0, 200.0),
        );
        runtime.window.reduced_motion = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        runtime.view.offset = 180.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!((runtime.view.offset - 300.0).abs() < f32::EPSILON);
        assert_eq!(runtime.view.page, 1);
        assert!(!runtime.scrolling.is_settling());
    }

    struct EndsView {
        offset: f32,
        content_height: f32,
        end_fires: usize,
        refresh_fires: usize,
    }

    impl EndsView {
        const OFFSET_CTRL: usize = 0;
        const END_ACTION: usize = 0;
        const REFRESH_ACTION: usize = 1;
    }

    impl View for EndsView {
        fn draw(&self, column: &mut Column<'_>) {
            column.scroll(&Scroll {
                id: 9,
                along: [Along::Still, Along::Kept(self.offset, Self::OFFSET_CTRL)],
                end_threshold: Some(0.8),
                end_reached: Some(Self::END_ACTION),
                pull_refresh: true,
                refresh: Some(Self::REFRESH_ACTION),
                ..Scroll::default()
            });
            column.open(&Style {
                width: Some(300.0),
                height: Some(360.0),
                scrolls: [false, true],
                ..Style::default()
            });
            column.open(&Style {
                width: Some(300.0),
                height: Some(self.content_height),
                ..Style::default()
            });
            column.close();
            column.close();
        }

        fn activate(&mut self, action: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            match action {
                Self::END_ACTION => self.end_fires += 1,
                Self::REFRESH_ACTION => self.refresh_fires += 1,
                _ => {}
            }
            None
        }

        fn input(&mut self, input: Input<'_>) -> Option<std::ops::Range<u32>> {
            if let Input::Slide {
                control: Self::OFFSET_CTRL,
                value,
            } = input
            {
                #[allow(clippy::cast_possible_truncation)]
                {
                    self.offset = value as f32;
                }
            }
            None
        }
    }

    fn pointer_event(kind: EventKind, pos: (f32, f32)) -> InputEvent {
        InputEvent {
            kind,
            pos,
            button: (kind != EventKind::PointerMove).then_some(PointerButton::Left),
            ..Default::default()
        }
    }

    #[test]
    fn end_reached_fires_once_and_rearms_when_content_grows() {
        let mut runtime = Runtime::new(
            EndsView {
                offset: 0.0,
                content_height: 460.0,
                end_fires: 0,
                refresh_fires: 0,
            },
            (300.0, 360.0),
        );
        // 360 / 460 = 0.7826 < 0.8: does not fire at the top.
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert_eq!(runtime.view.end_fires, 0);

        // (20 + 360) / 460 = 0.826 >= 0.8: fires once.
        runtime.view.offset = 20.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert_eq!(runtime.view.end_fires, 1);

        // Stays debounced on subsequent ticks past the threshold.
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert_eq!(runtime.view.end_fires, 1);

        // Appending items drops the fraction below 0.8 and re-arms.
        runtime.view.content_height = 908.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert_eq!(runtime.view.end_fires, 1);

        // Reaching the new end fires again.
        runtime.view.offset = 500.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert_eq!(runtime.view.end_fires, 2);
    }

    #[test]
    fn pull_refresh_triggers_past_threshold_and_retracts() {
        let mut runtime = Runtime::new(
            EndsView {
                offset: 0.0,
                content_height: 600.0,
                end_fires: 0,
                refresh_fires: 0,
            },
            (300.0, 360.0),
        );
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);

        // Short pull below threshold does not fire refresh and retracts.
        runtime.evaluate_tick_inner(
            &mut RenderFrame::new(),
            &[
                pointer_event(EventKind::PointerDown, (150.0, 50.0)),
                pointer_event(EventKind::PointerMove, (150.0, 90.0)),
                pointer_event(EventKind::PointerUp, (150.0, 90.0)),
            ],
        );
        assert_eq!(runtime.view.refresh_fires, 0);
        runtime.set_now_ms(1200);
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.scrolling.pull_distance.is_empty());

        // Long pull past threshold fires refresh on release and retracts to rest.
        runtime.evaluate_tick_inner(
            &mut RenderFrame::new(),
            &[
                pointer_event(EventKind::PointerDown, (150.0, 50.0)),
                pointer_event(EventKind::PointerMove, (150.0, 190.0)),
            ],
        );
        assert!(
            runtime
                .scrolling
                .pull_distance
                .get(&9)
                .copied()
                .unwrap_or(0.0)
                > 0.0
        );
        runtime.evaluate_tick_inner(
            &mut RenderFrame::new(),
            &[pointer_event(EventKind::PointerUp, (150.0, 190.0))],
        );
        assert_eq!(runtime.view.refresh_fires, 1);
        assert!(runtime.scrolling.is_settling());

        runtime.set_now_ms(2400);
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.scrolling.pull_distance.is_empty());
        assert!(!runtime.scrolling.is_settling());
    }

    struct CollapsingHeaderView {
        offset: f32,
        collapse_header: bool,
        collapse_min: Option<f32>,
        header_height: f32,
        seen_fraction: std::cell::Cell<f32>,
    }

    impl CollapsingHeaderView {
        const SCROLL_ID: usize = 9;
        const OFFSET_CTRL: usize = 0;
        const HEADER_AREA_ID: usize = 10;
    }

    impl View for CollapsingHeaderView {
        fn draw(&self, column: &mut Column<'_>) {
            column.scroll(&Scroll {
                id: Self::SCROLL_ID,
                along: [Along::Still, Along::Kept(self.offset, Self::OFFSET_CTRL)],
                collapse_header: self.collapse_header,
                collapse_min: self.collapse_min,
                ..Scroll::default()
            });
            let frac = column.scroll_fraction(Self::SCROLL_ID);
            self.seen_fraction.set(frac);
            column.open(&Style {
                width: Some(344.0),
                height: Some(470.0),
                scrolls: [false, true],
                ..Style::default()
            });
            column.area(
                &Area {
                    id: Some(Self::HEADER_AREA_ID),
                    ..Area::default()
                },
                [(Event::Tap, 0)],
            );
            column.open(&Style {
                width: Some(344.0),
                height: Some(self.header_height),
                opacity: 1.0 - frac,
                ..Style::default()
            });
            column.close();
            column.open(&Style {
                width: Some(344.0),
                height: Some(900.0),
                ..Style::default()
            });
            column.close();
            column.close();
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }

        fn input(&mut self, input: Input<'_>) -> Option<std::ops::Range<u32>> {
            if let Input::Slide {
                control: Self::OFFSET_CTRL,
                value,
            } = input
            {
                #[allow(clippy::cast_possible_truncation)]
                {
                    self.offset = value as f32;
                }
            }
            None
        }
    }

    #[test]
    fn collapse_header_drives_scroll_fraction_and_pins_header() {
        let mut runtime = Runtime::new(
            CollapsingHeaderView {
                offset: 0.0,
                collapse_header: true,
                collapse_min: Some(70.0),
                header_height: 150.0,
                seen_fraction: std::cell::Cell::new(-1.0),
            },
            (344.0, 470.0),
        );
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!((runtime.view.seen_fraction.get() - 0.0).abs() < 1e-4);
        assert!(!runtime.scrolling.corrected);
        assert_eq!(runtime.items.len(), 1);
        assert!(
            (runtime.items[0]
                .drawn
                .apply_point([0.0, runtime.items[0].rect[1]])[1]
                - 0.0)
                .abs()
                < 1e-3
        );

        // Halfway through the 80px collapsible range (150 - 70).
        runtime.view.offset = 40.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.scrolling.corrected);

        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(!runtime.scrolling.corrected);
        assert!((runtime.view.seen_fraction.get() - 0.5).abs() < 1e-4);
        assert!(
            (runtime.items[0]
                .drawn
                .apply_point([0.0, runtime.items[0].rect[1]])[1]
                - 0.0)
                .abs()
                < 1e-3
        );

        // Scrolled past the header height: fraction clamps to 1.0 and header stays pinned.
        runtime.view.offset = 200.0;
        runtime.dirty = true;
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.scrolling.corrected);

        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(!runtime.scrolling.corrected);
        assert!((runtime.view.seen_fraction.get() - 1.0).abs() < 1e-4);
        assert_eq!(runtime.items.len(), 1);
        assert!(
            (runtime.items[0]
                .drawn
                .apply_point([0.0, runtime.items[0].rect[1]])[1]
                - 0.0)
                .abs()
                < 1e-3
        );
    }

    #[test]
    fn collapse_header_disabled_does_not_pin_or_drive_fraction() {
        let mut runtime = Runtime::new(
            CollapsingHeaderView {
                offset: 100.0,
                collapse_header: false,
                collapse_min: Some(70.0),
                header_height: 150.0,
                seen_fraction: std::cell::Cell::new(-1.0),
            },
            (344.0, 470.0),
        );
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(!runtime.scrolling.corrected);
        assert!((runtime.view.seen_fraction.get() - 0.0).abs() < 1e-4);
        assert_eq!(runtime.items.len(), 1);
        assert!(
            (runtime.items[0]
                .drawn
                .apply_point([0.0, runtime.items[0].rect[1]])[1]
                - (-100.0))
                .abs()
                < 1e-3
        );
    }

    #[test]
    fn collapse_header_default_min_is_56() {
        let mut runtime = Runtime::new(
            CollapsingHeaderView {
                offset: 25.0,
                collapse_header: true,
                collapse_min: None,
                header_height: 156.0,
                seen_fraction: std::cell::Cell::new(-1.0),
            },
            (344.0, 470.0),
        );
        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(runtime.scrolling.corrected);

        runtime.evaluate_tick_inner(&mut RenderFrame::new(), &[]);
        assert!(!runtime.scrolling.corrected);
        assert!((runtime.view.seen_fraction.get() - 0.25).abs() < 1e-4);
    }

    #[derive(Default)]
    struct LifecycleProbeLog {
        visibility: Vec<bool>,
        pressure: Vec<MemoryPressure>,
        lost: Vec<u64>,
    }

    #[derive(Default)]
    struct AotLifecycleProbe;

    static AOT_LIFECYCLE_LOG: std::sync::Mutex<Option<LifecycleProbeLog>> =
        std::sync::Mutex::new(None);

    fn with_lifecycle_log<R>(f: impl FnOnce(&mut LifecycleProbeLog) -> R) -> R {
        let mut guard = AOT_LIFECYCLE_LOG
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let log = guard.get_or_insert_with(LifecycleProbeLog::default);
        f(log)
    }

    impl byard_core::render::NativeProps for AotLifecycleProbe {}

    impl byard_core::render::NativeView for AotLifecycleProbe {
        fn render(
            &mut self,
            _layout: byard_core::render::Layout,
            _cx: &mut byard_core::render::RenderCtx<'_>,
        ) {
        }

        fn on_visibility(&mut self, visible: bool) {
            with_lifecycle_log(|log| log.visibility.push(visible));
        }

        fn on_memory_pressure(&mut self, level: MemoryPressure) {
            with_lifecycle_log(|log| log.pressure.push(level));
        }

        fn on_texture_lost(&mut self, key: byard_core::render::TextureKey) {
            with_lifecycle_log(|log| log.lost.push(key.raw()));
        }
    }

    impl byard_core::render::registry::NativeViewMeta for AotLifecycleProbe {
        const INFO: byard_core::render::registry::NativeViewInfo =
            byard_core::render::registry::NativeViewInfo {
                name: "AotLifecycleProbe",
                props: &[],
                events: &[],
                commands: &[],
            };

        fn create() -> Box<dyn byard_core::render::NativeView> {
            Box::new(Self)
        }
    }

    struct HiddenLifecycleView {
        ticks: u64,
        pressures: Vec<MemoryPressure>,
    }

    impl View for HiddenLifecycleView {
        fn draw(&self, column: &mut Column<'_>) {
            column.text(format_args!("ticks={}", self.ticks), &Style::default());
            column.native_view(7, "AotLifecycleProbe", None, Vec::new(), &Style::default());
        }

        fn animates(&self) -> bool {
            true
        }

        fn next_wake(&self) -> Option<u64> {
            (self.ticks == 0).then_some(1000)
        }

        fn advance(&mut self, now_ms: u64) -> Option<Update> {
            if self.ticks == 0 && now_ms >= 1000 {
                self.ticks = 1;
                return Some(Update {
                    changed: true,
                    overflow: None,
                });
            }
            None
        }

        fn memory_pressure(&mut self, level: MemoryPressure) -> Option<Update> {
            self.pressures.push(level);
            Some(Update {
                changed: true,
                overflow: None,
            })
        }

        fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
            None
        }
    }

    #[test]
    fn hidden_runtime_pauses_painting_keeps_timers_and_notifies_native_views() {
        byard_core::render::registry::register::<AotLifecycleProbe>();
        with_lifecycle_log(|log| {
            log.visibility.clear();
            log.pressure.clear();
            log.lost.clear();
        });

        let mut runtime = Runtime::new(
            HiddenLifecycleView {
                ticks: 0,
                pressures: Vec::new(),
            },
            (200.0, 100.0),
        );
        runtime.set_now_ms(0);

        let mut frame = RenderFrame::new();
        runtime.evaluate_tick(&mut frame, &[], &[]);
        assert_eq!(frame.texts().len(), 1);
        assert_eq!(frame.texts()[0].text, "ticks=0");
        assert!(runtime.wants_another_frame());
        let Some(probe_id) = runtime.scene.native.id_for(7) else {
            panic!("native probe should be mounted");
        };

        let hide = InputEvent {
            kind: EventKind::SurfaceVisibility,
            payload: Some(InputPayload::Bool(false)),
            ..Default::default()
        };
        let mut hidden_frame = RenderFrame::new();
        runtime.evaluate_tick(&mut hidden_frame, &[hide], &[]);
        assert!(runtime.is_surface_hidden());
        assert!(!runtime.wants_another_frame());
        assert!(runtime.at_rest().is_some());
        assert!(hidden_frame.texts().is_empty());
        assert!(hidden_frame.instances().is_empty());

        // Wall-clock timer fires while hidden without requesting repaint.
        assert!(runtime.set_now_ms(1000));
        assert_eq!(runtime.view.ticks, 1);
        assert!(!runtime.wants_another_frame());
        let mut still_hidden = RenderFrame::new();
        runtime.evaluate_tick(&mut still_hidden, &[], &[]);
        assert!(still_hidden.texts().is_empty());

        let pressure = InputEvent {
            kind: EventKind::MemoryPressure,
            payload: Some(InputPayload::MemoryPressure(MemoryPressure::Critical)),
            ..Default::default()
        };
        let mut after_pressure = RenderFrame::new();
        runtime.evaluate_tick(&mut after_pressure, &[pressure], &[]);
        assert!(after_pressure.texts().is_empty());
        assert_eq!(runtime.view.pressures, vec![MemoryPressure::Critical]);

        let lost_key = byard_core::render::TextureKey::new(42);
        runtime.on_texture_lost(&[byard_core::render::TextureLost {
            view: probe_id,
            key: lost_key,
        }]);

        let reveal = InputEvent {
            kind: EventKind::SurfaceVisibility,
            payload: Some(InputPayload::Bool(true)),
            ..Default::default()
        };
        let mut revealed = RenderFrame::new();
        runtime.evaluate_tick(&mut revealed, &[reveal], &[]);
        assert!(!runtime.is_surface_hidden());
        assert_eq!(revealed.texts().len(), 1);
        assert_eq!(revealed.texts()[0].text, "ticks=1");

        with_lifecycle_log(|log| {
            assert_eq!(log.visibility, vec![false, true]);
            assert_eq!(log.pressure, vec![MemoryPressure::Critical]);
            assert_eq!(log.lost, vec![42]);
        });
    }

    #[test]
    fn empty_first_group_runtime_comes_to_rest() {
        struct Two(usize);
        impl View for Two {
            fn draw(&self, column: &mut Column<'_>) {
                column.scroll(&Scroll {
                    id: 9,
                    along: [Along::Still, Along::Own],
                    ..Scroll::default()
                });
                column.open(&Style {
                    width: Some(200.0),
                    height: Some(200.0),
                    scrolls: [false, true],
                    ..Style::default()
                });
                column.open(&Style::default());
                for n in [self.0, 100] {
                    let mut shown = 0..n;
                    column.rows(Some(30.0), Some(200.0), &mut shown);
                    for _ in shown {
                        column.open(&Style {
                            width: Some(200.0),
                            height: Some(50.0),
                            ..Style::default()
                        });
                        column.close();
                    }
                    column.end_rows();
                }
                column.close();
                column.close();
            }
            fn activate(&mut self, _: usize, _: &Details<'_>) -> Option<std::ops::Range<u32>> {
                None
            }
        }

        for first in [0, 3] {
            let mut rt = Runtime::new(Two(first), (200.0, 200.0));
            let mut busy_late = 0;
            for k in 0..30 {
                rt.set_now_ms(k * 16);
                let mut frame = RenderFrame::new();
                rt.evaluate_tick(&mut frame, &[], &[]);
                if k >= 5 && rt.at_rest().is_none() {
                    busy_late += 1;
                }
            }
            assert_eq!(
                busy_late, 0,
                "first group {first} rows must settle ({busy_late}/25 late busy ticks)"
            );
        }
    }
}
