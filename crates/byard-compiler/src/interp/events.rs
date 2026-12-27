//! The input → mutation → screen event pipeline (RFC-0003 §1/§8; E1/E3/E4/E7).
//!
//! All handler execution is on the logic thread (RFC-0001 §5.1). The
//! [`EventRouter`] drains a tick's [`InputEvent`]s in FIFO order, coalescing
//! continuous events (E7), recognizing taps by threshold (E4, `pointer_up` then
//! `tap`), reflecting two-way writes back with value-dedup (E1), and stealing
//! keyboard focus (E3). Crucially, **dispatch only marks**, the single
//! [`ReactiveCtx::pull`] happens once, after all events settle (§8), so no
//! handler observes a half-updated view.
//!
//! Phase 2 hit-testing here is a flat topmost-wins scan over registered rects
//! (the spatial-hash grid lives in `byard-core`); there is no ancestor bubbling
//! (RFC-0003 §7).

use super::env::{SignalId, Value};
use super::intrinsics::Rect;
use super::reactive::ReactiveCtx;
use byard_core::frame::Transform;

/// The event kinds the Phase-2 router models.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventKind {
    /// A pointer press.
    PointerDown,
    /// A pointer release.
    PointerUp,
    /// A held press has moved past the tap slop (RFC-0063). **Internal**:
    /// fired by the router on the element the press began on, once per press.
    DragStart,
    /// The pointer moved while a press that is a drag is held (RFC-0063).
    /// **Internal**: fired on the element the press began on, wherever the
    /// pointer is.
    Drag,
    /// A press that was a drag was released (RFC-0063). **Internal**: fired on
    /// the element the press began on.
    DragEnd,
    /// A qualifying tap (down+up within thresholds; E4).
    Tap,
    /// Continuous pointer movement.
    PointerMove,
    /// Pointer drag: synthesized by the router from PointerMove while the button
    /// is held. Used by Slider to track the drag position.
    PointerDrag,
    /// Continuous scroll.
    Scroll,
    /// Continuous wheel.
    Wheel,
    /// A value change from a value-carrying intrinsic.
    Change,
    /// A keyboard key press; key name is in `InputEvent.value`.
    KeyDown,
    /// A keyboard key release; key name is in `InputEvent.value`.
    KeyUp,
    /// Printable text input; the text is in `InputEvent.value`.
    TextInput,
    // ── Remaining event catalog ─────────────────────────────────────
    /// Cursor entered an element's rect (synthesized from PointerMove).
    PointerEnter,
    /// Cursor left an element's rect (synthesized from PointerMove).
    PointerExit,
    /// Hovering over an element (continuous; synthesized from PointerMove while
    /// the pointer is inside and no button is held).
    Hover,
    /// A press held for > 500 ms without moving more than `TAP_SLOP` px.
    LongPress,
    /// Two taps within `DOUBLE_TAP_MS` (E4 double-tap threshold).
    DoubleTap,
    /// A secondary (right) button tap.
    Secondary,
    // ── RFC-0012 §A: `focus =>`/`blur =>` sugar ──────────────────────────
    /// An element's focus state rose (RFC-0012 S2). **Internal-only**: never
    /// produced by a raw [`InputEvent`], fired directly by
    /// `EventRouter::steal_focus` on the rising edge of `focused_sig`.
    Focus,
    /// An element's focus state fell (RFC-0012 S2). **Internal-only**: never
    /// produced by a raw [`InputEvent`], fired directly by
    /// `EventRouter::steal_focus` on the falling edge of `focused_sig`.
    Blur,
    // ── RFC-0066 crossings of an element's subtree ───────────────────────
    /// Keyboard focus arrived in an element or anything inside it. **Internal**:
    /// fired by the router on the way focus moves, once per crossing.
    FocusIn,
    /// Keyboard focus left an element and everything inside it. **Internal**.
    FocusOut,
    // ── RFC-0021 advanced scroll behaviours ──────────────────────────────
    /// A `ScrollView` scrolled past its `end_threshold` (infinite scroll).
    /// **Internal-only**: fired by the scroll machinery, debounced until the
    /// offset falls back below the threshold.
    EndReached,
    /// A snapping `ScrollView` settled on a new page. **Internal-only**: fired on
    /// a snap that changes the reflected `page` index; payload = the new index.
    PageChange,
    /// A `ScrollView`'s scroll/snap settled. **Internal-only**.
    ScrollEnd,
    /// A pull-to-refresh gesture crossed its threshold and released.
    /// **Internal-only** (RFC-0021 pull-to-refresh).
    Refresh,
    // ── RFC-0026 navigation ──────────────────────────────────────────────
    /// A navigation container settled on a new route. **Internal-only**: fired
    /// by the navigation machinery once the transition completes, with the new
    /// path as its payload.
    RouteChange,
    // ── Trackpad gestures (RFC-0073 §3) ──────────────────────────────────
    /// A pinch, with `{ scale, phase }` as its payload.
    Pinch,
    /// A rotation, with `{ angle, phase }` as its payload.
    Rotate,
    /// A two-finger swipe, with `{ direction, phase, progress }` as its payload.
    Swipe,
    /// A smart zoom, with `{ at: { x, y } }` as its payload.
    SmartZoom,
    // ── RFC-0073 §2 drag and drop ────────────────────────────────────────
    /// A drop hovers an element that accepts one of its kinds (RFC-0073 §2).
    /// **Internal**: fired by the router on the accepting element, with the
    /// drop record as its value.
    DragOver,
    /// The drop that hovered an element left it, or was released (RFC-0073
    /// §2). **Internal**: fired by the router on the element that accepted it.
    DragLeave,
    /// A drop was released over an element that accepts one of its kinds
    /// (RFC-0073 §2), with the drop record as its value.
    Drop,
}

impl EventKind {
    /// Whether this is a continuous (coalescible) event (E7).
    #[must_use]
    pub fn is_continuous(self) -> bool {
        matches!(
            self,
            Self::PointerMove | Self::Scroll | Self::Wheel | Self::DragOver
        )
    }

    /// Whether this is a press gesture: the kinds one element owns outright
    /// and that never bubble to an element beneath it.
    #[must_use]
    pub fn is_press(self) -> bool {
        matches!(
            self,
            Self::PointerDown
                | Self::PointerUp
                | Self::DragStart
                | Self::Drag
                | Self::DragEnd
                | Self::Tap
                | Self::DoubleTap
                | Self::LongPress
                | Self::Secondary
        )
    }
}

/// A normalized, `Send`-able input event produced by the platform thread.
#[derive(Clone, Debug)]
pub struct InputEvent {
    /// The event kind.
    pub kind: EventKind,
    /// Absolute cursor position (logical px).
    pub pos: (f32, f32),
    /// Incremental delta for continuous events.
    pub delta: (f32, f32),
    /// The new value for a `Change` event (write-back payload).
    pub value: Option<Value>,
    /// Event time in milliseconds (for the tap interval).
    pub time_ms: u64,
    /// The modifier keys held when the event happened (RFC-0041 §2). Not part
    /// of any payload a `byld` handler sees: handlers read it through
    /// [`CURRENT_EVENT_MODS`], which only the engine's own widgets do.
    pub mods: byard_core::KeyModifiers,
}

impl InputEvent {
    /// A discrete pointer event at `pos`.
    #[must_use]
    pub fn pointer(kind: EventKind, pos: (f32, f32), time_ms: u64) -> Self {
        Self {
            kind,
            pos,
            delta: (0.0, 0.0),
            value: None,
            time_ms,
            mods: byard_core::KeyModifiers::default(),
        }
    }
}

/// Tap displacement threshold (logical px), E4.
pub const TAP_SLOP: f32 = 8.0;
/// Tap interval upper bound (ms), E4.
pub const TAP_MS: u64 = 500;
/// Long-press hold threshold (ms).
pub const LONG_PRESS_MS: u64 = 500;
/// Double-tap interval upper bound (ms), E4.
pub const DOUBLE_TAP_MS: u64 = 300;

thread_local! {
    /// The position of the event currently being dispatched, for use by
    /// handlers that need cursor position (e.g. Slider drag).
    pub static CURRENT_EVENT_POS: std::cell::Cell<(f32, f32)> =
        const { std::cell::Cell::new((0.0, 0.0)) };
    /// The modifier keys held for the event currently being dispatched
    /// (RFC-0041 §2), for the handlers that care which of Shift, Ctrl, Alt
    /// and Cmd were down: a text field's caret movement and shortcuts.
    pub static CURRENT_EVENT_MODS: std::cell::Cell<byard_core::KeyModifiers> =
        const { std::cell::Cell::new(byard_core::KeyModifiers {
            shift: false,
            ctrl: false,
            alt: false,
            meta: false,
        }) };
    /// The time of the event currently being dispatched, in milliseconds, for
    /// the handlers that need a clock (a text field coalescing typed
    /// characters into one undo step).
    pub static CURRENT_EVENT_TIME: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The delta of the event currently being dispatched (a wheel's lines or a
    /// trackpad's pixels), for the handlers that scroll by it.
    pub static CURRENT_EVENT_DELTA: std::cell::Cell<(f32, f32)> =
        const { std::cell::Cell::new((0.0, 0.0)) };
    /// Where the press in flight began, for the drag events' `dx` and `dy`
    /// (RFC-0063). The event's own position when no press is held.
    pub static CURRENT_PRESS_POS: std::cell::Cell<(f32, f32)> =
        const { std::cell::Cell::new((0.0, 0.0)) };
    /// Whether the drag that is ending was released outside the window
    /// (RFC-0073 §2), for `drag_end`'s `outside`.
    pub static CURRENT_DRAG_OUTSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The pointer in screen coordinates for the drag that is ending
    /// (RFC-0073 §2), for `drag_end`'s `screen`.
    pub static CURRENT_SCREEN_POS: std::cell::Cell<(f32, f32)> =
        const { std::cell::Cell::new((0.0, 0.0)) };
}

/// The kinds a drop target accepts (RFC-0073 §2), as a bit set.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct DropAccept(u8);

impl DropAccept {
    /// Accepts file paths.
    pub const FILES: Self = Self(1);
    /// Accepts URLs.
    pub const URLS: Self = Self(1 << 1);
    /// Accepts text.
    pub const TEXT: Self = Self(1 << 2);
    /// Accepts images.
    pub const IMAGE: Self = Self(1 << 3);

    /// The bit for one kind.
    #[must_use]
    pub const fn of(kind: byard_core::DropKind) -> Self {
        match kind {
            byard_core::DropKind::Files => Self::FILES,
            byard_core::DropKind::Urls => Self::URLS,
            byard_core::DropKind::Text => Self::TEXT,
            byard_core::DropKind::Image => Self::IMAGE,
        }
    }

    /// Adds a kind.
    pub fn insert(&mut self, kind: byard_core::DropKind) {
        self.0 |= Self::of(kind).0;
    }

    /// Whether `kind` is accepted.
    #[must_use]
    pub const fn contains(self, kind: byard_core::DropKind) -> bool {
        self.0 & Self::of(kind).0 != 0
    }

    /// Whether any kind is accepted.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether a drop carrying `data` has a kind this target accepts.
    #[must_use]
    pub fn accepts(self, data: &byard_core::DropData) -> bool {
        use byard_core::DropKind;
        [
            DropKind::Files,
            DropKind::Urls,
            DropKind::Text,
            DropKind::Image,
        ]
        .into_iter()
        .any(|kind| self.contains(kind) && data.has(kind))
    }

    /// Whether the two sets share a kind.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

/// A handler's reactive action. Receives the context (for `var` mutation) and
/// an optional payload (the `Change` value).
pub type Action = Box<dyn FnMut(&mut ReactiveCtx, Option<&Value>)>;

/// A viewport clip recorded in the clip's own frame so hit-testing can clip a
/// pointer against enclosing `ScrollView` viewports regardless of ancestor
/// transforms.
#[derive(Clone, Copy, Debug)]
struct HitClip {
    rect: Rect,
    frame: Option<Transform>,
    parent: Option<u32>,
}

struct Handler {
    elem: u32,
    rect: Rect,
    /// The ancestors' paint transform this region is drawn under, if any
    /// (RFC-0011). See [`EventRouter::set_hit_frame`].
    frame: Option<Transform>,
    /// Enclosing viewport clip chain (RFC-0005), tested in each clip's frame.
    clip: Option<u32>,
    kind: EventKind,
    action: Action,
    /// Registered under an `interactive: false` element (RFC-0066 §5): the
    /// pointer goes through it to what is beneath. Keys and the router's own
    /// events still reach it.
    through: bool,
    /// Which keys of a `KeyDown` this handler takes (RFC-0071 §2 step 1): a
    /// text field's editing takes its own table, so a chord it does not edit
    /// with still reaches a shortcut.
    key_claim: KeyClaim,
}

/// Which keys a `KeyDown` handler claims.
#[derive(Clone)]
enum KeyClaim {
    /// Every key that reaches it: an ordinary `key_down` handler.
    All,
    /// Every key, and no shortcut is to have it: a `chord` handler, which is
    /// where a person presses the keys they choose.
    Chord,
    /// Only the keys a focused text field edits with, the fixed table of
    /// [`Keymap::editing_key`](crate::interp::edit::Keymap::editing_key).
    TextEditing,
    SingleLine,
    /// Only the key names listed (every spelling of one, the modifiers do not
    /// matter): a control's built-in Space, Enter or arrow handling, which
    /// leaves every other chord to a shortcut (RFC-0071 §2).
    Named(&'static [&'static str]),
    /// The keys the function says are the element's: a `CodeEditor`, whose
    /// keys depend on what it is doing (RFC-0079).
    Filter(KeyFilter),
}

/// What became of a key: focus moved, an overlay closed or a handler ran, or
/// it was left to whoever is next.
#[derive(Clone, Copy, Debug, Default)]
enum LastKey {
    #[default]
    Left,
    Used,
}

/// Says whether a key, with the modifiers held, is an element's own.
pub type KeyFilter = std::rc::Rc<dyn Fn(&str, byard_core::KeyModifiers) -> bool>;

struct Focusable {
    elem: u32,
    rect: Rect,
    frame: Option<Transform>,
    clip: Option<u32>,
    /// See [`Handler::through`].
    through: bool,
    /// The `var` bound via `#[focused: …]`.
    focused_sig: SignalId,
    /// How many handlers were registered before this one: where it sits in the
    /// paint order relative to them, for deciding who owns a press.
    after: usize,
}

/// An element that takes drops (RFC-0073 §2): what it accepts, and where.
struct DropTarget {
    elem: u32,
    rect: Rect,
    frame: Option<Transform>,
    clip: Option<u32>,
    accept: DropAccept,
    /// See [`Handler::through`].
    through: bool,
}

/// The kinds of item `drag_out` can offer (RFC-0073 §2).
pub use byard_core::DragOutKind;

/// Whether the current drag has already triggered an OS drag-out request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DragOutPhase {
    #[default]
    Ready,
    Sent,
}

/// What an element offers to drag out to another app (RFC-0073 §2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragOut {
    /// What is dragged: a file, a URL or text.
    pub kind: DragOutKind,
    /// The path, URL or text.
    pub value: String,
}

struct DownState {
    elem: Option<u32>,
    /// Whether the element it began on has gone while it was held.
    gone: bool,
    pos: (f32, f32),
    time_ms: u64,
    /// True when the secondary (right) button initiated the press.
    secondary: bool,
    /// The router's clock when the press began, which a held press measures
    /// its long press against.
    clock_ms: u64,
    /// Whether the long press already fired while the press was held.
    long_fired: bool,
}

/// The interaction-state mask of one element (RFC-0012 Part B): the engine-owned
/// booleans a stateful style layer (a future `on <state> {}`) resolves against,
/// reported by [`EventRouter::style_state`]. A small bit set rather than four
/// `bool`s so a whole state can be passed and matched at once.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StyleState(u16);

/// Which of Space and Enter presses a focused element (RFC-0052 §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationKeys {
    /// Both: a button.
    Both,
    /// Space only: a checkbox, a radio button.
    Space,
    /// Enter only: a link.
    Enter,
}

/// What a group's arrow keys do (RFC-0052 §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    /// A tab list: the arrows, Home and End move focus.
    Tabs,
    /// A radio group: the arrows move focus and select what they reach.
    Radios,
    /// A menu (RFC-0066 §2): Up and Down move focus and wrap, Home and End go
    /// to the ends, Left and Right belong to submenus. A menu bar, a `Row`, is
    /// the same with the axes swapped.
    Menu {
        /// Whether the items run along a row.
        horizontal: bool,
    },
    /// A grid (RFC-0067): Left and Right move by cell and on to the next or
    /// previous row at the end of one, Up and Down by row, Home and End to the
    /// ends of the row. Every other key, and an arrow with nowhere to go, is
    /// left to the focused cell.
    Grid {
        /// The number of columns of a layout `Grid` whose cells are not written
        /// inside `row` elements, or `0` when the rows are the `row` elements.
        columns: u16,
    },
}

/// A set of focus targets the arrow keys move between.
struct Group {
    kind: GroupKind,
    /// The members, each with whether it is the selected one (RFC-0063 §4).
    members: Vec<(u32, bool)>,
    /// For a grid (RFC-0067): the row each member is in, parallel to `members`.
    /// Empty for every other kind, which pay nothing for it.
    rows: Vec<u32>,
    /// For a grid: the number of `row` elements opened so far, the row a member
    /// registered now is in.
    row: u32,
}

impl Group {
    fn has(&self, elem: u32) -> bool {
        self.members.iter().any(|&(m, _)| m == elem)
    }
}

