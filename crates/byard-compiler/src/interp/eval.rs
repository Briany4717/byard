//! The eval driver: walk the AST, wiring declarations to the reactive core
//! (RFC-0002 §"Dev-mode interpreter"; RFC-0004 §3/§11).
//!
//! Each `byld` expression is **lowered** to a reactive computation, a
//! `FnMut(&mut ReactiveCtx) -> Value` closure that resolves identifiers against
//! the [`Env`] *at lowering time* (capturing their `SignalId`/`ScopeId`
//! handles) and performs its `Signal`/memo reads through the context at run
//! time, so read-tracking stays dynamic (RFC-0004 §3). This is the concrete
//! form of RFC-0004's `walk_expr(scope.expr)`:
//!
//! - `var x = init` ⇒ a reactive source: `init` is evaluated once and a signal
//!   is created from it; `x` binds to `Value::Signal`.
//! - `let y` / `fn f` ⇒ a [`ReactiveCtx::open_memo`]; `y`/`f` binds to
//!   `Value::Memo`. Whether it is actually reactive is observed by the tracker
//!   (D3), not declared.
//! - Reading a `var`/memo identifier routes through `read_signal`/`read_memo`.
//! - `untrack(expr)` is a reserved-name call dispatched to [`untrack`](super::reactive::untrack).
//! - A mutation (`=`, `+=`, `++`, `--`) on a `var` marks it; on anything else
//!   it is [`CompileError::NotAssignable`].
//!
//! The driver is split by area, one submodule each:
//!
//! - `expr`: lowering expressions and actions; `props`: reading an
//!   element's props and resolving them to values; `states`: style states,
//!   breakpoints and spreads; `animation`: `with`, keyframes and loops.
//! - `element`: lowering an element; `instance`: instantiating a user
//!   `View` and binding its arguments; `navigation`: `NavStack` and `NavHost`.
//! - `layout`: flattening the render tree and building the layout tree;
//!   `paint`: the paint walk; `overlay`, `canvas`, `scroll`,
//!   `controls`, `text_field` and `wiring`: what that walk emits and
//!   registers for each family of element.
//! - `typography`: fonts and the theme; `controller`, `editing`,
//!   `measure` and `access`: the controller boundary, text editing,
//!   self-measurement and the accessibility tree.

mod access;
mod action_cache;
mod animation;
mod fn_cache;
pub(crate) use animation::gradient_stop_count;
mod canvas;
mod claims;
#[cfg(feature = "code-editor")]
mod code_editor;
mod commands;
mod context;
mod controller;
mod controls;
mod editing;
mod element;
mod expr;
mod fault;
mod focus;
mod follow;
mod forced;
mod fusion;
mod inspect;
mod inspect_events;
mod inspect_service;
mod inspect_state;
mod instance;
mod kept_state;
mod layout;
mod light;
mod measure;
mod menus;
mod navigation;
mod optional_call;
mod overlay;
mod paint;
mod platform_views;
mod popups;
mod preview;
mod props;
mod reach;
mod reading;
mod record;
mod retire;
mod scroll;
mod shortcuts;
mod stand_in;
mod states;
mod surfaces;
mod text_field;
mod text_size;
mod theme_look;
mod typography;
mod wiring;

/// What a wheel over an element that scrolls its own content does: scrolls
/// it by `(dx, dy)`, with the keys held, and says whether it took the turn
/// (RFC-0079).
pub(super) type WheelHandler = std::rc::Rc<
    dyn Fn(&mut crate::interp::reactive::ReactiveCtx, (f32, f32), byard_core::KeyModifiers) -> bool,
>;

pub use inspect_events::AppliedReload;
pub use record::{Recorded, RecordedControl};
pub use stand_in::{Reader, Said, StandIn};

use animation::{AnimKey, AnimSlot, Instances};
use canvas::{CachedMesh, MESH_CACHE_FRAMES};
use controller::UNBOUND_CONTROLLER;
use instance::MAX_INSTANCE_DEPTH;
use layout::{ForPool, Pools, RetainedLayout, WhenPool};
use navigation::{NavPool, NavSharedCell};
use overlay::OverlayLayout;
use paint::ActiveRipple;
use scroll::{PullAnim, ScrollDrag, ScrollTarget, SnapAnim};
use text_field::Composition;
use wiring::{NativeRequest, NativeTarget};

use super::env::{Env, SignalId, Value};
use super::reactive::{FrameTarget, ReactiveCtx, ScopeId};
// The interpreter modules the submodules reach as `super::events::…` and so on.
use super::{bridge, dates, edit, env, events, intrinsics, shape, theme};
use crate::diagnostics::{CompileError, Span};
use crate::parser::ast::{Attr, ElementNode, Expr, Member, Param, StateBlock, Type, ViewDecl};
use crate::symbol::Symbol;
use byard_core::bridge::HostValue;
use byard_core::relay::InputSender;
use byard_core::render::{Placement, PlatformViewId};

/// The source range a list of members covers, as one span, the union of their
/// own spans. Used to name a `when` branch's extent so its animation state can
/// be dropped with it.
fn members_span(members: &[Member]) -> Span {
    let mut span = Span::new(u32::MAX, 0);
    for member in members {
        let member_span = match member {
            Member::Var { span, .. }
            | Member::Let { span, .. }
            | Member::Fn { span, .. }
            | Member::Inject { span, .. }
            | Member::Provide { span, .. }
            | Member::For { span, .. }
            | Member::When { span, .. }
            | Member::Match { span, .. }
            | Member::Route { span, .. }
            | Member::Lifecycle { span, .. }
            | Member::MemoryPressure { span, .. }
            | Member::Timer { span, .. }
            | Member::Shortcut { span, .. }
            | Member::Measure { span, .. }
            | Member::Change { span, .. }
            | Member::Style { span, .. } => *span,
            Member::Element(el) => el.span,
            Member::Expr(expr) => expr.span(),
        };
        span.start = span.start.min(member_span.start);
        span.end = span.end.max(member_span.end);
    }
    if span.end <= span.start {
        Span::new(0, 0)
    } else {
        span
    }
}

/// One item in a `Canvas` body (RFC-0020 §1): a shape command, or the control
/// flow that generates them.
///
/// # Why control flow belongs here at all
///
/// A `Canvas` body was shape commands and nothing else, which made the one
/// thing a drawing surface is *for*, a chart, a sparkline, anything whose
/// shape count comes from data, inexpressible. You could draw twenty-four
/// bars by writing twenty-four `rect(…)` lines against twenty-four separately
/// named fields, and that is not a language feature, it is a workaround for
/// the absence of one.
///
/// # Why it expands at emit time and not at lowering
///
/// Everything else in the language lowers `for` and `when` into reactive pools
/// (`ForPool` / `WhenPool`), because their bodies are *elements* with layout,
/// identity and mountable state, and re-deriving them per frame would throw all
/// three away.
///
/// A canvas body has none of that. Shape commands carry no layout, no identity
/// and no state; the render walk already re-evaluates every one of their
/// parameter expressions every tick, which is exactly what makes them reactive
/// without any pooling. Expanding the loop in the same walk is therefore the
/// *consistent* choice rather than the cheap one: it makes the shape count as
/// reactive as the coordinates already were, and it adds no node, no pool and
/// no per-frame allocation beyond the bindings it pushes and pops.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasItem {
    /// A validated shape command (`rect`, `arc`, `circle`, `line`, `text`,
    /// `path`).
    Shape(ElementNode),
    /// `for item in items { … }`, expanded against the environment each tick.
    For {
        /// Loop variable.
        var: Symbol,
        /// The optional index variable of the `for i, item in items` form.
        index: Option<Symbol>,
        /// Iterable expression, evaluated per tick.
        iter: Expr,
        /// Body items.
        body: Vec<CanvasItem>,
    },
    /// `when cond { … } else { … }`.
    When {
        /// Condition, evaluated per tick.
        cond: Expr,
        /// Then-branch items.
        then: Vec<CanvasItem>,
        /// Else-branch items.
        els: Vec<CanvasItem>,
    },
    /// `let name = init`, bound for the remaining items in its block.
    Let {
        /// Binding name.
        name: Symbol,
        /// Value expression, evaluated per tick.
        init: Expr,
    },
}

/// A resolved first-class style value (RFC-0016): a flat base attribute set
/// plus its `on <state> { … }` interaction-state blocks. Produced by
/// `Interpreter::resolve_style_expr` from a `style { … }` value, a `let`-bound
/// style name, or a `merge` of two styles. Static and view-scoped, no cascade.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StyleDef {
    /// The base attributes, last-write-wins in written order.
    pub base: Vec<Attr>,
    /// The state blocks, in written order (a later block of the same state
    /// wins, which is how `merge` layers the right operand over the left).
    pub states: Vec<StateBlock>,
}

/// A lowered render-tree node: the interpreter's plan for one element. Reactive
/// fields are reactive-scope ids the engine reads each tick.
#[derive(Debug, Clone, PartialEq)]
pub enum RenderNode {
    /// A box-like container.
    Box {
        /// The element intrinsic name.
        name: Symbol,
        /// Styling attributes.
        attrs: Vec<Attr>,
        /// `on <state> { … }` blocks (RFC-0016), overlaid onto `attrs` at render
        /// time when their engine state is active. Empty for the common case.
        state_blocks: Vec<StateBlock>,
        /// Child render nodes.
        children: Vec<RenderNode>,
        /// Event shorthand action.
        action: Option<Expr>,
        /// The `var` signal bound via `bind:` or `value:` (value widgets).
        bound_sig: Option<super::env::SignalId>,
        /// The instance environment captured at lower time (RFC-0019 §2), or
        /// empty at the top level. Event attrs and the `action` are re-lowered
        /// each frame during the render walk; for a box lowered inside a
        /// user-view instance this snapshot restores the callee's `Fn` params
        /// and argument bindings, so a forwarded callback (`tap => on_tap()`)
        /// resolves against the scope it was instantiated in.
        env_snapshot: Option<super::env::Captured>,
        /// `as <name>`, this element's anchor tag (RFC-0036), carried through
        /// lowering so the overlay pass can find its laid-out rect.
        anchor_name: Option<Symbol>,
        /// The RFC-0038 `on measure` slot this element declared, if any: an
        /// index into the interpreter's measure slots.
        ///
        /// On the node rather than in a side table keyed by position, because
        /// the element and the rect it wants are only in the same hand during
        /// the layout build; `None` is the whole cost of not using the feature.
        measure: Option<u32>,
        /// This element's identity, fixed when it is lowered and kept for as
        /// long as the node lives. The layout index an element gets is its
        /// place in the build order, and that moves whenever a `when` or a
        /// `for` before it grows or shrinks; focus and a field's editing state
        /// follow this instead, as an instance's state follows the instance.
        uid: u32,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// The `path { … }` child of a `Clip`, lifted out of the children and
        /// used as the clip's mask (RFC-0037 `clip(path)`). `None` for every
        /// other box, and for a `Clip` that only rounds its corners.
        ///
        /// Kept as the unevaluated element rather than as a mesh because its
        /// commands are ordinary expressions: a mask whose outline follows a
        /// `var` has to be re-evaluated on the frame the `var` moves, exactly as
        /// a filled path in a `Canvas` is.
        clip_path: Option<std::rc::Rc<ElementNode>>,
    },
    /// A text run.
    Text {
        /// Styling attributes.
        attrs: Vec<Attr>,
        /// `on <state> { … }` blocks (RFC-0016) overlaid at render time.
        state_blocks: Vec<StateBlock>,
        /// The reactive scope projecting the text content.
        content: ScopeId,
        /// The instance environment captured at lower time, restored while the
        /// run is measured and painted so a `size:` (or `color:`, `weight:`...)
        /// that reads a view parameter resolves against the instance it was
        /// written in. Empty at the top level and for a `Text` with no
        /// attributes, which read nothing.
        env_snapshot: Option<super::env::Captured>,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// The identity the run's `as name` gave it (`a11y_described_by`,
        /// `anchor_to`), or the one it was lowered with while inspection is
        /// enabled (RFC-0077 §2); `None` for a run that is neither.
        uid: Option<u32>,
    },
    /// A flexible gap (layout-only, RFC-0005): absorbs its parent's free space
    /// along the main axis. `attrs` carries `grow`/`basis`, which is why this is
    /// not a unit variant, a `Spacer` that ignored them could not flex.
    Spacer {
        /// `grow` (default 1) and `basis` (default 0).
        attrs: Vec<Attr>,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// This element's identity, fixed when it is lowered: what an inspect
        /// tool finds it by (RFC-0077 §2).
        uid: u32,
    },
    /// A texture-sampled image.
    Image {
        /// Styling attributes (width, height, fit, radii, opacity, …).
        attrs: Vec<Attr>,
        /// `on <state> { … }` blocks (RFC-0016) overlaid at render time.
        state_blocks: Vec<StateBlock>,
        /// The reactive scope that evaluates to the image source path/URL.
        src: ScopeId,
        /// The instance environment captured at lower time, restored while the
        /// image is sized and painted so `width: w` or `opacity: o` reading a
        /// view parameter resolves in the instance it was written in.
        env_snapshot: Option<super::env::Captured>,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// This element's identity, fixed when it is lowered: what an inspect
        /// tool finds it by (RFC-0077 §2).
        uid: u32,
    },
    /// A package-authored native view (RFC-0039): an element whose drawing,
    /// measurement and event handling are compiled-in Rust rather than an
    /// intrinsic's.
    ///
    /// It is a leaf here for the same reason an `Image` is: what it contains
    /// is its own business, and the tree only needs to know how much room it
    /// takes and when to hand it a frame.
    Native {
        /// The registered name, which is also what `byld` calls it.
        name: Symbol,
        /// Styling attributes, including the view's own declared props.
        attrs: Vec<Attr>,
        /// `on <state> { … }` blocks (RFC-0016) overlaid at render time.
        state_blocks: Vec<StateBlock>,
        /// Event shorthand action, as on any element.
        action: Option<Expr>,
        /// The instance environment captured at lower time (RFC-0019 §2), so a
        /// prop expression resolves against the scope the element was written
        /// in even though it is re-evaluated every tick.
        env_snapshot: Option<super::env::Captured>,
        /// This element's view instance, as an index into the interpreter's
        /// live views.
        ///
        /// The instance is made when this node is lowered and dropped when the
        /// tree is lowered again, which is exactly the element's lifetime: a
        /// view's state lives and dies with the element that declared it, with
        /// no separate lifetime to manage (an extension never keeps a resource
        /// alive past the scope that owns it).
        slot: usize,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// This element's identity, fixed when it is lowered: what an inspect
        /// tool finds it by (RFC-0077 §2).
        uid: u32,
    },
    /// A platform view (RFC-0069 §2): an element whose OS view lives on the
    /// main thread and which Byard places but never draws.
    ///
    /// A leaf like a native view: layout gives it a box, and the paint pass
    /// records that box as a [`Placement`] instead of emitting instances.
    Platform {
        /// The registered name, which is also what `byld` calls it.
        name: Symbol,
        /// Styling attributes, including the view's own declared props.
        attrs: Vec<Attr>,
        /// `on <state> { … }` blocks (RFC-0016) overlaid at render time.
        state_blocks: Vec<StateBlock>,
        /// The instance environment captured at lower time (RFC-0019 §2).
        env_snapshot: Option<super::env::Captured>,
        /// The platform-view table slot this element owns.
        slot: usize,
        /// The view instance this node was lowered inside, as on `Native`.
        inst: u32,
        /// This element's identity, fixed when it is lowered: what an inspect
        /// tool finds it by (RFC-0077 §2).
        uid: u32,
    },
    /// An MSDF vector glyph, the `VectorIcon` intrinsic (RFC-0009 §1)
    /// routed to the `VectorMSDF` pipeline.
    Vector {
        /// Styling attributes (`size`, `color`, `m`, `opacity`, `style`).
        attrs: Vec<Attr>,
        /// The reactive scope evaluating to the asset handle (a `Str` path).
        src: ScopeId,
        /// The instance environment captured at lower time, as on `Image`.
        env_snapshot: Option<super::env::Captured>,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// This element's identity, fixed when it is lowered: what an inspect
        /// tool finds it by (RFC-0077 §2).
        uid: u32,
    },
    /// A `Canvas`, the RFC-0020 programmatic drawing surface. A fixed-size
    /// leaf whose children are *shape commands*, not views: each render tick
    /// re-evaluates every shape's parameter expressions (so a reactive
    /// `sweep: percent * 3.6` animates for free) and lowers Tier-1 shapes to
    /// the `CanvasShape` pipeline, `path` commands to `VectorMSDF` (Tier 2),
    /// and `text` commands to `TextLine`s.
    Canvas {
        /// Styling attributes (`width`/`height`, `bg`, `opacity`, `style`).
        attrs: Vec<Attr>,
        /// `on <state> { … }` blocks (RFC-0016) overlaid at render time.
        state_blocks: Vec<StateBlock>,
        /// The validated canvas body, in declaration order. Kept as AST,
        /// named args are ordinary `Expr`s evaluated per tick through
        /// `eval_pure`, which is what makes every parameter reactive and
        /// `with`-animatable (RFC-0010) without extra plumbing.
        shapes: Vec<CanvasItem>,
        /// The `=> action` tap shorthand.
        action: Option<Expr>,
        /// The instance environment captured at lower time (RFC-0019 §2), so
        /// shape parameters and event actions referencing instance vars
        /// resolve against the scope the canvas was instantiated in.
        env_snapshot: Option<super::env::Captured>,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// This element's identity, fixed when it is lowered: what an inspect
        /// tool finds it by (RFC-0077 §2).
        uid: u32,
    },
    /// An `Overlay`, the RFC-0017 escape-hatch. Its children leave the normal
    /// layout flow and render in the overlay layer, above all main content and
    /// laid out against the viewport. In the parent tree the node occupies zero
    /// space (a 0×0 layout leaf); the render walk collects it into the overlay
    /// stack and emits it in a deferred second phase.
    Overlay {
        /// Styling/behaviour attributes: `modal`, `dismiss_on_outside`, and the
        /// `dismiss =>` event action.
        attrs: Vec<Attr>,
        /// The overlay's floating content subtree.
        children: Vec<RenderNode>,
        /// The instance environment captured at lower time (RFC-0019 §2), so a
        /// `dismiss` action or a child's forwarded callback resolves against the
        /// scope the overlay was instantiated in. Empty at the top level.
        env_snapshot: Option<super::env::Captured>,
        /// The view instance this node was lowered inside (`AnimKey`'s other
        /// half): the call-site path that mounted it, `0` outside any user view.
        /// Fixed at lowering and kept for as long as the node lives, which is
        /// what lets two calls of one view keep their own animations.
        inst: u32,
        /// This overlay's identity, fixed when it is lowered: what a focus scope
        /// is from one frame to the next, so focus can be given back when the
        /// overlay goes (RFC-0066 §1).
        uid: u32,
    },
    /// A reactive `when cond { … } else { … }` (RFC-0018 structural reactivity).
    /// The driver re-reads `cond` every frame and expands the taken branch, so a
    /// `var` flip mounts/unmounts the subtree with no re-lowering. Each branch is
    /// lowered **lazily** on first selection and cached (see `WhenPool`), so a
    /// guarded recursion (`when done { … } else { Recurse() }`) only lowers the
    /// recursive branch when the guard actually reaches it, terminating finitely.
    When {
        /// The reactive predicate, re-read each frame.
        cond: ScopeId,
        /// Index into the interpreter's `when_pools`.
        pool: usize,
    },
    /// A reactive `for item in list { … }` (RFC-0018 structural reactivity).
    /// Coarse, positional reconciliation (RFC-0002 D7): the driver reads `list`
    /// each frame and renders one pooled body per element. Bodies are lowered
    /// lazily into a reusable pool (grown to the high-water length, never
    /// re-lowered per frame, and given back after a drastic shrink), each reading
    /// its element from a per-slot signal the driver updates, so list
    /// growth/shrink/value changes are reactive without re-lowering or churning
    /// scopes.
    For {
        /// Index into the interpreter's `for_pools`.
        pool: usize,
        /// The reactive list projection, re-read each frame.
        list: ScopeId,
    },
    /// A structural effect (RFC-0028 §4b): `on mount => …` / `on unmount =>
    /// …`.
    ///
    /// A node with no pixels. It is a node anyway, and not a side table, so
    /// that its **position in the tree** is what decides when it fires: the
    /// structural walk reaches exactly the mounted subtree, so being visited
    /// is being mounted, and every container that can mount or unmount a
    /// subtree, `when`, `for`, a route, a user-view instance, gets a correct
    /// edge without knowing effects exist.
    Effect {
        /// Index into the interpreter's effect slots.
        index: usize,
    },
    /// The state of the views lowered in a branch, a row or a screen, which
    /// goes with it: the last node of what was lowered there, when there is any.
    /// Like [`Effect`](Self::Effect) it has no pixels.
    Owned(Box<retire::Owned>),
    /// A `NavStack`/`NavHost` (RFC-0026): a stack container whose live children
    /// are the screens its navigation state selects. Unlike `When`/`For` this is
    /// a *concrete* node, it lays out as one container so the two screens alive
    /// during a transition overlap instead of stacking, and its children come
    /// from the pool, which the reconcile pass keeps in step with the driving
    /// `path`/`active` projection.
    Nav {
        /// Index into the interpreter's `nav_pools`.
        pool: usize,
        /// The reactive `path:`/`active:` projection, re-read each frame.
        path: ScopeId,
    },
}

