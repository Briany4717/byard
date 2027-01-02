//! [`NativeView`], the trait a package's custom-drawn widget implements
//! (RFC-0039 §"The `NativeView` trait").
//!
//! # Four responsibilities, and not one subsystem more
//!
//! Layout, draw, events, mount and unmount. Each maps onto machinery the
//! engine already runs for its own intrinsics: `measure` is called where an
//! intrinsic's measurement is called, `render` where an intrinsic's lowering
//! fills a pool, `on_event` under the same hit-testing and z-layer rules
//! (RFC-0003, RFC-0017). Nothing here is a new subsystem, which is why a
//! native view can be as fast as an intrinsic rather than merely close.
//!
//! Async is deliberately not a fifth responsibility. A native view does no
//! I/O: it calls a controller (RFC-0028) and the result comes back through
//! [`NativeView::on_result`] on the logic thread, so no graphics state ever
//! goes near another thread.
//!
//! Commands (RFC-0070 §4) are the other direction of the same boundary: a
//! method the language calls on the element by name, run between frames on
//! the logic thread where the view is idle and owned. A command that needs
//! another thread uses the view's own async path, a controller call or a
//! [`Wake`], and returns.
//!
//! # Where a view's state lives
//!
//! In the view. The engine owns the boxed view for exactly as long as the
//! element that declared it is mounted, and drops it in the same linear pass
//! that releases the rest of that element. There is no separate
//! lifetime for extension state, and no way to ask for one: a view that seems
//! to need a resource outliving its own mount is describing a cache the app
//! should own, not a gap in this trait.

use super::ctx::RenderCtx;
use crate::Wake;
use crate::access::{AccessAction, NativeAccessible};
use crate::bridge::HostValue;

/// What layout knows about a view's box, and what the view answers with.
///
/// The same type in both directions on purpose. As an input, `Some` is a
/// constraint layout has already decided and `None` an axis still free. As an
/// output, `Some` is the size the view wants and `None` means "whatever the
/// constraint turns out to be", which is what filling means.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measure {
    /// Logical pixels across, or `None` for unconstrained/fill.
    pub width: Option<f32>,
    /// Logical pixels down, or `None` for unconstrained/fill.
    pub height: Option<f32>,
}

impl Measure {
    /// A view that wants exactly this size on both axes.
    #[must_use]
    pub const fn exact(width: f32, height: f32) -> Self {
        Self {
            width: Some(width),
            height: Some(height),
        }
    }

    /// A view that takes whatever it is given on both axes.
    #[must_use]
    pub const fn fill() -> Self {
        Self {
            width: None,
            height: None,
        }
    }

    /// The constraints, unchanged: the answer of a view that is happy with
    /// what layout already decided.
    #[must_use]
    pub const fn keep(self) -> Self {
        self
    }

    /// This measurement with any free axis resolved to `fallback`.
    ///
    /// What the engine calls to turn an answer into a leaf size, so a view
    /// that filled and a view that was exact reach layout as the same kind of
    /// value.
    #[must_use]
    pub fn or(self, fallback: (f32, f32)) -> (f32, f32) {
        (
            self.width.unwrap_or(fallback.0),
            self.height.unwrap_or(fallback.1),
        )
    }
}

/// The box layout gave a view, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Layout {
    /// `[x, y, width, height]` in the frame's logical-pixel space, which is
    /// the space every other primitive is in. The encoder scales to physical
    /// pixels once, for everything, so a view never multiplies by a DPI
    /// factor and never has to know one.
    pub rect: [f32; 4],
}

impl Layout {
    /// A layout box at `[x, y, w, h]`.
    #[must_use]
    pub const fn new(rect: [f32; 4]) -> Self {
        Self { rect }
    }

    /// Whether `point` (logical pixels, absolute) is inside this box.
    #[must_use]
    pub fn contains(&self, point: (f32, f32)) -> bool {
        let [x, y, w, h] = self.rect;
        point.0 >= x && point.0 < x + w && point.1 >= y && point.1 < y + h
    }