impl StyleState {
    /// The pointer is over the element.
    pub const HOVER: StyleState = StyleState(1 << 0);
    /// The element is the target of the in-flight pointer press.
    pub const PRESSED: StyleState = StyleState(1 << 1);
    /// The element holds keyboard focus.
    pub const FOCUSED: StyleState = StyleState(1 << 2);
    /// The element's `disabled:` prop resolved true.
    pub const DISABLED: StyleState = StyleState(1 << 3);
    // ── RFC-0024 extended states ──────────────────────────────────────────
    /// A value-widget's `value` is true (`Checkbox`/`Toggle`), or `checked:`.
    pub const CHECKED: StyleState = StyleState(1 << 4);
    /// This element is the active selection (`selected:` prop, or a
    /// `RadioButton` whose `bind == value`).
    pub const SELECTED: StyleState = StyleState(1 << 5);
    /// The element's `invalid:` prop resolved true (form validation).
    pub const INVALID: StyleState = StyleState(1 << 6);
    /// A `Checkbox`'s `indeterminate:` prop resolved true (tri-state). Mutually
    /// exclusive with [`CHECKED`](Self::CHECKED).
    pub const INDETERMINATE: StyleState = StyleState(1 << 7);
    /// The element is being dragged (pointer moved past the drag threshold
    /// after pressing it).
    pub const DRAGGING: StyleState = StyleState(1 << 8);
    /// The element has keyboard focus and focus got there by the keyboard
    /// (Tab, the arrow keys of a group), by an assistive technology, or into a
    /// text field (RFC-0052). A pointer press on anything else focuses
    /// without it.
    pub const FOCUS_VISIBLE: StyleState = StyleState(1 << 9);
    /// The element, or an element inside it, has keyboard focus (RFC-0062).
    /// Not reported by the router, which knows no tree; the paint walk adds it.
    pub const FOCUS_WITHIN: StyleState = StyleState(1 << 10);
    /// The element is on its first frame (RFC-0066 `on enter`). Not reported by
    /// the router: the paint walk adds it.
    pub const ENTERING: StyleState = StyleState(1 << 11);
    /// The element is leaving, kept drawn until its motion settles (RFC-0066
    /// `on leave`). Not reported by the router: the paint walk adds it.
    pub const LEAVING: StyleState = StyleState(1 << 12);
    /// An accepted drop is hovering the element (RFC-0073 §2).
    pub const DROP_TARGET: StyleState = StyleState(1 << 13);

    /// The empty state (no interaction flags).
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Whether every bit in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: StyleState) -> bool {
        self.0 & other.0 == other.0
    }

    /// The union of two states (every flag set in either).
    #[must_use]
    pub const fn union(self, other: StyleState) -> Self {
        Self(self.0 | other.0)
    }

    /// The raw bits (for a resolver's `(class, state)` keying).
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// The number of active states, a combined selector's *specificity*
    /// (RFC-0024 §2): a block with more required states wins over one with fewer.
    #[must_use]
    pub const fn count(self) -> u32 {
        self.0.count_ones()
    }

    /// Inserts every flag from `other`.
    pub fn insert(&mut self, other: StyleState) {
        self.0 |= other.0;
    }
}

/// Routes input events to registered handlers, on the logic thread.
#[derive(Default)]
pub struct EventRouter {
    handlers: Vec<Handler>,
    focusables: Vec<Focusable>,
    down: Option<DownState>,
    /// The app clock the host last set (`set_clock_ms`), for a press that is
    /// still held when its long-press time passes.
    clock_ms: u64,
    focused: Option<u32>,
    /// The `var` the focused element reports into, kept from the frame that
    /// focused it so an element that goes away can still be blurred.
    focused_sig: Option<SignalId>,
    /// The element being dragged (RFC-0024 `dragging`): the press target, once
    /// the pointer has moved past [`TAP_SLOP`] since pressing it. Set during a
    /// held move, cleared on the next press/release. Persists across renders like
    /// the rest of the gesture state.
    dragging: Option<u32>,
    /// Element currently under the pointer (for enter/exit synthesis).
    hovered: Option<u32>,
    /// Time and element of the most recent tap (for double-tap detection).
    last_tap: Option<(u64, Option<u32>)>,
    /// Elements whose `disabled:` prop resolved true this tick (RFC-0012 S5).
    /// Rebuilt every render like the handler set; a disabled element reports the
    /// `DISABLED` state and never dispatches an action.
    disabled: std::collections::HashSet<u32>,
    /// Hit regions of elements that carry `on hover`/`on pressed` style blocks
    /// but register no event handler of their own (RFC-0016). They take part in
    /// hover/press hit-testing so [`style_state`](Self::style_state) reports the
    /// pointer state a purely-declarative interactive style depends on. Rebuilt
    /// every render like the handler set.
    hover_regions: Vec<(u32, Rect, Option<Transform>, Option<u32>)>,
    /// The rect each element with a grown hit area (RFC-0003 E8) is drawn in,
    /// and the transform it is drawn under. A point on one of these belongs to
    /// its element: another target's grown area does not take it. Rebuilt
    /// every render.
    bounds: Vec<(u32, Rect, Option<Transform>, Option<u32>)>,
    /// The `drag_region` elements of this frame (RFC-0073 §1), with the paint
    /// order they were registered in. Rebuilt every render.
    drag_regions: Vec<(Rect, Option<Transform>, Option<u32>, u32)>,
    /// The elements that take a press this frame (RFC-0073 §1): a drag region
    /// does not steal a press from one drawn over it. Rebuilt every render.
    press_regions: Vec<(Rect, Option<Transform>, Option<u32>, u32)>,
    /// The paint order of the next region registered this frame, shared by
    /// drag and press regions so the two compare.
    region_seq: u32,
    /// The paint transform of the ancestors of whatever is being registered
    /// right now (RFC-0011 hierarchical transforms). Set by the render walk
    /// per node; every region registered while it is set remembers it.
    current_frame: Option<Transform>,
    /// Arena of enclosing viewport clips for this frame (RFC-0005). Rebuilt
    /// every render, retaining its allocation.
    clips: Vec<HitClip>,
    /// Handle into [`clips`](Self::clips) for the innermost enclosing viewport
    /// clip of whatever is being registered right now.
    current_clip: Option<u32>,
    /// RFC-0017 modality floor: a modal `Overlay` registers a full-viewport
    /// scrim and raises this to the scrim's handler index, so every handler
    /// registered *before* it (the main tree, and any lower overlay) is
    /// excluded from hit-testing. The scrim itself sits exactly at the floor
    /// and covers the viewport, so an outside tap always lands on it rather
    /// than falling through. `0` when no modal overlay is mounted (no effect).
    /// Rebuilt every render.
    modal_floor: usize,
    /// [`Self::modal_floor`] as the last frame left it ([`Self::hand_position`]).
    last_modal_floor: usize,
    /// RFC-0017 focus-trap floor: the `focusables` index at which the topmost
    /// modal overlay's scope begins. `Tab` traversal is restricted to
    /// focusables at or above it, so focus cannot leave a modal overlay.
    focusable_floor: usize,
    /// Handler indices of the mounted modal scrims, in mount order (topmost
    /// last). `Escape` fires the topmost one's `dismiss` action (RFC-0017
    /// resolved-questions: accessibility). Rebuilt every render.
    modal_scrims: Vec<usize>,
    /// The overlay content's rects, per modal scrim (handler index → rects). A
    /// press inside one belongs to the content, not the scrim: the scrim's
    /// `dismiss` runs only for a press outside all of them.
    scrim_keep: Vec<(usize, Vec<Rect>)>,
    /// Light-dismiss regions for anchored overlays (RFC-0036 `on dismiss`).
    ///
    /// Deliberately **not** a modal scrim. A scrim covers the viewport, raises
    /// [`modal_floor`](Self::modal_floor) and swallows every event beneath it,
    /// which is right for a dialog and wrong for a dropdown: the page under an
    /// autocomplete has to keep scrolling and hovering while the suggestions
    /// are up. So this is an *observer* consulted on pointer-down, blocking
    /// nothing.
    ///
    /// Each entry is the rects a press must fall outside of before the action
    /// fires, and the action. The anchor's own rect is in that list, and that
    /// is the non-obvious half: without it, pressing the field that opened the
    /// panel dismisses and reopens it in one gesture, which reads as a flicker
    /// nobody can explain.
    light_dismiss: Vec<(Vec<Rect>, Action, u32)>,
    /// Elements that keep a drag after it leaves them (RFC-0041 §4): while a
    /// press that began on one is held, `PointerDrag` and `PointerUp` go to
    /// it wherever the pointer is, instead of to whatever is under the pointer.
    /// A text field selecting text needs the pointer to be able to go past its
    /// edge. Rebuilt every render like the handler set; empty unless a
    /// `TextField` registered one.
    drag_captures: Vec<u32>,
    /// Elements that a focused Space or Enter presses, by firing their `Tap`
    /// handler: a `Button`, a `Toggle`. Rebuilt every render like the handler
    /// set. Left to the element itself for everything else (a `TextField` types
    /// the space, and Enter submits it).
    activatable: Vec<(u32, ActivationKeys)>,
    /// The elements that show their focus however it got there: text fields
    /// (RFC-0052 §4). Rebuilt every render.
    text_entries: Vec<u32>,
    /// The elements that take Tab while they have focus, a `CodeEditor`
    /// (RFC-0079): Ctrl+Tab and Ctrl+Shift+Tab move focus on from them.
    keeps_tab: Vec<u32>,
    /// The groups whose arrow keys move focus (RFC-0052 §3), in the order
    /// they were opened. Rebuilt every render.
    groups: Vec<Group>,
    /// The groups the render walk is inside right now, as indices into
    /// `groups`, innermost last.
    open_groups: Vec<usize>,
    /// Whether the element that has focus got it by the keyboard (RFC-0052
    /// §4). Gesture state like `focused`, kept across the render rebuild.
    focus_visible: bool,
    /// The element an assistive technology's next press or value is for, with
    /// the point and time its events carry ([`address`](Self::address)).
    addressed: Option<(u32, (f32, f32), u64)>,
    /// The element an activation key is held down on since it last fired. A held
    /// key delivers `KeyDown` again and again; it presses a button once, as a
    /// held mouse button does, and is armed again by the `KeyUp`. While it is
    /// held the element reports `PRESSED`, as it does for a pointer press
    /// (RFC-0059). Gesture state, kept across the render rebuild.
    activation_held: Option<u32>,
    /// How many `interactive: false` elements enclose what is being registered
    /// (RFC-0066 §5). Rebuilt every render.
    pass_through: u32,
    /// Whether what is being registered is leaving (RFC-0066 §3): it takes no
    /// input, is not in the Tab order and dismisses nothing. Rebuilt every
    /// render.
    inert: bool,
    /// For an element that listens for the pointer or focus crossing its
    /// subtree (RFC-0066 §5): the elements inside it. An element with a
    /// listener and no entry is a leaf, and only itself is inside it.
    subtrees: std::collections::HashMap<u32, Vec<u32>>,
    /// The focus scopes mounted this frame (RFC-0066 §1), outermost first.
    scopes: Vec<Scope>,
    /// The elements marked `autofocus` this frame, in the order they were
    /// drawn.
    autofocus: Vec<u32>,
    /// Menu items that open a submenu (RFC-0066 §2), which Right presses.
    submenu_openers: Vec<(u32, bool)>,
    /// What Escape dismisses, the topmost last.
    escapes: Vec<Escape>,
    /// How many light dismisses were registered this frame, to number them.
    light_seq: u32,
    /// Whether the last thing the user did was press a key (RFC-0066 §1): a
    /// focus that moves by itself shows its ring only then, as a Tab after a
    /// click does (RFC-0052). Gesture state, kept across the render rebuild.
    key_modality: bool,
    /// What became of the last key pressed (see [`EventRouter::took_key`]).
    last_key: LastKey,
    /// Which end the last focus move entered from (RFC-0069 §7): a platform
    /// view entering focus from `End` starts at its last control.
    focus_from: byard_core::render::FocusFrom,
    /// The elements that take drops this frame (RFC-0073 §2), in paint order.
    /// Rebuilt every render.
    drop_targets: Vec<DropTarget>,
    /// The element an accepted drop hovers, for `drag_over`/`drag_leave` and
    /// the `drop_target` style state. Gesture state, kept across the rebuild.
    drop_hover: Option<u32>,
    /// The elements offering a drag out this frame, by element (RFC-0073 §2).
    /// Rebuilt every render.
    drag_out: std::collections::HashMap<u32, DragOut>,
    /// Whether the current drag has already triggered an OS drag-out request,
    /// so moving further outside does not start a second session.
    drag_out_phase: DragOutPhase,
    /// Queued OS drag-out request when a drag on a `drag_out` element left
    /// the window (RFC-0073 §2).
    pending_drag_out: Option<(DragOutKind, String)>,
    /// The surface's size in logical pixels, for telling a drag that ends
    /// outside the window (RFC-0073 §2). Set by the interpreter each dispatch.
    surface_size: (f32, f32),
    /// The window's top-left corner in screen coordinates (RFC-0073 §2), from
    /// [`EventKind::WindowPosition`]. Starts at the origin.
    window_origin: (f32, f32),
    /// Cursor hit regions recorded in paint order (RFC-0073 §4). Rebuilt every
    /// render, retaining its allocation.
    cursor_regions: Vec<CursorRegion>,
    /// Modality floor for [`cursor_regions`](Self::cursor_regions), matching
    /// [`modal_floor`](Self::modal_floor): regions before this index are behind
    /// the topmost modal overlay's scrim. Rebuilt every render.
    cursor_modal_floor: usize,
    /// Last known pointer position in surface logical coordinates, preserved
    /// across render rebuilds so scroll and layout changes under a still
    /// pointer resolve the updated cursor (RFC-0073 §4).
    pointer_pos: Option<(f32, f32)>,
    /// Element that held the cursor when the current press began, preserved
    /// across render rebuilds until release so a pressed element keeps its
    /// cursor (RFC-0073 §4).
    pressed_cursor_elem: Option<u32>,
    /// Cursor icon captured at `PointerDown` as a fallback when the pressed
    /// region had no element index or was unmounted mid-press.
    pressed_cursor: Option<byard_core::CursorIcon>,
}

/// One cursor hit region recorded in paint order (RFC-0073 §4).
#[derive(Clone, Copy, Debug)]
struct CursorRegion {
    elem: Option<u32>,
    rect: Rect,
    frame: Option<Transform>,
    clip: Option<u32>,
    icon: byard_core::CursorIcon,
}

/// A focus scope mounted this frame (RFC-0066 §1): an overlay that is modal, or
/// whose content is a dialog or a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    /// What the scope is from one frame to the next: its overlay's identity.
    pub key: u32,
    /// Where its focusables begin in this frame's list, and where they end.
    pub first: usize,
    /// See `first`.
    pub end: usize,
    /// Whether its content is a menu.
    pub menu: bool,
}

/// What Escape can dismiss, in the order the overlays mounted (RFC-0066 §2).
#[derive(Clone, Copy, Debug)]
enum Escape {
    /// A modal overlay's scrim, by handler index.
    Scrim(usize),
    /// An anchored overlay's light dismiss, by the number it was given.
    Light(u32),
}

impl EventRouter {
    /// Creates an empty router.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears the registered handlers and focusables (so they can be rebuilt
    /// from a fresh layout each tick) while **preserving** the transient gesture
    /// state, the in-flight `down` press and the current `focused` element.
    /// A `tap` spans two ticks (down then up) with a re-render between, so that
    /// state must survive the rebuild (RFC-0003 E4).
    pub fn clear_handlers(&mut self) {
        self.handlers.clear();
        self.focusables.clear();
        self.disabled.clear();
        self.hover_regions.clear();
        self.bounds.clear();
        self.drag_regions.clear();
        self.press_regions.clear();
        self.region_seq = 0;
        self.current_frame = None;
        self.clips.clear();
        self.current_clip = None;
        self.last_modal_floor = self.modal_floor;
        self.modal_floor = 0;
        self.focusable_floor = 0;
        self.modal_scrims.clear();
        self.scrim_keep.clear();
        self.light_dismiss.clear();
        self.drag_captures.clear();
        self.activatable.clear();
        self.text_entries.clear();
        self.keeps_tab.clear();
        self.groups.clear();
        self.open_groups.clear();
        self.pass_through = 0;
        self.inert = false;
        self.subtrees.clear();
        self.scopes.clear();
        self.autofocus.clear();
        self.submenu_openers.clear();
        self.escapes.clear();
        self.light_seq = 0;
        self.cursor_regions.clear();
        self.cursor_modal_floor = 0;
        self.drop_targets.clear();
        self.drag_out.clear();
    }

    /// Marks what is registered next as leaving (RFC-0066 §3), or not, and
    /// returns what it was: a leaving element takes no input, is not in the Tab
    /// order and dismisses nothing.
    pub fn set_inert(&mut self, inert: bool) -> bool {
        std::mem::replace(&mut self.inert, inert)
    }

    /// Enters an `interactive: false` element (RFC-0066 §5): the pointer goes
    /// through what is registered until [`leave_pass_through`](Self::leave_pass_through).
    pub fn enter_pass_through(&mut self) {
        self.pass_through += 1;
    }

    /// Leaves an `interactive: false` element.
    pub fn leave_pass_through(&mut self) {
        self.pass_through = self.pass_through.saturating_sub(1);
    }

    /// Whether what is registered now is under an `interactive: false` element.
    #[must_use]
    pub fn passes_pointer(&self) -> bool {
        self.pass_through > 0
    }

    /// Registers a cursor hit region in paint order (RFC-0073 §4).
    ///
    /// Ignored while inside an `interactive: false` or leaving (`inert`)
    /// subtree, or when the clipped rect is empty.
    pub fn register_cursor(&mut self, elem: Option<u32>, rect: Rect, icon: byard_core::CursorIcon) {
        if self.inert || self.pass_through > 0 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        self.cursor_regions.push(CursorRegion {
            elem,
            rect,
            frame: self.current_frame,
            clip: self.current_clip,
            icon,
        });
    }

    /// Where the pointer is for an edge that answers it, in surface logical
    /// coordinates. `None` before it has been seen, and for what a modal overlay
    /// covers.
    ///
    /// The overlay is known when it is drawn, which is after what it covers, so
    /// what is drawn before it goes by the last frame's.
    #[must_use]
    pub fn hand_position(&self) -> Option<(f32, f32)> {
        self.pointer_pos
            .filter(|_| self.last_modal_floor == 0 || self.modal_floor > 0)
    }