impl RenderNode {
    /// The view instance this node was lowered inside, `0` for the nodes that
    /// are not drawn (`When`, `For`, `Effect`, `Owned`, `Nav`).
    pub(crate) const fn inst(&self) -> u32 {
        match self {
            Self::Box { inst, .. }
            | Self::Text { inst, .. }
            | Self::Spacer { inst, .. }
            | Self::Image { inst, .. }
            | Self::Native { inst, .. }
            | Self::Platform { inst, .. }
            | Self::Vector { inst, .. }
            | Self::Canvas { inst, .. }
            | Self::Overlay { inst, .. } => *inst,
            Self::When { .. }
            | Self::For { .. }
            | Self::Effect { .. }
            | Self::Owned(_)
            | Self::Nav { .. } => 0,
        }
    }
}

// RFC-0077 §2: the inspect record sits beside the tree, never inside it.
// The one thing inspection added to `RenderNode` is a `uid` on the drawn
// leaves that lacked one, and the enum is no larger for it: its size is set
// by `Box`. This holds that, at the size it had before inspection existed.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<RenderNode>() <= 312);

/// A lowered reactive computation (see the module docs).
pub(super) type Lowered = Box<dyn FnMut(&mut ReactiveCtx) -> Value>;

/// A named action keeps its structural scope even when a callback in another
/// instance inlines it. Its source span identifies the branch in that scope.
#[derive(Clone, Debug)]
enum FnOrigin {
    Function,
    Action { inst: u32, row: u32 },
    Callback(env::Captured),
    // A function argument also captures per-call names from the argument stack.
    Argument(env::Captured, Vec<(Symbol, Symbol)>),
}

type FnEntry = (Vec<Symbol>, Expr, FnOrigin);

/// The per-instance parameter bindings produced by binding a user-view call's
/// arguments to the callee's declared parameters (RFC-0007 §3). Each entry
/// is a reactive memo projecting the argument expression over the *parent*
/// scope, so a parameter fed a parent `var` stays live (RFC-0004); a literal
/// argument lowers to a constant memo with no dirty edges.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct InstanceBindings {
    /// Successfully bound `(param name, projecting memo)` pairs, in parameter
    /// declaration order.
    pub bindings: Vec<(Symbol, ScopeId)>,
    /// The bindings (RFC-0051): `(param name, the caller's signal)`. The
    /// callee holds the signal itself, not a memo over it.
    pub signals: Vec<(Symbol, SignalId)>,
    /// Layout attributes written on the call (RFC-0062 §4): `(attribute,
    /// memo over the caller's value, the bare word the caller wrote if it wrote one)`, to be put on the callee's root elements.
    pub layout: Vec<(Symbol, ScopeId, Option<Symbol>)>,
}

/// A block a call gave to a slot (RFC-0062): the elements as written, and what
/// lowering them needs, the names visible at the call and the view instance
/// that wrote them. Lowered where the callee places the slot, once for each
/// placement, so a slot placed in every row of a `for` is a set of elements of
/// its own in each: its own focus, its own editing state.
#[derive(Debug)]
pub(crate) struct SlotSource {
    pub(crate) members: Vec<Member>,
    pub(crate) env: super::env::Captured,
    pub(crate) inst: u32,
    /// The slots of the view that wrote the block, for a slot it passes on.
    pub(crate) outer: Option<std::rc::Rc<SlotFrame>>,
    pub(crate) known_views: Vec<String>,
    /// Whether it was placed once already. What the calling view named in the
    /// block is the element of the first place.
    pub(crate) placed: std::cell::Cell<bool>,
}

/// The RFC-0062 state features lowering found in use.
#[derive(Debug, Default, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct StateUses {
    /// A state block names `focus_within`.
    pub(crate) focus_within: bool,
    /// An element has an `on enter` block (RFC-0066).
    pub(crate) enter: bool,
    /// An element has an `on leave` block (RFC-0066).
    pub(crate) leave: bool,
    /// An element is tagged `as name` (RFC-0062, RFC-0066).
    pub(crate) names: bool,
}

/// One context a view above provides (RFC-0065): its fields, as the values a
/// view that `inject`s it reads, and the provider above this one. A chain of
/// these is the contexts in scope where a view is drawn; a view that provides
/// none adds nothing to it.
#[derive(Debug)]
pub(crate) struct CtxNode {
    pub(crate) parent: Option<std::rc::Rc<CtxNode>>,
    pub(crate) name: Symbol,
    pub(crate) fields: Vec<(Symbol, Value)>,
}

/// The slots one view instance was called with (RFC-0062): for each `Slot`
/// parameter and `content`, `None` when the call did not give it.
#[derive(Debug, Default)]
pub(crate) struct SlotFrame {
    pub(crate) slots: Vec<(Symbol, Option<std::rc::Rc<SlotSource>>)>,
}

impl SlotFrame {
    /// The entry for `name`: `None` when the view has no such slot.
    pub(crate) fn get(&self, name: &Symbol) -> Option<&Option<std::rc::Rc<SlotSource>>> {
        self.slots.iter().find(|(n, _)| n == name).map(|(_, s)| s)
    }
}

/// The reserved parameter/element name for a user view's child-block slot
/// (RFC-0007 D-A). A `View` declaring a `content` parameter accepts a
/// `{ ... }` block at its call sites; referencing `content` as an element inside
/// the body splices the caller-supplied block.
pub(crate) const RESERVED_CONTENT: &str = "content";

thread_local! {
    /// Thread-local storage holding the active payload of the event currently being processed.
    pub static CURRENT_PAYLOAD: std::cell::RefCell<Option<Value>> = const { std::cell::RefCell::new(None) };

    /// The arguments of the lambda currently running, by name, for a lambda
    /// with more than one parameter (`reduce`'s `(acc, x) => …`). The single
    /// parameter of `map`/`filter` still goes through [`CURRENT_PAYLOAD`].
    static LAMBDA_ARGS: std::cell::RefCell<Vec<(Symbol, Value)>> = const { std::cell::RefCell::new(Vec::new()) };

    /// Set by `return` and read by the statements around it: while it is set
    /// the rest of the action does not run. The action that was started clears
    /// it when it ends, so it never reaches the next one.
    static RETURNING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };

    /// How many `ok` arms are running. A `value as Type` inside one that finds
    /// the value of another shape does not carry on: the arm's call is told.
    static IN_ARM: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };

    /// Where, and how, the `value as Type` of the arm that just ran did not
    /// fit: the path of the first field, and what is wrong with it.
    static SHAPE_FAILURE: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}