    /// `point` relative to this box's top-left corner.
    #[must_use]
    pub const fn local(&self, point: (f32, f32)) -> (f32, f32) {
        (point.0 - self.rect[0], point.1 - self.rect[1])
    }

    /// Width in logical pixels.
    #[must_use]
    pub const fn width(&self) -> f32 {
        self.rect[2]
    }

    /// Height in logical pixels.
    #[must_use]
    pub const fn height(&self) -> f32 {
        self.rect[3]
    }
}

/// An input event routed to a view (RFC-0003).
///
/// A narrowed form of the engine's own event, carrying what a leaf widget can
/// act on and nothing it cannot: the position is already in the view's local
/// space, so a view never subtracts its own origin and can never forget to.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// What happened.
    pub kind: crate::platform::EventKind,
    /// Cursor position relative to the view's top-left corner, in logical
    /// pixels.
    pub local: (f32, f32),
    /// Incremental delta, for a scroll or a move.
    pub delta: (f32, f32),
    /// The event's payload, for keys and text.
    pub payload: Option<crate::platform::InputPayload>,
    /// The modifier keys held when the event happened (RFC-0069 §10c).
    pub modifiers: crate::platform::KeyModifiers,
    /// The pointer button a press or release is about, or the one held during
    /// a move.
    pub button: Option<crate::platform::PointerButton>,
    /// Which pointer the event came from.
    pub pointer: crate::platform::PointerId,
    /// Consecutive presses of the same gesture: 1 for a press, 2 for a double
    /// click, and so on.
    pub clicks: u8,
    /// Where a wheel or gesture is in its life (RFC-0073 §3), from
    /// [`InputEvent::gesture`](crate::platform::InputEvent::gesture).
    pub phase: crate::platform::GesturePhase,
    /// Whether a wheel's delta is in pixels rather than wheel lines.
    pub precise: bool,
    /// The physical key, for a key event.
    pub physical: crate::platform::PhysicalKey,
    /// Whether a key event is the platform repeating a held key.
    pub repeat: bool,
}

/// Whether a view consumed an event, or whether it should keep routing
/// (RFC-0003).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handled {
    /// The view acted on it; routing stops here.
    Yes,
    /// The view did not; the event carries on to whatever is behind.
    No,
}

impl Handled {
    /// Whether this is [`Handled::Yes`].
    #[must_use]
    pub fn is_handled(self) -> bool {
        self == Self::Yes
    }
}

/// Context passed to [`NativeView::on_event`] so a native view can request
/// host-level state changes while handling an event (RFC-0073 §4).
#[derive(Debug, Default)]
pub struct EventCtx {
    cursor: Option<crate::platform::CursorIcon>,
    raised: Vec<Raised>,
    captured: bool,
}

/// An event a view raised for its element to handle, `title(t) => …`.
#[derive(Clone, Debug, PartialEq)]
pub struct Raised {
    /// Its name, one the view declared with `#[event]`.
    pub event: &'static str,
    /// What its handler is given.
    pub value: HostValue,
}