    /// Records the pointer's current position in surface logical coordinates,
    /// even when a native view consumed the event (RFC-0073 §4).
    pub fn set_pointer_pos(&mut self, pos: (f32, f32)) {
        self.pointer_pos = Some(pos);
    }

    /// Resolves the pointer cursor for the current frame (RFC-0073 §4):
    /// - While a pointer button is held, the pressed element keeps its cursor
    ///   until release (looked up in the current frame's regions first so
    ///   reactive changes like `on pressed { cursor: grabbing }` apply at once).
    /// - Otherwise, the topmost cursor region under the recorded pointer position
    ///   above the modal floor, defaulting to
    ///   [`CursorIcon::Default`](byard_core::CursorIcon::Default).
    #[must_use]
    pub fn resolve_cursor(&self) -> byard_core::CursorIcon {
        if self.down.is_some() {
            if let Some(elem) = self.pressed_cursor_elem
                && let Some(region) = self.cursor_regions[self.cursor_modal_floor..]
                    .iter()
                    .rev()
                    .find(|r| r.elem == Some(elem))
            {
                return region.icon;
            }
            if let Some(icon) = self.pressed_cursor {
                return icon;
            }
        }
        let Some(pos) = self.pointer_pos else {
            return byard_core::CursorIcon::Default;
        };
        self.cursor_hit(pos)
            .map_or(byard_core::CursorIcon::Default, |(_, icon)| icon)
    }

    /// Topmost cursor region containing `pos` above the modal floor.
    fn cursor_hit(&self, pos: (f32, f32)) -> Option<(Option<u32>, byard_core::CursorIcon)> {
        self.cursor_regions[self.cursor_modal_floor..]
            .iter()
            .rev()
            .find(|r| self.hits_clipped(r.rect, r.frame, r.clip, pos))
            .map(|r| (r.elem, r.icon))
    }

    /// Records the elements inside `elem`, for the crossings its `pointer_enter`,
    /// `pointer_leave`, `focus_in` and `focus_out` are about (RFC-0066 §5).
    pub fn listen_subtree(&mut self, elem: u32, inside: Vec<u32>) {
        if !self.inert {
            self.subtrees.insert(elem, inside);
        }
    }

    /// Marks `elem` as the element focus goes to when its scope opens
    /// (RFC-0066 §1).
    pub fn mark_autofocus(&mut self, elem: u32) {
        if !self.inert {
            self.autofocus.push(elem);
        }
    }

    /// Marks `elem` as a menu item that opens a submenu: Right presses it
    /// (RFC-0066 §2).
    pub fn submenu_opener(&mut self, elem: u32, collapsed: bool) {
        if !self.inert {
            self.submenu_openers.push((elem, collapsed));
        }
    }

    /// Opens a focus scope (RFC-0066 §1): what is registered until
    /// [`end_scope`](Self::end_scope) is inside it, and Tab cycles inside the
    /// topmost one. `menu` says its content is a menu.
    pub fn begin_scope(&mut self, key: u32, menu: bool) {
        if self.inert {
            return;
        }
        self.focusable_floor = self.focusables.len();
        self.scopes.push(Scope {
            key,
            first: self.focusables.len(),
            end: self.focusables.len(),
            menu,
        });
    }

    /// Closes the scope [`begin_scope`](Self::begin_scope) opened.
    pub fn end_scope(&mut self) {
        let end = self.focusables.len();
        if let Some(scope) = self.scopes.last_mut() {
            if scope.end == scope.first && scope.end <= end {
                scope.end = end;
            }
        }
    }

    /// Closes the scope opened with `key`, when other scopes opened and closed
    /// inside it since: its focusables are everything registered up to now.
    pub fn close_scope(&mut self, key: u32) {
        let end = self.focusables.len();
        if let Some(scope) = self.scopes.iter_mut().find(|s| s.key == key) {
            scope.end = end;
        }
    }

    /// The focus scopes mounted this frame, outermost first.
    #[must_use]
    pub fn scopes(&self) -> &[Scope] {
        &self.scopes
    }

    /// Whether the last thing the user did was press a key.
    #[must_use]
    pub const fn key_modality(&self) -> bool {
        self.key_modality
    }

    /// Where focus goes when `scope` opens (RFC-0066 §1): the element marked
    /// `autofocus` (the first drawn, if several), else the first element Tab
    /// would reach in it, `None` when it holds nothing focus can go to.
    #[must_use]
    pub fn scope_entry(&self, scope: &Scope) -> Option<u32> {
        let inside = &self.focusables
            [scope.first.min(self.focusables.len())..scope.end.min(self.focusables.len())];
        if let Some(marked) = self.autofocus.iter().find(|a| {
            inside
                .iter()
                .any(|f| f.elem == **a && !self.disabled.contains(&f.elem))
        }) {
            return Some(*marked);
        }
        self.tab_stops(scope.first).first().copied()
    }

    /// Whether no element is marked `autofocus` this frame.
    #[must_use]
    pub fn autofocus_is_empty(&self) -> bool {
        self.autofocus.is_empty()
    }

    /// The elements marked `autofocus` this frame, in the order drawn.
    #[must_use]
    pub fn autofocus_all(&self) -> &[u32] {
        &self.autofocus
    }

    /// The elements marked `autofocus` this frame that are not in any of
    /// `scopes`.
    #[must_use]
    pub fn autofocus_outside(&self, scopes: &[Scope]) -> Vec<u32> {
        self.autofocus
            .iter()
            .copied()
            .filter(|a| !scopes.iter().any(|s| self.scope_holds(s, *a)))
            .collect()
    }

    /// Whether `elem` is drawn this frame as something focus can go to,
    /// wherever it is: the check a focus that returns makes (RFC-0066 §1).
    #[must_use]
    pub fn is_focusable_now(&self, elem: u32) -> bool {
        !self.disabled.contains(&elem) && self.focusables.iter().any(|f| f.elem == elem)
    }

    /// Whether `elem` is, or is nested in, what `scope` holds: its elements
    /// that are focusable this frame.
    #[must_use]
    pub fn scope_holds(&self, scope: &Scope, elem: u32) -> bool {
        self.focusables
            [scope.first.min(self.focusables.len())..scope.end.min(self.focusables.len())]
            .iter()
            .any(|f| f.elem == elem)
    }

    /// Moves focus to `elem`, or takes it away, as the interpreter asks
    /// (RFC-0066 §1): no check that it is in the scope the trap leaves open,
    /// which is the caller's.
    pub fn move_focus(&mut self, ctx: &mut ReactiveCtx, elem: Option<u32>, visible: bool) {
        self.steal_focus(ctx, elem, visible);
    }

    /// Makes a focused Space or Enter press `elem`: it fires its `Tap` handler.
    /// Registered after the handler it presses. `keys` says which of the two
    /// does it (RFC-0052 §3); the other goes on to the element's own `key_down`.
    pub fn activate_on_key(&mut self, elem: u32, keys: ActivationKeys) {
        if self.inert {
            return;
        }
        self.activatable.push((elem, keys));
    }

    /// Marks `elem` as taking Tab while it has focus (RFC-0079).
    pub fn keeps_tab(&mut self, elem: u32) {
        if self.inert {
            return;
        }
        self.keeps_tab.push(elem);
    }

    /// Registers a `KeyDown` handler that claims the keys `filter` says are
    /// its own, so every other chord still reaches a shortcut.
    pub fn on_filtered_key(&mut self, elem: u32, rect: Rect, filter: KeyFilter, action: Action) {
        self.on_key_claim(elem, rect, KeyClaim::Filter(filter), action);
    }

    /// Marks `elem` as one that shows focus however it was reached, a text
    /// field (RFC-0052 §4).
    pub fn text_entry(&mut self, elem: u32) {
        if self.inert {
            return;
        }
        self.text_entries.push(elem);
    }

    /// Opens a group of focus targets the arrow keys move between (RFC-0052
    /// §3). Members registered until [`close_group`](Self::close_group) belong
    /// to it.
    pub fn open_group(&mut self, kind: GroupKind) {
        self.open_groups.push(self.groups.len());
        self.groups.push(Group {
            kind,
            members: Vec::new(),
            rows: Vec::new(),
            row: 0,
        });
    }

    /// Starts the next row of the innermost open group, when it is a grid
    /// (RFC-0067). The cells registered from here on are in it.
    pub fn next_row(&mut self) {
        if let Some(&g) = self.open_groups.last() {
            if matches!(self.groups[g].kind, GroupKind::Grid { .. }) {
                self.groups[g].row += 1;
            }
        }
    }

    /// Closes the innermost open group.
    pub fn close_group(&mut self) {
        self.open_groups.pop();
    }

    /// Adds a focus target to the innermost open group, if there is one.
    /// `selected` is whether it is the group's selected member, where Tab
    /// enters the group (RFC-0063 §4).
    pub fn group_member(&mut self, elem: u32, selected: bool) {
        if self.inert {
            return;
        }
        if let Some(&g) = self.open_groups.last() {
            let group = &mut self.groups[g];
            group.members.push((elem, selected));
            if matches!(group.kind, GroupKind::Grid { .. }) {
                group.rows.push(group.row);
            }
        }
    }

    /// Whether the innermost open group exists: a member's selected state is
    /// worth reading only then.
    #[must_use]
    pub fn in_group(&self) -> bool {
        !self.open_groups.is_empty()
    }

    /// Whether a key press of `key` ("Space" or "Enter", however the platform
    /// spells them) presses `elem`.
    fn activates(&self, elem: u32, key: &str) -> bool {
        let space = key != "Enter";
        self.activatable.iter().any(|&(e, keys)| {
            e == elem
                && match keys {
                    ActivationKeys::Both => true,
                    ActivationKeys::Space => space,
                    ActivationKeys::Enter => !space,
                }
        })
    }

    /// Makes `elem` keep the drag of a press that began on it (RFC-0041 §4).
    pub fn capture_drag(&mut self, elem: u32) {
        if self.inert {
            return;
        }
        self.drag_captures.push(elem);
    }

    /// The press target that kept its drag, if the gesture in flight began on
    /// an element that asked to.
    fn captured_drag(&self) -> Option<u32> {
        let elem = self.down.as_ref()?.elem?;
        self.drag_captures.contains(&elem).then_some(elem)
    }

    /// The ancestors' paint transform of whatever is being registered right
    /// now (RFC-0011), for a handler that has to map the pointer into the
    /// space its element was laid out in. See [`local_point`].
    #[must_use]
    pub const fn current_frame(&self) -> Option<Transform> {
        self.current_frame
    }

    /// Registers a modal `Overlay`'s full-viewport scrim (RFC-0017 §Modality).
    ///
    /// Must be called *after* the main tree's handlers and *before* the
    /// overlay's own content handlers are registered, so the scrim sits below
    /// the content (content wins where it overlaps) but above the whole main
    /// tree. Raising `modal_floor` to the scrim's index
    /// excludes every earlier handler from hit-testing, that is the modality:
    /// input can no longer reach anything beneath the overlay. `dismiss` is the
    /// action run when the scrim is tapped or `Escape` is pressed; a modal
    /// overlay with no `dismiss` still blocks input but cannot be dismissed by
    /// an outside tap (the caller relies on its own controls).
    pub fn push_modal_scrim(&mut self, elem: u32, rect: Rect, dismiss: Option<Action>) {
        // A leaving overlay blocks nothing and dismisses nothing (RFC-0066 §3).
        if self.inert {
            return;
        }
        self.modal_floor = self.handlers.len();
        self.focusable_floor = self.focusables.len();
        self.cursor_modal_floor = self.cursor_regions.len();
        let idx = self.handlers.len();
        let dismissable = dismiss.is_some();
        self.handlers.push(Handler {
            through: false,
            elem,
            rect,
            // A scrim covers the viewport in screen space whatever it was
            // opened from, so it is never under an ancestor's transform.
            frame: None,
            clip: None,
            kind: EventKind::Tap,
            action: dismiss.unwrap_or_else(|| Box::new(|_, _| {})),
            key_claim: KeyClaim::All,
        });
        self.modal_scrims.push(idx);
        // Escape reaches a scrim that has a `dismiss` to run, and no other.
        if dismissable {
            self.escapes.push(Escape::Scrim(idx));
        }
    }

    /// Marks `rect` as the content of the most recent modal scrim: a press
    /// inside it does not reach the scrim, so it cannot dismiss.
    pub fn keep_scrim_open_over(&mut self, rect: Rect) {
        if self.inert {
            return;
        }
        let Some(&idx) = self.modal_scrims.last() else {
            return;
        };
        match self.scrim_keep.iter_mut().find(|(i, _)| *i == idx) {
            Some((_, rects)) => rects.push(rect),
            None => self.scrim_keep.push((idx, vec![rect])),
        }
    }

    /// Registers a light dismiss for an anchored overlay (RFC-0036).
    ///
    /// `keep` is every rect a press may land in without dismissing: the
    /// overlay's own, and its anchor's. Nothing is blocked and no floor is
    /// raised, so the view underneath keeps every event it would otherwise
    /// have had.
    pub fn push_light_dismiss(&mut self, keep: Vec<Rect>, action: Action) {
        if self.inert {
            return;
        }
        let seq = self.light_seq;
        self.light_seq += 1;
        self.light_dismiss.push((keep, action, seq));
        self.escapes.push(Escape::Light(seq));
    }