/// The Dev-mode interpreter for one `View` instance: a reactive context plus
/// the View's binding environment.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent runtime flags on the interpreter"
)]
#[derive(Default)]
pub struct Interpreter {
    /// What the last layout walk evaluated, while recording is on (see
    /// [`Interpreter::record_layout`]).
    layout_records: Option<record::Log>,
    ctx: ReactiveCtx,
    env: Env<'static>,
    next_target: u32,
    errors: Vec<CompileError>,
    /// `var` name → its `Signal`, so a hot-reload can preserve state by
    /// rebinding instead of re-initializing (RFC-0004 §11), and the instance it
    /// was declared in: the root's (`0`) is not replaced by the one a view it
    /// calls gives the same name.
    var_sigs: std::collections::HashMap<Symbol, (SignalId, u32)>,
    /// The `var`s a reactive-compatible reload kept, until the root is
    /// lowered again. Lowering evaluates the view's declarations, and a kept
    /// `var` must keep its signal there too, or the state the reload kept is
    /// replaced by its initial value one step later.
    kept_vars: std::collections::HashSet<Symbol>,
    /// The `var`s of user view instances, kept across a reload when asked
    /// (`keep_instance_state`, RFC-0077 §7).
    kept_state: kept_state::KeptState,
    /// The `when`s drawn with a branch of a tool's choosing, by the start of
    /// their span in the program (`force_when`, RFC-0078 §3). Empty in an
    /// app, which then reads nothing more than the condition.
    forced_whens: forced::ForcedWhens,
    /// The program's record types (`type Place = …`), by name.
    records: std::rc::Rc<super::shape::Records>,
    /// The declared type of each `var` whose type names a record, which is
    /// what a value written into it is compared with.
    var_types: std::collections::HashMap<SignalId, Type>,
    /// The assignments a shape mismatch has been reported for, by span. Kept
    /// here rather than in the lowered action, because actions are lowered
    /// again every render and a flag in one would be a fresh flag each frame.
    shapes_told: std::rc::Rc<std::cell::RefCell<std::collections::HashSet<(u32, u32)>>>,
    /// Incremental LayoutAtlas.
    pub atlas: byard_core::atlas::layout::LayoutAtlas,
    /// Interactive events router.
    pub router: crate::interp::events::EventRouter,
    /// Glyph-accurate text measurer, created lazily on first layout so the
    /// non-rendering paths (parsing, reactivity tests) never load fonts.
    /// Shared (RFC-0041 §4): a `TextField`'s handlers measure with it to turn a
    /// pointer into a caret, and an action can reach nothing but what it holds.
    text_measurer: editing::SharedMeasurer,
    /// Active design-token theme (RFC-0022; the theme-default layer).
    pub theme: super::theme::Theme,
    /// The viewport this frame is rendered at, in logical pixels: what a
    /// responsive block (RFC-0016 `on width >= md`) compares against. Set at
    /// the top of every render, before layout reads it.
    viewport: (f32, f32),
    /// The two reactive `Float` signals behind `window.width` and
    /// `window.height` (RFC-0067): `None` until a program lowers a read of
    /// `window`, so one that never writes it pays a single `Option` test a
    /// frame. Kept across a hot reload, like the theme's scheme.
    window: Option<(SignalId, SignalId)>,
    /// The registered font families, in the shape the render thread reads
    /// them (RFC-0034), rebuilt whenever the theme changes and handed to
    /// every frame.
    ///
    /// One table rather than a per-frame pool: see
    /// [`FontTable`](byard_core::frame::FontTable). Kept beside the theme it
    /// was built from so a hot-reload that swaps the theme swaps this in the
    /// same breath, rather than leaving the render thread holding faces the
    /// measurer no longer knows about.
    fonts: std::sync::Arc<byard_core::frame::FontTable>,
    /// The reactive `Bool` signal backing the theme's active scheme (`true` ⇒
    /// dark), created by [`set_theme`](Self::set_theme). `theme.primary` reads it
    /// (tracked) and `theme.dark = …` / `bind: theme.dark` writes it, so a scheme
    /// flip drives Mark-and-Pull across every token reference (RFC-0022 §1).
    theme_scheme: Option<SignalId>,
    /// How far the colour tokens are from the *previous* scheme's appearance
    /// to the current one's, `0.0..=1.0`, as a reactive `Float` (RFC-0016
    /// animated token transitions). `1.0` at rest, which is where every token
    /// reads exactly its scheme's value and nothing is blended.
    theme_mix: Option<SignalId>,
    /// The mix as last written, and the engine time it was written at.
    theme_mix_value: f32,
    theme_mix_at: Option<u32>,
    /// The scheme the mix is currently heading towards, so a flip is noticed
    /// in the tick it happens in.
    theme_mix_dark: Option<bool>,
    /// Whether a window was drawn in the theme, so that a change of its colours
    /// is seen.
    theme_shown: bool,
    /// The signals behind `theme.lightColors` and `theme.darkColors`, the maps
    /// a program puts over the theme's own colours (RFC-0086).
    theme_colors: Option<[SignalId; 2]>,
    /// What the tokens read of them, shared with every binding made from one.
    theme_painted: std::rc::Rc<std::cell::RefCell<theme_look::Painted>>,
    /// Parameterized `fn` definitions (`fn f(params) => body`) *and*
    /// callback-prop bindings (RFC-0019): stored as `(param names, body expr,
    /// is_callback, captured names)` and indexed by `AstId`. Both share the
    /// invocation path in [`Self::lower_call`], a callback is a caller-supplied
    /// action block inlined at the callee's invocation site, lowered among the
    /// names captured where it was written (never the callee's); the
    /// `is_callback` flag turns on
    /// the RFC-0019 §4 arity/invocability diagnostics that plain `fn`s don't
    /// want.
    fn_table: Vec<FnEntry>,
    /// The resolved user-`View` registry for this program (RFC-0007 §1).
    /// Built once from `ParsedFile::views` via [`Interpreter::load_views`]; a
    /// call whose name resolves here is a user-view instantiation, not a
    /// container.
    view_table: std::rc::Rc<super::views::ViewTable>,
    /// The last set of view names captured by a deferred branch or loop.
    deferred_names: std::rc::Rc<[String]>,
    /// The user views being expanded, bounded by [`MAX_INSTANCE_DEPTH`] to
    /// guard against runaway recursion (RFC-0007 §4). A body lowered later (a
    /// `when` branch, a `for` row, a route) gets back the chain it was written
    /// under, so the bound counts the same however late it is expanded.
    views: Option<std::rc::Rc<instance::ViewChain>>,
    /// The views whose recursion ran past the bound. None of them is expanded
    /// inside itself again, so a runaway recursion is cut once, however many
    /// times its body calls itself.
    cut_views: std::collections::HashSet<Symbol>,
    /// Pending OS drag-out request queued when a drag on a `drag_out` element
    /// left its window (RFC-0073 §2).
    pending_drag_out: Option<byard_core::DragOutRequest>,
    /// How many views the current pass has expanded, against its limits.
    expansion: instance::Expansion,
    /// Current `for`-body lowering depth. Like `instance_depth`, a non-zero
    /// value means an event action lowered *now* must capture the live
    /// environment (the loop variable `t`) so a render-time re-lowering of the
    /// action still resolves `t`, the loop binding is truncated out of the
    /// persistent View env after the body is lowered (RFC-0018 × RFC-0027).
    for_depth: u32,
    /// Current `route`/`tab` body lowering depth (RFC-0026). Like `for_depth`, a
    /// non-zero value means the body being lowered has extra bindings in scope
    /// (`route`, and the `{|params| … }` name) that are truncated out of the
    /// persistent View env afterwards, so anything re-lowered at render time
    /// must capture them in its env snapshot.
    nav_depth: u32,
    /// Current depth of a *restored* environment: a pooled body being lowered
    /// at render time with a captured snapshot pushed back onto `self.env`
    /// (a lazily-lowered `when` branch). The bindings it restores, a loop
    /// element, an instance param, are truncated out again the moment the
    /// body is lowered, so anything inside it that will be re-lowered or
    /// re-evaluated later must capture them now, exactly as it would inside the
    /// `for` body or route body the snapshot came from.
    restored_depth: u32,
    /// Depth of collapsing-header lowering: while a header is being lowered,
    /// `scroll_fraction` is a name in the environment that a `when` branch in
    /// the header (lowered later, away from here) has to be given back.
    collapse_depth: u32,
    /// Stack of caller-supplied child-block slots, one frame per active
    /// user-view instance (RFC-0007 D-A). The block is
    /// pre-lowered in the *caller* scope so a `content` element reference inside
    /// the callee body splices nodes that capture the caller's environment.
    slot_stack: Vec<std::rc::Rc<SlotFrame>>,
    /// The contexts provided by the views being drawn, innermost first
    /// (RFC-0065). Lowering a view's body happens inside the lowering of the
    /// views that draw it, slots included, so this is where `inject` looks.
    ctx_chain: Option<std::rc::Rc<CtxNode>>,
    /// The program's contexts: name → fields, with their defaults.
    contexts: std::collections::HashMap<Symbol, std::rc::Rc<Vec<crate::parser::ast::RecordField>>>,
    /// The program's stores: the contexts with one instance for the whole
    /// program, by name.
    store_names: std::collections::HashSet<Symbol>,
    /// The signal of each field of each store, made the first time it is
    /// injected.
    stores: std::collections::HashMap<Symbol, Vec<(Symbol, SignalId)>>,
    /// Reactive `for` body pools (RFC-0018), indexed by [`RenderNode::For::pool`].
    /// Grows as `for` loops are lowered; each pool holds that loop's reusable
    /// per-slot bodies and element signals. Reconciled once per frame before the
    /// layout/paint walk.
    for_pools: Vec<ForPool>,
    /// Reactive `when` branch caches (RFC-0018), indexed by
    /// [`RenderNode::When::pool`]. Each branch is lowered lazily on first
    /// selection so an untaken (recursive) branch never lowers until shown.
    when_pools: Vec<WhenPool>,
    /// Navigation stacks (RFC-0026), indexed by [`RenderNode::Nav::pool`]. Each
    /// holds one container's route table, its live (preserved) screens and its
    /// in-flight transition. Reconciled once per frame, before layout, against
    /// the driving `path`/`active` projection.
    nav_pools: Vec<NavPool>,
    /// The element index each navigation container laid out at in the last
    /// render, parallel to [`nav_pools`](Self::nav_pools). Kept beside the pools
    /// rather than inside them because the pools are lent out (immutably) for
    /// the whole build/paint phase, and this is written during it.
    nav_elems: Vec<Option<u32>>,
    /// The signal every focusable that does not bind `focused:` hands the router.
    ///
    /// The router writes a focusable's signal on the way in and out of focus, so
    /// each one needs *some* signal, and making a fresh one for each, each frame
    /// (they are registered again every frame) grew the signal table without
    /// bound. Sharing one is sound because nothing reads it: focus visuals ask
    /// [`EventRouter::is_focused`](super::events::EventRouter::is_focused), and
    /// the router's own writes to it are the only ones. A control that binds
    /// `focused:` still gets its own `var`.
    focus_sink: Option<SignalId>,
    // A controlled widget owns only its display signal. Remember the source
    // sampled during a press so a late answer cannot pull the thumb back.
    controlled: std::collections::HashMap<SignalId, Value>,
    /// Pool indices whose container went away with the screen it was in, reused
    /// before the pools grow. Without them, a route with a `when` in it adds a
    /// pool (and a copy of the branch's AST) every time it is visited.
    free_when_pools: Vec<usize>,
    /// As [`free_when_pools`](Self::free_when_pools), for `for`.
    free_for_pools: Vec<usize>,
    /// As [`free_when_pools`](Self::free_when_pools), for navigation containers.
    free_nav_pools: Vec<usize>,
    /// What the screens, branches and rows retired since the last frame settled
    /// own, released once the effects have run (see `retire`).
    retired: retire::Retired,
    /// What the views lowered in the screen, branch or row being lowered have
    /// made for themselves so far. `None` while the root is.
    owning: Option<retire::Owned>,
    /// Whether any screen, branch or row has had a `var` in it, so that one
    /// that goes away has to be asked for state.
    subtree_state: bool,
    /// The entries of `fn_table` whose view has gone, each with the frame it
    /// went on (see `retire`).
    resting_fns: std::collections::VecDeque<(u64, crate::interp::env::AstId)>,
    /// The scopes the last frame's painting opened: the arguments of the `fn`s
    /// its handlers call, lowered again every frame. Alive until the next frame
    /// replaces the handlers.
    frame_scopes: Vec<ScopeId>,
    /// Frame scopes that could not be released yet because a controller call
    /// raised from a handler was still waiting for its reply.
    held_scopes: Vec<ScopeId>,
    /// RFC-0026: the shared navigation state each container publishes for the
    /// lowered `back`/`replace` closures, keyed by the navigation `var` that
    /// drives it. Keyed rather than indexed by pool because an action can be
    /// lowered *before* the container it drives (a back button written above its
    /// `NavStack`) and re-lowered during a render, when the pools are lent out,
    /// the `var` is the one identity both sides always agree on.
    nav_shared: std::collections::HashMap<SignalId, NavSharedCell>,
    /// RFC-0026 `swipe_back`: the viewport rect of each swipe-enabled `NavStack`
    /// recorded during the last render, paired with its pool, the same
    /// render-then-dispatch handshake the scroll targets use, so the edge
    /// gesture hit-tests against what was actually painted.
    nav_targets: Vec<(crate::interp::intrinsics::Rect, usize)>,
    /// The in-flight edge-swipe back gesture, if any: the pool being dragged and
    /// the pointer x at the press.
    nav_swipe: Option<(usize, f32)>,
    /// Current engine time (ms since the runner's epoch), set once per frame by
    /// the runner via [`set_now_ms`](Self::set_now_ms). Drives `with`
    /// animations (RFC-0010).
    now_ms: u32,
    /// Whether a host has ever advanced the clock. Distinguishes a real
    /// `set_now_ms(0)` start from "the clock was never set", without it, a host
    /// that never ticks the clock would pin an animation at `t = 0` (never
    /// settling, `has_active_animations` latched true, an infinite redraw loop
    /// on a wait-based runner). Unset ⇒ animations resolve to their target
    /// instantly.
    clock_set: bool,
    /// Persisted per-property animation state (RFC-0010), keyed by the `with`
    /// node's source span **and the element instance running it** ([`AnimKey`])
    /// so it survives the whole-tree re-render each frame without ten `for`
    /// rows sharing one `Motion`.
    /// A mid-flight target change reseeds `from` to the current sampled value
    /// (interruptible springs).
    animations: rustc_hash::FxHashMap<AnimKey, byard_core::frame::Motion>,
    /// Persisted colour-animation state (RFC-0010 A3): one `Motion` per OKLab
    /// channel (`L`, `a`, `b`) plus one for the alpha byte, so a
    /// `bg`/`color`/`border`/`backdrop_tint` transition interpolates in a
    /// perceptually-uniform space, no muddy mid-points, with translucency
    /// animating alongside (RFC-0023: a tint fading in is an alpha ramp), and
    /// is interruptible like the scalar props. Keyed by the `with` node's span.
    color_animations: rustc_hash::FxHashMap<AnimKey, byard_core::motion::ColorMotion>,
    /// Persisted animated-gradient state (RFC-0057): one fixed record per
    /// `with` after a whole gradient, keyed like the maps above. Empty, and so
    /// unallocated, until a program animates a gradient.
    gradient_animations: rustc_hash::FxHashMap<AnimKey, animation::GradientAnim>,
    /// Persisted animated-shadow state (RFC-0059): one record per `with` after a
    /// whole `shadow:` value. Empty, and so unallocated, until a program
    /// animates one.
    shadow_animations: rustc_hash::FxHashMap<AnimKey, animation::ShadowAnim>,
    /// Loop clocks for repeating, delayed and keyframed animations (RFC-0025),
    /// keyed by the animation node's span like the two maps above. A repeating
    /// animation cannot sample against `now − start_ms` the way a one-shot does:
    /// it needs its own timeline, which is what a [`Timeline`](byard_core::motion::Timeline) carries, plus
    /// the last-sampled stamp that implements §2's offscreen pause.
    anim_clocks: rustc_hash::FxHashMap<AnimKey, byard_core::motion::Timeline>,
    /// Live ripple ink reveals (RFC-0023), spawned by a press gesture over an
    /// element whose resolved `ripple_active` is true. Gesture-like state: it
    /// persists across renders (a ripple keeps fading after release) and is
    /// retired by time at the top of each [`render`](Self::render). An entry
    /// whose element no longer renders simply stops being emitted and ages
    /// out the same way, hot-reload safe with no extra bookkeeping.
    ripples: Vec<ActiveRipple>,
    /// The elements whose edge answers the pointer or a press right now
    /// (`hand_light`), and those whose `aurora` is up or going out, by element
    /// identity, which is the same in every surface.
    glows: byard_core::light::Glows,
    /// The last press gesture `(elem, press time)` that already spawned its
    /// ripple, the rising-edge latch. A single global slot suffices because
    /// there is one pointer, hence at most one in-flight press (E4): a hold
    /// never respawns (same identity, even after its ripple retires), while
    /// each new tap is a fresh identity and spawns again.
    ripple_spawned: Option<(u32, u64)>,
    /// Runtime performance diagnostics recomputed each render (RFC-0023):
    /// currently the overlapping-blurs stack check, run over the frame's
    /// emitted backdrops at the end of [`render`](Self::render).
    perf_warnings: Vec<PerfWarning>,
    /// What the running program has done that has no right answer.
    faults: fault::Faults,
    /// How many expressions that may be nothing, the left of a `??` or what
    /// is compared with `none`, are being lowered: nothing read inside one is
    /// a fault.
    probing: u32,
    /// RFC-0038 `on measure`: one slot per element that declared the event,
    /// allocated at lower time and indexed by
    /// [`RenderNode::Box::measure`](RenderNode::Box). An element that does not
    /// declare it allocates nothing, which is the whole cost model: the event
    /// is a slot, not a per-element field.
    measures: Vec<MeasureSlot>,
    /// The next [`RenderNode::Box::uid`] to hand out.
    next_elem_uid: u32,
    /// The interaction states of every named element (`as name`) painted so
    /// far this frame, by [`RenderNode::Box::uid`] (RFC-0062 §5). Filled only
    /// when a state block that names another element was lowered.
    elem_states: std::collections::HashMap<u32, crate::interp::events::StyleState>,
    /// The value states of the same elements, read during layout, where their
    /// attributes are in scope, and published before the frame paints.
    elem_value_states: std::collections::HashMap<u32, crate::interp::events::StyleState>,
    /// The elements whose states another element's state block names
    /// (RFC-0062), by [`RenderNode::Box::uid`]: only these publish theirs.
    remote_targets: std::collections::HashSet<u32>,
    /// What lowering found the frame has to pay for.
    state_uses: StateUses,
    /// The leaving groups that had a motion running while they were painted
    /// (RFC-0066 §3), this frame's and last frame's: a group that was not busy
    /// last frame has settled. Empty, and so unallocated, until something
    /// leaves.
    leave_busy: Vec<u32>,
    leave_busy_prev: Vec<u32>,
    /// The elements with an `on enter` block that were drawn last frame and
    /// this one: one that was not drawn last frame is on its first.
    entered_prev: std::collections::HashSet<u64>,
    entered_now: std::collections::HashSet<u64>,
    /// Writes to a bound `focused:` that ask for focus to move, `(element,
    /// whether it is to have it)`, in the order the elements were drawn
    /// (RFC-0066 §1).
    focus_requests: Vec<(u32, bool)>,
    /// What the focus scopes that are mounted need to give back when they go
    /// (RFC-0066 §1): by the identity of the overlay that is one.
    live_scopes: Vec<focus::LiveScope>,
    /// The elements marked `autofocus` that have already been drawn (and so
    /// been given focus, or not, once), by identity.
    autofocused: std::collections::HashSet<u32>,
    /// The identity of the surface being drawn when it is a focus scope of its
    /// own: a `Panel` with `keyboard: exclusive` (RFC-0068 §3).
    panel_scope: Option<u32>,
    /// The layout indices of the focused element and its ancestors, for this
    /// frame, once something asked.
    focus_chain: Option<Vec<u32>>,
    /// This frame's `(layout index, uid)` of every box, recorded by the layout
    /// build; and the last frame's, which focus and editing state were keyed by.
    elem_uids: Vec<(u32, u32)>,
    prev_elem_uids: Vec<(u32, u32)>,
    /// The elements to measure this frame, `(laid-out node, slot)`, refilled by
    /// the layout build walk.
    ///
    /// Recorded by the build rather than rediscovered afterwards because the
    /// build is where a `RenderNode` and its atlas node are in the same hand;
    /// a second walk would have to re-derive that pairing and could disagree
    /// with it.
    measure_targets: Vec<(byard_core::atlas::layout::AtlasNodeId, u32)>,
    /// Whether an `on measure`, or the handler of an event a view raised as it
    /// was drawn, ran during the last [`render`](Self::render). What it writes
    /// lands after layout, so only the next frame shows it.
    measure_fired: bool,
    /// The [`frame_seq`](Self::frame_seq) on which an `on measure` fired for
    /// the first time for its element, `0` before any. What it wrote is drawn
    /// on the next frame, where an animation that has not moved yet takes the
    /// new target as its start: a first measurement is where the element is,
    /// not a change to move to.
    first_measure_seq: u64,
    /// The signals those first measurements wrote: only an animation whose
    /// target reads one of them starts from the new value.
    first_measure_written: Vec<super::env::SignalId>,
    /// Set by `eval_animated` for the animation it is about to move, to the
    /// current frame when its target reads what a first measurement just
    /// wrote, else `0`.
    snap_seq: u64,
    /// The [`frame_seq`](Self::frame_seq) of the last frame an element drew
    /// its `on enter` values on, `0` before any.
    entering_seq: u64,
    /// Set by an overlay before it draws a child, to NaN: the effective
    /// opacity of the first box drawn replaces it, and the modal scrim fades
    /// with it. `None` when no overlay is looking.
    root_opacity: Option<f32>,
    /// The program's top-level functions (RFC-0002), by canonical name, as
    /// entries of `fn_table`. Rebuilt by [`Self::load_views`].
    top_fns: std::collections::HashMap<Symbol, super::env::AstId>,
    /// The edition of each file of the loaded program (from its first view).
    editions: std::sync::Arc<crate::edition::EditionMap>,
    /// The program's top-level constants (RFC-0055), by canonical name, each
    /// evaluated once by [`Self::load_views`]. A read is a clone of the value.
    consts: std::collections::HashMap<Symbol, Value>,
    /// The program's enums (RFC-0055), by canonical name, with their cases and
    /// any fields a case carries.
    enums: std::rc::Rc<super::shape::Enums>,
    /// The top-level functions being inlined right now, outermost first, so a
    /// cycle is reported instead of lowered forever.
    inlining: Vec<Symbol>,
    /// The wall clock `now()` and `nowUtc()` read (RFC-0049), shared by every
    /// lowered call. The system's until a host fixes it.
    clock: std::rc::Rc<super::clock::Clock>,
    /// The entries of `fn_table` that are `fn`s, not named actions: pure, so a
    /// `now()` in their body is [`CompileError::ClockOutsideAction`] whoever
    /// calls them (RFC-0049 §3).
    pure_fns: std::collections::HashSet<u32>,
    /// The types written for the parameters of the entries of `fn_table` that
    /// have any, so an `Int` given for a `Float` is one.
    fn_types: std::collections::HashMap<u32, Vec<Option<Type>>>,
    /// The result type written for the entries of `fn_table` that have one,
    /// so an `Int` a `-> Float` function gives is a `Float`.
    fn_rets: std::collections::HashMap<u32, Type>,
    /// The default written for each parameter of the entries of `fn_table`
    /// that have one, in the order of the parameters: what a call that leaves
    /// the parameter out gives it.
    fn_defaults: std::collections::HashMap<u32, Vec<Option<Expr>>>,
    /// How many `fn` bodies are being lowered right now. Above zero, an
    /// enclosing action does not make the clock readable.
    pure_depth: u32,
    /// Names bound as parameters of a multi-parameter lambda while its body is
    /// being lowered; `lower_ident` reads them from [`LAMBDA_ARGS`].
    lambda_params: Vec<Symbol>,
    /// How many keys of a keyed `for` are being lowered right now. A key is
    /// one expression run once per item, so a call in it is made per item.
    key_depth: u32,
    /// Names bound as parameters of the shared function body being lowered;
    /// `lower_ident` reads them by slot index from `fn_cache`.
    fn_params: Vec<Symbol>,
    /// `fn_table` entries currently being lowered, to guard against cycles.
    inlining_ids: Vec<u32>,
    /// The parameters of the functions being inlined right now, each with the
    /// memo of the argument it was called with. A controller call written
    /// inside one reads them when it is placed, so its arms see what the
    /// function was called with rather than what the argument has become by
    /// the time the answer arrives.
    inlined_params: Vec<(Symbol, ScopeId)>,
    /// The element instance the render walk is currently inside, the `slot`
    /// half of an [`AnimKey`].
    ///
    /// Set from the expansion, which is the only place that knows it: after
    /// `when`/`for` are flattened, a row of a `for` is indistinguishable from a
    /// node written literally at that position. `0` outside any `for` body.
    anim_slot: AnimSlot,
    /// Set by a `ZStack` while it builds one of its children and taken by that
    /// child's layout, so only a direct child knows it is stacked (RFC-0059).
    stacked: layout::Stacked,
    /// Where the child of a `Grid` that was just laid out asked to be placed.
    grid_place: Option<byard_core::atlas::GridItemPlacement>,
    /// The user-view call path the lowering walk is inside right now, stamped
    /// on every node it creates (`RenderNode::inst`). `0` at the root.
    cur_inst: u32,
    /// Handlers lowered on an earlier frame, handed out again while nothing
    /// they were lowered from has changed.
    action_cache: action_cache::ActionCache,
    /// Shared compiled function bodies keyed by `fn_table` id.
    fn_cache: fn_cache::FnCache,
    /// Every call path seen so far, interned: what keeps an instance's id the
    /// same through a hot reload.
    instances: Instances,
    /// Set true during a render whenever an animation sampled this frame has not
    /// yet settled, or a native view asked for another frame, the runner reads it
    /// (via [`has_active_animations`]) to keep requesting frames until motion
    /// stops (idle → 0 frames).
    ///
    /// [`has_active_animations`]: Self::has_active_animations
    any_active: bool,
    /// The [`frame_seq`](Self::frame_seq) a looping animation that never ends
    /// was last sampled on. Kept apart from `any_active` because it asks for
    /// frames for good but is a function of the clock alone: a shot that runs
    /// to a time need not draw the frames in between.
    endless_seq: u64,
    /// Whether the single window of a single-surface program is currently
    /// hidden (RFC-0072 §3). While true, `render` skips painting and
    /// `needs_another_frame` is false.
    main_hidden: bool,
    /// True during the first paint of a surface right after it becomes visible
    /// again, so `loop_elapsed` evaluates looping animations at the current
    /// clock time instead of treating the hidden gap as offscreen pause.
    surface_revealing: bool,
    /// First-class style values (RFC-0016): `let name = style { … }` registers
    /// its base attributes and `on <state>` blocks here, and a `..name` spread
    /// on an element splices them in at lower time. Static and view-scoped, no
    /// cascade.
    styles: std::collections::HashMap<Symbol, StyleDef>,
    /// Dev-mode MSDF generation cache/dispatcher for `VectorIcon` (RFC-0009
    /// §2). Drained once per [`render`](Self::render) call, before the tree
    /// walk, so a freshly-resident glyph is visible the same tick it lands.
    vector_jit: crate::vector::VectorJit,
    /// The directory a relative path given to `Image` or `VectorIcon` is
    /// looked for in: the project's (see
    /// [`set_asset_root`](Self::set_asset_root)).
    asset_root: std::path::PathBuf,
    /// Wheel-scroll targets recorded during the last render (RFC-0005): one per
    /// `ScrollView` whose `offset.y` is a writable signal. `dispatch_events`
    /// reads this to convert a wheel into a clamped scroll, the same
    /// render-then-dispatch handshake the router's hit rects use.
    scroll_targets: Vec<ScrollTarget>,
    /// What the views with `input: content` hold, where they were drawn: the
    /// only places such a view takes the pointer. Each with its target.
    scroll_pieces: Vec<(usize, super::intrinsics::Rect)>,
    /// The target of the `input: content` view whose pieces the walk is among,
    /// until it is inside one.
    piece_of: Option<usize>,
    /// Where the elements inside those views were drawn, for focus and an
    /// assistive technology to bring one into view.
    placed: Vec<reach::Placed>,
    /// The target of the innermost scroll view around the walk.
    scroll_parent: Option<usize>,
    /// Everything drawn last render that a wheel may turn, in drawing order:
    /// the scroll views, the multiline fields (RFC-0064) and the code editors
    /// (RFC-0079), and the modal overlays that keep it from what is under them.
    wheel_stops: Vec<scroll::WheelStop>,
    /// How far each scroll view drawn in this frame can go, by the `var` its
    /// offset is: past counting while it holds nothing.
    scroll_ends: Vec<(SignalId, f32)>,
    /// Per-`ScrollView` measured row height metrics for windowed lists, keyed
    /// by element uid with the last `frame_seq` that visited it.
    row_metrics: std::collections::HashMap<u32, (byard_core::controls::scroll::RowMetrics, u64)>,
    /// Inherited container layout direction from the active translation catalog.
    default_layout_dir: byard_core::i18n::LayoutDirection,
    /// The code editors' views, measured widths and events to fire
    /// (RFC-0079).
    #[cfg(feature = "code-editor")]
    code: std::rc::Rc<std::cell::RefCell<code_editor::CodeState>>,
    /// Live native-view instances (RFC-0039), indexed by a lowered element's
    /// `slot`. `None` once retired so slots stay stable without shifting.
    native_views: Vec<Option<NativeEntry>>,
    /// The next identity [`mount_native_view`](Self::mount_native_view) hands
    /// out. The engine scopes a view's persistent textures by it (RFC-0069
    /// §10a), and it is never reused, so a late notice cannot land in a view
    /// that took an old slot.
    next_native_view_id: u64,
    /// Views that unmounted since the last frame was drawn, whose persistent
    /// textures the encoder must release (RFC-0069 §10a). Drained into the next
    /// frame, because an unmount happens outside drawing.
    pending_texture_releases: Vec<byard_core::render::NativeViewId>,
    /// Shared wake state for [`Wake`](byard_core::Wake) handles handed to
    /// native views in `attach`.
    wake_hub: std::sync::Arc<byard_core::relay::WakeHub>,
    /// What the app shares with its native views, handed to each in
    /// `attach` (RFC-0077 §7).
    native_shared: byard_core::render::Shared,
    /// Per-tick wake flags for the interpreter.
    wake_state: WakeState,
    /// Native-view slots painted during the current surface's render walk.
    rendered_native_slots: Vec<usize>,
    /// Live platform-view state (RFC-0069 §2), allocated only when a program
    /// actually mounts a platform view or receives platform channels.
    platform: Option<Box<PlatformState>>,
    /// How many `Overlay`s are being painted. Their content is what is allowed
    /// above a platform view, so `DrawnUnderPlatformView` does not fire inside them.
    overlay_paint_depth: u32,
    /// How deep the paint walk is, the root's children at 1 (RFC-0084 §5): a
    /// fusing container takes the backgrounds of the elements one level below
    /// it, its own children, and no one else's.
    paint_level: u32,
    /// The fusing containers being walked, innermost last (RFC-0084 §5).
    fusions: Vec<fusion::OpenFusion>,
    /// The members the open fusing containers have collected, each container's
    /// after the one outside it. One buffer, cleared rather than reallocated.
    fusion_members: Vec<byard_core::frame::ShapeRecord>,
    /// Snapshots a platform view returned while it was drawn headless, keyed
    /// by the texture source the frame names them with. `App::shot` uploads
    /// each before it draws the frame (RFC-0069 §11).
    pending_snapshots: std::collections::BTreeMap<String, byard_core::render::Image>,
    /// Platform-view commands raised by actions and not yet dispatched, shared
    /// with the lowered closures that raise them.
    pending_platform_commands:
        std::rc::Rc<std::cell::RefCell<Vec<platform_views::PendingPlatformCommand>>>,
    /// Attributes of the elements being lowered that an OS view cannot follow
    /// exactly (RFC-0069 §4), innermost last. A platform view lowered inside
    /// them is warned about once, at check time.
    platform_approx: Vec<&'static str>,
    /// Per-slot cursor set by a native view's `on_event` via `cx.set_cursor`
    /// (RFC-0073 §4). Kept in sync with [`native_views`](Self::native_views).
    native_cursors: Vec<Option<byard_core::CursorIcon>>,
    /// Tessellated path meshes, keyed by a fingerprint of the commands that
    /// produced them (RFC-0037).
    ///
    /// The cache that makes a live chart affordable: the commands are
    /// re-evaluated every tick, and the mesh is rebuilt only when the numbers
    /// they produced actually changed.
    path_meshes: std::collections::HashMap<u64, CachedMesh>,
    /// The view [`lower_view`](Self::lower_view) last lowered, by name and
    /// declaration span: lowering a different one is a new tree (RFC-0032
    /// §R4).
    lowered_view: Option<(crate::symbol::Symbol, Span)>,
    /// `Some` while the interpreter is checking rather than running: the calls
    /// of a user view whose body has been lowered already, by the view that
    /// calls and the view called, so another call of the same shape is checked
    /// against the signature and its body is not lowered again. See
    /// [`set_checking`](Self::set_checking).
    expanded_calls: Option<instance::ExpandedCalls>,
    /// The IME composition in progress, if any (RFC-0040 §2).
    ///
    /// Engine state, not app state: it has no name in byld and never touches
    /// a `var`. There is at most one, because there is at most one focus.
    composition: Option<Composition>,
    /// The editing state of every `TextField` that has needed one: its caret,
    /// selection and undo (RFC-0041 §1). Empty until a field is focused.
    edit: std::rc::Rc<std::cell::RefCell<super::edit::EditStore>>,
    /// The clipboard copy, cut and paste use (RFC-0041 §3); in memory unless
    /// the host supplies the system's through [`set_clipboard`](Self::set_clipboard).
    clipboard: byard_core::SharedClipboard,
    /// Whether the last key pressed ran a `shortcut` or a menu's command.
    shortcut_ran: bool,
    /// Whether the caret is in the off half of its blink (RFC-0041 §6).
    /// Inverted, so that the default, a caret that shows, is the zero value.
    caret_off: std::rc::Rc<std::cell::Cell<bool>>,
    /// The caret's blink timer while a field has focus in a window that does.
    blink: Option<editing::Blink>,