impl EventCtx {
    /// Creates an empty event context.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cursor: None,
            raised: Vec::new(),
            captured: false,
        }
    }

    /// Tells the element that `event`, one of its `#[event]`s, happened, with
    /// `value`. Its handler runs once the next frame is drawn.
    pub fn raise(&mut self, event: &'static str, value: HostValue) {
        self.raised.push(Raised { event, value });
    }

    /// Takes what the view raised, in order.
    #[must_use]
    pub fn take_raised(&mut self) -> Vec<Raised> {
        std::mem::take(&mut self.raised)
    }

    /// Keeps the pointer that was pressed for this view until it is let go:
    /// its moves and its release come here wherever it is, over another
    /// element or out of the window, and nowhere else. `local` is measured
    /// from the view's corner as always, so it can be under zero or over the
    /// view's size.
    ///
    /// Asked for from a `PointerDown`, it is what a drag that may leave the
    /// view needs. Without it the events go to whatever is under the pointer.
    pub fn capture_pointer(&mut self) {
        self.captured = true;
    }

    /// Whether the view asked for the pointer during `on_event`.
    #[must_use]
    pub const fn is_pointer_captured(&self) -> bool {
        self.captured
    }

    /// Requests the pointer cursor shape while the pointer is over this view
    /// (RFC-0073 §4).
    pub fn set_cursor(&mut self, icon: crate::platform::CursorIcon) {
        self.cursor = Some(icon);
    }

    /// Returns the cursor requested during `on_event`, if any.
    #[must_use]
    pub const fn cursor(&self) -> Option<crate::platform::CursorIcon> {
        self.cursor
    }
}

/// The identity of one outstanding controller request a view made.
///
/// A view chooses the key, so it can key by tile coordinate, by row, by
/// anything it will recognise when the answer arrives (RFC-0039 §"Async
/// across the boundary"). The engine only carries it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestKey(pub u64);

/// How a view receives the props its element declared (RFC-0039).
///
/// A trait of its own, and a supertrait of [`NativeView`], because this is the
/// half `#[byard::native_view]` writes and the rest is the half the author
/// writes. Splitting them means the generated code never has to reach into a
/// hand-written `impl` block, which Rust would not allow anyway, and a view
/// with no props says so in one empty line:
///
/// ```
/// # use byard_core::render::{Layout, NativeProps, NativeView, RenderCtx};
/// struct Divider;
/// impl NativeProps for Divider {}
/// impl NativeView for Divider {
///     fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
/// }
/// ```
pub trait NativeProps {
    /// Receives one declared prop, re-evaluated this frame.
    ///
    /// Called before [`NativeView::render`], once per prop the element
    /// actually wrote, with the value the expression evaluated to *this tick*.
    /// That is what makes a native view's props reactive and animatable with
    /// no plumbing of its own: they arrive through the same evaluation the
    /// language runs for an intrinsic's, and the view never learns whether the
    /// number behind one was a literal, a signal, or a running animation.
    fn set_prop(&mut self, name: &str, value: &HostValue) {
        let _ = (name, value);
    }

    /// Whether this view can take keyboard focus (RFC-0069 §10c).
    ///
    /// The interpreter registers a focusable native view in the surface's Tab
    /// order and on a press, exactly as it does a built-in control, and the
    /// view then receives `KeyDown`, `KeyUp`, `TextInput` and the
    /// `Composition*` events through [`NativeView::on_event`]. Defaults to
    /// `false`; `#[byard::native_view]` generates it from a `bool` prop named
    /// `focusable` when the view declares one, and a view with no such prop
    /// overrides this in its `impl NativeProps`.
    fn focusable(&self) -> bool {
        false
    }

    /// Whether this view takes the keys no element has the focus for.
    ///
    /// They come as they do to a focused view, and what it does not handle
    /// goes on to the program's shortcuts. It is for a view that is the
    /// keyboard's place while nothing else is, as a game's or another
    /// program's window. Of several, the one drawn last has them.
    fn takes_loose_keys(&self) -> bool {
        false
    }
}

/// The context handed to [`NativeView::attach`] once after mount on the
/// logic thread (RFC-0070 §3).
pub struct AttachCtx<'a> {
    wake: &'a Wake,
    shared: Option<&'a super::Shared>,
    clipboard: Option<&'a crate::clipboard::SharedClipboard>,
    pool: Option<&'a crate::task::Handle>,
}

impl<'a> AttachCtx<'a> {
    /// Creates an attach context carrying `wake`, with nothing shared.
    #[must_use]
    pub const fn new(wake: &'a Wake) -> Self {
        Self {
            wake,
            shared: None,
            clipboard: None,
            pool: None,
        }
    }