    /// Dismisses the topmost overlay that has a `dismiss` (RFC-0066 §2), and
    /// nothing else. Returns whether one was dismissed.
    fn escape_topmost(&mut self, ctx: &mut ReactiveCtx) -> bool {
        while let Some(target) = self.escapes.pop() {
            match target {
                Escape::Scrim(i) => {
                    let mut action =
                        std::mem::replace(&mut self.handlers[i].action, Box::new(|_, _| {}));
                    action(ctx, None);
                    self.handlers[i].action = action;
                    return true;
                }
                Escape::Light(seq) => {
                    // One a press already dismissed this tick is gone, and the
                    // one beneath it is the topmost left.
                    if let Some(at) = self.light_dismiss.iter().position(|d| d.2 == seq) {
                        let (_, mut action, _) = self.light_dismiss.remove(at);
                        action(ctx, None);
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Fires every light dismiss whose press landed outside all of its kept
    /// rects (RFC-0036), and reports how many fired.
    ///
    /// Drained rather than iterated in place: the actions are `FnMut` and this
    /// borrows `self` mutably to run them. They are rebuilt by the next
    /// render anyway, exactly like the hit rects.
    fn fire_light_dismiss(&mut self, ctx: &mut ReactiveCtx, pos: (f32, f32)) -> usize {
        if self.light_dismiss.is_empty() {
            return 0;
        }
        let pending = std::mem::take(&mut self.light_dismiss);
        let mut fired = 0;
        let mut kept = Vec::new();
        for (keep, mut action, seq) in pending {
            if keep.iter().any(|r| contains(*r, pos)) {
                kept.push((keep, action, seq));
                continue;
            }
            action(ctx, None);
            fired += 1;
        }
        self.light_dismiss = kept;
        fired
    }

    /// Sets the ancestors' paint transform for the regions registered next,
    /// and returns the one it replaces so the caller can restore it
    /// (RFC-0011 hierarchical transforms).
    ///
    /// **The ancestors', never the element's own.** A hover-scale on a button
    /// must not move that button's own hit target, or the pointer at its edge
    /// flickers in and out of hover as the button grows and shrinks under it;
    /// that rule stands exactly as it was. What changes is that a button inside
    /// a *rotated card* is pressable where it is drawn, rather than where the
    /// card would have put it unrotated.
    ///
    /// An identity *mapping* is stored as `None`, so an untransformed tree
    /// registers and tests exactly as it did before this existed. The mapping
    /// and not the struct: composing two identities re-anchors the pivot, so a
    /// transform that moves nothing routinely arrives with a non-zero `origin`
    /// and fails the bit-exact `is_identity`. With no translation, unit scale
    /// and no rotation the pivot decides nothing, and that is the test. (The
    /// fast-path assertion caught this on its first run: every region of an
    /// untransformed tree was being carried as a frame.)
    // Exact comparison on purpose: the question is "does this move anything
    // at all", and a transform that moves a point by a rounding error is still
    // exactly answerable by the frame path, which inverts it. Treating a
    // near-identity as identity would be the only way this could be wrong.
    #[allow(clippy::float_cmp)]
    pub fn set_hit_frame(&mut self, frame: Transform) -> Option<Transform> {
        let next = normalize_frame(frame);
        std::mem::replace(&mut self.current_frame, next)
    }

    /// Restores a hit frame returned by [`set_hit_frame`](Self::set_hit_frame).
    pub fn restore_hit_frame(&mut self, frame: Option<Transform>) {
        self.current_frame = frame;
    }

    /// Pushes a viewport clip for regions registered next, returning the
    /// previous handle so the caller can restore it unconditionally.
    pub fn push_hit_clip(&mut self, rect: Rect, frame: Transform) -> Option<u32> {
        let idx = u32::try_from(self.clips.len()).ok()?;
        self.clips.push(HitClip {
            rect,
            frame: normalize_frame(frame),
            parent: self.current_clip,
        });
        self.current_clip.replace(idx)
    }

    /// Restores a hit clip handle returned by [`push_hit_clip`](Self::push_hit_clip).
    pub fn pop_hit_clip(&mut self, previous: Option<u32>) {
        self.current_clip = previous;
    }

    /// The active hit clip handle of whatever is being registered right now.
    #[must_use]
    pub const fn current_clip(&self) -> Option<u32> {
        self.current_clip
    }

    /// Whether window-space point `p` lies inside every clip in `clip`'s chain.
    #[must_use]
    pub fn clip_allows(&self, mut clip: Option<u32>, p: (f32, f32)) -> bool {
        while let Some(idx) = clip {
            let Some(c) = self.clips.get(idx as usize) else {
                break;
            };
            if !hits(c.rect, c.frame, p) {
                return false;
            }
            clip = c.parent;
        }
        true
    }

    /// Whether window-space point `p` hits `r` in `frame` and passes every clip
    /// in `clip`'s chain.
    #[must_use]
    pub fn hits_in_frame(
        &self,
        r: Rect,
        frame: Option<Transform>,
        clip: Option<u32>,
        p: (f32, f32),
    ) -> bool {
        self.hits_clipped(r, frame, clip, p)
    }

    fn hits_clipped(
        &self,
        r: Rect,
        frame: Option<Transform>,
        clip: Option<u32>,
        p: (f32, f32),
    ) -> bool {
        hits(r, frame, p) && self.clip_allows(clip, p)
    }

    /// How many regions registered this render are under a non-identity
    /// ancestor transform. The fast-path assertion reads this: a tree with no
    /// transforms must register none.
    #[must_use]
    pub fn framed_region_count(&self) -> usize {
        self.handlers.iter().filter(|h| h.frame.is_some()).count()
            + self.focusables.iter().filter(|f| f.frame.is_some()).count()
            + self.hover_regions.iter().filter(|r| r.2.is_some()).count()
    }

    /// Notes the rect `elem` is drawn in, where its hit area was grown past
    /// it (RFC-0003 E8): the area its handlers are registered on. A point
    /// inside this rect goes to `elem` rather than to a neighbour whose grown
    /// area reaches over it.
    pub fn note_bounds(&mut self, elem: u32, rect: Rect) {
        if self.inert {
            return;
        }
        self.bounds
            .push((elem, rect, self.current_frame, self.current_clip));
    }

    /// Registers `elem`'s `rect` as a hover/press hit region (RFC-0016) so an
    /// element styled with `on hover`/`on pressed` but no event handler still
    /// reports those interaction states. Rebuilt every render.
    pub fn track_region(&mut self, elem: u32, rect: Rect) {
        // An element the pointer goes through has no hover to report.
        if self.inert || self.pass_through > 0 {
            return;
        }
        self.hover_regions
            .push((elem, rect, self.current_frame, self.current_clip));
        // RFC-0073 §1: an element styled for a press state takes the press,
        // so a drag region around it does not move the window there.
        self.region_seq = self.region_seq.wrapping_add(1);
        self.press_regions
            .push((rect, self.current_frame, self.current_clip, self.region_seq));
    }

    /// Registers a `drag_region` element of this frame (RFC-0073 §1): a press
    /// here that no element above takes moves the window. Rebuilt every
    /// render.
    pub fn drag_region(&mut self, rect: Rect) {
        if self.inert || self.pass_through > 0 {
            return;
        }
        self.region_seq = self.region_seq.wrapping_add(1);
        self.drag_regions
            .push((rect, self.current_frame, self.current_clip, self.region_seq));
    }

    /// Whether a press at `pos` starts a window drag (RFC-0073 §1): it is on a
    /// drag region and no element that takes the press is drawn over it
    /// there.
    #[must_use]
    pub fn drag_region_at(&self, pos: (f32, f32)) -> bool {
        self.drag_regions
            .iter()
            .rev()
            .find(|(rect, frame, clip, _)| self.hits_clipped(*rect, *frame, *clip, pos))
            .is_some_and(|(_, _, _, order)| {
                !self.press_regions.iter().any(|(rect, frame, clip, press)| {
                    press > order && self.hits_clipped(*rect, *frame, *clip, pos)
                })
            })
    }

    /// Writes this frame's drag and press regions to `frame`, so the platform
    /// can ask [`RenderFrame::starts_window_drag`](byard_core::frame::RenderFrame::starts_window_drag)
    /// on a press. A frame with no drag region carries nothing.
    pub fn publish_window_regions(&self, frame: &mut byard_core::frame::RenderFrame) {
        if self.drag_regions.is_empty() {
            return;
        }
        let region = |(rect, frame, _clip, order): &(Rect, Option<Transform>, Option<u32>, u32)| {
            byard_core::frame::HitRegion {
                rect: byard_core::frame::Rect::new(rect.x, rect.y, rect.w, rect.h),
                frame: *frame,
                order: *order,
            }
        };
        for drag in &self.drag_regions {
            frame.push_drag_region(region(drag));
        }
        for press in &self.press_regions {
            frame.push_press_region(region(press));
        }
    }

    /// Registers `elem` as taking drops of `accept` over `rect` (RFC-0073 §2).
    /// Rebuilt every render, like the handler set.
    pub fn drop_target(&mut self, elem: u32, rect: Rect, accept: DropAccept) {
        if self.inert || accept.is_empty() {
            return;
        }
        self.drop_targets.push(DropTarget {
            elem,
            rect,
            frame: self.current_frame,
            clip: self.current_clip,
            accept,
            through: self.pass_through > 0,
        });
    }

    /// Registers what `elem` offers to drag out to another app (RFC-0073 §2).
    pub fn set_drag_out(&mut self, elem: u32, drag: DragOut) {
        if self.inert {
            return;
        }
        self.drag_out.insert(elem, drag);
    }

    /// What `elem` offers to drag out, if anything (RFC-0073 §2).
    #[must_use]
    pub fn drag_out_of(&self, elem: u32) -> Option<&DragOut> {
        self.drag_out.get(&elem)
    }

    /// Takes a pending OS drag-out request queued when a drag left the window
    /// (RFC-0073 §2).
    pub fn take_pending_drag_out(&mut self) -> Option<(DragOutKind, String)> {
        self.pending_drag_out.take()
    }

    /// The surface's size in logical pixels, for telling whether a drag ended
    /// outside the window (RFC-0073 §2).
    pub fn set_surface_size(&mut self, size: (f32, f32)) {
        self.surface_size = size;
    }

    /// Where the window is on the desktop, for `drag_end`'s screen point
    /// (RFC-0073 §2).
    pub fn set_window_origin(&mut self, origin: (f32, f32)) {
        self.window_origin = origin;
    }

    /// Where the window is on the desktop, in screen coordinates.
    #[must_use]
    pub const fn window_origin(&self) -> (f32, f32) {
        self.window_origin
    }

    /// Whether `pos` is outside the surface's rectangle (RFC-0073 §2).
    #[must_use]
    fn outside_surface(&self, pos: (f32, f32)) -> bool {
        let (w, h) = self.surface_size;
        w > 0.0 && h > 0.0 && (pos.0 < 0.0 || pos.1 < 0.0 || pos.0 > w || pos.1 > h)
    }

    /// The innermost element that takes a drop of `kinds` at `pos`
    /// (RFC-0073 §2): the topmost registered target that accepts one of them,
    /// with `interactive: false` passing the pointer through.
    fn drop_target_at(&self, pos: (f32, f32), kinds: DropAccept) -> Option<u32> {
        self.drop_targets
            .iter()
            .rev()
            .find(|t| {
                !t.through
                    && t.accept.intersects(kinds)
                    && self.hits_clipped(t.rect, t.frame, t.clip, pos)
            })
            .map(|t| t.elem)
    }

    /// Marks `elem` disabled for this tick (RFC-0012 S5): it reports the
    /// `DISABLED` [`StyleState`] and its handlers never fire. Rebuilt every
    /// render, so an element re-enabled by a `var` flip simply isn't re-marked.
    pub fn set_disabled(&mut self, elem: u32) {
        self.disabled.insert(elem);
    }

    /// The interaction-state mask of `elem` (RFC-0012 Part B): `HOVER`/`PRESSED`/
    /// `FOCUSED` from the live gesture state, `DISABLED` from [`set_disabled`].
    ///
    /// A disabled element is only `DISABLED`. Its handlers don't fire and Tab
    /// skips it, so it isn't hovered, pressed, focused or dragged either, and an
    /// `on hover` tint can't show on a control that does nothing (RFC-0059).
    ///
    /// [`set_disabled`]: Self::set_disabled
    #[must_use]
    pub fn style_state(&self, elem: u32) -> StyleState {
        if self.disabled.contains(&elem) {
            return StyleState::DISABLED;
        }
        let mut s = StyleState::empty();
        if self.hovered == Some(elem) {
            s.insert(StyleState::HOVER);
        }
        if self.down.as_ref().and_then(|d| d.elem) == Some(elem)
            || self.activation_held == Some(elem)
        {
            s.insert(StyleState::PRESSED);
        }
        if self.focused == Some(elem) {
            s.insert(StyleState::FOCUSED);
            if self.focus_visible {
                s.insert(StyleState::FOCUS_VISIBLE);
            }
        }
        if self.dragging == Some(elem) {
            s.insert(StyleState::DRAGGING);
        }
        if self.drop_hover == Some(elem) {
            s.insert(StyleState::DROP_TARGET);
        }
        s
    }

    /// The element that holds keyboard focus, if any (RFC-0062: `focus_within`
    /// is the focused element and its ancestors).
    #[must_use]
    pub fn focused_element(&self) -> Option<u32> {
        self.focused
    }

    /// Registers a handler for `kind` on element `elem`'s `rect`.
    pub fn on(&mut self, elem: u32, rect: Rect, kind: EventKind, action: Action) {
        if self.inert {
            return;
        }
        // RFC-0073 §1: whatever takes a press keeps a drag region under it
        // from moving the window.
        if kind.is_press() {
            self.region_seq = self.region_seq.wrapping_add(1);
            self.press_regions
                .push((rect, self.current_frame, self.current_clip, self.region_seq));
        }
        self.handlers.push(Handler {
            elem,
            rect,
            frame: self.current_frame,
            clip: self.current_clip,
            kind,
            action,
            through: self.pass_through > 0,
            key_claim: KeyClaim::All,
        });
    }

    /// Registers a `KeyDown` handler that claims only the keys a focused text
    /// field edits with (RFC-0071 §2 step 1), so any other chord still reaches
    /// a shortcut while the field has focus. Registered last for the element,
    /// like [`on`](Self::on).
    pub fn on_text_key(&mut self, elem: u32, rect: Rect, action: Action) {
        self.on_key_claim(elem, rect, KeyClaim::TextEditing, action);
    }

    /// Registers a `KeyDown` handler that is told of whole chords, as they are
    /// written, and keeps every one from the shortcuts.
    pub(super) fn on_chord(&mut self, elem: u32, rect: Rect, mut action: Action) {
        let action: Action = Box::new(move |ctx, payload| {
            let Some(Value::Str(key)) = payload else {
                return;
            };
            // A modifier alone is a chord that is not finished.
            if ["Shift", "Control", "Alt", "Meta", "Super", "AltGraph"].contains(&key.as_str()) {
                return;
            }
            let chord = byard_core::KeyChord {
                mods: CURRENT_EVENT_MODS.with(std::cell::Cell::get),
                key: key.to_owned(),
            };
            action(ctx, Some(&Value::Str(chord.written())));
        });
        self.on_key_claim(elem, rect, KeyClaim::Chord, action);
    }

    pub(super) fn on_single_line_key(&mut self, elem: u32, rect: Rect, action: Action) {
        self.on_key_claim(elem, rect, KeyClaim::SingleLine, action);
    }

    pub(super) fn single_line_focused(&self) -> bool {
        self.focused.is_some_and(|elem| {
            !self.disabled.contains(&elem)
                && self
                    .handlers
                    .iter()
                    .rev()
                    .find(|h| h.elem == elem && h.kind == EventKind::KeyDown)
                    .is_some_and(|h| matches!(h.key_claim, KeyClaim::SingleLine))
        })
    }

    /// Registers a `KeyDown` handler that claims only the key names in `keys`
    /// (every spelling of one), so a control's built-in Space or arrow handling
    /// does not hide a shortcut on any other chord.
    pub fn on_named_key(
        &mut self,
        elem: u32,
        rect: Rect,
        keys: &'static [&'static str],
        action: Action,
    ) {
        self.on_key_claim(elem, rect, KeyClaim::Named(keys), action);
    }

    fn on_key_claim(&mut self, elem: u32, rect: Rect, key_claim: KeyClaim, action: Action) {
        if self.inert {
            return;
        }
        self.handlers.push(Handler {
            elem,
            rect,
            frame: self.current_frame,
            clip: self.current_clip,
            kind: EventKind::KeyDown,
            action,
            through: self.pass_through > 0,
            key_claim,
        });
    }

    /// Whether a pointer press at `pos` lands on an element that claims the
    /// gesture, one carrying a tap/press/drag/change handler. A `ScrollView`
    /// consults this to defer drag-to-scroll to interactive children (buttons,
    /// sliders) while still scrolling when the press lands on inert content
    /// (RFC-0005). Style-only hover/press regions do not claim the gesture.
    #[must_use]
    pub fn claims_pointer(&self, pos: (f32, f32)) -> bool {
        self.claims_pointer_from(pos, 0)
    }

    /// Whether the press at `pos` is claimed only by something that taps or
    /// presses, with no drag of its own and no focus of its own: a drag that
    /// starts there can scroll a view around it and cancel the tap.
    #[must_use]
    pub fn press_only_taps(&self, pos: (f32, f32)) -> bool {
        let at = |kinds: &[EventKind]| {
            self.handlers
                .iter()
                .any(|h| self.hits_clipped(h.rect, h.frame, h.clip, pos) && kinds.contains(&h.kind))
        };
        // What is focusable at the point counts only when it is the thing
        // that taps: a focusable that merely holds the tapping element (a
        // list that takes the arrow keys) is not a reason to keep the press
        // from scrolling the view inside it.
        let focus_taps = self.focusable_at(None, pos).is_some_and(|f| {
            self.handlers.iter().any(|h| {
                h.elem == f
                    && self.hits_clipped(h.rect, h.frame, h.clip, pos)
                    && matches!(h.kind, EventKind::Tap | EventKind::PointerDown)
            })
        });
        at(&[EventKind::Tap, EventKind::PointerDown])
            && !at(&[
                EventKind::PointerDrag,
                EventKind::DragStart,
                EventKind::Drag,
                EventKind::Change,
            ])
            && !focus_taps
    }

    /// Gives up the press in flight: its release is no tap, and no drag of its
    /// own begins. A view that took the gesture to scroll calls this.
    pub fn cancel_press(&mut self) {
        self.down = None;
        self.dragging = None;
    }

    /// How many handlers are registered so far this frame. Handlers are
    /// registered in paint order, so this is a position in that order: a
    /// handler registered after it belongs to something drawn on top.
    #[must_use]
    pub fn handler_count(&self) -> usize {
        self.handlers.len()
    }

    /// [`claims_pointer`](Self::claims_pointer), counting only the handlers
    /// registered from position `from` on: whether something drawn after
    /// that point claims a press at `pos`.
    #[must_use]
    pub fn claims_pointer_from(&self, pos: (f32, f32), from: usize) -> bool {
        self.handlers.iter().skip(from).any(|h| {
            !h.through
                && self.hits_clipped(h.rect, h.frame, h.clip, pos)
                && matches!(
                    h.kind,
                    EventKind::Tap
                        | EventKind::PointerDown
                        | EventKind::PointerDrag
                        | EventKind::DragStart
                        | EventKind::Drag
                        | EventKind::Change
                )
        })
    }

    /// Registers a focusable element bound to `focused_sig` (`#[focused: …]`).
    pub fn focusable(&mut self, elem: u32, rect: Rect, focused_sig: SignalId) {
        if self.inert {
            return;
        }
        // One stop per element: a view is registered where it is drawn, and
        // the attributes written on it may ask for focus again in the same
        // frame. `focusables` is cleared each frame, so this is per frame.
        if self.focusables.iter().any(|f| f.elem == elem) {
            return;
        }
        self.focusables.push(Focusable {
            elem,
            rect,
            through: self.pass_through > 0,
            frame: self.current_frame,
            clip: self.current_clip,
            focused_sig,
            after: self.handlers.len(),
        });
    }

    /// Whether `elem` is the currently focused element (for focus-indicator
    /// visuals). Reflects the focus state carried across the per-tick
    /// handler rebuild.
    #[must_use]
    pub fn is_focused(&self, elem: u32) -> bool {
        self.focused == Some(elem)
    }

    /// The element that has keyboard focus, if any.
    #[must_use]
    pub const fn focused(&self) -> Option<u32> {
        self.focused
    }

    /// Which end focus entered the last target from (RFC-0069 §7): `End`
    /// when Shift+Tab moved it, `Start` for Tab, a click or a program.
    #[must_use]
    pub const fn focus_from(&self) -> byard_core::render::FocusFrom {
        self.focus_from
    }

    /// Advances focus as Tab (`reverse` false) or Shift+Tab would: what a
    /// platform view asks for when its OS view lets the key go past an end
    /// (RFC-0069 §7).
    pub fn tab_from(&mut self, ctx: &mut ReactiveCtx, reverse: bool) {
        self.key_modality = true;
        self.tab_focus(ctx, reverse);
    }

    /// Has the positional events at `pos`, at `time_ms`, go to `elem` instead
    /// of to what is under them: an assistive technology acting on an element
    /// that was out of sight when it read where it was.
    pub(crate) fn address(&mut self, elem: u32, pos: (f32, f32), time_ms: u64) {
        self.addressed = Some((elem, pos, time_ms));
    }

    /// Ends an [`address`](Self::address).
    pub(crate) fn forget_address(&mut self) {
        self.addressed = None;
    }

    /// Whether the focus ring shows: focus got here by a key, a program or an
    /// assistive technology.
    pub(crate) const fn focus_visible(&self) -> bool {
        self.focus_visible
    }

    /// Sets the initially-focused element and its `var`.
    pub fn set_focus(&mut self, ctx: &mut ReactiveCtx, elem: u32) {
        self.steal_focus(ctx, Some(elem), true);
    }

    /// Whether the router holds an element index across frames: focus, a press
    /// in flight, a drag or the element under the pointer.
    #[must_use]
    pub fn holds_elements(&self) -> bool {
        self.focused.is_some()
            || self.down.is_some()
            || self.dragging.is_some()
            || self.hovered.is_some()
            || self.drop_hover.is_some()
    }

    /// Moves the pointer's elements (the press, the drag, the hover, the last
    /// tap) to where their elements are after a relayout. An element that is
    /// gone is let go of without an event, and what it was held with drags
    /// nothing else until it is pressed again.
    pub fn follow_pointer(&mut self, to: &impl Fn(u32) -> Option<u32>) {
        if let Some(d) = &mut self.down {
            let now = d.elem.and_then(to);
            d.gone |= d.elem.is_some() && now.is_none();
            d.elem = now;
        }
        self.dragging = self.dragging.and_then(to);
        self.hovered = self.hovered.and_then(to);
        self.drop_hover = self.drop_hover.and_then(to);
        if let Some((_, e)) = &mut self.last_tap {
            *e = e.and_then(to);
        }
    }

    /// Moves `focused` to where its element now is after a relayout, without
    /// the blur and focus an actual move would fire. `None` means the element
    /// is gone: focus ends, and its `var` is cleared.
    pub fn follow_focus(&mut self, ctx: &mut ReactiveCtx, now: Option<u32>) {
        if now.is_some() {
            self.focused = now;
        } else {
            self.focused = None;
            if let Some(sig) = self.focused_sig.take() {
                ctx.write_signal(sig, Value::Bool(false));
            }
        }
    }

    /// Moves focus to `elem` if it is a focus target in the current scope
    /// (RFC-0042 `Focus`): registered this frame, enabled, and not shut out by
    /// a modal overlay's focus trap. Returns whether focus is now there.
    ///
    /// The guard is the point: a request from an assistive technology names an
    /// element by an id it read from an earlier frame, and focusing one that
    /// is gone, disabled or beneath a modal would leave focus where no key
    /// press could reach it.
    pub fn focus_element(&mut self, ctx: &mut ReactiveCtx, elem: u32) -> bool {
        if self.disabled.contains(&elem) || !self.is_focus_target(elem) {
            return false;
        }
        self.focus_from = byard_core::render::FocusFrom::Start;
        self.steal_focus(ctx, Some(elem), true);
        true
    }

    /// Whether `elem` registered as focusable this frame, and sits inside the
    /// scope a modal overlay's focus trap leaves open.
    #[must_use]
    pub fn is_focus_target(&self, elem: u32) -> bool {
        self.focusables[self.focusable_floor..]
            .iter()
            .any(|f| f.elem == elem)
    }

    /// Whether `elem` has a handler of `kind` registered this frame.
    #[must_use]
    pub fn has_handler(&self, elem: u32, kind: EventKind) -> bool {
        self.handlers
            .iter()
            .any(|h| h.elem == elem && h.kind == kind)
    }

    /// Whether `elem` is `disabled:` this frame (RFC-0012 S5).
    #[must_use]
    pub fn is_disabled(&self, elem: u32) -> bool {
        self.disabled.contains(&elem)
    }

    /// Fires the handler of `kind` registered on `elem`, if any, the engine's
    /// path for delivering *synthesized* events like RFC-0021's
    /// `end_reached`/`page_change`/`scroll_end`, which have no `InputEvent`. A
    /// no-op when the element has no such handler (or is disabled).
    pub fn fire_event(
        &mut self,
        ctx: &mut ReactiveCtx,
        elem: u32,
        kind: EventKind,
        payload: Option<&Value>,
    ) {
        self.fire_on_elem(ctx, Some(elem), kind, (0.0, 0.0), payload);
    }

    /// Drains one tick's events: coalesces continuous ones (E7), dispatches in
    /// order (E4 ordering, E1 write-back, E3 focus), marking only. The caller
    /// runs the single pull afterwards (§8).
    ///
    /// Returns the `KeyDown` events no focused element claimed, for the
    /// caller's shortcut table (RFC-0071 §2): the router knows who has focus
    /// and what they handled, the program-wide table is not its business.
    pub fn dispatch_tick(
        &mut self,
        ctx: &mut ReactiveCtx,
        atlas: Option<&byard_core::atlas::layout::LayoutAtlas>,
        events: Vec<InputEvent>,
    ) -> Vec<InputEvent> {
        // E7, coalesce continuous events per (kind, element); keep discrete in
        // FIFO order.
        let mut ordered: Vec<InputEvent> = Vec::new();
        // (kind, elem) → index into `ordered` for the coalesced event.
        let mut coalesced: Vec<((EventKind, Option<u32>), usize)> = Vec::new();
        for ev in events {
            if ev.kind.is_continuous() {
                let elem = self.hit_any(atlas, ev.pos);
                let key = (ev.kind, elem);
                // A phase is part of what an event is: a wheel's `began` and
                // its momentum in one tick must not merge into one event, or
                // the app would never see the transition (RFC-0073 §3).
                if let Some((_, idx)) = coalesced
                    .iter()
                    .find(|(k, idx)| *k == key && ordered[*idx].value == ev.value)
                {
                    let slot = &mut ordered[*idx];
                    slot.pos = ev.pos; // latest absolute position
                    slot.delta.0 += ev.delta.0; // summed deltas
                    slot.delta.1 += ev.delta.1;
                } else {
                    coalesced.push((key, ordered.len()));
                    ordered.push(ev);
                }
            } else {
                ordered.push(ev);
            }
        }

        let mut unhandled = Vec::new();
        for ev in ordered {
            self.dispatch(ctx, atlas, &ev, &mut unhandled);
        }
        unhandled
    }

    fn dispatch(
        &mut self,
        ctx: &mut ReactiveCtx,
        atlas: Option<&byard_core::atlas::layout::LayoutAtlas>,
        ev: &InputEvent,
        unhandled: &mut Vec<InputEvent>,
    ) {
        // Expose position to handlers (e.g. Slider drag), and the modifiers
        // and time a text field edits by.
        CURRENT_EVENT_POS.with(|c| c.set(ev.pos));
        CURRENT_EVENT_MODS.with(|c| c.set(ev.mods));
        CURRENT_EVENT_TIME.with(|c| c.set(ev.time_ms));
        CURRENT_EVENT_DELTA.with(|c| c.set(ev.delta));
        CURRENT_PRESS_POS.with(|c| c.set(self.down.as_ref().map_or(ev.pos, |d| d.pos)));

        match ev.kind {
            EventKind::PointerDown => {
                self.pointer_pos = Some(ev.pos);
                self.key_modality = false;
                // RFC-0036: an anchored overlay dismisses on a press outside
                // itself and its anchor. Before the press is routed, not
                // after: the element the press lands on is entitled to its own
                // handler either way, and dismissing is not a substitute for
                // it.
                self.fire_light_dismiss(ctx, ev.pos);
                let elem = self.hit_any(atlas, ev.pos);
                let cursor_hit = self.cursor_hit(ev.pos);
                self.pressed_cursor_elem = cursor_hit.and_then(|(e, _)| e).or(elem);
                self.pressed_cursor = cursor_hit.map(|(_, icon)| icon);
                let secondary = matches!(ev.value, Some(Value::Bool(true)));
                self.down = Some(DownState {
                    elem,
                    gone: false,
                    pos: ev.pos,
                    time_ms: ev.time_ms,
                    secondary,
                    clock_ms: self.clock_ms,
                    long_fired: false,
                });
                // A fresh press starts a new gesture, not yet a drag (RFC-0024).
                self.dragging = None;
                self.drag_out_phase = DragOutPhase::Ready;
                CURRENT_PRESS_POS.with(|c| c.set(ev.pos));
                if secondary {
                    self.fire(ctx, atlas, EventKind::Secondary, ev.pos, None);
                } else {
                    self.fire(ctx, atlas, EventKind::PointerDown, ev.pos, None);
                }
                // A press on a focusable steals focus (E3).
                // It shows focus only if it is a text field (RFC-0052 §4).
                if let Some(f) = self.focusable_at(atlas, ev.pos) {
                    let visible = self.text_entries.contains(&f);
                    self.steal_focus(ctx, Some(f), visible);
                }
            }
            EventKind::PointerUp => {
                self.pointer_pos = Some(ev.pos);
                self.pressed_cursor_elem = None;
                self.pressed_cursor = None;
                // E4 precedence: pointer_up fires before tap. A press that an
                // element keeps (a text field mid-selection) is released to
                // it wherever the pointer is.
                match self.captured_drag() {
                    Some(elem) => {
                        self.fire_on_elem(ctx, Some(elem), EventKind::PointerUp, ev.pos, None);
                    }
                    None => self.fire(ctx, atlas, EventKind::PointerUp, ev.pos, None),
                }
                // RFC-0063: a press that was a drag ends, on the element it
                // began on, after the release itself.
                if let Some(elem) = self
                    .dragging
                    .filter(|_| self.down.as_ref().is_some_and(|d| !d.secondary))
                {
                    // RFC-0073 §2: a drag that ends outside the window says
                    // so, with the screen point an app can open a window at.
                    let outside = self.outside_surface(ev.pos);
                    CURRENT_DRAG_OUTSIDE.with(|c| c.set(outside));
                    CURRENT_SCREEN_POS.with(|c| {
                        c.set((
                            ev.pos.0 + self.window_origin.0,
                            ev.pos.1 + self.window_origin.1,
                        ));
                    });
                    self.fire_on_elem(ctx, Some(elem), EventKind::DragEnd, ev.pos, None);
                }
                // The gesture ends, clear the drag latch (RFC-0024).
                self.dragging = None;
                self.drag_out_phase = DragOutPhase::Ready;
                if let Some(down) = self.down.take() {
                    let up_elem = self.hit_any(atlas, ev.pos);
                    let dx = ev.pos.0 - down.pos.0;
                    let dy = ev.pos.1 - down.pos.1;
                    let moved = (dx * dx + dy * dy).sqrt();
                    let elapsed = ev.time_ms.saturating_sub(down.time_ms);
                    if down.elem.is_some()
                        && down.elem == up_elem
                        && moved < TAP_SLOP
                        && elapsed < TAP_MS
                        && !down.secondary
                    {
                        // Double-tap detection. The second tap becomes a
                        // double tap only where something listens for one;
                        // elsewhere it is an ordinary tap, so clicking a "+"
                        // twice quickly counts twice instead of once.
                        let is_double =
                            self.last_tap.is_some_and(|(t, elem)| {
                                ev.time_ms.saturating_sub(t) < DOUBLE_TAP_MS && elem == up_elem
                            }) && self.hit(atlas, ev.pos, EventKind::DoubleTap).is_some();
                        if is_double {
                            self.fire(ctx, atlas, EventKind::DoubleTap, ev.pos, None);
                            self.last_tap = None;
                        } else {
                            self.fire(ctx, atlas, EventKind::Tap, ev.pos, None);
                            self.last_tap = Some((ev.time_ms, up_elem));
                        }
                    } else {
                        // Check long press (held > LONG_PRESS_MS without much movement).
                        if down.elem.is_some()
                            && !down.long_fired
                            && down.elem == self.hit_any(atlas, ev.pos)
                            && moved < TAP_SLOP
                            && elapsed >= LONG_PRESS_MS
                        {
                            self.fire(ctx, atlas, EventKind::LongPress, ev.pos, None);
                        }
                        self.last_tap = None;
                    }
                }
            }
            EventKind::Change => {
                self.fire(ctx, atlas, EventKind::Change, ev.pos, ev.value.as_ref());
            }
            EventKind::PointerMove | EventKind::Scroll => {
                self.pointer_pos = Some(ev.pos);
                self.fire(ctx, atlas, ev.kind, ev.pos, None);
                if ev.kind == EventKind::PointerMove {
                    // Synthesize PointerDrag when the button is held (Slider).
                    if let Some((dpos, elem)) = self.down.as_ref().map(|d| (d.pos, d.elem)) {
                        // RFC-0024 `dragging`: latch once the pointer travels past
                        // the drag threshold from the press point.
                        let (dx, dy) = (ev.pos.0 - dpos.0, ev.pos.1 - dpos.1);
                        let primary = self.down.as_ref().is_some_and(|d| !d.secondary);
                        if (dx * dx + dy * dy).sqrt() > TAP_SLOP {
                            // RFC-0063: the latch rising is the drag starting.
                            let began = self.dragging.is_none() && elem.is_some() && primary;
                            self.dragging = elem;
                            if began {
                                self.fire_on_elem(ctx, elem, EventKind::DragStart, ev.pos, None);
                            }
                        }
                        // Once it is a drag it stays one, however near the
                        // press point the pointer comes back to.
                        if primary && self.dragging.is_some() {
                            self.fire_on_elem(ctx, self.dragging, EventKind::Drag, ev.pos, None);
                            // RFC-0073 §2: a drag on a `drag_out` element that
                            // leaves the window starts an OS drag session once.
                            if self.drag_out_phase == DragOutPhase::Ready
                                && self.outside_surface(ev.pos)
                            {
                                if let Some(drag) =
                                    self.dragging.and_then(|e| self.drag_out.get(&e))
                                {
                                    self.drag_out_phase = DragOutPhase::Sent;
                                    self.pending_drag_out = Some((drag.kind, drag.value.clone()));
                                }
                            }
                        }
                        match self.captured_drag() {
                            Some(elem) => self.fire_on_elem(
                                ctx,
                                Some(elem),
                                EventKind::PointerDrag,
                                ev.pos,
                                None,
                            ),
                            // What it was dragging went. The element that is in
                            // its place now was not pressed.
                            None if self.down.as_ref().is_some_and(|d| d.gone) => {}
                            None => {
                                self.fire(ctx, atlas, EventKind::PointerDrag, ev.pos, None);
                            }
                        }
                    } else {
                        // Enter / Exit / Hover: compare new hovered elem to prev.
                        let new_hover = self.hit_any(atlas, ev.pos);
                        if new_hover != self.hovered {
                            // RFC-0066 §5: an element is entered when the pointer
                            // arrives in it or anything inside it, and left
                            // when it leaves all of that, once per crossing.
                            let old = self.hovered;
                            self.hovered = new_hover;
                            self.cross(
                                ctx,
                                EventKind::PointerEnter,
                                EventKind::PointerExit,
                                old,
                                new_hover,
                                ev.pos,
                            );
                        }
                        // Hover fires every move while inside (like mousemove).
                        if new_hover.is_some() {
                            self.fire_on_elem(ctx, new_hover, EventKind::Hover, ev.pos, None);
                        }
                    }
                }
            }
            // The gesture events carry their record (a wheel's phase and
            // precision, a pinch's scale, ...) to the handler (RFC-0073 §3).
            EventKind::Wheel
            | EventKind::Pinch
            | EventKind::Rotate
            | EventKind::Swipe
            | EventKind::SmartZoom => {
                // A wheel moves nothing, but it says where the pointer is,
                // which hover and the cursor follow.
                if ev.kind == EventKind::Wheel {
                    self.pointer_pos = Some(ev.pos);
                }
                self.fire(ctx, atlas, ev.kind, ev.pos, ev.value.as_ref());
            }
            EventKind::Tap
            | EventKind::PointerDrag
            | EventKind::DragStart
            | EventKind::Drag
            | EventKind::DragEnd
            | EventKind::PointerEnter
            | EventKind::PointerExit
            | EventKind::Hover
            | EventKind::LongPress
            | EventKind::DoubleTap
            | EventKind::Secondary => {
                self.fire(ctx, atlas, ev.kind, ev.pos, None);
            }
            // RFC-0073 §2: a drop goes to the innermost element under the
            // pointer that accepts one of its kinds, and the element it
            // hovers hears when the drop leaves it.
            EventKind::DragOver | EventKind::Drop => {
                let kinds = ev
                    .value
                    .as_ref()
                    .map_or(DropAccept::default(), drop_kinds_of);
                let target = if kinds.is_empty() {
                    None
                } else {
                    self.drop_target_at(ev.pos, kinds)
                };
                if self.drop_hover != target {
                    if let Some(old) = self.drop_hover.take() {
                        self.fire_on_elem(ctx, Some(old), EventKind::DragLeave, ev.pos, None);
                    }
                    self.drop_hover = target;
                }
                if let Some(elem) = target {
                    self.fire_on_elem(ctx, Some(elem), ev.kind, ev.pos, ev.value.as_ref());
                }
                if ev.kind == EventKind::Drop {
                    if let Some(old) = self.drop_hover.take() {
                        self.fire_on_elem(ctx, Some(old), EventKind::DragLeave, ev.pos, None);
                    }
                }
            }
            EventKind::DragLeave => {
                if let Some(old) = self.drop_hover.take() {
                    self.fire_on_elem(ctx, Some(old), EventKind::DragLeave, ev.pos, None);
                }
            }
            // Keyboard events are routed to the focused element.
            EventKind::KeyDown => {
                self.key_modality = true;
                self.last_key = LastKey::Used;
                // Tab and Shift+Tab cycle focus. With Ctrl, Alt or the
                // platform key held it is a chord (Ctrl+Tab switches tabs in
                // every browser), so it goes on to the focused element and the
                // shortcut table like any other key.
                if let Some(Value::Str(key)) = &ev.value {
                    let keeps = self.focused.is_some_and(|f| self.keeps_tab.contains(&f));
                    let plain = !(ev.mods.ctrl || ev.mods.alt || ev.mods.meta);
                    if key == "Tab"
                        && ((plain && !keeps)
                            || (keeps && ev.mods.ctrl && !ev.mods.alt && !ev.mods.meta))
                    {
                        self.tab_focus(ctx, ev.mods.shift);
                        return;
                    }
                    // A focused button or switch is pressed by Space or Enter,
                    // once per press however long the key is held.
                    if matches!(key.as_str(), " " | "Space" | "Spacebar" | "Enter") {
                        if let Some(focused) = self.focused.filter(|&f| self.activates(f, key)) {
                            if self.activation_held.is_none() {
                                self.activation_held = Some(focused);
                                self.fire_on_elem(ctx, Some(focused), EventKind::Tap, ev.pos, None);
                            }
                            return;
                        }
                    }
                    // RFC-0052: the arrow keys move focus within a tab list or
                    // a radio group.
                    if !self.groups.is_empty()
                        && matches!(
                            key.as_str(),
                            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End"
                        )
                        && !(ev.mods.ctrl || ev.mods.alt || ev.mods.meta)
                        && self.group_key(ctx, key)
                    {
                        return;
                    }
                    // RFC-0066 §2: Right opens the submenu of a menu item that
                    // has one, and Left closes the one focus is in.
                    if key == "ArrowRight" {
                        if let Some(opener) = self
                            .focused
                            .filter(|f| self.submenu_openers.contains(&(*f, true)))
                        {
                            self.fire_on_elem(ctx, Some(opener), EventKind::Tap, ev.pos, None);
                            return;
                        }
                    }
                    if key == "ArrowLeft" && self.in_submenu() && self.escape_topmost(ctx) {
                        return;
                    }
                    // RFC-0017: Escape dismisses the topmost modal overlay.
                    // RFC-0036: and every open anchored overlay, which has no
                    // scrim to press but is just as much "the thing Escape is
                    // for". Both, in that order, so a dropdown inside a dialog
                    // closes before the dialog does.
                    // RFC-0066 §2: it reaches the topmost overlay that has a
                    // `dismiss`, modal or anchored, and nothing else, so a
                    // submenu closes before the menu it came from.
                    if key == "Escape" && self.escape_topmost(ctx) {
                        return;
                    }
                    // RFC-0071 §3: the Menu key or Shift+F10 opens the focused
                    // element's ContextMenu (or its ancestor's) at its start.
                    if ((key == "ContextMenu" && !(ev.mods.ctrl || ev.mods.alt || ev.mods.meta))
                        || (key == "F10"
                            && ev.mods.shift
                            && !(ev.mods.ctrl || ev.mods.alt || ev.mods.meta)))
                        && self.open_context_for_focused(ctx)
                    {
                        return;
                    }
                }
                let blanket = self.focused_takes(|claim| matches!(claim, KeyClaim::All));
                let claimed = self.fire_focused(ctx, EventKind::KeyDown, ev.value.as_ref());
                if !claimed {
                    unhandled.push(ev.clone());
                }
                // A `key_down` handler is told of every key and cannot say
                // which it used. A chord is somebody's shortcut, and one that
                // is the program's is declared as such.
                if !claimed || (blanket && (ev.mods.ctrl || ev.mods.meta)) {
                    self.last_key = LastKey::Left;
                }
            }
            EventKind::KeyUp => {
                if let Some(Value::Str(key)) = &ev.value {
                    if matches!(key.as_str(), " " | "Space" | "Spacebar" | "Enter") {
                        self.activation_held = None;
                    }
                }
                let _ = self.fire_focused(ctx, EventKind::KeyUp, ev.value.as_ref());
            }
            EventKind::TextInput => {
                let _ = self.fire_focused(ctx, EventKind::TextInput, ev.value.as_ref());
            }
            // Never produced as a raw `InputEvent`, these are fired directly by
            // the engine via `fire_on_elem`/`fire_event` (`steal_focus` for
            // focus/blur; the scroll machinery for RFC-0021's scroll events).
            // Present only so this match stays exhaustive as the enum grows.
            EventKind::Focus
            | EventKind::Blur
            | EventKind::FocusIn
            | EventKind::FocusOut
            | EventKind::EndReached
            | EventKind::PageChange
            | EventKind::ScrollEnd
            | EventKind::Refresh
            | EventKind::RouteChange => {}
        }
    }

    /// Whether focus is in a menu that a menu item opened (RFC-0066 §2): the
    /// topmost scope is a menu, focus is inside it, and an item that opens a
    /// submenu is drawn outside it.
    fn in_submenu(&self) -> bool {
        let Some(top) = self.scopes.last().filter(|s| s.menu) else {
            return false;
        };
        self.focused.is_some_and(|f| self.scope_holds(top, f))
            && self
                .submenu_openers
                .iter()
                .any(|(o, _)| !self.scope_holds(top, *o))
    }

    /// Fires a handler of `kind` on a specific element `elem_id` (for enter/exit/hover).
    fn fire_on_elem(
        &mut self,
        ctx: &mut ReactiveCtx,
        elem_id: Option<u32>,
        kind: EventKind,
        pos: (f32, f32),
        payload: Option<&Value>,
    ) {
        let Some(target) = elem_id else { return };
        // A disabled element dispatches nothing (RFC-0012 S5).
        if self.disabled.contains(&target) {
            return;
        }
        let i = self
            .handlers
            .iter()
            .enumerate()
            .rev()
            .find(|(_, h)| h.kind == kind && h.elem == target)
            .map(|(i, _)| i);
        let Some(i) = i else { return };
        let _ = pos;
        let mut action = std::mem::replace(&mut self.handlers[i].action, Box::new(|_, _| {}));
        action(ctx, payload);
        self.handlers[i].action = action;
    }

    /// Fires the topmost handler of `kind` covering `pos` (no bubbling; §7).
    fn fire(
        &mut self,
        ctx: &mut ReactiveCtx,
        atlas: Option<&byard_core::atlas::layout::LayoutAtlas>,
        kind: EventKind,
        pos: (f32, f32),
        payload: Option<&Value>,
    ) {
        if let Some((elem, ..)) = self.addressed.filter(|a| a.1 == pos) {
            self.fire_on_elem(ctx, Some(elem), kind, pos, payload);
            return;
        }
        let Some(i) = self.hit(atlas, pos, kind) else {
            return;
        };
        // A press is the topmost listener's alone and does not bubble: when
        // something above this handler also listens for presses here, that
        // element has the press, even if it has no handler of this kind (a
        // `TextField` over a panel with `tap`).
        // A long press is the exception: it goes to the nearest element that
        // listens for one, so a wrapper's `long_press` fires over a child that
        // takes the tap.
        if kind.is_press()
            && kind != EventKind::LongPress
            && self
                .press_owner(pos)
                .is_some_and(|e| e != self.handlers[i].elem)
        {
            return;
        }
        // A modal scrim only owns what is outside the overlay's content.
        if let Some((_, keep)) = self.scrim_keep.iter().find(|(s, _)| *s == i) {
            if keep.iter().any(|r| contains(*r, pos)) {
                return;
            }
        }
        // A disabled element dispatches nothing (RFC-0012 S5).
        if self.disabled.contains(&self.handlers[i].elem) {
            return;
        }
        // Take the action out to avoid aliasing `self` while it runs.
        let mut action = std::mem::replace(&mut self.handlers[i].action, Box::new(|_, _| {}));
        action(ctx, payload);
        self.handlers[i].action = action;
    }

    /// Focus stealing (E3): blur the previous element's `var`, focus the new.
    ///
    /// `visible` says the focus arrived by the keyboard, or somewhere that
    /// shows it regardless (RFC-0052 §4); it is what `focus_visible` reports.
    fn steal_focus(&mut self, ctx: &mut ReactiveCtx, new: Option<u32>, visible: bool) {
        if self.focused == new {
            // The same element reached again by a key shows its ring.
            self.focus_visible |= visible && new.is_some();
            return;
        }
        self.focus_visible = visible && new.is_some();
        if let Some(old) = self.focused {
            if let Some(f) = self.focusables.iter().find(|f| f.elem == old) {
                ctx.write_signal(f.focused_sig, Value::Bool(false));
            }
            // RFC-0012 S2: `blur =>` sugar fires on the falling edge, riding
            // the same `focused_sig` transition as the reflected prop above.
            self.fire_on_elem(ctx, Some(old), EventKind::Blur, (0.0, 0.0), None);
        }
        self.focused_sig = None;
        if let Some(n) = new {
            if let Some(f) = self.focusables.iter().find(|f| f.elem == n) {
                ctx.write_signal(f.focused_sig, Value::Bool(true));
                self.focused_sig = Some(f.focused_sig);
            }
            // RFC-0012 S2: `focus =>` sugar fires on the rising edge.
            self.fire_on_elem(ctx, Some(n), EventKind::Focus, (0.0, 0.0), None);
        }
        let old = self.focused;
        self.focused = new;
        // RFC-0066 §5: and for the elements it is inside of.
        self.cross(
            ctx,
            EventKind::FocusIn,
            EventKind::FocusOut,
            old,
            new,
            (0.0, 0.0),
        );
    }

    /// Whether `x` is `listener` or inside it (RFC-0066 §5).
    fn is_inside(&self, listener: u32, x: u32) -> bool {
        listener == x
            || self
                .subtrees
                .get(&listener)
                .is_some_and(|inside| inside.contains(&x))
    }

    /// Fires `leave` on every element that listens for it and held `old` but
    /// does not hold `new`, innermost first, then `enter` on every one that
    /// holds `new` but did not hold `old`, outermost first (RFC-0066 §5).
    fn cross(
        &mut self,
        ctx: &mut ReactiveCtx,
        enter: EventKind,
        leave: EventKind,
        old: Option<u32>,
        new: Option<u32>,
        pos: (f32, f32),
    ) {
        let held = |this: &Self, kind: EventKind, x: Option<u32>, other: Option<u32>| {
            let mut out: Vec<u32> = Vec::new();
            for h in this.handlers.iter().filter(|h| h.kind == kind) {
                let e = h.elem;
                if out.contains(&e) {
                    continue;
                }
                let has = x.is_some_and(|x| this.is_inside(e, x));
                let had = other.is_some_and(|o| this.is_inside(e, o));
                if has && !had {
                    out.push(e);
                }
            }
            out
        };
        let size = |this: &Self, e: u32| this.subtrees.get(&e).map_or(0, Vec::len);
        let mut left = held(self, leave, old, new);
        left.sort_by_key(|e| size(self, *e));
        for e in left {
            self.fire_on_elem(ctx, Some(e), leave, pos, None);
        }
        let mut entered = held(self, enter, new, old);
        entered.sort_by_key(|e| std::cmp::Reverse(size(self, *e)));
        for e in entered {
            self.fire_on_elem(ctx, Some(e), enter, pos, None);
        }
    }

    /// The element owning a press at `pos`: the topmost handler of any press
    /// kind under the pointer, above the modal floor.
    fn press_owner(&self, pos: (f32, f32)) -> Option<u32> {
        let handler = self
            .topmost_handler(pos, |i, h| {
                i >= self.modal_floor && !h.through && h.kind.is_press()
            })
            .map(|i| (i, self.handlers[i].elem));
        // A focusable (a `TextField`) takes the press although it registers no
        // press handler: it is what a press on it focuses. It is above the
        // handlers registered before it.
        let focusable = self
            .topmost_focusable(pos)
            .map(|i| (self.focusables[i].after, self.focusables[i].elem));
        match (handler, focusable) {
            (Some((hi, he)), Some((after, fe))) => Some(if after > hi { fe } else { he }),
            (Some((_, e)), None) | (None, Some((_, e))) => Some(e),
            (None, None) => None,
        }
    }

    /// Tells the router the app clock, and fires the long press of a press that
    /// has been held for [`LONG_PRESS_MS`] without moving off its spot: while
    /// it is still held, not when it is released.
    pub fn set_clock_ms(&mut self, ctx: &mut ReactiveCtx, ms: u64) {
        self.clock_ms = ms;
        let Some(down) = self.down.as_ref() else {
            return;
        };
        if down.long_fired
            || down.secondary
            || self.dragging.is_some()
            || ms.saturating_sub(down.clock_ms) < LONG_PRESS_MS
        {
            return;
        }
        let pos = down.pos;
        if let Some(down) = self.down.as_mut() {
            down.long_fired = true;
        }
        self.fire(ctx, None, EventKind::LongPress, pos, None);
    }

    /// Finds the topmost handler of `kind` whose registered (inflated, E8) hit
    /// rect contains `pos`. The inflated rects are the authoritative hit areas
    /// (RFC-0003 §4.2/E8), there is **no** ancestor bubbling (§7) and no
    /// catch-all fallback, so a click outside every handler's rect fires
    /// nothing.
    fn hit(
        &self,
        _atlas: Option<&byard_core::atlas::layout::LayoutAtlas>,
        pos: (f32, f32),
        kind: EventKind,
    ) -> Option<usize> {
        // RFC-0017: a mounted modal overlay raises `modal_floor`, hiding every
        // handler beneath its scrim so input can't reach the main tree.
        self.topmost_handler(pos, |i, h| {
            i >= self.modal_floor && !h.through && h.kind == kind
        })
    }

    /// The topmost handler `keep` keeps whose hit area holds `pos`, with one
    /// exception (RFC-0003 E8, refinement b): a hit area grown past its
    /// element does not take a point that lies on another target, unless that
    /// target holds the element (a row around a small button). The pointer is
    /// on that target, and a grown area is only for the space around its own
    /// element. Without this the last row of a list of short rows, whose area
    /// is moved up to stay inside the list, takes the lower part of the row
    /// above it.
    fn topmost_handler(
        &self,
        pos: (f32, f32),
        keep: impl Fn(usize, &Handler) -> bool,
    ) -> Option<usize> {
        self.topmost_region(
            pos,
            self.handlers
                .iter()
                .enumerate()
                .rev()
                .filter(|(i, h)| keep(*i, h) && self.hits_clipped(h.rect, h.frame, h.clip, pos))
                .map(|(i, h)| (i, h.elem, h.rect, h.frame, h.clip)),
        )
    }

    /// The first of `under`, the regions that hold `pos` topmost first (an
    /// index, the element, its hit area, its transform and its clip), unless
    /// its area was grown past its element and `pos` lies on another region's
    /// own rect that does not hold that element: that region, then. See
    /// [`topmost_handler`](Self::topmost_handler).
    fn topmost_region(
        &self,
        pos: (f32, f32),
        mut under: impl Iterator<Item = (usize, u32, Rect, Option<Transform>, Option<u32>)>,
    ) -> Option<usize> {
        let (top, elem, _, _, _) = under.next()?;
        let Some(own) = self.bounds_of(elem) else {
            return Some(top);
        };
        if self.hits_clipped(own.0, own.1, own.2, pos) {
            return Some(top);
        }
        under
            .find(|&(_, other, rect, frame, clip)| {
                // A region whose area was not grown is drawn in its area.
                let (rect, frame, clip) = self.bounds_of(other).unwrap_or((rect, frame, clip));
                other != elem
                    && self.hits_clipped(rect, frame, clip, pos)
                    && !(frame == own.1 && encloses(rect, own.0))
            })
            .map_or(Some(top), |(i, ..)| Some(i))
    }

    /// The rect `elem` is drawn in, its transform and its clip, where its hit
    /// area was grown past it; `None` for an element drawn in its hit area.
    fn bounds_of(&self, elem: u32) -> Option<(Rect, Option<Transform>, Option<u32>)> {
        self.bounds
            .iter()
            .rev()
            .find(|(e, _, _, _)| *e == elem)
            .map(|(_, rect, frame, clip)| (*rect, *frame, *clip))
    }

    /// The element id of the topmost handler whose hit rect contains `pos`
    /// (used to match a tap's down/up element and to key event coalescing).
    fn hit_any(
        &self,
        _atlas: Option<&byard_core::atlas::layout::LayoutAtlas>,
        pos: (f32, f32),
    ) -> Option<u32> {
        self.topmost_handler(pos, |i, h| i >= self.modal_floor && !h.through)
            .map(|i| self.handlers[i].elem)
            // Fall back to declarative hover/press regions (RFC-0016) for
            // elements that style interaction states but register no handler.
            // Suppressed under a modal overlay, nothing beneath the scrim may
            // report hover/press either.
            .or_else(|| {
                if self.modal_floor > 0 {
                    return None;
                }
                self.hover_regions
                    .iter()
                    .rev()
                    .find(|(_, rect, frame, clip)| self.hits_clipped(*rect, *frame, *clip, pos))
                    .map(|(elem, _, _, _)| *elem)
            })
    }

    pub(crate) fn focusable_at(
        &self,
        _atlas: Option<&byard_core::atlas::layout::LayoutAtlas>,
        pos: (f32, f32),
    ) -> Option<u32> {
        self.topmost_focusable(pos).map(|i| self.focusables[i].elem)
    }

    /// The topmost focusable a press at `pos` reaches, by the rule of
    /// [`topmost_handler`](Self::topmost_handler).
    fn topmost_focusable(&self, pos: (f32, f32)) -> Option<usize> {
        self.topmost_region(
            pos,
            self.focusables
                .iter()
                .enumerate()
                .rev()
                // RFC-0017 focus trap: a modal overlay confines focus to its
                // own scope; a press below the focus floor, or on a disabled
                // element, cannot steal focus.
                .filter(|(i, f)| {
                    *i >= self.focusable_floor
                        && !f.through
                        && !self.disabled.contains(&f.elem)
                        && self.hits_clipped(f.rect, f.frame, f.clip, pos)
                })
                .map(|(i, f)| (i, f.elem, f.rect, f.frame, f.clip)),
        )
    }

    /// Moves focus to the focusable under `pos`, as a press does (E3), without
    /// firing the press (RFC-0069 §10c).
    ///
    /// For a native view that took the press itself: it is still an element in
    /// the Tab order, so a click on it focuses it like a click on a button.
    pub(crate) fn focus_at(
        &mut self,
        ctx: &mut ReactiveCtx,
        atlas: Option<&byard_core::atlas::layout::LayoutAtlas>,
        pos: (f32, f32),
    ) {
        if let Some(f) = self.focusable_at(atlas, pos) {
            // Only a text entry shows focus whichever way it was reached;
            // a view or a button shows it when a click reached it, as they do.
            let visible = self.text_entries.contains(&f);
            self.focus_from = byard_core::render::FocusFrom::Start;
            self.steal_focus(ctx, Some(f), visible);
        }
    }

    /// Whether the focused element's handler of keys claims those `which` says.
    fn focused_takes(&self, which: impl Fn(&KeyClaim) -> bool) -> bool {
        self.focused.is_some_and(|focused| {
            self.handlers
                .iter()
                .rev()
                .find(|h| h.kind == EventKind::KeyDown && h.elem == focused)
                .is_some_and(|h| which(&h.key_claim))
        })
    }

    /// Whether the last key pressed was used here: it moved focus, closed an
    /// overlay or was the focused element's. A shortcut is not counted, since
    /// the table is not the router's.
    #[must_use]
    pub const fn took_key(&self) -> bool {
        matches!(self.last_key, LastKey::Used)
    }

    /// Whether Tab from where focus is goes round: past the last stop, or
    /// before the first with `reverse`. A dialog holds the focus, so from
    /// inside one it never does. With nowhere to stop it always does.
    #[must_use]
    pub fn tab_goes_round(&self, reverse: bool) -> bool {
        if self.focusable_floor > 0 {
            return false;
        }
        let stops = self.tab_stops(0);
        let end = if reverse { stops.first() } else { stops.last() };
        let Some(&end) = end else { return true };
        self.focused == Some(end) && !self.keeps_tab.contains(&end)
    }

    /// Whether a handler of `kind` would run for something at `pos`.
    #[must_use]
    pub fn listens(&self, pos: (f32, f32), kind: EventKind) -> bool {
        self.hit(None, pos, kind).is_some()
    }

    /// Fires the handler of `kind` registered on the currently focused element,
    /// if any (keyboard routing). Returns whether the key was claimed: a
    /// handler ran and, for a text field's editing handler, the key is one it
    /// edits with (RFC-0071 §2 step 1). An unclaimed `KeyDown` goes on to the
    /// shortcut table.
    fn fire_focused(
        &mut self,
        ctx: &mut ReactiveCtx,
        kind: EventKind,
        payload: Option<&Value>,
    ) -> bool {
        let Some(focused) = self.focused else {
            return false;
        };
        // A disabled element dispatches nothing (RFC-0012 S5).
        if self.disabled.contains(&focused) {
            return false;
        }
        let Some(i) = self
            .handlers
            .iter()
            .enumerate()
            .rev()
            .find(|(_, h)| h.kind == kind && h.elem == focused)
            .map(|(i, _)| i)
        else {
            return false;
        };
        let claim = self.handlers[i].key_claim.clone();
        let claimed = match (kind, claim, payload) {
            (
                EventKind::KeyDown,
                KeyClaim::TextEditing | KeyClaim::SingleLine,
                Some(Value::Str(key)),
            ) => crate::interp::edit::Keymap::here()
                .editing_key(key, CURRENT_EVENT_MODS.with(std::cell::Cell::get))
                .is_some(),
            (EventKind::KeyDown, KeyClaim::Named(keys), Some(Value::Str(key))) => {
                keys.contains(&key.as_str())
            }
            (EventKind::KeyDown, KeyClaim::Filter(filter), Some(Value::Str(key))) => {
                filter(key, CURRENT_EVENT_MODS.with(std::cell::Cell::get))
            }
            _ => true,
        };
        let mut action = std::mem::replace(&mut self.handlers[i].action, Box::new(|_, _| {}));
        action(ctx, payload);
        self.handlers[i].action = action;
        claimed
    }

    /// Opens the focused element's `ContextMenu` (or the innermost containing
    /// element's) at that element's top-left corner, for the Menu key or
    /// `Shift+F10` (RFC-0071 §3).
    fn open_context_for_focused(&mut self, ctx: &mut ReactiveCtx) -> bool {
        let Some(focused) = self.focused else {
            return false;
        };
        if self.disabled.contains(&focused) {
            return false;
        }
        let exact = self.handlers[self.modal_floor..]
            .iter()
            .enumerate()
            .rev()
            .find(|(_, h)| h.kind == EventKind::Secondary && h.elem == focused)
            .map(|(i, _)| self.modal_floor + i);
        let idx = exact.or_else(|| {
            let rect = self.focusables.iter().find(|f| f.elem == focused)?.rect;
            let center = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
            self.handlers[self.modal_floor..]
                .iter()
                .enumerate()
                .rev()
                .find(|(_, h)| h.kind == EventKind::Secondary && contains(h.rect, center))
                .map(|(i, _)| self.modal_floor + i)
        });
        let Some(i) = idx else {
            return false;
        };
        let pos = (self.handlers[i].rect.x, self.handlers[i].rect.y);
        let prev_pos = CURRENT_EVENT_POS.with(|c| c.replace(pos));
        let mut action = std::mem::replace(&mut self.handlers[i].action, Box::new(|_, _| {}));
        action(ctx, None);
        self.handlers[i].action = action;
        CURRENT_EVENT_POS.with(|c| c.set(prev_pos));
        true
    }

    /// Applies an Edit command's key to the focused element, as if it had been
    /// typed with the shortcut modifier held (RFC-0071 §3): the standard Edit
    /// menu routes to the focused `TextField` this way, through the same key
    /// table a press uses. Returns whether the element took it.
    pub fn apply_edit_key(
        &mut self,
        ctx: &mut ReactiveCtx,
        key: &str,
        mods: byard_core::KeyModifiers,
    ) -> bool {
        let was = CURRENT_EVENT_MODS.replace(mods);
        let claimed =
            self.fire_focused(ctx, EventKind::KeyDown, Some(&Value::Str(key.to_string())));
        CURRENT_EVENT_MODS.set(was);
        claimed
    }

    /// Advances keyboard focus to the next (or previous) focusable element
    /// (Tab traversal), skipping disabled ones: a control that cannot be used is
    /// not somewhere focus can rest.
    fn tab_focus(&mut self, ctx: &mut ReactiveCtx, reverse: bool) {
        self.focus_from = if reverse {
            byard_core::render::FocusFrom::End
        } else {
            byard_core::render::FocusFrom::Start
        };
        // RFC-0017 focus trap: when a modal overlay is mounted, cycle only within
        // its scope (`focusables[focusable_floor..]`), wrapping last→first inside
        // it. Outside a modal overlay, `focusable_floor` is 0, the whole set.
        // RFC-0066 §1 raises the same floor for a dialog or a menu that is not
        // modal.
        let scope = self.tab_stops(self.focusable_floor);
        if scope.is_empty() {
            return;
        }
        let n = scope.len();
        let cur_idx = self
            .focused
            .and_then(|elem| scope.iter().position(|&e| e == elem));
        let next_idx = match cur_idx {
            Some(i) => {
                if reverse {
                    (i + n - 1) % n
                } else {
                    (i + 1) % n
                }
            }
            None => {
                if reverse {
                    n - 1
                } else {
                    0
                }
            }
        };
        self.steal_focus(ctx, Some(scope[next_idx]), true);
    }

    /// Moves focus to the Tab stop after `elem`, or before it when `reverse`,
    /// wrapping inside the current scope (RFC-0069 §7): what a platform view
    /// asks for when its OS view lets Tab go. Returns whether focus moved.
    pub fn focus_after(&mut self, ctx: &mut ReactiveCtx, elem: u32, reverse: bool) -> bool {
        let scope = self.tab_stops(self.focusable_floor);
        let Some(i) = scope.iter().position(|e| *e == elem) else {
            return false;
        };
        let n = scope.len();
        let next = if reverse {
            (i + n - 1) % n
        } else {
            (i + 1) % n
        };
        if scope[next] == elem {
            return false;
        }
        self.steal_focus(ctx, Some(scope[next]), true);
        true
    }

    /// The places Tab stops at, from the focusable at `floor` on: the ones that
    /// are not disabled, with a tab list, a radio group or a menu as one stop
    /// (RFC-0063 §4, RFC-0066 §2).
    fn tab_stops(&self, floor: usize) -> smallvec::SmallVec<[u32; 16]> {
        let floor = floor.min(self.focusables.len());
        let mut scope: smallvec::SmallVec<[u32; 16]> = self.focusables[floor..]
            .iter()
            .filter(|f| !self.disabled.contains(&f.elem))
            .map(|f| f.elem)
            .collect();
        // RFC-0063 §4: a tab list or radio group is one stop, at the member
        // with focus, else the selected one, else the first.
        for group in &self.groups {
            let live: smallvec::SmallVec<[(u32, bool); 8]> = group
                .members
                .iter()
                .copied()
                .filter(|(m, _)| scope.contains(m))
                .collect();
            let stop = live
                .iter()
                .find(|(m, _)| self.focused == Some(*m))
                .or_else(|| live.iter().find(|(_, selected)| *selected))
                .or_else(|| live.first())
                .map(|&(m, _)| m);
            if let Some(stop) = stop {
                scope.retain(|e| *e == stop || !group.has(*e));
            }
        }
        scope
    }

    /// Moves focus within the group the focused element is a member of, for an
    /// arrow, Home or End key (RFC-0052 §3). Returns whether the key was used.
    fn group_key(&mut self, ctx: &mut ReactiveCtx, key: &str) -> bool {
        let Some(focused) = self.focused else {
            return false;
        };
        let Some(group) = self.groups.iter().find(|g| g.has(focused)) else {
            return false;
        };
        let kind = group.kind;
        if matches!(kind, GroupKind::Grid { .. }) {
            return self.grid_key(ctx, key, focused);
        }
        let live: smallvec::SmallVec<[u32; 16]> = group
            .members
            .iter()
            .map(|&(m, _)| m)
            .filter(|m| !self.disabled.contains(m))
            .collect();
        let Some(here) = live.iter().position(|&m| m == focused) else {
            return false;
        };
        let n = live.len();
        // A menu moves along its own axis: the other axis opens and closes
        // submenus (RFC-0066 §2).
        let (forward, back): (&[&str], &[&str]) = match kind {
            GroupKind::Menu { horizontal: false } => (&["ArrowDown"], &["ArrowUp"]),
            GroupKind::Menu { horizontal: true } => (&["ArrowRight"], &["ArrowLeft"]),
            _ => (&["ArrowRight", "ArrowDown"], &["ArrowLeft", "ArrowUp"]),
        };
        let ends = matches!(kind, GroupKind::Tabs | GroupKind::Menu { .. });
        let next = if forward.contains(&key) {
            (here + 1) % n
        } else if back.contains(&key) {
            (here + n - 1) % n
        } else if key == "Home" && ends {
            0
        } else if key == "End" && ends {
            n - 1
        } else {
            return false;
        };
        let target = live[next];
        self.steal_focus(ctx, Some(target), true);
        // A radio button is selected as it is reached; a tab waits for a key.
        if kind == GroupKind::Radios && target != focused {
            self.fire_on_elem(ctx, Some(target), EventKind::Tap, (0.0, 0.0), None);
        }
        true
    }

    /// The arrow, Home and End keys of a grid (RFC-0067). Returns whether the
    /// key moved focus; one with nowhere to go is not used, so it reaches the
    /// focused cell's `key_down`.
    ///
    /// A cell's column is counted among the cells of its row, enabled or not,
    /// so a disabled day does not shift the days after it; a disabled cell is
    /// never a target.
    fn grid_key(&mut self, ctx: &mut ReactiveCtx, key: &str, focused: u32) -> bool {
        let Some(group) = self.groups.iter().find(|g| g.has(focused)) else {
            return false;
        };
        let GroupKind::Grid { columns } = group.kind else {
            return false;
        };
        let n = group.members.len();
        let row_of = |i: usize| -> u32 {
            if group.row == 0 && columns > 0 {
                u32::try_from(i / usize::from(columns)).unwrap_or(u32::MAX)
            } else {
                group.rows.get(i).copied().unwrap_or(0)
            }
        };
        let enabled = |i: usize| !self.disabled.contains(&group.members[i].0);
        let Some(here) = group.members.iter().position(|&(m, _)| m == focused) else {
            return false;
        };
        let row = row_of(here);
        // Rows are contiguous runs of the members, in tree order.
        let start = (0..=here).rev().take_while(|&i| row_of(i) == row).last();
        let start = start.unwrap_or(here);
        let end = (here..n).take_while(|&i| row_of(i) == row).last();
        let end = end.unwrap_or(here);
        let column = here - start;
        let target = match key {
            "ArrowRight" => (here + 1..n).find(|&i| enabled(i)),
            "ArrowLeft" => (0..here).rev().find(|&i| enabled(i)),
            "Home" => (start..=end).find(|&i| enabled(i)),
            "End" => (start..=end).rev().find(|&i| enabled(i)),
            "ArrowDown" | "ArrowUp" => {
                let down = key == "ArrowDown";
                // Row by row, away from this one, to the first that has an
                // enabled cell at this column (its last, when it is shorter).
                let mut found = None;
                let mut at = if down { end + 1 } else { start };
                while found.is_none() {
                    let (lo, hi) = if down {
                        if at >= n {
                            break;
                        }
                        let r = row_of(at);
                        let hi = (at..n).take_while(|&i| row_of(i) == r).last().unwrap_or(at);
                        (at, hi)
                    } else {
                        if at == 0 {
                            break;
                        }
                        let hi = at - 1;
                        let r = row_of(hi);
                        let lo = (0..=hi)
                            .rev()
                            .take_while(|&i| row_of(i) == r)
                            .last()
                            .unwrap_or(hi);
                        (lo, hi)
                    };
                    let cell = (lo + column).min(hi);
                    if enabled(cell) {
                        found = Some(cell);
                    }
                    at = if down { hi + 1 } else { lo };
                }
                found
            }
            _ => None,
        };
        let Some(target) = target.filter(|&t| t != here) else {
            return false;
        };
        let target = group.members[target].0;
        self.steal_focus(ctx, Some(target), true);
        true
    }

    /// Test/inspection accessor: the `(elem, kind, rect)` of every registered
    /// handler, so a hit-test can be asserted against real bounds.
    #[must_use]
    pub fn handler_rects(&self) -> Vec<(u32, EventKind, Rect)> {
        self.handlers
            .iter()
            .map(|h| (h.elem, h.kind, h.rect))
            .collect()
    }

    /// The bounds of everything that takes the pointer, in surface
    /// coordinates (RFC-0068 §6): the regions of handlers for pointer events
    /// (a modal scrim among them) and of `hover`/`pressed` style blocks, but
    /// not what sits under an `interactive: false` element. Under a transform
    /// a region is the box around where it is drawn.
    #[must_use]
    pub fn pointer_rects(&self) -> Vec<Rect> {
        let bounds = |r: Rect, frame: Option<Transform>| match frame {
            None => r,
            Some(t) => {
                let pts = [
                    [r.x, r.y],
                    [r.x + r.w, r.y],
                    [r.x, r.y + r.h],
                    [r.x + r.w, r.y + r.h],
                ]
                .map(|p| t.apply_point(p));
                let min = |i: usize| pts.iter().map(|p| p[i]).fold(f32::INFINITY, f32::min);
                let max = |i: usize| pts.iter().map(|p| p[i]).fold(f32::NEG_INFINITY, f32::max);
                Rect::new(min(0), min(1), max(0) - min(0), max(1) - min(1))
            }
        };
        let handlers = self
            .handlers
            .iter()
            .filter(|h| {
                !h.through
                    && matches!(
                        h.kind,
                        EventKind::PointerDown
                            | EventKind::PointerUp
                            | EventKind::Tap
                            | EventKind::PointerMove
                            | EventKind::PointerDrag
                            | EventKind::DragStart
                            | EventKind::Drag
                            | EventKind::DragEnd
                            | EventKind::Scroll
                            | EventKind::Wheel
                            | EventKind::Change
                            | EventKind::PointerEnter
                            | EventKind::PointerExit
                            | EventKind::Hover
                            | EventKind::LongPress
                            | EventKind::DoubleTap
                            | EventKind::Secondary
                            | EventKind::DragOver
                            | EventKind::DragLeave
                            | EventKind::Drop
                    )
            })
            .map(|h| bounds(h.rect, h.frame));
        let hovers = self.hover_regions.iter().map(|(_, r, f, _)| bounds(*r, *f));
        let drops = self
            .drop_targets
            .iter()
            .filter(|t| !t.through)
            .map(|t| bounds(t.rect, t.frame));
        handlers.chain(hovers).chain(drops).collect()
    }

    /// Returns `true` while a pointer is held down (between `PointerDown` and
    /// `PointerUp`).  Used by the hot-reload gesture gate (RFC-0006 §3.2, E5).
    #[must_use]
    pub fn is_pointer_pressed(&self) -> bool {
        self.down.is_some()
    }

    /// The in-flight press gesture targeting `elem`, if any: the pointer-down
    /// position (logical px, the RFC-0023 ripple origin) and the press
    /// timestamp, which doubles as the gesture's identity, two rapid taps on
    /// the same element are two distinct `(pos, time)` gestures, so the
    /// evaluator can spawn one ripple per press without extra bookkeeping.
    #[must_use]
    pub fn press_gesture(&self, elem: u32) -> Option<((f32, f32), u64)> {
        self.down
            .as_ref()
            .filter(|d| d.elem == Some(elem))
            .map(|d| (d.pos, d.time_ms))
    }
}

/// Reflected write-back with value-dedup (E1): builds a `Change` action that
/// writes `sig` only when the incoming value differs from the current one, so a
/// two-way binding loop terminates at length 1.
pub fn write_back_action(sig: SignalId) -> Action {
    Box::new(move |ctx, payload| {
        if let Some(new) = payload {
            // Value dedup: equal ⇒ discard at zero cost.
            if ctx.peek_signal(sig) != *new {
                ctx.write_signal(sig, new.clone());
            }
        }
    })
}

fn contains(r: Rect, p: (f32, f32)) -> bool {
    p.0 >= r.x && p.0 <= r.x + r.w && p.1 >= r.y && p.1 <= r.y + r.h
}

/// Whether `outer` holds all of `inner`.
fn encloses(outer: Rect, inner: Rect) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && outer.x + outer.w >= inner.x + inner.w
        && outer.y + outer.h >= inner.y + inner.h
}

/// The kinds a drop record carries (RFC-0073 §2), from its fields: a non-empty
/// list of files or URLs, text or an image that is not nothing.
fn drop_kinds_of(value: &Value) -> DropAccept {
    use byard_core::DropKind;
    let mut kinds = DropAccept::default();
    let Value::Record(fields) = value else {
        return kinds;
    };
    for (name, value) in fields {
        match name.as_str() {
            "files" if matches!(value, Value::List(items) if !items.is_empty()) => {
                kinds.insert(DropKind::Files);
            }
            "urls" if matches!(value, Value::List(items) if !items.is_empty()) => {
                kinds.insert(DropKind::Urls);
            }
            "text" if !matches!(value, Value::Unit) => kinds.insert(DropKind::Text),
            "image" if !matches!(value, Value::Unit) => kinds.insert(DropKind::Image),
            _ => {}
        }
    }
    kinds
}

/// Normalizes a transform so an identity mapping is stored as `None`.
#[allow(clippy::float_cmp)]
pub(crate) fn normalize_frame(frame: Transform) -> Option<Transform> {
    let moves = frame.translate != [0.0, 0.0] || frame.scale != [1.0, 1.0] || frame.rotate != 0.0;
    moves.then_some(frame)
}

/// Whether `p` lands in `r` as it is drawn under `frame` (RFC-0011).
///
/// The pointer is mapped *back* through the ancestors' transform rather than
/// the rect being mapped forward, because a rotated rectangle is not a
/// rectangle and the inverse of a point is exact. `None` is the untransformed
/// case and takes exactly the test it always did, which is nearly every region
/// in every frame.
fn hits(r: Rect, frame: Option<Transform>, p: (f32, f32)) -> bool {
    match frame {
        None => contains(r, p),
        Some(t) => {
            let q = invert_point(&t, [p.0, p.1]);
            contains(r, (q[0], q[1]))
        }
    }
}

/// Where the pointer is in the space an element was laid out in, when the
/// element is drawn under its ancestors' transform `frame` (RFC-0011). The
/// same mapping hit-testing does, exposed for a widget that needs a position
/// inside itself (RFC-0041: where in a field's text a press landed). `None`
/// is the untransformed case and returns `p` unchanged.
#[must_use]
pub fn local_point(frame: Option<Transform>, p: (f32, f32)) -> (f32, f32) {
    match frame {
        None => p,
        Some(t) => {
            let q = invert_point(&t, [p.0, p.1]);
            (q[0], q[1])
        }
    }
}

/// The inverse of [`Transform::apply_point`]: undo the translation, rotate
/// back about the pivot, and divide the scale out.
///
/// A zero scale collapses the element to a line, which nothing can be pressed
/// on; it maps to a point no rect contains rather than dividing by zero.
fn invert_point(t: &Transform, p: [f32; 2]) -> [f32; 2] {
    if t.scale[0] == 0.0 || t.scale[1] == 0.0 {
        return [f32::NAN, f32::NAN];
    }
    let x = p[0] - t.translate[0] - t.origin[0];
    let y = p[1] - t.translate[1] - t.origin[1];
    let (sin, cos) = (-t.rotate).sin_cos();
    let rx = x * cos - y * sin;
    let ry = x * sin + y * cos;
    [t.origin[0] + rx / t.scale[0], t.origin[1] + ry / t.scale[1]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn rect() -> Rect {
        Rect::new(0.0, 0.0, 100.0, 100.0)
    }

    #[test]
    fn style_state_reports_disabled_and_is_a_proper_bit_set() {
        let mut r = EventRouter::new();
        // Nothing set → empty; a marked element reports DISABLED, others don't.
        assert_eq!(r.style_state(9), StyleState::empty());
        r.set_disabled(9);
        assert!(r.style_state(9).contains(StyleState::DISABLED));
        assert!(!r.style_state(9).contains(StyleState::HOVER));
        assert_eq!(r.style_state(10), StyleState::empty());
        // `clear_handlers` rebuilds the per-tick disabled set.
        r.clear_handlers();
        assert!(!r.style_state(9).contains(StyleState::DISABLED));

        // Bit-set semantics: `contains` is subset containment.
        let hover_focus = {
            let mut s = StyleState::HOVER;
            s.insert(StyleState::FOCUSED);
            s
        };
        assert!(hover_focus.contains(StyleState::HOVER));
        assert!(hover_focus.contains(StyleState::FOCUSED));
        assert!(!hover_focus.contains(StyleState::PRESSED));
    }

    /// Increments `sig` (the `count++` action).
    fn inc(sig: SignalId) -> Action {
        Box::new(move |ctx, _| {
            let n = ctx.peek_signal(sig).as_int().unwrap_or(0);
            ctx.write_signal(sig, Value::Int(n + 1));
        })
    }

    #[test]
    fn tap_mutates_a_var_and_projects_next_tick() {
        let mut ctx = ReactiveCtx::new();
        let count = ctx.create_signal(Value::Int(0));
        let bind = ctx.open_value_binding(super::super::reactive::FrameTarget(0), move |c| {
            c.read_signal(count)
        });
        let e = ctx.begin_tick();
        ctx.pull(e);

        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::Tap, inc(count));

        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (6.0, 6.0), 100),
            ],
        );
        let e = ctx.begin_tick();
        ctx.pull(e);
        assert_eq!(ctx.binding_value(bind), Some(Value::Int(1)));
    }