    /// What the caret's blink is conditioned on, besides having a field.
    caret: editing::CaretFlags,
    /// How many meshes have been tessellated this session, the measurement
    /// behind the caching claim (a performance claim names the path it measures).
    tessellations: u64,
    /// Which view issued which of this frame's native controller requests
    /// (RFC-0039), as `(slot, range into the frame's call pool)`.
    ///
    /// Collected during the walk and consumed at the end of it, because the
    /// answer has to come back to the view that asked and a `RenderCtx` is
    /// deliberately not told which view it belongs to.
    native_call_owners: Vec<(usize, std::ops::Range<usize>)>,
    /// The handlers of what native views raised this frame, each with what it
    /// is given, until the walk is over.
    native_raised: Vec<(events::Action, Value)>,
    /// A native view's outstanding requests, by continuation id: which view
    /// asked, under which key, and which generation of the view table it
    /// belonged to (RFC-0039).
    native_waiting: std::collections::HashMap<u64, NativeRequest>,
    /// How many times the view table has been rebuilt.
    ///
    /// A reply that comes back after a re-lower belongs to a view that no
    /// longer exists, even though some *other* view may now hold its slot.
    /// The generation is what tells those two cases apart, and it is why a
    /// late tile does not land in whatever widget inherited the index.
    native_generation: u64,
    /// Native views laid out in the last render, with the rect each occupies
    /// (RFC-0039 × RFC-0003).
    ///
    /// The same render-then-dispatch handshake `scroll_targets` uses: the walk
    /// records where each view ended up, and `dispatch_events` routes the
    /// tick's input against it.
    native_targets: Vec<NativeTarget>,
    /// The view that keeps each pressed pointer until it is let go, by slot
    /// (`EventCtx::capture_pointer`). A finger or a mouse, so a few at most.
    native_captures: Vec<(byard_core::PointerId, usize)>,
    /// The views each pointer was last offered to, by slot, so that they are
    /// told when it leaves them.
    native_hovers: Vec<(byard_core::PointerId, Vec<usize>)>,
    /// The pointers whose press no view took, until they are let go.
    native_strangers: Vec<byard_core::PointerId>,
    /// What each `as` name's element is, by element identity, so a command
    /// call (`page.goBack()`) resolves the name to the view it means
    /// (RFC-0070 §4). Cleared with the tree it describes.
    command_targets: std::collections::HashMap<u32, commands::CommandTarget>,
    /// Commands raised by actions and not yet run by
    /// [`drain_commands`](Interpreter::drain_commands). `Rc`, so it is
    /// structurally incapable of leaving the logic thread, as the controller
    /// call queue is.
    command_queue: std::rc::Rc<std::cell::RefCell<Vec<commands::PendingCommand>>>,
    /// The drag-to-scroll gesture in flight, if any (RFC-0005). Set when a
    /// pointer press lands on inert `ScrollView` content; each move writes the
    /// offset so the content tracks the pointer; cleared on release.
    scroll_drag: Option<ScrollDrag>,
    /// A press that landed on something that only taps, inside a `ScrollView`:
    /// it becomes a drag-to-scroll, and the tap is cancelled, if the pointer
    /// travels past the tap slop before it is released.
    pending_scroll: Option<ScrollDrag>,
    /// RFC-0021 `on_end_reached` debounce: `ScrollView` element indices currently
    /// past their `end_threshold` and already fired. An elem re-fires only after
    /// its offset falls back below the threshold (removed here), so appending
    /// items, which lowers the fraction, re-arms it. Persists across ticks
    /// (gesture-like state), keyed by the stable element index.
    end_reached_fired: std::collections::HashSet<u32>,
    /// RFC-0021 reflected `page:`, the last page value synced to the offset per
    /// `ScrollView` elem. Edge-triggered: when the `page` var differs from this
    /// (the app set it), the offset scrolls to `page × viewport`; a drag never
    /// changes `page` mid-gesture, so this never fights scrolling.
    scroll_page_last: std::collections::HashMap<u32, i64>,
    /// RFC-0021 snap settle: the [`frame_seq`](Self::frame_seq) of the last
    /// wheel/trackpad scroll input per `snap`-enabled `ScrollView` elem. Snapping
    /// waits until an elem has been *quiet* (no scroll input) for a few frames, so
    /// trackpad momentum, a stream of ever-smaller deltas that leaves the offset
    /// looking briefly "still", cannot trigger a snap mid-fling that then fights
    /// the next momentum event. Clock-independent (frame-counted), so it settles
    /// identically whether or not the host advances `now_ms`.
    scroll_quiet: std::collections::HashMap<u32, u64>,
    /// RFC-0021 smooth snap: the in-flight spring driving a `snap: page` view's
    /// offset to its target page, per elem. Seeded on drag release / scroll-quiet
    /// settle and advanced each `render` until it settles (then removed and the
    /// offset pinned exactly on the page). A fresh scroll/drag on the elem cancels
    /// it so the user always takes over cleanly (interruptible).
    snap_anims: std::collections::HashMap<u32, SnapAnim>,
    /// RFC-0021 `snap: item`: the candidate rest offsets (one per direct child,
    /// pre-adjusted for `snap_align` and clamped to the scroll extent) per
    /// `ScrollView` elem. Rebuilt each render from the laid-out child rects; the
    /// item settle picks the candidate nearest the current offset. Empty for
    /// `snap: none`/`page`.
    scroll_item_bounds: std::collections::HashMap<u32, Vec<f32>>,
    /// RFC-0021 pull-to-refresh: the current elastic pull-region height per
    /// `pull_refresh` `ScrollView` elem (0 when idle). Grown by a downward
    /// over-drag at the top, sprung back by [`pull_anims`](Self::pull_anims). The
    /// content is painted shifted down by this much, with the indicator in the gap.
    pull_distance: std::collections::HashMap<u32, f32>,
    /// `as <name>` anchors and the rect each resolved to this frame (RFC-0036).
    ///
    /// Filled by the main render walk and read by the overlay pass, which runs
    /// after it. That is the whole reason an overlay may only anchor to a
    /// name declared before it: by the time the overlay is placed, the anchor's
    /// rect is a fact rather than a prediction.
    anchor_rects: std::collections::HashMap<Symbol, crate::interp::intrinsics::Rect>,
    /// The same rects by the identity of the element that landed there
    /// (RFC-0066 §5), for an `anchor_to` that names an element in its own view.
    anchor_uid_rects: std::collections::HashMap<u32, crate::interp::intrinsics::Rect>,
    /// RFC-0021 pull-to-refresh: the in-flight spring retracting or resting the
    /// pull region per elem (see [`PullAnim`]).
    pull_anims: std::collections::HashMap<u32, PullAnim>,
    /// RFC-0021 pull-to-refresh: the last-observed `refreshing:` value per elem, so
    /// the app clearing it (`true → false`) edge-triggers the retract spring
    /// without fighting the engine's own set on trigger.
    refreshing_seen: std::collections::HashMap<u32, bool>,
    /// RFC-0021 fling projection: the latest signed scroll velocity (px/s, positive
    /// = offset increasing) per `ScrollView` elem, estimated from the offset change
    /// between scroll inputs over their `time_ms`. A settle above the fling
    /// threshold projects one boundary in this direction instead of snapping to the
    /// nearest.
    scroll_vel: std::collections::HashMap<u32, f32>,
    /// Fling-velocity bookkeeping: the `(offset, time_ms)` of the last scroll input
    /// per elem, differenced against the next to estimate [`scroll_vel`](Self::scroll_vel).
    scroll_vel_last: std::collections::HashMap<u32, (f32, u64)>,
    /// Monotonic render counter (RFC-0021 snap timing): bumped once at the top of
    /// every [`render`](Self::render). Drives the frame-counted "scroll has gone
    /// quiet" test in [`scroll_quiet`](Self::scroll_quiet) without depending on an
    /// advancing wall clock.
    frame_seq: u64,
    /// RFC-0018 `RadioButton` groups: the ordered `value`s of every radio sharing
    /// a `bind:` group var, keyed by that var's [`SignalId`]. Rebuilt each render
    /// (cleared at the top of [`render`](Self::render), appended as each radio is
    /// painted, in declaration order). Each group's ordering is shared into that
    /// group's radios' arrow-key handlers via a cheap `Rc` clone, so the handlers
    ///, which fire *after* the full render has populated the vector, can move
    /// selection to the next/previous value with wrap-around (WAI-ARIA radio
    /// group pattern). `Rc`/`RefCell` are sound here: the interpreter and its
    /// event closures are single-threaded logic-thread state (`!Send`).
    radio_groups: std::collections::HashMap<SignalId, controls::RadioGroup>,
    /// RFC-0032 §R4 retained-path state.
    retained: RetainedLayout,
    /// RFC-0032 §R3 step 6: the hash of every primitive this frame emitted, in
    /// pool order, kept so the next frame can answer "did this primitive
    /// change?" by comparing resolved values rather than by asserting `true`.
    paint: byard_core::frame::PaintDigest,
    /// The controller boundary (RFC-0028): the dispatcher, the call queue, the
    /// continuation table and the structural effects. One field rather than
    /// six, see [`controller::Bridge`].
    bridge: controller::Bridge,
    /// The program-wide shortcut table (RFC-0071 §2), `None` until the first
    /// shortcut mounts: a program that declares none pays one `Option` test
    /// per key press and nothing else.
    shortcuts: Option<shortcuts::ShortcutTable>,
    /// The running program's menus (RFC-0071 §3), `None` until one is
    /// written: a program with no menu pays one `Option` test per frame.
    menus: Option<menus::Menus>,
    /// Whether the host draws menus itself (macOS, Windows); `false` draws
    /// them in the window, as Linux and every shot do.
    native_menus: bool,
    /// The surface being drawn, or whose events are being dispatched: what a
    /// menu change is about, and the window a platform view made then belongs
    /// to. `MAIN` for the one-window program.
    current_surface: byard_core::SurfaceId,
    /// RFC-0042: the accessibility tree being built by the paint walk, when
    /// the frame asked for one. Empty, and unallocated, otherwise.
    access: access::AccessScratch,
    /// RFC-0077: where each element is written and the record of a frame's
    /// elements, for an inspect tool. Off, and unallocated, unless the host
    /// called [`enable_inspect`](Self::enable_inspect).
    inspect: inspect::Inspect,
    /// The surfaces of a program with `Window`s (RFC-0068 §5). `None`, and
    /// nothing else of this feature built, for every program that has one
    /// window.
    surfaces: Option<Box<surfaces::Surfaces>>,
    /// The entry can create panels even when all screens are disconnected.
    shell_entry: bool,
    /// The signals behind the `window` of each `Window` lowered, by the
    /// element's uid. Empty for a program with none.
    window_pairs: Vec<(u32, (SignalId, SignalId))>,
    /// The four signals behind `window.safe_insets` of each `Window` lowered,
    /// by the element's uid, in `top, left, bottom, right` order (RFC-0073
    /// §1). Empty for a program with none.
    window_insets: Vec<(u32, [SignalId; 4])>,
    /// The four signals behind `window.safe_insets` of the implicit window
    /// (RFC-0073 §1): `None` until a program reads one.
    safe_insets: Option<[SignalId; 4]>,
    /// The last insets the host sent for the implicit window, kept so a
    /// program that reads `window.safe_insets` for the first time after a
    /// resize still sees the current answer.
    safe_insets_value: byard_core::SafeInsets,
    /// Whether the person asked the system for less motion: nothing moves then,
    /// see [`moves`](Self::moves).
    reduced_motion: bool,
    /// The signal behind `window.reduced_motion`, `None` until a program reads
    /// it. One for every window: the setting is the system's.
    reduced_motion_signal: Option<SignalId>,
    /// Whether the system's appearance is dark, whatever the theme follows.
    system_dark: bool,
    /// The signal behind `window.system_dark`, `None` until a program reads
    /// it.
    system_dark_signal: Option<SignalId>,
    /// The families of the computer an app asked for by name, and `None` for
    /// those it does not have.
    installed_fonts:
        std::collections::HashMap<String, Option<std::rc::Rc<byard_core::text::Installed>>>,
    /// Whether the host said that no window of the program has the keyboard.
    window_away: bool,
    /// The signal behind `window.focused`, `None` until a program reads it.
    window_focused_signal: Option<SignalId>,
    /// Where each `Window` is written, by source span: its view and its place
    /// among that view's windows (RFC-0068 §2, identity). Rebuilt by
    /// `load_views`, so a reload reads the new program's.
    window_sites: std::collections::HashMap<(u32, u32), (Symbol, u32)>,
    /// The site of each `Window` node lowered, by the node's uid.
    window_keys: std::collections::HashMap<u32, (Symbol, u32)>,
    /// How many times a reload lowered the tree again: surfaces are matched
    /// with the new windows by where they are written, not by identity of node.
    reloads: u32,
    /// The title of a `Window` that has none: the one the program's single
    /// window would have.
    default_window_title: String,
    /// The namespace of a `Panel` that has none: the program's app id.
    default_namespace: String,
    /// The connected screens, as the host last said (RFC-0068 §4).
    screens: Vec<byard_core::ScreenInfo>,
    /// The signal behind `screens`, made when a program first reads it.
    screens_sig: Option<SignalId>,
    /// What a popup is, while one is drawn or looked for (RFC-0068 §7).
    popup: popups::PopupCtx,
    /// Application-level memory pressure hook installed by `App::on_memory_pressure`
    /// (RFC-0072 §4).
    memory_pressure_hook: Option<Box<dyn FnMut(byard_core::MemoryPressure)>>,
}

/// One mounted native view, its persistent-texture identity, and the wake slot
/// its [`Wake`](byard_core::Wake) points to with a `Weak`.
pub(super) struct NativeEntry {
    contract: std::rc::Rc<super::intrinsics::Contract>,
    pub(super) view: Box<dyn byard_core::render::NativeView>,
    /// The view's identity, never reused: the engine scopes its persistent
    /// textures by it (RFC-0069 §10a), so a late notice cannot land in a view
    /// that took an old slot.
    pub(super) id: byard_core::render::NativeViewId,
    pub(super) wake_slot: std::sync::Arc<byard_core::relay::WakeSlot>,
    /// What it raised while it took events, for the next walk to queue.
    pub(super) raised: Vec<byard_core::render::Raised>,
}

/// Platform-view runtime state on [`Interpreter`], boxed so programs without
/// platform views pay only a `None` pointer.
#[derive(Default)]
pub(super) struct PlatformState {
    pub(super) views: Vec<Option<PlatformEntry>>,
    pub(super) next_id: u32,
    pub(super) tx: Option<byard_core::relay::PlatformChangeSender>,
    pub(super) input: Option<InputSender>,
    pub(super) rendered_slots: Vec<usize>,
    /// Platform views painted so far this frame, by element name and on-screen
    /// rect, so an element drawn after one can be told it is under it
    /// (RFC-0069 §6, `DrawnUnderPlatformView`).
    pub(super) painted: Vec<(String, crate::interp::intrinsics::Rect)>,
    /// Elements already warned about, by name and layout index: once at run
    /// time, not once a frame.
    pub(super) drawn_under_warned: std::collections::HashSet<(String, u32)>,
    /// Handlers awaiting the host's destroy acknowledgement, queued after
    /// any final events (like `session`) emitted by `PlatformView::destroy`.
    pub(super) retired_handlers:
        std::collections::VecDeque<(PlatformViewId, Vec<(String, super::events::Action)>)>,
    /// The view a press began on, by slot: its moves and its release go to it
    /// wherever the pointer is, until the release (RFC-0075 §4).
    pub(super) captured:
        std::collections::HashMap<(byard_core::SurfaceId, byard_core::platform::PointerId), usize>,
    /// Texture-capable platform views painted during the main tree walk,
    /// whose presenter choice (`Subsurface` vs `ExternalTexture`) is resolved
    /// once the rest of the main tree has emitted over them.
    #[cfg(feature = "platform-textures")]
    pending_texture_views: Vec<platform_views::PendingTextureView>,
}

/// What the logic side keeps about one platform-view element (RFC-0069 §2).
pub(super) struct PlatformEntry {
    contract: std::rc::Rc<super::intrinsics::Contract>,
    /// The id the main thread knows its OS view by.
    pub(super) id: PlatformViewId,
    /// The registered element name, as `byld` writes it.
    pub(super) type_name: String,
    /// The element's `as` name, which a command or a test step addresses it by.
    pub(super) anchor: Option<Symbol>,
    /// The surface it is placed in: the one it was last drawn in, which is the
    /// one its `Create` named.
    pub(super) surface: byard_core::SurfaceId,
    /// Whether the main thread has been asked for its OS view.
    pub(super) created: bool,
    /// The wake slot behind the [`Wake`](byard_core::Wake) its OS half holds.
    pub(super) wake_slot: std::sync::Arc<byard_core::relay::WakeSlot>,
    /// The prop values already sent, so only changes are queued.
    #[cfg(feature = "platform-textures")]
    pub(super) texture: Option<byard_core::render::PlatformTexture>,
    /// Which presentation mode this view used on the most recent frame.
    #[cfg(feature = "platform-textures")]
    pub(super) presentation: byard_core::render::PlatformPresentation,
    pub(super) sent: Vec<(Symbol, HostValue)>,
    /// This frame's lowered handlers, by declared event name.
    pub(super) handlers: Vec<(String, super::events::Action)>,
    /// The placement last sent, or `None` before the first paint.
    pub(super) shown: Option<Placement>,
    /// The rect last sent, kept to hide with when the element stops drawing.
    pub(super) rect: Option<byard_core::frame::Rect>,
    /// The approximated attributes already warned about, so one warning per
    /// view per attribute, not per frame.
    pub(super) warned: std::collections::HashSet<String>,
    /// The element's index in the frame it was last drawn in, once it has
    /// one: its place in the Tab order, the identity Byard's focus uses, and
    /// its node in the accessibility tree (RFC-0069 §7, §8).
    pub(super) elem: Option<u32>,
    /// Whether the OS view was last told it has focus, so entering and
    /// leaving is sent once (RFC-0069 §7).
    pub(super) focused: bool,
    /// The commands the program sent this view, formatted as `name(args)`, in
    /// the order they were sent. What `byard test` asserts.
    pub(super) commands: Vec<String>,
    /// Where the view takes input this frame, and how many event handlers
    /// had been registered when it was drawn, so one drawn over it is hit
    /// first (RFC-0069 §5, §6). `None` while it is not drawn.
    pub(super) hit: Option<(crate::interp::intrinsics::Rect, usize)>,
}