    /// Creates an attach context carrying `wake` and the values the app
    /// shares with its native views (RFC-0077 §7).
    #[must_use]
    pub const fn with_shared(wake: &'a Wake, shared: &'a super::Shared) -> Self {
        Self {
            shared: Some(shared),
            ..Self::new(wake)
        }
    }

    /// This context with the host's `clipboard` and, in a program that runs,
    /// the `pool` its controllers run on.
    #[must_use]
    pub const fn on(
        mut self,
        clipboard: &'a crate::clipboard::SharedClipboard,
        pool: Option<&'a crate::task::Handle>,
    ) -> Self {
        self.clipboard = Some(clipboard);
        self.pool = pool;
        self
    }

    /// The clipboard, for a view with keys of its own to copy and paste with.
    /// With no host there is one of the view's own.
    #[must_use]
    pub fn clipboard(&self) -> crate::clipboard::SharedClipboard {
        use crate::clipboard::SharedClipboard;

        match self.clipboard {
            Some(clipboard) => SharedClipboard::clone(clipboard),
            None => SharedClipboard::default(),
        }
    }

    /// The pool controllers run on, for a view that waits for something a
    /// controller does not give: a task there, and a [`Wake`] when it has news,
    /// and not a thread of its own. `None` where nothing runs, as in a check.
    #[must_use]
    pub const fn pool(&self) -> Option<&crate::task::Handle> {
        self.pool
    }

    /// Returns a [`Wake`] handle that asks for a frame, or for this native
    /// view to render again, from any thread.
    #[must_use]
    pub fn wake(&self) -> Wake {
        self.wake.clone()
    }

    /// The value of type `T` the app shared with its native views, if it
    /// shared one (`App::share`).
    #[must_use]
    pub fn shared<T: std::any::Any + Send + Sync>(&self) -> Option<std::sync::Arc<T>> {
        self.shared?.get::<T>()
    }
}