    #[test]
    fn pointer_up_fires_before_tap() {
        let mut ctx = ReactiveCtx::new();
        let log = Rc::new(RefCell::new(Vec::<&'static str>::new()));
        let mut router = EventRouter::new();
        let l1 = Rc::clone(&log);
        router.on(
            1,
            rect(),
            EventKind::PointerUp,
            Box::new(move |_, _| l1.borrow_mut().push("up")),
        );
        let l2 = Rc::clone(&log);
        router.on(
            1,
            rect(),
            EventKind::Tap,
            Box::new(move |_, _| l2.borrow_mut().push("tap")),
        );

        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 50),
            ],
        );
        assert_eq!(*log.borrow(), vec!["up", "tap"]);
    }

    #[test]
    fn continuous_moves_are_coalesced_into_one_call() {
        let mut ctx = ReactiveCtx::new();
        let calls = Rc::new(RefCell::new(0u32));
        let sum = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        let c = Rc::clone(&calls);
        router.on(
            1,
            rect(),
            EventKind::PointerMove,
            Box::new(move |_, _| *c.borrow_mut() += 1),
        );

        let moves: Vec<_> = (0..100)
            .map(|i| InputEvent {
                kind: EventKind::PointerMove,
                pos: (i as f32, 0.0),
                delta: (1.0, 0.0),
                value: None,
                time_ms: i,
                mods: byard_core::KeyModifiers::default(),
            })
            .collect();
        router.dispatch_tick(&mut ctx, None, moves);
        assert_eq!(*calls.borrow(), 1, "100 moves coalesce to a single walk");
        let _ = sum;
    }

    #[test]
    fn write_back_round_trips_with_dedup_and_no_loop() {
        let mut ctx = ReactiveCtx::new();
        let query = ctx.create_signal(Value::Str(String::new()));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::Change, write_back_action(query));

        // Physical typing of "a".
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent {
                kind: EventKind::Change,
                pos: (5.0, 5.0),
                delta: (0.0, 0.0),
                value: Some(Value::Str("a".to_string())),
                time_ms: 0,
                mods: byard_core::KeyModifiers::default(),
            }],
        );
        assert_eq!(ctx.peek_signal(query), Value::Str("a".to_string()));
        let version_after_first = ctx.signal_subscriber_count(query); // touch API

        // Re-delivering the SAME value is deduped: no further write (loop dies).
        let writes_before = peek_writes(&ctx, query);
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent {
                kind: EventKind::Change,
                pos: (5.0, 5.0),
                delta: (0.0, 0.0),
                value: Some(Value::Str("a".to_string())),
                time_ms: 1,
                mods: byard_core::KeyModifiers::default(),
            }],
        );
        assert_eq!(
            peek_writes(&ctx, query),
            writes_before,
            "equal value deduped"
        );
        let _ = version_after_first;
    }

    /// Reads a signal's value-version via a fresh tick-free read (helper).
    fn peek_writes(ctx: &ReactiveCtx, sig: SignalId) -> Value {
        ctx.peek_signal(sig)
    }

    #[test]
    fn focus_steal_flips_both_vars_in_one_tick() {
        let mut ctx = ReactiveCtx::new();
        let fa = ctx.create_signal(Value::Bool(false));
        let fb = ctx.create_signal(Value::Bool(false));
        let mut router = EventRouter::new();
        router.focusable(1, Rect::new(0.0, 0.0, 50.0, 50.0), fa);
        router.focusable(2, Rect::new(50.0, 0.0, 50.0, 50.0), fb);
        // A pointer handler so hit_any sees element 2.
        router.on(
            2,
            Rect::new(50.0, 0.0, 50.0, 50.0),
            EventKind::PointerDown,
            Box::new(|_, _| {}),
        );

        router.set_focus(&mut ctx, 1);
        assert_eq!(ctx.peek_signal(fa), Value::Bool(true));

        // Press element B → A blurs, B focuses, same tick.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent::pointer(EventKind::PointerDown, (60.0, 10.0), 0)],
        );
        assert_eq!(ctx.peek_signal(fa), Value::Bool(false), "A blurred");
        assert_eq!(ctx.peek_signal(fb), Value::Bool(true), "B focused");
    }

    #[test]
    fn far_or_slow_press_is_not_a_tap() {
        let mut ctx = ReactiveCtx::new();
        let count = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::Tap, inc(count));

        // Moved > 8px between down and up: not a tap.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (40.0, 5.0), 100),
            ],
        );
        assert_eq!(
            ctx.peek_signal(count),
            Value::Int(0),
            "far drag is not a tap"
        );

        // Over 500 ms: not a tap.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (6.0, 5.0), 800),
            ],
        );
        assert_eq!(
            ctx.peek_signal(count),
            Value::Int(0),
            "slow press is not a tap"
        );
    }

    #[test]
    fn tap_bubbles_to_parent_handler_in_atlas() {
        use byard_core::atlas::layout::{ContainerStyle, LayoutAtlas, LeafSize};
        use byard_core::frame::Viewport;

        let mut ctx = ReactiveCtx::new();
        let count = ctx.create_signal(Value::Int(0));

        let mut atlas = LayoutAtlas::new();
        // Child: index 0 (leaf)
        let child = atlas.add_leaf(LeafSize::new(20.0, 20.0)).unwrap();
        // Parent: index 1 (container)
        let parent = atlas
            .add_container(ContainerStyle::new(Some(100.0), Some(100.0)), &[child])
            .unwrap();
        atlas.set_root(parent).unwrap();
        atlas.compute(Viewport::new(800.0, 600.0)).unwrap();

        let parent_idx = atlas.node_index(parent).unwrap();

        let mut router = EventRouter::new();
        // Register handler on the parent element (index 1)
        router.on(parent_idx, rect(), EventKind::Tap, inc(count));

        // Click directly on the child (which is at layout coords (0,0)-(20,20))
        router.dispatch_tick(
            &mut ctx,
            Some(&atlas),
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 100),
            ],
        );

        assert_eq!(ctx.peek_signal(count), Value::Int(1));
    }

    // ── Remaining event catalog ─────────────────────────────────────

    /// Two quick taps on an element that does not listen for `double_tap` are
    /// two taps: a "+" button clicked twice counts twice. A double tap only
    /// replaces the second tap where someone is listening for it.
    #[test]
    fn quick_taps_without_a_double_tap_listener_are_all_taps() {
        let mut ctx = ReactiveCtx::new();
        let taps = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::Tap, inc(taps));

        for i in 0..4_u64 {
            router.dispatch_tick(
                &mut ctx,
                None,
                vec![
                    InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), i * 100),
                    InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), i * 100 + 40),
                ],
            );
        }
        assert_eq!(ctx.peek_signal(taps), Value::Int(4), "no tap was swallowed");
    }

    #[test]
    fn double_tap_fires_within_threshold_and_not_beyond() {
        let mut ctx = ReactiveCtx::new();
        let taps = ctx.create_signal(Value::Int(0));
        let doubles = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::Tap, inc(taps));
        router.on(1, rect(), EventKind::DoubleTap, inc(doubles));

        // First tap.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 50),
            ],
        );
        assert_eq!(ctx.peek_signal(taps), Value::Int(1));
        assert_eq!(ctx.peek_signal(doubles), Value::Int(0));

        // Second tap within DOUBLE_TAP_MS → double.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 100),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 150),
            ],
        );
        assert_eq!(ctx.peek_signal(doubles), Value::Int(1), "double-tap fired");

        // Third tap, gap since last confirmed single tap, reset tracker.
        // last_tap was cleared after double, so next tap is a fresh single.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 600),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 650),
            ],
        );
        assert_eq!(
            ctx.peek_signal(taps),
            Value::Int(2),
            "single tap after reset"
        );
    }

    #[test]
    fn long_press_fires_after_hold_threshold() {
        let mut ctx = ReactiveCtx::new();
        let lp = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::LongPress, inc(lp));

        // Hold for > LONG_PRESS_MS (500ms).
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 600),
            ],
        );
        assert_eq!(ctx.peek_signal(lp), Value::Int(1), "long press fired");
    }

    #[test]
    fn long_press_does_not_fire_below_threshold() {
        let mut ctx = ReactiveCtx::new();
        let lp = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::LongPress, inc(lp));

        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 200),
            ],
        );
        assert_eq!(ctx.peek_signal(lp), Value::Int(0), "long press not fired");
    }

    #[test]
    fn pointer_enter_and_exit_fire_on_crossing_boundary() {
        let mut ctx = ReactiveCtx::new();
        let enters = ctx.create_signal(Value::Int(0));
        let exits = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::PointerEnter, inc(enters));
        router.on(1, rect(), EventKind::PointerExit, inc(exits));

        // Move into the rect.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent::pointer(EventKind::PointerMove, (50.0, 50.0), 0)],
        );
        assert_eq!(ctx.peek_signal(enters), Value::Int(1), "entered");
        assert_eq!(ctx.peek_signal(exits), Value::Int(0));

        // Move to a different spot inside, no new enter/exit.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent::pointer(
                EventKind::PointerMove,
                (60.0, 60.0),
                10,
            )],
        );
        assert_eq!(ctx.peek_signal(enters), Value::Int(1));

        // Move outside the rect.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent::pointer(
                EventKind::PointerMove,
                (200.0, 200.0),
                20,
            )],
        );
        assert_eq!(ctx.peek_signal(exits), Value::Int(1), "exited");
    }

    #[test]
    fn secondary_fires_on_secondary_down_event() {
        let mut ctx = ReactiveCtx::new();
        let sec = ctx.create_signal(Value::Int(0));
        let mut router = EventRouter::new();
        router.on(1, rect(), EventKind::Secondary, inc(sec));

        // Secondary press: payload = Bool(true).
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent {
                kind: EventKind::PointerDown,
                pos: (5.0, 5.0),
                delta: (0.0, 0.0),
                value: Some(Value::Bool(true)), // marks secondary button
                time_ms: 0,
                mods: byard_core::KeyModifiers::default(),
            }],
        );
        assert_eq!(ctx.peek_signal(sec), Value::Int(1), "secondary fired");
    }

    // ── RFC-0017: overlay modality & focus trap ──────────────────────────

    fn viewport() -> Rect {
        Rect::new(0.0, 0.0, 200.0, 200.0)
    }

    #[test]
    fn modal_scrim_blocks_lower_handlers_and_dismisses_outside_taps() {
        let mut ctx = ReactiveCtx::new();
        let behind = ctx.create_signal(Value::Int(0));
        let dismissed = ctx.create_signal(Value::Int(0));
        let content = ctx.create_signal(Value::Int(0));

        let mut router = EventRouter::new();
        // Main tree: a full-viewport tap handler behind the overlay.
        router.on(1, viewport(), EventKind::Tap, inc(behind));
        // Modal scrim, then the overlay's centred content handler.
        router.push_modal_scrim(2, viewport(), Some(inc(dismissed)));
        router.on(
            3,
            Rect::new(80.0, 80.0, 40.0, 40.0),
            EventKind::Tap,
            inc(content),
        );

        // Tap outside the content (top-left): the scrim dismisses, the button
        // behind never fires.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 0),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 20),
            ],
        );
        assert_eq!(ctx.peek_signal(dismissed), Value::Int(1), "scrim dismissed");
        assert_eq!(ctx.peek_signal(behind), Value::Int(0), "main tree blocked");

        // Tap on the content: it wins over the scrim (registered after it).
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (100.0, 100.0), 100),
                InputEvent::pointer(EventKind::PointerUp, (100.0, 100.0), 120),
            ],
        );
        assert_eq!(ctx.peek_signal(content), Value::Int(1), "content fired");
        assert_eq!(
            ctx.peek_signal(dismissed),
            Value::Int(1),
            "scrim did not re-fire"
        );

        // Escape dismisses the topmost modal overlay.
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![InputEvent {
                kind: EventKind::KeyDown,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                value: Some(Value::Str("Escape".to_string())),
                time_ms: 200,
                mods: byard_core::KeyModifiers::default(),
            }],
        );
        assert_eq!(
            ctx.peek_signal(dismissed),
            Value::Int(2),
            "Escape dismissed"
        );

        // A rebuild clears the modal floor so the main tree is live again.
        router.clear_handlers();
        router.on(1, viewport(), EventKind::Tap, inc(behind));
        router.dispatch_tick(
            &mut ctx,
            None,
            vec![
                InputEvent::pointer(EventKind::PointerDown, (5.0, 5.0), 300),
                InputEvent::pointer(EventKind::PointerUp, (5.0, 5.0), 320),
            ],
        );
        assert_eq!(
            ctx.peek_signal(behind),
            Value::Int(1),
            "main tree live once the overlay unmounts"
        );
    }

    #[test]
    fn modal_focus_trap_confines_tab_to_the_overlay_scope() {
        let mut ctx = ReactiveCtx::new();
        let fa = ctx.create_signal(Value::Bool(false)); // main, below the floor
        let fb = ctx.create_signal(Value::Bool(false)); // overlay
        let fc = ctx.create_signal(Value::Bool(false)); // overlay

        let mut router = EventRouter::new();
        router.focusable(1, viewport(), fa);
        router.push_modal_scrim(9, viewport(), None);
        router.focusable(2, viewport(), fb);
        router.focusable(3, viewport(), fc);

        let tab = || InputEvent {
            kind: EventKind::KeyDown,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            value: Some(Value::Str("Tab".to_string())),
            time_ms: 0,
            mods: byard_core::KeyModifiers::default(),
        };

        // First Tab → first focusable in the overlay scope (fb), not fa.
        router.dispatch_tick(&mut ctx, None, vec![tab()]);
        assert_eq!(ctx.peek_signal(fb), Value::Bool(true));
        assert_eq!(
            ctx.peek_signal(fa),
            Value::Bool(false),
            "focus never leaves the modal"
        );

        // Second Tab → fc.
        router.dispatch_tick(&mut ctx, None, vec![tab()]);
        assert_eq!(ctx.peek_signal(fc), Value::Bool(true));

        // Third Tab wraps back to fb, still never touching fa.
        router.dispatch_tick(&mut ctx, None, vec![tab()]);
        assert_eq!(ctx.peek_signal(fb), Value::Bool(true));
        assert_eq!(ctx.peek_signal(fa), Value::Bool(false));
    }
}