/// Per-tick wake state tracked by [`Interpreter`].
#[derive(Default)]
struct WakeState {
    pending_frame: bool,
    pending_view: bool,
    last_tick_woken: bool,
}

/// What an `on measure` was last told, as raw bits: width, height, x, y
/// (RFC-0065 §3 added the position, so an element that only moves fires too).
type MeasureKey = (u32, u32, u32, u32);

/// One element's `on measure` declaration (RFC-0038): the action, and the last
/// size it was told about.
struct MeasureSlot {
    /// The lowered action, with `it` bound to the measured size. Shared the way
    /// a lifecycle effect's action is, so firing it needs no exclusive borrow of
    /// the interpreter it writes through.
    action: std::rc::Rc<std::cell::RefCell<super::events::Action>>,
    /// The last size delivered, as raw bits.
    ///
    /// **Bits, not `f32`.** Comparing the floats would make a `NaN` extent fire
    /// forever (visible, merely wasteful) and, far worse, make `-0.0` and `0.0`
    /// compare equal, so a collapsed element would silently never fire again.
    /// This is the RFC-0032 fingerprint rule, and it applies here for the same
    /// reason it applies there.
    last: Option<MeasureKey>,
    /// The size before [`last`](Self::last), for the oscillation check below.
    prev: Option<MeasureKey>,
    /// How many times in a row the rect has flipped back to the size it held
    /// two fires ago: the signature of a same-element feedback loop that the
    /// compiler could not see statically (RFC-0038 "no feedback loop").
    flips: u32,
    /// The last frame this slot fired on, the one-resolve-per-frame clamp.
    fired_frame: u64,
    /// Source span of the `on measure` declaration, for the runtime warning.
    span: Span,
}

/// How many alternations it takes before an `on measure` slot is reported as a
/// feedback loop (RFC-0038).
///
/// An honest resize never alternates: dragging a window edge walks the size in
/// one direction and stops. A feedback loop flips between exactly two sizes
/// forever, so a handful of flips is already conclusive, and waiting longer
/// only delays the one message that explains what the developer is seeing.
const MEASURE_FEEDBACK_FLIPS: u32 = 8;

/// A runtime performance diagnostic surfaced by the evaluator (RFC-0023
/// resolved question "multiple blurred elements overlap"). Recomputed every
/// [`render`](Interpreter::render); hosts (the dev runner) report new ones to
/// the developer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PerfWarning {
    /// Three or more backdrop-blur panes overlap in the same frame: each
    /// upper pane re-blurs the already-blurred output of the ones below
    /// (visually correct stacked frosted glass, but each pane costs a
    /// pass-split + copy + blur). `count` is the largest overlap cluster
    /// around a single pane, the pane itself plus every pane sharing area
    /// with it, a deliberately conservative stack estimate.
    OverlappingBlurs {
        /// The size of the largest overlap cluster.
        count: usize,
    },
    /// A native view called a controller the app never provided (RFC-0039).
    ///
    /// A widget that fetches something and is answered by silence looks
    /// exactly like a widget with nothing to show, which is why this is
    /// surfaced rather than dropped: the mistake is in how the app was
    /// assembled (`App::provide`), and it is the same mistake on every frame
    /// until somebody is told (no silent failures).
    UnprovidedNativeCall {
        /// The controller name the view asked for.
        controller: String,
        /// The method it wanted.
        method: String,
    },
    /// A `NavStack` grew past its `max_depth` (default 10), RFC-0026 resolved
    /// question "memory pressure". Every entry below the top keeps its View
    /// subtree, signals and scroll offsets alive, so a stack this deep is
    /// almost always a navigation bug (a push loop, or a `back` that never
    /// fires) rather than a real screen hierarchy. The push is rejected, not
    /// crashed: the app keeps running on the screen it is already showing.
    DeepNavStack {
        /// The depth the stack was already at when the push was rejected.
        depth: usize,
        /// The path that could not be pushed.
        path: String,
    },
    /// An `on measure` element's rect has been alternating between two sizes
    /// for `MEASURE_FEEDBACK_FLIPS` frames (RFC-0038 "no feedback loop"): the
    /// handler is feeding its own size back into its own layout through a path
    /// the compiler could not see (a `var` read by an ancestor, a `let` derived
    /// from it).
    ///
    /// The loop is already bounded, one fire per element per frame, so this
    /// costs a frame's work and not a hang; the warning exists because a
    /// silently twitching layout is far harder to diagnose than a named one.
    MeasureFeedback {
        /// Source offset of the `on measure` declaration.
        span: Span,
    },
    /// A platform view is inside something the OS view cannot follow exactly
    /// (RFC-0069 §4): a rotation, a scale or a path clip. Said once per view
    /// and attribute, naming the attribute and the platform, so nothing
    /// degrades silently.
    PlatformViewApproximated {
        /// The element name.
        view: String,
        /// The attribute that cannot be followed.
        attribute: String,
        /// The platform it is approximated on.
        platform: String,
    },
    /// An element that is not an `Overlay` is drawn where a platform view
    /// already is, so the OS view covers it (RFC-0069 §6).
    ///
    /// Only an `Overlay` may draw above a platform view, into a promoted child
    /// surface; anything else that overlaps one is invisible, and this says so
    /// instead of leaving the silent gap.
    DrawnUnderPlatformView {
        /// The element that is drawn.
        element: String,
        /// The platform view above it.
        view: String,
    },
    /// A fusing container had more children with a fusable background than
    /// it fuses (RFC-0084 §4). The first ones are fused; the rest draw their
    /// backgrounds as if the container did not fuse, which is visible, so it
    /// is said rather than left to look like a bug.
    TooManyFusedElements {
        /// How many children offered a background.
        found: usize,
        /// How many one container fuses.
        max: usize,
    },
}

/// The per-frame delta between two atlas path-counter snapshots (RFC-0032 §R7).
///
/// The counters are cumulative for the life of the thread; what a reader wants
/// is "what did *this* frame do", and subtracting is cheaper and less invasive
/// than resetting a global that tests also read.
fn path_delta(
    before: byard_core::atlas::layout::path_counters::Counts,
    after: byard_core::atlas::layout::path_counters::Counts,
) -> byard_core::atlas::layout::path_counters::Counts {
    byard_core::atlas::layout::path_counters::Counts {
        clears: after.clears.saturating_sub(before.clears),
        full_computes: after.full_computes.saturating_sub(before.full_computes),
        retained_recomputes: after
            .retained_recomputes
            .saturating_sub(before.retained_recomputes),
        retained_attempts: after
            .retained_attempts
            .saturating_sub(before.retained_attempts),
        retained_rollbacks: after
            .retained_rollbacks
            .saturating_sub(before.retained_rollbacks),
        populate_calls: after.populate_calls.saturating_sub(before.populate_calls),
        populate_dirty_targets: after
            .populate_dirty_targets
            .saturating_sub(before.populate_dirty_targets),
        populate_dirty_matched: after
            .populate_dirty_matched
            .saturating_sub(before.populate_dirty_matched),
    }
}

/// The largest overlap cluster among `rects` (`[x, y, w, h]` each): the
/// maximum, over every rect, of how many rects intersect it (itself
/// included). A conservative estimate of blur-stack depth, a chain
/// `a∩b, b∩c` reports 3 around `b` even though no single point is 3 deep,
/// which errs on the side of surfacing the diagnostic. Quadratic, fine for
/// the handful of glass panes a real frame carries.
fn deepest_rect_overlap(rects: &[[f32; 4]]) -> usize {
    let intersects = |a: &[f32; 4], b: &[f32; 4]| {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    };
    rects
        .iter()
        .map(|a| rects.iter().filter(|b| intersects(a, b)).count())
        .max()
        .unwrap_or(0)
}

impl Interpreter {
    /// Creates an empty interpreter.
    #[must_use]
    pub fn new() -> Self {
        // Before the program starts any thread (RFC-0072 §4).
        byard_core::telemetry::limit_heap_arenas();
        let mut interp = Self::default();
        let mp = crate::parser::ast::memory_pressure_enum();
        let mut enums = super::shape::Enums::new();
        enums.insert(mp.name.clone(), mp);
        interp.enums = std::rc::Rc::new(enums);
        interp
    }

    /// Sets the default container layout direction inherited by containers that
    /// omit an explicit `layout_dir` attribute.
    pub fn set_layout_direction(&mut self, dir: byard_core::i18n::LayoutDirection) {
        if self.default_layout_dir != dir {
            self.default_layout_dir = dir;
            self.retained.invalidated = true;
        }
    }

    /// Returns the default container layout direction.
    #[must_use]
    pub const fn layout_direction(&self) -> byard_core::i18n::LayoutDirection {
        self.default_layout_dir
    }

    /// Installs the `App::on_memory_pressure` hook called after mounted
    /// `on memory_pressure` view effects and before native views' hooks
    /// (RFC-0072 §4).
    pub fn set_memory_pressure_hook(
        &mut self,
        hook: impl FnMut(byard_core::MemoryPressure) + 'static,
    ) {
        self.memory_pressure_hook = Some(Box::new(hook));
    }