/// A package-authored widget that lays out, draws, and handles events like an
/// intrinsic (RFC-0039).
///
/// Every method has a default except [`render`](NativeView::render), because
/// drawing is the one thing a view exists to do and the rest are things it may
/// have an opinion about.
pub trait NativeView: NativeProps + 'static {
    /// The view's own size, given what layout has already decided.
    ///
    /// Called where an intrinsic's measurement is called, in the same layout
    /// pass, so a native view participates in flex and grid exactly as any
    /// other leaf does. The default fills its constraints, which is what a
    /// chart or a map wants.
    fn measure(&self, known: Measure) -> Measure {
        known.keep()
    }

    /// Draws the view into the frame, given the box layout resolved for it.
    ///
    /// The only required method. Everything emitted here reaches the GPU by
    /// the same path a core intrinsic's instances do.
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>);

    /// Draws more, over what [`render`](Self::render) did and with all that an
    /// app draws with: for a view that shows the drawing of another program
    /// (RFC-0097). `id` is the view's own, which its textures are kept under.
    ///
    /// What is pushed has to stay in `layout`, and what is opened, closed.
    #[cfg(feature = "scene")]
    fn draw_over(
        &mut self,
        id: super::NativeViewId,
        layout: Layout,
        frame: &mut crate::frame::RenderFrame,
    ) {
        let _ = (id, layout, frame);
    }

    /// Handles one routed input event.
    ///
    /// The default declines everything, so a purely visual view is not
    /// obliged to say so. Declining routes the event on to whatever is behind
    /// the view, exactly as an intrinsic without a listener does.
    ///
    /// Pointer events arrive by position, and a `PointerExit` when the pointer
    /// goes where the view is not offered it. Key, text and input-method events
    /// arrive only while the view has focus, which is what
    /// [`NativeProps::focusable`] makes possible (RFC-0069 §10c), or while
    /// nothing has it and the view [takes loose
    /// keys](NativeProps::takes_loose_keys). A key with no name, a modifier by
    /// itself or a dead key, has its [`physical`](Event::physical) and no
    /// payload. `WindowFocus` comes the same way, so a view can let go of the
    /// keys it was told are down.
    fn on_event(&mut self, event: &Event, layout: Layout, cx: &mut EventCtx) -> Handled {
        let _ = (event, layout, cx);
        Handled::No
    }

    /// Called once when the element that declares this view is mounted.
    fn on_mount(&mut self) {}

    /// Called once after mount on the logic thread, giving the view a
    /// [`Wake`] handle to ask for frames from another thread (RFC-0070 §3).
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        let _ = cx;
    }

    /// Called once when that element is unmounted, before the view is
    /// dropped.
    ///
    /// For symmetry and for a view that wants to notice; it is **not** where
    /// memory is released. The view is dropped either way, in the single
    /// linear pass that releases the element around it, and a view that
    /// forgets to implement this leaks nothing.
    fn on_unmount(&mut self) {}

    /// The engine evicted the persistent texture `key` this view owned, under
    /// memory pressure (RFC-0069 §10a, RFC-0072 section 4).
    ///
    /// The handle the view kept is stale from here: a later
    /// [`RenderCtx::texture`] with the same key and description makes a new
    /// one, and the view uploads again when it next has the pixels. The
    /// default ignores it, which is right for a view that re-asks every frame
    /// and wrong for one that keeps a handle and never checks, so a view that
    /// keeps one should implement this.
    ///
    /// [`RenderCtx::texture`]: super::RenderCtx::texture
    fn on_texture_lost(&mut self, key: super::TextureKey) {
        let _ = key;
    }

    /// Delivers the result of a controller request this view issued.
    ///
    /// On the logic thread, keyed by whatever the view asked with. A view that
    /// has already forgotten the key ignores it; a view that unmounted before
    /// the answer arrived never sees it at all, because the engine drops a
    /// result whose owner is gone rather than looking for somewhere to put it.
    fn on_result(&mut self, key: RequestKey, value: &HostValue) {
        let _ = (key, value);
    }

    /// What this view says about itself to a screen reader, or `None` for
    /// nothing of its own (RFC-0069 §8).
    ///
    /// Asked only while an assistive technology is listening, so a program
    /// with none never runs it. The engine already describes the element: its
    /// `a11y_label` when written, the role declared on the view or with
    /// `a11y_role`, and the actions its handlers allow. What this returns adds
    /// to that: its role and name where the element wrote neither, its value
    /// and state, and children with their rectangles, for a chart's bars or a
    /// map's pins.
    fn accessibility(&self, layout: Layout) -> Option<NativeAccessible> {
        let _ = layout;
        None
    }

    /// An assistive technology asked this view to act (RFC-0069 §8), for the
    /// node it described with [`accessibility`](Self::accessibility).
    ///
    /// Runs on the logic thread, in the same tick order as a tap. The action
    /// is the reader's whole request: a press, a focus, a value it set, an
    /// increment, or a scroll into view.
    fn on_access_action(&mut self, action: AccessAction) {
        let _ = action;
    }

    /// Called when the surface holding this view becomes hidden (`false`) or
    /// visible again (`true`) (RFC-0072 §3).
    ///
    /// A view that drives a background producer or holds a rebuildable cache
    /// can pause or trim while unseen. The default does nothing.
    fn on_visibility(&mut self, visible: bool) {
        let _ = visible;
    }

    /// The commands this view exposes to `byld` (RFC-0070 §4), empty for a
    /// view that has none.
    ///
    /// `#[byard::commands]` on the `impl NativeView` block writes this from
    /// the methods marked `#[command]`, and the catalog the compiler checks a
    /// call against is read from here when the view is registered.
    #[must_use]
    fn commands() -> &'static [super::registry::NativeCommand]
    where
        Self: Sized,
    {
        &[]
    }

    /// Runs one command on this view, returning its answer or the error the
    /// call's `err` arm reads.
    ///
    /// Called on the logic thread between frames, never inside
    /// [`render`](NativeView::render), so `&mut self` is the only borrow and
    /// no lock is needed. The default refuses every name; a view with commands
    /// gets the dispatch from `#[byard::commands]`.
    fn invoke_command(&mut self, name: &str, args: Vec<HostValue>) -> Result<HostValue, HostValue> {
        let _ = args;
        Err(HostValue::Record(vec![
            (
                "kind".to_string(),
                HostValue::Str("unknown_command".to_string()),
            ),
            (
                "message".to_string(),
                HostValue::Str(format!("`{name}` is not a command of this view")),
            ),
        ]))
    }

    /// Called when the system reports memory pressure (`moderate` or
    /// `critical`), after the engine's own caches, mounted `on memory_pressure`
    /// view blocks, and `App::on_memory_pressure` have run (RFC-0072 §4).
    ///
    /// A view that holds rebuildable tiles or decoded buffers can drop what is
    /// off-screen or non-essential here. The default does nothing.
    fn on_memory_pressure(&mut self, level: crate::MemoryPressure) {
        let _ = level;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::EventKind;
    use crate::render::NativeViewId;
    use crate::render::batch::NativeBatches;

    struct Quad {
        colour: [f32; 4],
        taps: u32,
        mounted: bool,
    }

    impl NativeProps for Quad {}

    impl NativeView for Quad {
        fn measure(&self, known: Measure) -> Measure {
            known.keep()
        }

        fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
            let handle = cx.pipeline::<crate::encoder::SolidBoxPipeline>();
            cx.emit(
                handle,
                &[crate::frame::BoxInstance {
                    rect: layout.rect,
                    color: self.colour,
                    radii: [0.0; 4],
                    transform: crate::frame::Transform::IDENTITY,
                    smooth: 0.0,
                }],
            );
        }

        fn on_event(&mut self, event: &Event, layout: Layout, _cx: &mut EventCtx) -> Handled {
            if event.kind == EventKind::Tap
                && layout.contains((
                    layout.rect[0] + event.local.0,
                    layout.rect[1] + event.local.1,
                ))
            {
                self.taps += 1;
                Handled::Yes
            } else {
                Handled::No
            }
        }

        fn on_mount(&mut self) {
            self.mounted = true;
        }

        fn on_unmount(&mut self) {
            self.mounted = false;
        }
    }

    fn quad() -> Quad {
        Quad {
            colour: [0.0, 1.0, 0.0, 1.0],
            taps: 0,
            mounted: false,
        }
    }

    #[test]
    #[allow(
        clippy::float_cmp,
        reason = "exact geometry: these are the numbers that were written, not a computation"
    )]
    fn a_view_fills_the_rect_it_was_laid_out_in() {
        let mut view = quad();
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let mut cx = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.25,
            NativeViewId::new(0),
        );
        let layout = Layout::new([10.0, 20.0, 100.0, 50.0]);
        view.render(layout, &mut cx);

        let batch = &pool.batches()[0];
        let instances: &[crate::frame::BoxInstance] = bytemuck::cast_slice(&batch.bytes);
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].rect, [10.0, 20.0, 100.0, 50.0]);
    }

    #[test]
    fn a_measurement_that_fills_takes_the_constraint_it_was_given() {
        let view = quad();
        let known = Measure {
            width: Some(320.0),
            height: Some(120.0),
        };
        assert_eq!(view.measure(known), known);
        assert_eq!(Measure::fill().or((320.0, 120.0)), (320.0, 120.0));
        assert_eq!(Measure::exact(40.0, 40.0).or((320.0, 120.0)), (40.0, 40.0));
    }

    #[test]
    fn a_hit_is_handled_and_a_miss_routes_on() {
        let mut view = quad();
        let layout = Layout::new([0.0, 0.0, 50.0, 50.0]);
        let hit = Event {
            kind: EventKind::Tap,
            local: (25.0, 25.0),
            delta: (0.0, 0.0),
            payload: None,
            modifiers: crate::platform::KeyModifiers::default(),
            button: None,
            pointer: crate::platform::PointerId::MOUSE,
            clicks: 0,
            phase: crate::platform::GesturePhase::Changed,
            precise: false,
            physical: crate::platform::PhysicalKey::Unidentified,
            repeat: false,
        };
        let mut cx = EventCtx::new();
        assert_eq!(view.on_event(&hit, layout, &mut cx), Handled::Yes);
        assert_eq!(view.taps, 1);

        let miss = Event {
            local: (75.0, 25.0),
            ..hit
        };
        assert_eq!(
            view.on_event(&miss, layout, &mut cx),
            Handled::No,
            "a miss must route on, or everything behind a view becomes dead"
        );
        assert_eq!(view.taps, 1);
    }

    #[test]
    fn an_event_carries_the_gesture_fields_and_none_of_them_allocates() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<crate::platform::KeyModifiers>();
        assert_copy::<Option<crate::platform::PointerButton>>();
        assert_copy::<crate::platform::PointerId>();
        assert_copy::<u8>();
        assert_copy::<crate::platform::GesturePhase>();
        assert_copy::<bool>();
        assert_copy::<crate::platform::PhysicalKey>();

        let event = Event {
            kind: EventKind::Wheel,
            local: (1.0, 2.0),
            delta: (3.0, 4.0),
            payload: None,
            modifiers: crate::platform::KeyModifiers {
                shift: true,
                ..Default::default()
            },
            button: Some(crate::platform::PointerButton::Middle),
            pointer: crate::platform::PointerId(7),
            clicks: 2,
            phase: crate::platform::GesturePhase::Momentum,
            precise: true,
            physical: crate::platform::PhysicalKey::Named("KeyA"),
            repeat: true,
        };
        assert!(event.modifiers.shift);
        assert_eq!(event.button, Some(crate::platform::PointerButton::Middle));
        assert_eq!(event.pointer, crate::platform::PointerId(7));
        assert_eq!(event.clicks, 2);
        assert_eq!(event.phase, crate::platform::GesturePhase::Momentum);
        assert!(event.precise);
        assert_eq!(event.physical, crate::platform::PhysicalKey::Named("KeyA"));
        assert!(event.repeat);
    }

    #[test]
    fn mount_and_unmount_bracket_a_views_life() {
        let mut view = quad();
        assert!(!view.mounted);
        view.on_mount();
        assert!(view.mounted);
        view.on_unmount();
        assert!(!view.mounted);
    }

    #[test]
    fn the_default_methods_are_the_ones_a_drawing_only_view_wants() {
        struct JustDraws;
        impl NativeProps for JustDraws {}
        impl NativeView for JustDraws {
            fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
        }
        let mut view = JustDraws;
        let layout = Layout::new([0.0, 0.0, 10.0, 10.0]);
        let mut cx = EventCtx::new();
        assert_eq!(
            view.on_event(
                &Event {
                    kind: EventKind::Tap,
                    local: (1.0, 1.0),
                    delta: (0.0, 0.0),
                    payload: None,
                    modifiers: crate::platform::KeyModifiers::default(),
                    button: None,
                    pointer: crate::platform::PointerId::MOUSE,
                    clicks: 0,
                    phase: crate::platform::GesturePhase::Changed,
                    precise: false,
                    physical: crate::platform::PhysicalKey::Unidentified,
                    repeat: false,
                },
                layout,
                &mut cx
            ),
            Handled::No
        );
        assert_eq!(cx.cursor(), None);
        assert_eq!(
            view.measure(Measure::exact(4.0, 4.0)),
            Measure::exact(4.0, 4.0)
        );
        view.on_result(RequestKey(7), &HostValue::Unit);
    }
}