    /// Runs the logic-thread response to a memory pressure event (RFC-0072 §4):
    /// trims engine logic caches (`TextMeasurer`, and off-screen `VectorJit`
    /// glyphs on `critical`), runs mounted `on memory_pressure(level)` view
    /// effects in mount order, calls `App::on_memory_pressure`, and notifies
    /// mounted native views.
    pub fn handle_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
        if let Some(measurer) = self.text_measurer.borrow_mut().as_mut() {
            measurer.trim_pressure(level);
        }
        if level == byard_core::MemoryPressure::Critical {
            self.retained.spare_ids = Vec::new();
            self.retained.spare_children = Vec::new();
            self.vector_jit.evict_offscreen();
        }
        self.run_memory_pressure_effects(level);
        if let Some(mut hook) = self.memory_pressure_hook.take() {
            hook(level);
            self.memory_pressure_hook = Some(hook);
        }
        for entry in self.native_views.iter_mut().flatten() {
            entry.view.on_memory_pressure(level);
        }
        self.drain_calls();
        if level == byard_core::MemoryPressure::Critical {
            byard_core::telemetry::request_heap_trim();
        }
    }

    /// A fresh identity for an element being lowered.
    pub(super) fn fresh_elem_uid(&mut self) -> u32 {
        self.next_elem_uid += 1;
        self.next_elem_uid
    }

    /// The reactive context (for tests and the engine bridge).
    #[must_use]
    pub fn ctx(&self) -> &ReactiveCtx {
        &self.ctx
    }

    /// Diagnostics accumulated while evaluating.
    #[must_use]
    pub fn errors(&self) -> &[CompileError] {
        &self.errors
    }

    /// Takes the errors out, for a program that ends with them.
    #[must_use]
    pub fn take_errors(&mut self) -> Vec<CompileError> {
        std::mem::take(&mut self.errors)
    }

    /// Turns on checking mode, what `byard check` and the language server run.
    ///
    /// A call of a user view is then checked against the callee's signature
    /// every time (a missing, unknown or doubled argument, a block passed to a
    /// view with no `content`), but the callee's body is lowered only for the
    /// first call of each shape from one view: a call whose arguments are
    /// written the same way, literals of the same kind apart. Checking a body
    /// once per call made the cost of `check` grow with the number of calls
    /// (0.3 ms a call for a Material button). Running an app never does this,
    /// every instance there has its own state.
    pub fn set_checking(&mut self, on: bool) {
        self.expanded_calls = on.then(Default::default);
    }

    /// Whether a `len`, `slice`, `indexOf` or `s[i]` written at `at` counts
    /// what a reader sees as a character (a grapheme cluster, from edition
    /// 2027) and not a code point.
    pub(super) fn counts_graphemes(&self, at: Span) -> bool {
        self.editions.at(at) >= crate::edition::Edition::E2027
    }

    /// Whether an `Int` that overflows in what is written at `at` stops at the
    /// end of its range, as the edition of that file says (2027), and not wraps.
    pub(super) fn saturates(&self, at: Span) -> bool {
        self.editions.at(at).saturates()
    }

    /// Whether `name` is currently bound by a lambda, block `let`, `for`, or
    /// shared function parameter.
    pub(super) fn is_local_param(&self, name: &Symbol) -> bool {
        self.lambda_params.contains(name) || self.fn_params.contains(name)
    }

    /// Builds the user-`View` registry (RFC-0007 §1) from a whole file's
    /// views and stores it on the interpreter, so subsequent `lower_view`/
    /// `lower_element` calls can recognize and expand user-view calls.
    /// Returns the load-time diagnostics, `IntrinsicShadowed` and any
    /// unguarded-cycle `RecursiveView` (RFC-0007 §4), which are also
    /// recorded in [`Interpreter::errors`].
    ///
    /// The interpreter keeps the views: [`SharedViews`](super::views::SharedViews)
    /// are shared with it, and a borrowed list is copied.
    pub fn load_views(&mut self, views: impl Into<super::views::SharedViews>) -> Vec<CompileError> {
        self.load_shared_views(views.into())
    }

    fn load_shared_views(&mut self, shared: super::views::SharedViews) -> Vec<CompileError> {
        let views: &[ViewDecl] = &shared;
        self.action_cache.clear();
        self.deferred_names = std::rc::Rc::default();
        self.fn_cache.clear();
        self.faults.clear();
        self.faults.follow(&mut self.ctx);
        // Every view carries the same program-wide function table; register
        // it once, fresh, so a reload replaces rather than accumulates names.
        self.top_fns.clear();
        self.editions = views
            .first()
            .map(|v| std::sync::Arc::clone(&v.editions))
            .unwrap_or_default();
        self.window_sites = surfaces::index_windows(views);
        if let Some(first) = views.first() {
            self.records = std::rc::Rc::new(
                first
                    .records
                    .iter()
                    .map(|r| (r.name.clone(), r.clone()))
                    .collect(),
            );
        }
        if let Some(first) = views.first() {
            for decl in first.helpers.iter() {
                let params = decl.params.iter().map(|p| p.name.clone()).collect();
                let id = self.keep_fn((params, decl.body.clone(), FnOrigin::Function));
                self.fn_types
                    .insert(id.0, decl.params.iter().map(|p| p.ty.clone()).collect());
                if let Some(ret) = &decl.ret {
                    self.fn_rets.insert(id.0, ret.clone());
                }
                if decl.params.iter().any(|p| p.default.is_some()) {
                    self.fn_defaults.insert(
                        id.0,
                        decl.params.iter().map(|p| p.default.clone()).collect(),
                    );
                }
                self.pure_fns.insert(id.0);
                self.report_clock_in_fn(
                    &decl
                        .params
                        .iter()
                        .map(|p| p.name.clone())
                        .collect::<Vec<_>>(),
                    &decl.body,
                );
                self.top_fns.insert(decl.name.clone(), id);
            }
        }
        self.consts.clear();
        self.enums = std::rc::Rc::new(super::shape::Enums::new());
        self.contexts.clear();
        self.store_names.clear();
        // A store lives as long as the program does: a reload keeps the one
        // whose fields are the ones it had, with what they hold, as it keeps
        // a `var` (a store whose fields changed starts again).
        let mut kept_stores = std::mem::take(&mut self.stores);
        if let Some(first) = views.first() {
            for decl in first.records.iter().filter(|r| r.context) {
                self.contexts
                    .insert(decl.name.clone(), std::rc::Rc::new(decl.fields.clone()));
                if decl.store {
                    self.store_names.insert(decl.name.clone());
                }
            }
            for decl in first.records.iter().filter(|r| r.store) {
                let same = kept_stores.get(&decl.name).is_some_and(|signals| {
                    signals.len() == decl.fields.len()
                        && signals
                            .iter()
                            .zip(&decl.fields)
                            .all(|((name, _), field)| *name == field.name)
                });
                if same {
                    if let Some(signals) = kept_stores.remove(&decl.name) {
                        self.stores.insert(decl.name.clone(), signals);
                    }
                }
            }
            kept_stores.clear();
            let mut enums = super::shape::Enums::new();
            let mp = crate::parser::ast::memory_pressure_enum();
            enums.insert(mp.name.clone(), mp);
            for decl in first.enums.iter() {
                enums.insert(decl.name.clone(), decl.clone());
            }
            self.enums = std::rc::Rc::new(enums);
            // In an order each constant comes after the ones it reads; one in
            // a cycle is left out, and `byard check` has said so.
            let ordered = crate::consts::order(&first.consts, &first.helpers);
            let caller = std::mem::replace(&mut self.env, Env::new());
            for i in ordered.order {
                let decl = &first.consts[i];
                self.report_clock_in_fn(&[], &decl.init);
                let value = self.eval_pure(&decl.init);
                self.consts.insert(decl.name.clone(), value);
            }
            self.env = caller;
        }
        let (table, mut diags) = super::views::ViewTable::build(shared);
        // Static cycle detection over the call graph.
        let graph = super::views::CallGraph::build(&table);
        if let Some((view, path)) = graph.unguarded_cycle(&table) {
            diags.push(CompileError::RecursiveView {
                span: table.decl(view).span,
                path,
            });
        }
        self.view_table = std::rc::Rc::new(table);
        self.errors.extend(diags.iter().cloned());
        diags
    }

    /// The resolved user-`View` registry (for the reload pass and tests).
    #[must_use]
    pub fn view_table(&self) -> &super::views::ViewTable {
        &self.view_table
    }

    /// Runs one tick: begins an epoch and pulls all dirty scopes.
    pub fn tick(&mut self) {
        // A command raised by an action runs first, on the logic thread
        // between frames, and its arm's writes are part of this tick's pull
        // (RFC-0070 §4).
        self.drain_commands();
        // Anything an action raised since the last tick reaches the pool
        // before the pull, so a call placed by a tap is in flight during the
        // very frame that tap produced (RFC-0028 §5 step 2).
        self.drain_calls();
        self.drain_closure_diagnostics();
        // In the tick the flip happens in, and before the pull. The first is
        // the requirement: a restart deferred to a later tick would paint one
        // frame of the new scheme at full strength and then jump back into the
        // blend, which is a flash rather than a transition. Before the pull
        // rather than after it is only economy (render re-pulls before it
        // paints, so either order reaches the frame), but it lets the token
        // bindings be computed once with both the new scheme and the restarted
        // mix instead of twice.
        self.advance_theme_mix();
        let epoch = self.ctx.begin_tick();
        self.ctx.pull(epoch);
    }

    /// Sets the current engine time (ms since the runner's epoch) that `with`
    /// animations sample against (RFC-0010). The runner calls this once per
    /// frame, before [`render`](Self::render).
    pub fn set_now_ms(&mut self, ms: u32) {
        self.now_ms = ms;
        self.clock_set = true;
        self.clock.set_app_ms(ms);
        self.router.set_clock_ms(&mut self.ctx, u64::from(ms));
        // Each window's router counts a long press and a double tap by the
        // same clock (RFC-0068 §6).
        if self.surfaces.is_some() {
            self.set_surface_clocks(u64::from(ms));
        }
        self.fire_due_timers(u64::from(ms));
        self.deliver_due(u64::from(ms));
    }

    /// Fixes the wall clock `now()` and `nowUtc()` read at `iso` (an ISO date
    /// or date-time, `2026-11-05T09:00:00`), as of the app time now. From then
    /// on it reads that time plus the app time that passes, so
    /// [`set_now_ms`](Self::set_now_ms) advances it (RFC-0049 §4). A fixed
    /// clock has no zone: `nowUtc()` is the same time with a `Z`.
    ///
    /// # Errors
    ///
    /// Returns a message when `iso` is not a date or date-time.
    pub fn set_wall_clock(&mut self, iso: &str) -> Result<(), String> {
        self.clock.fix(iso)
    }

    /// Wires in the channel the render thread reports applied vector-atlas
    /// upload ids through (RFC-0009 §2-C), so the dev JIT cache stops
    /// re-sending an upload once it knows the GPU actually received it. Call
    /// once, right after construction, before the first [`render`](Self::render).
    pub fn set_vector_ack_receiver(&mut self, rx: crossbeam_channel::Receiver<u64>) {
        self.vector_jit.set_ack_receiver(rx);
    }

    /// Invalidates any cached MSDF field generated from the asset at `path`, so
    /// a saved `.svg` regenerates live (RFC-0009 §3). The dev runner calls
    /// this on the logic thread when the file watcher reports an SVG change; the
    /// regenerated field reuses the same atlas cell, so the consuming `View`
    /// never remounts. Returns `true` if a cached asset matched `path`.
    pub fn invalidate_vector_asset(&mut self, path: &std::path::Path) -> bool {
        self.vector_jit.invalidate_path(path)
    }

    /// Sets what the app shares with its native views: each view mounted
    /// after this can take a value of it in `attach` (RFC-0077 §7).
    pub fn set_native_shared(&mut self, shared: byard_core::render::Shared) {
        self.native_shared = shared;
    }

    /// Sets the project's directory, which a relative path given to `Image`
    /// or `VectorIcon` is looked for in, so a program finds its pictures
    /// wherever it is started from. Without one they are looked for in the
    /// working directory.
    pub fn set_asset_root(&mut self, dir: impl Into<std::path::PathBuf>) {
        self.asset_root = dir.into();
        self.vector_jit.set_asset_root(self.asset_root.clone());
    }

    /// Where the file an `Image` names is. An empty path names none.
    fn asset_path(&self, written: String) -> String {
        if written.is_empty() || self.asset_root.as_os_str().is_empty() {
            return written;
        }
        match self
            .asset_root
            .join(&written)
            .into_os_string()
            .into_string()
        {
            Ok(path) => path,
            Err(_) => written,
        }
    }

    /// Gives the program an icon whose field was generated when it was built,
    /// under the path the program names it by.
    pub fn provide_vector(&mut self, handle: String, field: crate::vector::MsdfGlyph) {
        self.vector_jit.provide(handle, field);
    }

    /// Points the vector JIT at a persistent on-disk field cache (RFC-0009 §5),
    /// so cold `byard dev` starts load previously generated fields instead
    /// of regenerating them. The dev runner passes `.byard/cache/vectors/`.
    pub fn set_vector_cache_dir(&mut self, dir: std::path::PathBuf) {
        self.vector_jit.set_cache_dir(dir);
    }

    /// Whether the single window of a single-surface program is currently
    /// hidden (RFC-0072 §3).
    #[must_use]
    pub const fn is_main_hidden(&self) -> bool {
        self.main_hidden
    }

    /// Whether `surface` is currently hidden (RFC-0072 §3).
    #[must_use]
    pub fn is_surface_hidden(&self, surface: byard_core::SurfaceId) -> bool {
        if let Some(s) = self.surfaces.as_ref() {
            s.live
                .iter()
                .find(|l| l.id == surface)
                .is_some_and(|l| l.hidden)
        } else {
            self.main_hidden
        }
    }

    /// Whether any `with` animation was still in flight as of the last
    /// [`render`](Self::render), or a native view that moves by itself asked for
    /// another frame in it. The runner keeps requesting frames while this is true
    /// and lets the app idle (0 frames) once every animation settles.
    #[must_use]
    pub fn has_active_animations(&self) -> bool {
        if self.surfaces.is_some() {
            if self.all_surfaces_hidden() {
                return false;
            }
            return self.surfaces_want_frame() || self.theme_transitioning();
        }
        if self.main_hidden {
            return false;
        }
        self.any_active || self.endless_seq == self.frame_seq || self.theme_transitioning()
    }

    /// [`needs_another_frame`](Self::needs_another_frame) without the loops
    /// that never end: whether something that has to be stepped through, a
    /// spring, a measure, a scroll glide, is still going. A loop is a function
    /// of the clock, so when only loops remain the frames up to a given time
    /// can be skipped (`byard shot`).
    #[must_use]
    pub fn needs_another_frame_besides_loops(&self) -> bool {
        if self.surfaces.is_some() {
            if self.all_surfaces_hidden() {
                return false;
            }
            return self.surfaces_want_frame() || self.theme_transitioning();
        }
        if self.main_hidden {
            return false;
        }
        self.any_active || self.theme_transitioning() || self.measure_fired
    }

    /// Whether the host should produce another frame without waiting for an
    /// event: an animation is still in flight, or an `on measure` ran in the
    /// last [`render`](Self::render) and its writes (made after layout) are
    /// only visible in the next one. A measure that did not change its
    /// element's rect does not run, so a still screen settles at zero frames.
    #[must_use]
    pub fn needs_another_frame(&self) -> bool {
        if self.surfaces.is_some() {
            if self.all_surfaces_hidden() {
                return false;
            }
            return self.surfaces_want_frame() || self.theme_transitioning();
        }
        if self.main_hidden {
            return false;
        }
        // RFC-0077 §4: an outline a tool asked for is drawn on a frame of its
        // own, as nothing else would ask for one.
        self.has_active_animations() || self.measure_fired || self.inspect.service.repaint
    }

    /// Whether work started on another thread, a vector field being
    /// generated, has yet to land. A host that draws one picture waits for it
    /// rather than take the frame it is missing from.
    #[must_use]
    pub fn has_background_work(&self) -> bool {
        self.vector_jit.is_generating()
    }

    /// Whether evaluating again, with no input and no result to apply, would
    /// give the frame just drawn: nothing moves, nothing is being made on
    /// another thread, and no press is held that time alone could turn into a
    /// long press.
    #[must_use]
    pub fn is_at_rest(&self) -> bool {
        !self.needs_another_frame()
            && !self.has_background_work()
            && !self.router.is_pointer_pressed()
            && !self.any_surface_pressed()
    }

    /// Waits, up to `timeout`, for the work [`has_background_work`] reports,
    /// so it lands on the next tick. Only a headless host calls this, to draw
    /// the same picture on any machine (see `VectorJit::wait_for_pending`).
    ///
    /// [`has_background_work`]: Self::has_background_work
    pub fn wait_for_background_work(&mut self, timeout: std::time::Duration) {
        self.vector_jit.wait_for_pending(timeout);
    }

    /// The most recently projected value of a value binding (for tests).
    #[must_use]
    pub fn binding_value(&self, s: ScopeId) -> Option<Value> {
        self.ctx.binding_value(s)
    }

    /// Allocates the next frame-target id for a value binding.
    fn next_target(&mut self) -> FrameTarget {
        let t = FrameTarget(self.next_target);
        self.next_target += 1;
        t
    }

    // ── declarations ────────────────────────────────────────────────────

    /// Processes the declaration-level members of a `View` body (`var`/`let`/
    /// `fn`/`inject`/bare expression). Elements are lowered by the intrinsics
    /// layer.
    pub fn eval_view_decls(&mut self, view: &ViewDecl) {
        for member in &view.body {
            self.eval_member(member);
        }
        // What the view provides is in scope for everything it draws below.
        // Done last, so the values may name any `var` or parameter of the
        // view wherever the `provide` is written.
        if !self.contexts.is_empty() {
            self.provide_contexts(view);
        }
    }

    fn eval_member(&mut self, member: &Member) {
        match member {
            Member::Var { name, init, ty, .. } => {
                // A `var` the last reload kept is the signal it already has.
                if self.kept_vars.remove(name) {
                    if let Some(&(sig, _)) = self.var_sigs.get(name) {
                        self.env.push(name.clone(), Value::Signal(sig));
                        return;
                    }
                }
                // An instance's, when instance state is kept.
                if let Some(sig) = self.kept_take(name) {
                    self.env.push(name.clone(), Value::Signal(sig));
                    self.note_var(name, sig);
                    self.kept_note(name, sig);
                    return;
                }
                let sig = self.define_typed_var(name.clone(), init, ty.as_ref());
                self.kept_note(name, sig);
                if let Some(ty) = ty
                    .as_ref()
                    .filter(|t| super::shape::names_a_record(t, &self.records))
                {
                    self.var_types.insert(sig, ty.clone());
                }
            }
            Member::Let { name, init, .. } => {
                // `let x = style { … }` / `let x = a merge b` (RFC-0016) register
                // a style value in the view-scoped table rather than a reactive
                // memo; a `..x` spread splices its attributes at lower time.
                if matches!(init, Expr::StyleValue { .. } | Expr::Merge { .. }) {
                    match self.resolve_style_expr(init) {
                        Some(def) => {
                            self.styles.insert(name.clone(), def);
                        }
                        None => self
                            .errors
                            .push(CompileError::NotAStyle { span: init.span() }),
                    }
                } else {
                    self.define_let_or_fn(name, init);
                }
            }
            Member::Fn {
                name,
                params,
                ret,
                body,
                ..
            } => self.define_fn(name, params, ret.as_ref(), body),
            Member::Expr(e) => {
                // A bare statement member is an action, so a call written
                // there is in effect position like any other (RFC-0028 §4).
                let result = self.in_action_position(|s| s.eval_action(e));
                RETURNING.with(|r| r.set(false));
                if let Err(err) = result {
                    self.errors.push(err);
                }
            }
            Member::Inject { ty, name, span } => {
                // Resolve `inject T as name` from the ambient environment chain.
                let ty_name = match ty {
                    crate::parser::ast::Type::Named { name: n, .. } => n.clone(),
                    crate::parser::ast::Type::Function { .. }
                    | crate::parser::ast::Type::Optional { .. } => Symbol::intern("?"),
                };
                // A context of the program (RFC-0065): the nearest provider
                // among the views being drawn, or its defaults.
                if self.contexts.contains_key(&ty_name) {
                    self.inject_context(&ty_name, name);
                    return;
                }
                match self.env.resolve_inject(&ty_name).cloned() {
                    Some(val) => self.env.push(name.clone(), val),
                    // Nothing provides it. Which of the two things that means
                    // depends on whether anyone *could* have: a host with a
                    // registry knows its whole controller set, so an
                    // unresolved name there is wrong. A headless check has no
                    // registry and no way to read the app's Rust half, so the
                    // same name there is merely unknown, and the binding
                    // becomes an unbound handle so the calls on it still
                    // parse, lower and get checked.
                    None if self.has_dispatcher() => {
                        self.errors.push(CompileError::UnresolvedInject {
                            span: *span,
                            name: ty_name.as_str().to_string(),
                        });
                    }
                    None => {
                        self.errors.push(CompileError::UncheckableInject {
                            span: *span,
                            name: ty_name.as_str().to_string(),
                        });
                        self.env
                            .push(name.clone(), Value::Controller(UNBOUND_CONTROLLER));
                    }
                }
            }
            // elements / control flow / style handled in lower_members.
            _ => {}
        }
    }

    /// `var x = init`, evaluate `init` once, create a reactive source from it.
    pub fn define_var(&mut self, name: Symbol, init: &Expr) -> SignalId {
        self.define_typed_var(name, init, None)
    }

    /// [`Self::define_var`] for a `var` that may have a written type. An `Int`
    /// where a `Float` was written is a `Float`: `var w: Float = 3` holds `3.0`,
    /// so `w / 2` is `1.5`.
    fn define_typed_var(&mut self, name: Symbol, init: &Expr, ty: Option<&Type>) -> SignalId {
        let mut initial = if self.is_none_word(init) {
            Value::Unit
        } else {
            self.eval_pure(init)
        };
        if let Some(ty) = ty {
            initial = coerce_to(initial, ty);
        }
        let sig = self.ctx.create_signal(initial);
        self.ctx.watch_signal(sig);
        self.note_var(&name, sig);
        self.env.push(name, Value::Signal(sig));
        sig
    }

    /// Notes that `sig` is the `var` `name` of the instance being lowered, and
    /// belongs to the branch, row or screen that is.
    fn note_var(&mut self, name: &Symbol, sig: SignalId) {
        if let Some(owning) = &mut self.owning {
            owning.vars.push(sig);
        }
        let inst = self.cur_inst;
        if let Some(known) = self.var_sigs.get_mut(name) {
            if inst == 0 || known.1 != 0 {
                *known = (sig, inst);
            }
        } else {
            self.var_sigs.insert(name.clone(), (sig, inst));
        }
    }

    /// The `Signal` backing the `var` named `name`, if any.
    #[must_use]
    pub fn var_signal(&self, name: &Symbol) -> Option<SignalId> {
        self.var_sigs.get(name).map(|&(sig, _)| sig)
    }

    /// Writes a value to a `Signal` (a controller result or test driver), running
    /// the mark cascade.
    pub fn write_var(&mut self, sig: SignalId, value: Value) {
        self.ctx.write_signal(sig, value);
    }

    /// Reads a `Signal`'s current value without tracking.
    #[must_use]
    pub fn peek(&self, sig: SignalId) -> Value {
        self.ctx.peek_signal(sig)
    }

    /// Whether something asked for a frame through a [`byard_core::Wake`]
    /// since the last one was drawn. Test-facing: the witness that an edit
    /// made from another thread is drawn.
    #[must_use]
    pub fn has_pending_wake(&self) -> bool {
        self.wake_hub.has_pending()
    }

    /// The number of nodes in the last-computed layout atlas, the direct
    /// witness that a windowed `ScrollView` lays out O(visible), not O(list)
    /// (RFC-0005 windowed layout).
    #[cfg(test)]
    #[must_use]
    fn atlas_node_count(&self) -> usize {
        self.atlas.node_count()
    }

    // ── Controller boundary ─────────────────────────────────────────

    /// Provides an ambient value keyed by `ty` to this view and its
    /// descendants (`inject T as name` resolution, RFC-0002 §inject).
    /// Call before [`lower_view`](Self::lower_view) so the environment is
    /// ready when the view body is evaluated.
    pub fn inject_provider(&mut self, ty: &str, value: Value) {
        self.env.provide(Symbol::intern(ty), value);
    }

    /// Applies a batch of ready-made logic-thread callbacks, the test and
    /// host driver for the reply path (RFC-0001 §5.1). Each callback receives
    /// a mutable reference to `self` and writes whatever `var` signals it
    /// needs via [`write_var`](Self::write_var).
    ///
    /// The real controller path is
    /// [`apply_io_results`](Self::apply_io_results), which downcasts typed
    /// replies off the relay channel; this one exists for callers that already
    /// hold the write they want performed.
    pub fn apply_io_callbacks(
        &mut self,
        results: impl IntoIterator<Item = Box<dyn FnOnce(&mut Self) + Send>>,
    ) {
        for f in results {
            f(self);
        }
    }

    /// Applies a hot-reload patch (RFC-0002 §"Hot-reload boundary", RFC-0004
    /// §11). On a [`reactive-compatible`](super::reload::ReloadKind) patch the
    /// existing `Signal`s are **kept** (matched by name) so state survives; on a
    /// structure-incompatible patch every `var` is re-initialized from the new
    /// AST (state resets). The reactive scopes are rebuilt from the new AST
    /// either way, read-tracking re-derives the dependency graph (§11).
    pub fn reload(&mut self, new_view: &ViewDecl, kind: super::reload::ReloadKind) {
        use super::reload::ReloadKind;
        // The tree is about to be re-lowered from a different AST, so nothing
        // about last frame's build order can be assumed (RFC-0032 §R4).
        self.invalidate_retained_layout();
        self.faults.clear();
        self.faults.follow(&mut self.ctx);
        self.reloads += 1;
        self.cur_inst = 0;
        self.owning = None;
        self.kept_reload(matches!(kind, ReloadKind::ReactiveCompatible));
        let old = std::mem::take(&mut self.var_sigs);
        self.env = Env::new();
        // A reload replaces the program, so every continuation now names a
        // call site that no longer exists and every effect's mount state
        // describes a tree that is gone (RFC-0028 §5: a reply for a call site
        // that no longer exists is discarded, never applied). The ambient
        // controller handles are re-provided because the environment they
        // lived in was just discarded.
        self.reset_bridge_state();
        self.provide_controllers();
        // The theme is ambient too, and lived in the environment just
        // discarded. Without it every `inject Theme` fails after a hot
        // reload and every token resolves to nothing (RFC-0022). The same
        // scheme signal, so the scheme the app is showing survives.
        if let Some(sig) = self.theme_scheme {
            self.env.provide(Symbol::intern("Theme"), Value::Theme(sig));
        }
        for member in &new_view.body {
            match member {
                Member::Var { name, init, ty, .. } => {
                    if matches!(kind, ReloadKind::ReactiveCompatible) {
                        if let Some(&(sig, 0)) = old.get(name) {
                            // Keep the live Signal (and its value).
                            self.env.push(name.clone(), Value::Signal(sig));
                            self.var_sigs.insert(name.clone(), (sig, 0));
                            self.kept_vars.insert(name.clone());
                            continue;
                        }
                    }
                    self.define_typed_var(name.clone(), init, ty.as_ref());
                }
                Member::Let { name, init, .. } => self.define_let_or_fn(name, init),
                Member::Fn {
                    name,
                    params,
                    ret,
                    body,
                    ..
                } => self.define_fn(name, params, ret.as_ref(), body),
                _ => {}
            }
        }
    }

    /// `fn f(params) => body`. With no parameters it is a memo, read by
    /// `f()`; with parameters its body is inlined at each call with the
    /// arguments bound, which is what [`Self::lower_call`] does for it.
    fn define_fn(&mut self, name: &Symbol, params: &[Param], ret: Option<&Type>, body: &Expr) {
        if params.is_empty() {
            self.define_let(name.clone(), body);
        } else {
            let names: Vec<Symbol> = params.iter().map(|p| p.name.clone()).collect();
            let types = params.iter().map(|p| p.ty.clone()).collect();
            self.define_callable(name, names.clone(), types, body);
            // A `fn` is pure; a `let f = (x) => …` is a named action.
            self.report_clock_in_fn(&names, body);
            if let Some(Value::Fn(id)) = self.env.lookup(name).cloned() {
                self.pure_fns.insert(id.0);
                if let Some(ret) = ret {
                    self.fn_rets.insert(id.0, ret.clone());
                }
                if params.iter().any(|p| p.default.is_some()) {
                    self.fn_defaults
                        .insert(id.0, params.iter().map(|p| p.default.clone()).collect());
                }
            }
        }
    }

    /// `let f = (params) => body` is a function like `fn`, called the same
    /// way: `f()` runs the body, which in an action can be an action block
    /// (`let load = () => { state = "loading" http.get(...) ... }`). Any
    /// other `let` is a memo.
    fn define_let_or_fn(&mut self, name: &Symbol, init: &Expr) {
        if let Expr::Lambda {
            params,
            types,
            body,
            ..
        } = init
        {
            self.define_callable(name, params.clone(), types.clone(), body);
        } else {
            self.define_let(name.clone(), init);
        }
    }

    /// Binds `name` to a body [`Self::lower_call`] inlines at each call.
    fn define_callable(
        &mut self,
        name: &Symbol,
        params: Vec<Symbol>,
        types: Vec<Option<Type>>,
        body: &Expr,
    ) {
        let origin = FnOrigin::Action {
            inst: self.cur_inst,
            row: self.anim_slot.row,
        };
        let id = self.keep_fn((params, body.clone(), origin));
        self.fn_types.insert(id.0, types);
        self.env.push(name.clone(), Value::Fn(id));
    }

    /// `let y = init` (and a `fn` with no parameters), open a computed memo.
    pub fn define_let(&mut self, name: Symbol, init: &Expr) -> ScopeId {
        let compute = self.lower_value(init, None);
        let scope = self.ctx.open_memo(compute);
        self.env.push(name, Value::Memo(scope));
        scope
    }

    /// Opens a value binding projecting `expr` into a fresh frame target
    /// (used by intrinsics and by tests).
    pub fn bind_value(&mut self, expr: &Expr) -> ScopeId {
        let target = self.next_target();
        if let Expr::Ident(name, _) = expr
            && !self.is_local_param(name)
            && let Some(source) = self.env.lookup(name)
            && let Some(scope) = self.ctx.bind_source(target, source)
        {
            return scope;
        }
        let compute = self.lower_expr(expr, None);
        self.ctx.open_value_binding(target, compute)
    }

    /// Reads a memo's current value (for the engine bridge and tests). Pulls it
    /// on demand if dirty.
    pub fn read_memo(&mut self, scope: ScopeId) -> Value {
        self.ctx.read_memo(scope)
    }

    /// How many handlers have been lowered and kept so far. Each one is
    /// lowered when it is first drawn, or drawn among names that hold
    /// something new; a frame that changed nothing a handler was lowered
    /// among adds none.
    #[must_use]
    pub fn actions_lowered(&self) -> u64 {
        self.action_cache.lowered()
    }

    /// How many times a function body has been lowered so far. A shareable
    /// function is lowered once and reused across call sites, so repeated
    /// calls add none.
    #[must_use]
    pub fn functions_lowered(&self) -> u64 {
        self.fn_cache.lowered()
    }

    /// Walks a render tree, projecting it into a `byard-core`
    /// [`RenderFrame`](byard_core::frame::RenderFrame) using Taffy layout via
    /// `byard-core`'s [`LayoutAtlas`](byard_core::atlas::layout::LayoutAtlas).
    pub fn render(
        &mut self,
        tree: &[RenderNode],
        frame: &mut byard_core::frame::RenderFrame,
        width: f32,
        height: f32,
    ) {
        let (fw, vw) = self.wake_hub.take();
        self.wake_state.pending_frame |= fw;
        self.wake_state.pending_view |= vw;
        self.wake_state.last_tick_woken = false;
        self.action_cache.next_frame();
        if self.main_hidden {
            return;
        }
        self.current_surface = byard_core::SurfaceId::MAIN;
        // Painting lowers the handlers of every interactive element again each
        // frame (they close over the frame's layout), and lowering a call to a
        // `fn` opens a scope for each argument. Those scopes live exactly as
        // long as the handlers do, until the next frame replaces them, so they
        // are recorded here and given back then (see `release_frame_scopes`).
        self.ctx.push_scope_tracker();
        self.render_frame(tree, frame, width, height, None);
        self.surface_revealing = false;
        self.frame_scopes = self.ctx.pop_scope_tracker();
        // What a value raised while it was being read (a `value as Type` that
        // did not fit) is told with this frame, not the next tick's.
        self.drain_closure_diagnostics();
        self.wake_state.last_tick_woken |= std::mem::take(&mut self.wake_state.pending_frame);
        self.wake_state.pending_view = false;
    }

    /// Records wake flags drained from the relay before this tick.
    pub fn on_wake(&mut self, frame: bool, view: bool) {
        self.wake_state.pending_frame |= frame;
        self.wake_state.pending_view |= view;
    }

    /// Whether the last rendered tick satisfied a [`Wake`](byard_core::Wake).
    #[must_use]
    pub fn was_woken(&self) -> bool {
        self.wake_state.last_tick_woken
    }

    /// Hands evicted persistent textures to the views that owned them
    /// (RFC-0069 §10a, RFC-0072 section 4).
    ///
    /// Called on the logic thread by the runtime that drains the render
    /// thread's notices. A notice for a view that unmounted in the meantime
    /// finds no id and is dropped, the same rule a late controller reply
    /// follows.
    pub fn on_texture_lost(&mut self, lost: &[byard_core::render::TextureLost]) {
        for item in lost {
            if let Some(entry) = self
                .native_views
                .iter_mut()
                .flatten()
                .find(|entry| entry.id == item.view)
            {
                entry.view.on_texture_lost(item.key);
            }
        }
    }

    /// Hands back the scopes the previous frame's painting opened. Called once
    /// this frame has cleared the handlers they belonged to.
    ///
    /// Held back while a controller call is in flight: its `ok`/`err` arms were
    /// lowered with the handler that raised it and may read one of those
    /// scopes (`fn save(id) => api.save(id) ok => { status = "saved {id}" }`),
    /// and a reply that found its scopes gone would read nothing. They are
    /// released on the first frame after the last reply, so the wait is bounded
    /// by the call, not by the run.
    fn release_frame_scopes(&mut self) {
        self.held_scopes.append(&mut self.frame_scopes);
        if !self.bridge.has_pending_replies() {
            self.retired.scopes.append(&mut self.held_scopes);
        }
    }

    /// Draws one frame of `tree`. `shared` is `Some` only when a multi-surface
    /// program draws one of its surfaces (RFC-0068 §5): the structure of the
    /// whole program was settled once for the tick already, and the pools are
    /// lent for every surface the tick draws, so this surface only builds,
    /// lays out and paints.
    #[allow(clippy::similar_names)]
    fn render_frame(
        &mut self,
        tree: &[RenderNode],
        frame: &mut byard_core::frame::RenderFrame,
        width: f32,
        height: f32,
        shared: Option<layout::SharedFrame<'_>>,
    ) {
        use byard_core::frame::Viewport;

        // RFC-0016 responsive variants compare against this. Before layout,
        // because a breakpoint can change padding, width or direction, and a
        // layout built against last frame's viewport would lay out one width's
        // variant and paint another's.
        self.viewport = (width, height);
        // Each of several surfaces has signals of its own, brought up to its
        // size before any is drawn (`sync_surface_sizes`).
        if shared.is_none() {
            self.sync_window();
        }
        // Every frame answers `needs_another_frame` for itself, including one
        // that returns before layout.
        self.measure_fired = false;
        self.elem_uids.clear();
        self.clear_rendered_platform_slots();
        if let Some(p) = &mut self.platform {
            p.painted.clear();
            #[cfg(feature = "platform-textures")]
            p.pending_texture_views.clear();
        }
        self.overlay_paint_depth = 0;
        self.paint_level = 0;
        self.fusions.clear();
        self.fusion_members.clear();
        // Persistent textures of views that unmounted since the last frame are
        // released in this one (RFC-0069 §10a). The first surface of a
        // multi-surface tick carries them; the list is drained either way.
        for view in self.pending_texture_releases.drain(..) {
            frame.release_native_textures(view);
        }

        // RFC-0034: the registered families ride every frame, not just the one
        // after registration. The relay keeps only the latest frame, so a pool
        // handed over once is a pool a dropped frame loses for good; the table
        // is `Arc`-shared, so carrying all of it is a pointer clone and the
        // render thread skips what it already holds.
        frame.set_fonts(self.fonts.clone());

        // RFC-0042: reads the frame's flag once. Every accessibility hook in
        // the walk below starts with the plain `bool` this leaves behind.
        self.access_begin(frame);
        // RFC-0077 §3: the same for the inspect record.
        self.inspect_begin(frame);
        // What hides a whole surface is written outside the tree it walks.
        if self.access.on && self.popup.a11y_hidden {
            self.access.hide();
        }

        // RFC-0030 §I1. `layout.taffy` (Native) nests strictly inside this
        // scope, the interpreter owns the `LayoutAtlas` and drives it from
        // here, which is exactly why the interpreter tax is self-time and
        // not inclusive time (RFC-0030 §I2b): an AOT build still pays for
        // Taffy in full, so billing layout to the interpreter would make the
        // AOT projection optimistic by the entire cost of layout.
        byard_core::profile_scope!(
            "interp.render",
            byard_core::telemetry::ScopeKind::Interpreter
        );

        // RFC-0032 §R7: which layout paths this frame takes, as a delta rather
        // than a running total, so the `byard dev` readout can answer "am I on
        // the fast path?" for *this* frame.
        let paths_before = byard_core::atlas::layout::path_counters::snapshot();

        // Recomputed every frame: an animation re-marks itself active below if it
        // sampled without having settled this tick (RFC-0010).
        self.any_active = false;
        if shared.is_none() {
            self.leave_busy_prev = std::mem::take(&mut self.leave_busy);
        }
        self.focus_requests.clear();
        // RFC-0023: retire fully-faded ripples by time. Gesture-like state kept
        // across renders, so this runs before the walk, ink whose element no
        // longer renders (hot reload, `when` unmount) ages out here too.
        let now = self.now_ms;
        self.ripples.retain(|r| r.ink.active(now));
        // One monotonic tick per render, the clock-independent basis for the
        // RFC-0021 "scroll has gone quiet" snap settle.
        if shared.is_none() {
            self.frame_seq = self.frame_seq.wrapping_add(1);
        }
        let clock = self.clock_set.then_some(self.now_ms);
        self.glows.begin(self.frame_seq, clock, self.reduced_motion);
        // Runtime diagnostics are recomputed per frame, so clear them *before*
        // the passes that record them (reconcile can raise one too, RFC-0026's
        // stack-depth guard fires while navigation is being reconciled).
        self.perf_warnings.clear();
        // RFC-0036: anchors are recorded by this frame's walk, so last frame's
        // rects have to go first. An anchor whose element unmounted must stop
        // existing rather than keep pointing at where it used to be.
        self.anchor_rects.clear();
        self.anchor_uid_rects.clear();
        // RFC-0062: the states named elements publish are this frame's too.
        self.elem_states.clear();
        self.focus_chain = None;
        // The atlas is **not** torn down here any more (RFC-0032 §R3). Whether
        // it can be retained is not knowable until `reconcile_structure` has
        // run, so the decision, and the `clear()` that follows from it, moves
        // below, next to the build it governs. Nothing between here and there
        // touches the atlas.
        // Rebuild the handler set from the fresh layout, but keep the in-flight
        // gesture state (a pending `down`, the focused element) so a tap that
        // spans this re-render is still recognized (RFC-0003 E4).
        self.router.clear_handlers();
        // RFC-0068 §3: an exclusive panel's frame is a focus scope.
        if let Some(key) = self.panel_scope {
            self.router.begin_scope(key, false);
        }
        // RFC-0068 §7: a popup's frame is a focus scope, dismisses, or leaves.
        if self.popup.frame.is_some() {
            self.begin_popup_frame(width, height);
        }
        // RFC-0021, over the previous frame's scroll targets (before they are
        // dropped, so the offset writes below are what *this* frame paints):
        //   • reverse `page:`, honour an app-driven `page` change (edge-triggered,
        //     never fights a drag);
        //   • snap settle, snap a `snap: page` view once its scroll has gone quiet
        //     (works for wheel/trackpad, which has no release event).
        self.sync_page_offsets();
        self.advance_snap_anims();
        self.settle_snaps();
        // RFC-0021 pull-to-refresh: honour an app-driven `refreshing` change, then
        // advance the pull-region spring (retract / rest) over the same targets.
        self.sync_refreshing();
        self.advance_pull_anims();
        // Wheel-scroll targets are re-recorded each render (RFC-0005), like the
        // router's hit rects. RFC-0021 `snap: item` boundaries follow the same
        // lifecycle (settle above read the previous frame's; emit rebuilds them).
        self.scroll_targets.clear();
        self.scroll_pieces.clear();
        self.piece_of = None;
        self.placed.clear();
        self.scroll_parent = None;
        self.wheel_stops.clear();
        self.scroll_ends.clear();
        self.scroll_item_bounds.clear();
        // RFC-0039: where each native view ended up is re-recorded every
        // render, for the same reason the scroll targets are, a rect from two
        // frames ago is a hit test against a widget that has moved.
        self.native_targets.clear();
        // RFC-0037: a mesh nobody has drawn for a while stops being paid for.
        // Swept here rather than on insertion, because the question is "is
        // this path still on screen", and only a frame knows that.
        if !self.path_meshes.is_empty() {
            let horizon = self.frame_seq.saturating_sub(MESH_CACHE_FRAMES);
            self.path_meshes.retain(|_, m| m.last_used >= horizon);
        }
        // RFC-0026 swipe-back regions follow the same render-then-dispatch
        // lifecycle as the scroll targets.
        self.nav_targets.clear();
        // RFC-0018 radio groups are rebuilt from the fresh layout each render.
        self.radio_groups.clear();
        // The walk starts outside every `for`. Reset rather than assume,
        // so a frame that ends deep inside a list cannot leak that row's
        // identity into the next frame's top-level animations. A popup's content
        // is the inside of an overlay, so it starts under that overlay's slot,
        // the leaving group when the popup is on its way out.
        self.anim_slot = self
            .popup
            .frame
            .as_ref()
            .map_or_else(AnimSlot::default, |p| p.slot);

        // Everything that could still be called from the previous frame's
        // handlers has been cleared above, so the scopes its painting opened
        // are no longer reachable (and `retired` is released after the effects
        // settle below).
        self.release_frame_scopes();

        // Drain any MSDF generations that finished since the last tick, before
        // the tree walk below, so a freshly-resident glyph is visible the same
        // tick it lands (RFC-0009 §2; signals are touched on the logic thread
        // only).
        for upload in self.vector_jit.drain_ready() {
            frame.push_atlas_upload(upload);
        }
        // No event says a field is ready, so nothing would ask for the frame
        // that has it to be drawn: the icon would wait for the next one.
        if self.vector_jit.landed() {
            self.any_active = true;
        }
        // RFC-0018 structural reactivity, phase A: reconcile the `for` pools
        // (grow to the current list lengths, rewrite element slots) so the tree's
        // reactive structure reflects this frame's state. If anything changed,
        // re-pull so the freshly-mounted/updated bindings project before paint.
        // Iterate to a fixpoint: a branch/body lowered *this* pass creates fresh
        // bindings (its own `when` condition, its `for` list) that are not
        // projected until the next pull, so a newly-mounted nested `when`/`for`
        // would otherwise read stale (false/empty) for a frame. Re-pull and
        // re-reconcile until nothing new mounts. Bounded by the reconcile depth
        // guard, so a runaway recursion still terminates (with a diagnostic).
        let structure_changed = if let Some(shared) = &shared {
            shared.structure_changed
        } else {
            let settled = self.settle_structure(tree);
            self.begin_look();
            settled
        };
        if let Some(ground) = self.window_ground() {
            frame.set_ground(ground);
        }
        // Phase B is read-only over the pools: take them out so `&mut self`
        // (atlas, router, …) stays free while build/paint borrow them.
        let (for_pools, when_pools, nav_pools) = if shared.is_some() {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            (
                std::mem::take(&mut self.for_pools),
                std::mem::take(&mut self.when_pools),
                std::mem::take(&mut self.nav_pools),
            )
        };
        let pools = match &shared {
            Some(shared) => shared.pools,
            None => Pools {
                fors: &for_pools,
                whens: &when_pools,
                navs: &nav_pools,
            },
        };

        // RFC-0071 §3: the menus this surface draws, built from the same tree:
        // a changed menu bar is queued for the host, and an open context menu
        // is kept up to date. Nothing is walked when the program has no menu.
        self.sync_menus(tree, pools);

        // RFC-0017: collect every mounted `Overlay` (pre-order = declaration =
        // mount order) and build each into the *same* atlas as an absolutely
        // positioned wrapper floating over the main tree. Nothing is built when
        // no overlay is mounted, so the overlay path is truly zero-cost, the
        // render root stays the plain main container it always was.
        let mut overlays: Vec<(&RenderNode, AnimSlot)> = Vec::new();
        let node_hint = self.collect_overlays(tree, pools, &mut overlays);
        if self.access.on && !overlays.is_empty() {
            self.access_note_hidden_overlays(tree, pools);
        }

        // ── RFC-0032 §R4: may this frame retain the layout tree? ──────────────
        //
        // A default-deny whitelist. Every clause below is a reason the build
        // order could differ from last frame's, and anything not on the list
        // takes the full rebuild, so a future structural mutation that nobody
        // classified is safe by omission rather than by review.
        let shape = Self::layout_shape(overlays.len(), pools);
        let eligible = !structure_changed
            && !self.retained.invalidated
            && self.retained.viewport == Some((width, height))
            && self.retained.shape.as_ref() == Some(&shape)
            && self.retained.dark == Some(self.theme_is_dark())
            && !self.retained.flat_ids.is_empty();
        self.retained.invalidated = false;

        let mut flat_ids = std::mem::take(&mut self.retained.spare_ids);
        flat_ids.reserve_exact(node_hint);
        let mut overlay_layouts: Vec<OverlayLayout<'_>> = Vec::new();
        let mut root_ids = None;
        let mut retained_used = false;

        if eligible {
            self.atlas.begin_retained_build();
            root_ids = self.build_layout_pass(
                tree,
                pools,
                (width, height),
                &mut flat_ids,
                &overlays,
                &mut overlay_layouts,
            );
            // `end_retained_build` is the load-bearing check: it fails unless
            // every build-order slot was reused *and* the walk produced exactly
            // as many nodes as the retained tree holds. The `flat_ids`
            // comparison is redundant given that, and kept anyway, this is the
            // path where being wrong is invisible on screen and answers taps
            // from the wrong element.
            let retained_ok = self.atlas.end_retained_build();
            retained_used = retained_ok && root_ids.is_some() && flat_ids == self.retained.flat_ids;
            if !retained_used {
                // Discard wholesale. A half-applied retained build is not a
                // thing this code will ever try to repair in place.
                //
                // `end_retained_build` counts its own `false` verdicts; the two
                // extra checks above are the caller's, so their discards are
                // noted here. Otherwise a whitelist that let an ineligible
                // frame through would look free: the rebuild that follows is
                // indistinguishable from a frame the whitelist rejected outright.
                if retained_ok {
                    byard_core::atlas::layout::path_counters::note_retained_rollback();
                }
                self.atlas.clear();
                flat_ids.clear();
                overlay_layouts.clear();
                root_ids = None;
            }
        }

        if !retained_used {
            if !eligible {
                self.atlas.reserve_initial_nodes(node_hint + 1);
                self.atlas.clear();
            }
            root_ids = self.build_layout_pass(
                tree,
                pools,
                (width, height),
                &mut flat_ids,
                &overlays,
                &mut overlay_layouts,
            );
        }

        let Some((main_id, _root_id)) = root_ids else {
            // Nothing to lay out (an empty tree). Still restore the pools taken
            // out above, or the next frame would see them empty (RFC-0018).
            if shared.is_none() {
                self.for_pools = for_pools;
                self.when_pools = when_pools;
                self.nav_pools = nav_pools;
            }
            self.retained.flat_ids = Vec::new();
            self.retained.viewport = None;
            self.retained.shape = None;
            frame.set_atlas_paths(path_delta(
                paths_before,
                byard_core::atlas::layout::path_counters::snapshot(),
            ));
            self.access_end(frame);
            self.inspect_end(frame);
            return;
        };
        // Drive layout with the shared text measurer so wrapping `Text` leaves
        // reflow to their parent's width (RFC-0005 default wrap). Disjoint field
        // borrows: `self.atlas` and `self.text_measurer`.
        {
            let mut measurer = self.text_measurer.borrow_mut();
            let measurer = measurer.get_or_insert_with(byard_core::text::TextMeasurer::new);
            if retained_used {
                // **`_with_text`, always.** The sizer-less `recompute_dirty` runs
                // the measure protocol with no sizer, so every wrapping `Text` leaf
                // Taffy touches would fall back to its natural single-line size and
                // silently un-wrap (RFC-0032 §R5). Taffy invokes the callback only
                // for nodes it is actually recomputing, so a clean paragraph is
                // never re-shaped, which is where this whole path's win comes from.
                self.atlas
                    .recompute_dirty_with_text(Viewport::new(width, height), measurer)
                    .unwrap();
            } else {
                self.atlas
                    .compute_with_text(Viewport::new(width, height), measurer)
                    .unwrap();
            }
        }
        // RFC-0032 §R3 step 5. On the retained path this is the set of nodes
        // whose layout *inputs* moved; on a full rebuild every node is new, so
        // the atlas reports the whole tree and the frame is dirty everywhere,
        // which is the truth about a rebuilt frame.
        self.atlas.populate_frame_dirty(frame, retained_used);

        // RFC-0038: rects are final for this frame, so an element that asked
        // for its own is told now, before anything paints and while nothing can
        // still move it (a post-layout resolve reads finished rects and never
        // feeds the same frame's layout). Elements whose rect did not change are not
        // told anything, which is what keeps a static screen at zero writes.
        self.fire_measures();
        // Layout indices have just been reassigned: focus and editing state
        // find their elements again before anything paints or reads them.
        // This frame's elements, before following swaps the tables.
        let named = if self.remote_targets.is_empty() {
            Vec::new()
        } else {
            self.elem_uids.clone()
        };
        self.follow_elements();
        // RFC-0062: what a named element's states are, known before anything
        // paints, so an element written before it can follow.
        self.publish_named_states(&named);

        self.retained.viewport = Some((width, height));
        self.retained.shape = Some(shape);
        self.retained.dark = Some(self.theme_is_dark());

        let parent_rect = crate::interp::intrinsics::Rect::new(0.0, 0.0, width, height);

        // Emit the main tree (below every overlay in painter's order). Iterate
        // the same expanded concrete node sequence `build_children` laid out, so
        // the flat-id cursor stays in lockstep (RFC-0018).
        if main_id.is_some() {
            byard_core::profile_scope!(
                "interp.emit_main",
                byard_core::telemetry::ScopeKind::Interpreter
            );
            let mut flat_idx = 0;
            for concrete in self.expand_concrete(tree, pools).iter() {
                let node_id = flat_ids[flat_idx].id;
                self.anim_slot = concrete.slot;
                self.render_node_with_atlas(
                    concrete.node,
                    node_id,
                    frame,
                    &flat_ids,
                    &mut flat_idx,
                    parent_rect,
                    1.0,
                    byard_core::frame::Transform::IDENTITY,
                    None,
                    (0.0, 0.0),
                    None,
                    pools,
                );
            }
        }

        // Paint is done with the new sequence. Rotate the two buffers so the
        // next walk can compare against it without copying the whole tree.
        let mut spare = std::mem::replace(&mut self.retained.flat_ids, flat_ids);
        spare.clear();
        if spare.capacity() / 4 <= self.retained.flat_ids.len() {
            self.retained.spare_ids = spare;
        }

        // RFC-0036 `width: match(ref)`: the anchors' rects are facts now, so a
        // panel that asked to be as wide as one can be given that width and
        // laid out again. Nothing here can move an anchor, so the second pass
        // settles in one go rather than iterating.
        self.apply_match_widths(&overlay_layouts, width, height);

        // Decide per-view presenter (`Subsurface` vs `ExternalTexture`) once
        // all non-overlay content of the main tree has been emitted, before
        // overlays check `overlaps_platform_view`.
        #[cfg(feature = "platform-textures")]
        self.resolve_platform_presenters(frame);

        // RFC-0017 overlay phase: emit each overlay's children *after* the main
        // tree, so their emission-order depth is nearer and they composite on
        // top (the shared depth buffer resolves cross-layer order, no separate
        // GPU pass needed). Emitted in mount order, so a later overlay stacks
        // over an earlier one. A modal overlay installs a scrim first.
        //
        // `begin_layer` marks the z-layer boundary: the Encoder draws each
        // layer's pools, including its *text*, as one interleaved batch
        // inside the single render pass, so this overlay's transparent
        // geometry (scrim, shadow) alpha-blends over the text and images of
        // everything beneath it instead of being drawn before a frame-final
        // text batch. With no overlay, no mark is recorded and the frame
        // renders through the exact single-layer draw stream.
        for ol in &overlay_layouts {
            frame.begin_layer();
            // An overlay leaves the layout flow, and its animation
            // identity leaves the walk with it, it is emitted here rather than
            // where it was written, so whatever row the main pass finished
            // inside must not carry over into it.
            self.anim_slot = ol.anim;
            self.emit_overlay(ol, frame, width, height, pools);
        }
        self.anim_slot = AnimSlot::default();
        // Every scroll view has said by now how far it can go.
        self.hold_offsets_to_the_end();
        if shared.is_none() && !self.row_metrics.is_empty() {
            let seq = self.frame_seq;
            self.row_metrics.retain(|_, (_, seen)| *seen == seq);
        }
        if self.popup.frame.is_some() {
            self.end_popup_frame();
        }
        if let Some(key) = self.panel_scope {
            self.router.close_scope(key);
        }
        // RFC-0066 §1: focus goes into the scopes that opened, back out of the
        // ones that closed, and where a bound `focused:` asks.
        self.settle_focus();
        // RFC-0069 §7: a platform view is one stop in the Tab order, so the
        // OS view is told when Byard's focus enters or leaves it, and which
        // end to enter from.
        self.sync_platform_focus();

        // RFC-0073 §4: resolve the pointer cursor for this frame after all
        // elements and overlays have registered their cursor regions.
        frame.set_pointer_cursor(self.router.resolve_cursor());

        // RFC-0032 §R3 step 6, and the last thing this frame does before its
        // primitives leave the interpreter: replace the blanket `dirty: true`
        // every emission site writes with what actually changed, by comparing
        // each primitive's resolved values against the same position last
        // frame. Runs after the overlay phase because overlays push into the
        // same pools, and one comparison over the finished frame is both
        // cheaper and harder to get wrong than a per-site bookkeeping scheme.
        self.paint.apply(frame);
        // RFC-0073 §1: the platform asks the frame, on a press, whether it
        // landed on a drag region with nothing over it. A program with no
        // drag region writes nothing.
        self.router.publish_window_regions(frame);

        // RFC-0018/RFC-0026: return the (possibly grown) pools taken out for the
        // read-only build/paint phase.
        if shared.is_none() {
            self.for_pools = for_pools;
            self.when_pools = when_pools;
            self.nav_pools = nav_pools;
        }

        // RFC-0039: place the controller requests this frame's views issued.
        // After the walk, because a request is placed once per frame and the
        // walk is what decides which views ran; before the frame ships, so a
        // widget that asked for a tile on the frame it mounted has its request
        // in flight rather than waiting a frame for nothing.
        self.dispatch_native_calls(frame);
        self.run_raised();
        // RFC-0069 §4: a platform view that was not drawn this frame (a
        // `NavStack` screen underneath, a branch a `when` stopped taking) is
        // hidden, not destroyed, so it keeps its state.
        self.finish_platform_frame(frame);
        self.access_end(frame);
        self.inspect_end(frame);
        // RFC-0066: what drew this frame is what "was drawn" means for the
        // next one, so an `on enter` plays when an element comes back.
        if self.state_uses.enter {
            std::mem::swap(&mut self.entered_prev, &mut self.entered_now);
            self.entered_now.clear();
        }

        self.settle_text_editing();
        #[cfg(feature = "code-editor")]
        self.settle_code_editors();

        frame.set_atlas_paths(path_delta(
            paths_before,
            byard_core::atlas::layout::path_counters::snapshot(),
        ));

        // RFC-0023 performance diagnostic: ≥ 3 stacked frosted-glass panes in
        // one frame means each upper pane re-blurs the output of the lower
        // ones, visually correct, but each pane costs a pass-split + copy +
        // blur. Recomputed from this frame's emitted pool; the host decides
        // how to surface it.
        let pane_rects: Vec<[f32; 4]> = frame.backdrops().iter().map(|b| b.rect).collect();
        let deepest = deepest_rect_overlap(&pane_rects);
        if deepest >= 3 {
            self.perf_warnings
                .push(PerfWarning::OverlappingBlurs { count: deepest });
        }
    }

    /// Settles the structure of `tree`: reconciles every `when` and `for`,
    /// fires the mount and unmount edges that reveals, and does it again until
    /// nothing new mounts (RFC-0018 structural reactivity, phase A). Returns
    /// whether anything changed, which keeps the layout tree from being
    /// retained.
    pub(super) fn settle_structure(&mut self, tree: &[RenderNode]) -> bool {
        byard_core::profile_scope!(
            "interp.settle_structure",
            byard_core::telemetry::ScopeKind::Interpreter
        );
        let mut passes = 0;
        let mut structure_changed = false;
        self.expansion.next_pass();
        loop {
            // The structural walk marks every effect it reaches; settling
            // reads those marks and fires the mount/unmount edges they imply
            // (RFC-0028 §4b). It runs *inside* the fixpoint because a mount
            // action writes `var`s, and a screen whose `on mount` sets
            // `state = "loading"` should show the spinner on the frame it
            // mounted, not the one after.
            let mut changed = self.reconcile_structure(tree, 0);
            changed |= self.settle_effects();
            // After the effects: a popped screen's `on unmount` has just run,
            // against its `let`s, and nothing reads them again.
            self.release_retired();
            if !changed || passes > MAX_INSTANCE_DEPTH {
                break;
            }
            structure_changed = true;
            let epoch = self.ctx.begin_tick();
            self.ctx.pull(epoch);
            passes += 1;
        }
        structure_changed
    }

    /// Forces the next [`render`](Self::render) onto the full rebuild path
    /// (RFC-0032 §R4).
    ///
    /// Called by every mutation that can change the *shape* of the tree
    /// without going through `reconcile_structure`: a hot reload re-lowers the
    /// view, and a theme flip changes nearly every resolved value at once, so
    /// marking would visit everything and then recompute everything, strictly
    /// more expensive than the rebuild it replaced (RFC-0032 §Q6).
    pub fn invalidate_retained_layout(&mut self) {
        self.retained.invalidated = true;
        // Every surface is drawn again: what changed can be anywhere in them.
        if let Some(surfaces) = &mut self.surfaces {
            surfaces.force_all();
        }
        // A pool *position* is about to stop meaning what it meant, so the
        // positional paint comparison has to forget too, otherwise two
        // unrelated primitives that happen to hash alike would be equated
        // across the discontinuity (RFC-0032 §R3 step 6).
        self.paint.reset();
    }

    /// How many elements in the lowered program declared `on measure`
    /// (RFC-0038).
    ///
    /// Exposed because "an element that does not use the event pays nothing"
    /// is a claim about a number, and a claim about a number should be read
    /// from the number rather than inferred from behaviour.
    #[must_use]
    pub fn measure_slots(&self) -> usize {
        self.measures.len()
    }

    /// How many reactive scope slots the interpreter has ever needed (its
    /// high-water mark), live or free. A screen that is popped gives its slots
    /// back and the next one reuses them, so this stays put while it is pushed
    /// and popped; it is exposed so a test can say so.
    #[must_use]
    pub fn scope_slot_count(&self) -> usize {
        self.ctx.scope_slot_count()
    }

    /// How many reactive scopes are alive right now.
    #[must_use]
    pub fn live_scope_count(&self) -> usize {
        self.ctx.live_scope_count()
    }

    /// How many reactive signals the interpreter has needed at once, at most. As
    /// with scopes, a view that goes gives its own back and the next one reuses
    /// them.
    #[must_use]
    pub fn signal_count(&self) -> usize {
        self.ctx.signal_count()
    }

    /// Runtime performance diagnostics recomputed by the last
    /// [`render`](Self::render) (RFC-0023): empty when the frame is healthy.
    #[must_use]
    pub fn perf_warnings(&self) -> &[PerfWarning] {
        &self.perf_warnings
    }

    /// The faults of the running program since the last call, each place told
    /// once for as long as the program is the same: a division by zero, an
    /// `Int` overflow, an index past the end or a field read from nothing. Each
    /// is a warning with the span of what did it; the program has gone on with
    /// the answer it always gives.
    pub fn take_faults(&mut self) -> Vec<CompileError> {
        let faults = self.faults.take();
        // RFC-0077 §6: a tool that watches telemetry is told each one too.
        self.inspect_send_faults(&faults);
        faults
    }

    /// Lowers with `lower` an expression that may well be nothing.
    fn probing<T>(&mut self, lower: impl FnOnce(&mut Self) -> T) -> T {
        self.probing += 1;
        let out = lower(self);
        self.probing -= 1;
        out
    }

    /// Where a read lowered here notes that it found nothing, unless nothing
    /// is expected here.
    fn fault_sink(&self) -> Option<fault::Faults> {
        (self.probing == 0).then(|| self.faults.clone())
    }

    /// Processes a whole `View`: its declarations first (so bindings can resolve
    /// names), then lowers its top-level elements into a render tree, handling
    /// `when`/`for` structural members.
    pub fn lower_view(&mut self, view: &ViewDecl, known_views: &[&str]) -> Vec<RenderNode> {
        // Determine this once per lowering, independent of the order in
        // which the host loads the views and enables surface dispatch.
        self.shell_entry = (!self.window_sites.is_empty() || self.has_surfaces())
            && self.view_table.has_panel(view);
        self.action_cache.clear();
        // RFC-0032 §R4: another view is another tree, and last frame's build
        // order says nothing about it. The same view lowered again (the HUD's
        // periodic refresh) keeps its eligibility: its structure is compared
        // as it always was. A hot reload of the same view invalidates in
        // `reload`, which knows the AST changed.
        let identity = (view.name.clone(), view.span);
        let another_view = self.lowered_view.as_ref() != Some(&identity);
        if another_view {
            self.invalidate_retained_layout();
            self.lowered_view = Some(identity);
        }
        self.check_anchor_refs(view);
        self.check_font_families(view);
        // RFC-0077 §2: the paths of this tree start at its root.
        self.inspect_begin_tree(&view.name);
        self.kept_begin_tree();
        // The root is outside every call, whatever the last lowering left.
        self.cur_inst = 0;
        self.owning = None;
        self.ctx_chain = None;
        self.views = None;
        self.cut_views.clear();
        self.expansion = instance::Expansion::default();
        // RFC-0018: a fresh tree gets fresh `when`/`for` pools; the previous
        // tree's pool ids are discarded with it (hot-reload re-lowers the tree).
        self.for_pools.clear();
        self.when_pools.clear();
        // RFC-0026: likewise the navigation stacks, a re-lowered tree carries
        // fresh pool ids, and a stale pool would keep a discarded screen alive.
        self.nav_pools.clear();
        self.nav_elems.clear();
        self.nav_shared.clear();
        // The free lists name slots of the pools just cleared.
        self.free_when_pools.clear();
        self.free_for_pools.clear();
        self.free_nav_pools.clear();
        // RFC-0039: the previous tree's native views die with it, which is
        // their unmount. Each is told, in mount order, and the generation
        // moves so a reply still in flight for one of them finds the door
        // closed rather than the next widget to take its slot.
        for mut entry in self.native_views.drain(..).flatten() {
            // Their persistent textures are the encoder's to free, on the
            // next frame (RFC-0069 §10a).
            self.pending_texture_releases.push(entry.id);
            entry.view.on_unmount();
        }
        // RFC-0069 §2: the platform views of the previous tree are told their
        // OS views go, in mount order, and the main thread destroys them.
        self.retire_platform_views();
        self.clear_rendered_platform_slots();
        self.native_cursors.clear();
        self.native_captures.clear();
        self.native_hovers.clear();
        self.native_strangers.clear();
        self.native_call_owners.clear();
        // The names and queued commands of the old tree go with it: a command
        // still queued would run against a view that no longer exists, and its
        // `err` arm after a reload is not something the program asked for.
        self.command_targets.clear();
        self.command_queue.borrow_mut().clear();
        self.native_generation = self.native_generation.wrapping_add(1);
        // Lowered standalone (by `check`, or as an app's root) nothing calls
        // the view, so nothing binds its parameters. They go into scope as
        // unset values: a name an attribute reads is then known to be a name
        // the view binds, the same as inside a call, and not a bare keyword.
        // A parameter that is already a name here keeps its value, when it is
        // the same view lowered again; another view's names are not this
        // view's (a `min: Str` there must not be the `min: Float` here), so
        // its parameters shadow whatever the last lowering left. An unset one
        // is the zero of its declared type, so a number is a number where a
        // number goes (`radius: v`) and a `Str` there is still the mismatch it
        // should be; a type with no obvious zero stays `Unit`. One with a
        // default has it, as in a call that leaves the parameter out.
        for param in &view.params {
            if another_view || self.env.lookup(&param.name).is_none() {
                let unset = match self.standalone_default(param) {
                    Some(scope) if param.bind => self.ctx.read_memo(scope),
                    Some(scope) => Value::Memo(scope),
                    None => unset_param(param),
                };
                // A binding is the caller's `var`, which the view writes:
                // standalone it is a cell of its own, so a write to it is one.
                let value = if param.bind {
                    Value::Signal(self.ctx.create_signal(unset))
                } else {
                    unset
                };
                self.env.push(param.name.clone(), value);
            }
        }
        self.eval_view_decls(view);
        // A view that declares a `content` slot (RFC-0007 D-A) may reference it in
        // its body. When the view is lowered *standalone*, e.g. `byard check`
        // validates each `ViewDecl` independently, or a slot view is a root,
        // there is no calling instance, so push an empty slot frame: the bare
        // `content` reference then splices nothing instead of being mistaken for
        // an `UnknownView`. A real call (`lower_user_view_call`) pushes the
        // caller's block over this before lowering the body.
        let has_slots = view.params.iter().any(instance::is_slot_param);
        if has_slots {
            let frame = SlotFrame {
                slots: view
                    .params
                    .iter()
                    .filter(|p| instance::is_slot_param(p))
                    .map(|p| (p.name.clone(), None))
                    .collect(),
            };
            self.slot_stack.push(std::rc::Rc::new(frame));
        }
        let nodes = self.lower_scope(&view.body, known_views);
        if has_slots {
            self.slot_stack.pop();
        }
        // RFC-0077 §5: the root view's bindings, for a tool to watch.
        self.inspect_note_bindings(0, 0, &view.params);
        nodes
    }
}

/// What a parameter reads as when its view is lowered with no call: the zero of
/// its declared type.
fn unset_param(param: &Param) -> Value {
    if param.optional {
        return Value::Unit;
    }
    match &param.ty {
        Some(Type::Named { name, args, .. }) if args.is_empty() => match name.as_str() {
            "Int" => Value::Int(0),
            "Float" => Value::Float(0.0),
            "Bool" => Value::Bool(false),
            "Str" => Value::Str(String::new()),
            _ => Value::Unit,
        },
        _ => Value::Unit,
    }
}

impl Drop for Interpreter {
    fn drop(&mut self) {
        for mut entry in self.native_views.drain(..).flatten() {
            entry.view.on_unmount();
        }
        self.retire_platform_views();
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests;

/// `lowered`, as the type written for it where there is one.
pub(super) fn coerced_value(mut lowered: Lowered, ty: Option<&Type>) -> Lowered {
    let Some(ty) = ty.cloned() else {
        return lowered;
    };
    Box::new(move |ctx| coerce_to(lowered(ctx), &ty))
}

/// What a call to the entry `id` of the function table gives for the argument
/// at `index`: the value as the type written for that parameter, if any.
pub(super) fn coerced_arg(
    types: Option<&Vec<Option<Type>>>,
    index: usize,
    mut lowered: Lowered,
) -> Lowered {
    let Some(Some(ty)) = types.and_then(|t| t.get(index)).cloned() else {
        return lowered;
    };
    Box::new(move |ctx| coerce_to(lowered(ctx), &ty))
}

/// `value` as the type written for it: an `Int` is a `Float` where a `Float` is
/// wanted, and so is each item of a `List<Float>`. Anything else is as it was.
fn coerce_to(value: Value, ty: &Type) -> Value {
    if let Type::Optional { inner, .. } = ty {
        return coerce_to(value, inner);
    }
    let Type::Named { name, args, .. } = ty else {
        return value;
    };
    match (value, name.as_str()) {
        #[allow(clippy::cast_precision_loss)]
        (Value::Int(i), "Float") => Value::Float(i as f64),
        (Value::List(items), "List") if args.len() == 1 => Value::List(
            items
                .into_iter()
                .map(|item| coerce_to(item, &args[0]))
                .collect(),
        ),
        (value, _) => value,
    }
}

#[cfg(not(feature = "code-editor"))]
impl Interpreter {
    /// A `CodeEditor` in a build without the `code-editor` feature: it draws
    /// nothing, and says once what is missing (RFC-0079 §8).
    #[allow(clippy::too_many_arguments)]
    fn render_code_editor(
        &mut self,
        attrs: &[crate::parser::ast::Attr],
        _rect: crate::interp::intrinsics::Rect,
        _hit_rect: crate::interp::intrinsics::Rect,
        _bounds: crate::interp::intrinsics::Rect,
        _elem_idx: Option<u32>,
        _transform: byard_core::frame::Transform,
        _opacity: f32,
        _frame: &mut byard_core::frame::RenderFrame,
    ) {
        let Some(at) = attrs.iter().find(|a| a.name.as_str() == "document") else {
            return;
        };
        let already = self.errors.iter().any(|e| {
            matches!(e, CompileError::InvalidAttributeCombination { span, .. } if *span == at.span)
        });
        if !already {
            self.errors.push(CompileError::InvalidAttributeCombination {
                span: at.span,
                message: "a `CodeEditor` needs byard's `code-editor` feature: \
                          `byard = { features = [\"code-editor\"] }`"
                    .to_string(),
            });
        }
    }
}
