//! The `byld` half of the controller boundary (RFC-0028 §4–§7) and the
//! structural effects that drive it (RFC-0028 §4b).
//!
//! Three things live here, and they exist together because each one is only
//! useful with the other two:
//!
//! - **The call.** `api.forecast("Tokyo") ok r => { … } err e => { … }`
//!   converts its arguments to [`HostValue`], hands them to the
//!   [`Dispatcher`], and returns. Nothing awaits; the view keeps rendering the
//!   frame it was already on.
//! - **The continuation.** The arms are lowered once, at the call site, and
//!   stored under a fresh id. When the reply lands on the logic thread, the
//!   matching arm runs as an ordinary action, writes a `var`, and the normal
//!   Mark-and-Pull path takes it from there. Nothing about the reply path is
//!   special after that point, which is the whole design.
//! - **The effect.** An `on mount => …` is what asks for the data in the first
//!   place. It is a structural effect, so a screen that comes back under a
//!   `when` asks again rather than showing what the previous mount loaded.
//!
//! ## Why an action cannot place the call itself
//!
//! A lowered action is a `FnMut(&mut ReactiveCtx, Option<&Value>)`: it can
//! read and write signals and nothing else. It cannot reach the registry, the
//! runtime handle, or the continuation table, all of which live on the
//! `Interpreter`, and widening it to `&mut Interpreter` would put the whole
//! render walk behind a mutable borrow of the thing it is walking.
//!
//! So an action *raises* a call rather than placing it: it pushes a
//! [`PendingCall`] onto a queue it shares with the interpreter (an `Rc`, never
//! `Send`, never off the logic thread), and [`Interpreter::drain_calls`]
//! schedules it at the next `&mut self` point. The delay is bounded by one
//! drain, both of which happen in the frame the action ran in.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use byard_core::bridge::contract::MethodRef;
use byard_core::bridge::{
    CallHandle, ControllerId, ControllerReply, Dispatcher, HostValue, ItemGuard, StreamEnd,
    StreamError, StreamItem, TimedReply, TimerHandle, TimerTick,
};
use byard_core::inspect::{CallPhase, Shown};
use byard_core::relay::IoResult;

use crate::diagnostics::{CompileError, Span};
use crate::interp::bridge::{host_to_value, value_to_host};
use crate::interp::env::Value;
use crate::interp::events::Action;
use crate::interp::reactive::ScopeId;
use crate::parser::ast::{Arg, Expr, ResultArm};
use crate::symbol::Symbol;

use super::{Interpreter, Lowered};

/// The arms of one call site, shared by every invocation of it.
///
/// Shared rather than cloned per call because an [`Action`] is a boxed
/// `FnMut` and cannot be cloned, and because it is the honest model anyway:
/// two in-flight calls from the same button really do resume into the same
/// written arm. They cannot interleave, the logic thread runs one reply at a
/// time, and each carries its own payload.
#[derive(Default)]
pub(super) struct CallArms {
    /// `each item => …`: one run per stream item (RFC-0070 §1).
    pub each: Option<Action>,
    /// `done => …`: once when a stream ends.
    pub done: Option<Action>,
    /// The success arm of a one-shot call, if written.
    pub ok: Option<Action>,
    /// The failure arm, if written.
    pub err: Option<Action>,
}

/// The result arms written after a call, borrowed from the AST.
#[derive(Clone, Copy, Default)]
pub(super) struct WrittenArms<'a> {
    /// `each name => …`
    pub each: Option<&'a ResultArm>,
    /// `done => …`
    pub done: Option<&'a ResultArm>,
    /// `ok name => …`
    pub ok: Option<&'a ResultArm>,
    /// `err name => …`
    pub err: Option<&'a ResultArm>,
}

/// The names a result arm may read after its call returns (RFC-0028 §4): the
/// enclosing function's parameters, whose value the call captured as a memo,
/// and the stack values it was written under.
pub(super) struct ArmCapture {
    /// Parameters in scope at the call site, by memo.
    pub in_scope: Vec<(Symbol, ScopeId)>,
    /// Stack values in scope at the call site, by name.
    pub held: Vec<Symbol>,
}

/// A controller call raised by a running action and not yet scheduled.
pub(super) struct PendingCall {
    checked: Result<Option<&'static MethodRef>, HostValue>,
    /// Which registered controller to dispatch on.
    controller: ControllerId,
    /// The method name.
    method: String,
    /// Arguments, already converted to the `Send` boundary type.
    args: Vec<HostValue>,
    /// The arms to resume into, or `None` for fire-and-forget.
    arms: Option<Rc<RefCell<CallArms>>>,
    /// A continuation opened before queuing, for a call whose answer does not
    /// resume an action at all: a native view's request is delivered to the
    /// view (RFC-0039), so there are no arms to run and the id has to exist
    /// before the call is placed.
    continuation: Option<u64>,
    /// The effect that owns this call, if it was raised from one. A call an
    /// effect placed dies with that effect.
    owner: Option<usize>,
    /// The view instance that lowered this call, and the `for` row slot if any,
    /// so event-handler calls die when their `when`/`for`/route unmounts and
    /// `latest` calls key per instance.
    inst: u32,
    for_slot: u32,
    /// `latest <call>` (RFC-0070 §2): cancel any earlier in-flight call from
    /// the same `(inst, for_slot, span)` before starting this one.
    call_latest: bool,
    /// The call site, for diagnostics.
    span: Span,
    /// What the parameters of the enclosing function were when the call was
    /// placed, for its arms to read.
    captured: Vec<(Symbol, Value)>,
    /// What the item whose arm made this call has its controller hold.
    guard: Option<ItemGuard>,
}

/// The logic-thread queue an action raises calls onto. `Rc`, so it is
/// structurally incapable of leaving the logic thread.
pub(super) type CallQueue = Rc<RefCell<Vec<PendingCall>>>;

/// A sink for diagnostics raised from inside a lowered closure, which has no
/// path back to `Interpreter::errors`. Drained once per tick.
pub(super) type DiagSink = Rc<RefCell<Vec<CompileError>>>;

/// One outstanding call's resume point (RFC-0028 §5 step 1).
struct Continuation {
    answer: Option<&'static MethodRef>,
    /// The call site's arms.
    arms: Rc<RefCell<CallArms>>,
    /// The effect that owns it, if any.
    owner: Option<usize>,
    /// The view instance that placed this call, and its `for` row slot if any.
    inst: u32,
    for_slot: u32,
    /// The call site, so a discarded reply can point at it.
    span: Span,
    /// Whether this continuation survives being resumed. A controller reply is
    /// one-shot; an `every` timer's is not, because it resumes into the same
    /// written action on every tick.
    repeating: bool,
    /// Whether this is a stream subscription (RFC-0070 §1): many items resume
    /// into `each`, then one `done` or `err` ends it.
    stream: bool,
    /// Whether this stream keeps only the newest item per tick.
    latest: bool,
    /// The enclosing function's parameters as they were when the call was
    /// placed. Installed while an arm runs.
    captured: Vec<(Symbol, Value)>,
    /// Aborts the pool task when dropped (RFC-0070 §2). Absent for timers,
    /// which own their own handle, and for calls detached from cancellation.
    call: Option<CallHandle>,
    /// The guard of the item this call was made for, let go with the call.
    /// Never a stream's, which may have no end.
    guard: Option<ItemGuard>,
}

/// A call with no arms that is still running.
struct Armless {
    /// Where it was written, for the error nobody handled.
    span: Span,
    /// The guard of the item it was made for, let go with the call.
    guard: Option<ItemGuard>,
}

/// What kind of structural effect a slot holds.
pub(crate) enum EffectKind {
    /// `on mount => …`, run once each time the enclosing scope mounts.
    Mount,
    /// `on unmount => …`, run once each time it unmounts.
    Unmount,
    /// `every <dur> => …` / `after <dur> => …` (RFC-0029 §5): armed when the
    /// scope mounts, cancelled when it unmounts.
    Timer {
        /// `true` for `every` (repeating), `false` for `after` (one-shot).
        every: bool,
        /// The memo of the interval or delay, in milliseconds.
        dur: ScopeId,
    },
    /// `on change(a, b) => …`: run when a watched value differs from what it
    /// was when the scope last settled. One memo per watched value, so an
    /// effect whose values were not written costs a flag read per frame.
    Change {
        /// The memo of each watched value.
        watched: Vec<ScopeId>,
    },
    /// `on open(item) => …` (RFC-0073 §6): run when the system hands the app a
    /// URL or a file while the scope is mounted. It has no mount or unmount
    /// action of its own; being mounted is what makes it a receiver.
    Open,
    /// `on notification_click(id) => …` (RFC-0073 §5): run when the user
    /// clicks one of the app's system notifications. Like [`Self::Open`], it
    /// receives while mounted and has no mount edge of its own.
    NotificationClick,
    /// `shortcut "mod+t" => …` (RFC-0071 §2): while the scope is mounted its
    /// chord is in the program-wide table, and a press runs the action. It has
    /// no mount action of its own, mounting *is* registering it.
    Shortcut {
        /// The chord it is written with.
        chord: byard_core::KeyChord,
        /// The memo of `keys:`, the chord it answers to instead (RFC-0087 §7).
        keys: Option<ScopeId>,
        /// The memo of `enabled:`, read when the chord is pressed so a change
        /// takes effect on the next press.
        enabled: Option<ScopeId>,
        /// Whether a held chord fires again (`repeat: true`).
        repeat: bool,
    },
    /// A `MenuItem` (RFC-0071 §3): its action, which the platform runs by id
    /// when the item is chosen, and the chord it binds if it has a `shortcut`,
    /// which is in the program-wide table exactly like a `shortcut` member's
    /// while the item is mounted.
    MenuCommand {
        /// The chord it also answers to, if it has one.
        chord: Option<byard_core::KeyChord>,
        /// The memo of `enabled:`, read when it is pressed or chosen.
        enabled: Option<ScopeId>,
    },
    /// `on memory_pressure(level) => …`: run in mount order when the system
    /// reports memory pressure (RFC-0072 §4).
    MemoryPressure,
}

/// One structural effect and the mount state it is tracking (RFC-0028 §4b).
///
/// Liveness is decided by **being visited**: `reconcile_structure` walks
/// exactly the mounted tree every frame, so an effect that is reached this
/// frame is mounted and one that is not has unmounted. That is the same
/// mark-and-sweep the animation state already uses ("an entry whose element no
/// longer renders ages out"), and it is why `when`, `for`, navigation, a
/// user-view instance and a hot reload all get correct mount edges here
/// without any of them growing a hook.
pub(super) struct EffectSlot {
    /// Which edge this effect fires on.
    pub kind: EffectKind,
    /// The lowered action.
    ///
    /// Held as [`CallArms`] rather than a bare [`Action`] so a timer can
    /// register it as a continuation without a second representation: a tick
    /// resumes into the `ok` arm exactly as a reply does, which is what lets
    /// both travel one delivery path (RFC-0029 §5). Shared so a fire does not
    /// need `&mut self` on the vector holding it.
    pub action: Rc<RefCell<CallArms>>,
    /// The `frame_seq` this effect was last visited on.
    pub seen: u64,
    /// Whether its scope is currently mounted.
    pub mounted: bool,
    /// Monotonic order in which this slot was most recently mounted.
    pub mount_order: u64,
    /// The armed timer, for a [`EffectKind::Timer`] whose scope is mounted.
    /// Dropping it cancels the Tokio task, which is the entire leak story:
    /// unmounting drops this, and a cancelled timer cannot fire into a view
    /// that is gone.
    pub timer: Option<TimerHandle>,
    /// The continuation a timer's ticks resume into, so an unmount can drop it
    /// alongside the task.
    pub continuation: Option<u64>,
    /// What each watched value of an [`EffectKind::Change`] was when the
    /// scope last settled. Empty while unmounted, so a scope that comes back
    /// starts from what it finds rather than from what it left.
    pub last: Vec<Value>,
}

/// The values an arm's capture names, as they are when the call's answer
/// arrives: from the running arm's stack when a name is there, else from the
/// memo the parameter was bound to.
pub(super) fn capture_arm_values(
    ctx: &mut crate::interp::reactive::ReactiveCtx,
    capture: &ArmCapture,
) -> Vec<(Symbol, Value)> {
    // A call placed from inside another call's arm is already running on
    // captured values, and those win over the argument.
    let on_stack = |name: &Symbol| {
        super::LAMBDA_ARGS.with(|args| {
            args.borrow()
                .iter()
                .rev()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        })
    };
    capture
        .in_scope
        .iter()
        .map(|(name, memo)| {
            (
                name.clone(),
                on_stack(name).unwrap_or_else(|| ctx.read_memo(*memo)),
            )
        })
        .chain(
            capture
                .held
                .iter()
                .filter_map(|name| on_stack(name).map(|v| (name.clone(), v))),
        )
        .collect()
}

/// Everything the interpreter needs to reach the async world, kept in one
/// struct so `Interpreter` grows one field rather than six.
#[derive(Default)]
pub(super) struct Bridge {
    /// The registry + runtime handle + reply channel, once a host has wired
    /// one in. `None` in a headless test, where a call degrades to a
    /// diagnostic instead of a panic.
    pub dispatcher: Option<Dispatcher>,
    /// Calls raised by actions, drained at the next `&mut self` point.
    pub queue: CallQueue,
    /// Diagnostics raised from inside lowered closures.
    pub diagnostics: DiagSink,
    /// Outstanding calls, keyed by continuation id (one-shot).
    continuations: HashMap<u64, Continuation>,
    /// The call sites of continuations that were dropped with a reply still in
    /// flight, so the discard can be reported **at the call** instead of at
    /// nothing.
    ///
    /// Bounded by construction rather than by a cap: every controller call
    /// produces exactly one reply, and the reply removes its entry. A timer's
    /// continuation is never recorded, because its task is aborted with it.
    discarded: HashMap<u64, Span>,
    /// The call sites of the calls with no arms that are still running, so that
    /// one that fails is reported there.
    ///
    /// Not among `continuations`, because there is nothing to resume and
    /// nothing to cancel: such a call runs to its end whatever unmounts, and its
    /// reply takes it out of here.
    armless: HashMap<u64, Armless>,
    /// How many of `continuations` belong to the engine's own timers (the
    /// caret's blink, RFC-0041 §6) rather than to a call or a view's effect.
    /// They are always armed while a field has focus, so a harness waiting for
    /// "nothing outstanding" must not count them.
    engine_timers: usize,
    /// The timers a view wrote, when they follow the app clock the host sets
    /// with `set_now_ms` and not the real one (`byard shot` and `byard test`).
    /// `None` is the ordinary case: a Tokio task per timer.
    pub(super) virtual_timers: Option<Vec<VirtualTimer>>,
    /// Monotonic continuation id source.
    next_id: u64,
    /// Active `latest <call>` continuations keyed by `(inst, for_slot, span)`.
    latest_calls: HashMap<(u32, u32, Span), u64>,
    /// Stream methods of declared built-in capabilities (keyed by sentinel
    /// `ControllerId.0`), so `byard check` can validate `each`/`done`/`ok`.
    declared_streams: HashMap<u32, &'static [&'static str]>,
    /// The name each declared controller was declared under, by sentinel
    /// `ControllerId.0`, so a preview knows which controller a call is on.
    pub(super) declared_names: HashMap<u32, Symbol>,
    /// The stand-ins of a preview's controllers, while one runs (RFC-0077 §7).
    pub(super) preview: Option<Box<super::preview::PreviewState>>,
    /// What answers for some controllers in their place (RFC-0083 §15).
    pub(super) standing: Option<Box<super::stand_in::Standing>>,
    /// The replies of what stands in for a controller that follow the app
    /// clock.
    pub(super) due: super::preview::OnTheirWay,
    /// The structural effects lowered so far.
    pub effects: Vec<EffectSlot>,
    /// The effect currently running, so a call it raises is owned by it.
    ///
    /// Shared with every lowered call closure, because ownership is a
    /// **run-time** fact: an effect's action is lowered long before it fires,
    /// and often outside any effect at all (an event handler inside the same
    /// branch). Reading it at lower time would attribute every call to
    /// whatever happened to be running when the tree was built, which is
    /// nothing.
    pub running_effect: Rc<std::cell::Cell<Option<usize>>>,
    /// The guard of the stream item whose arm is running, or the arm of a call
    /// it led to, so the calls that arm makes hold it too.
    item_guard: Rc<RefCell<Option<ItemGuard>>>,
    /// How deep the current lowering is inside an action. Zero means a pure
    /// context, where a call is [`CompileError::EffectInPureContext`].
    pub action_depth: u32,
    /// Monotonic counter assigning mount order to [`EffectSlot::mount_order`].
    pub next_mount_order: u64,
}

/// Where a call or timer was placed, so unmount and `latest` know which
/// continuations belong to it.
#[derive(Clone, Copy)]
pub(super) struct CallOrigin {
    owner: Option<usize>,
    inst: u32,
    for_slot: u32,
    span: Span,
}

impl CallOrigin {
    /// A call placed on a native view's command (RFC-0070 §4): it belongs to
    /// the effect that placed it, and to no row or instance.
    pub(super) fn command(owner: Option<usize>, span: Span) -> Self {
        Self {
            span,
            ..Self::detached(owner)
        }
    }

    fn detached(owner: Option<usize>) -> Self {
        Self {
            owner,
            inst: 0,
            for_slot: 0,
            span: Span::new(0, 0),
        }
    }
}

impl Bridge {
    /// Whether a one-shot controller call is waiting for its reply. A timer's
    /// repeating continuation is not one, and neither is a stream: a stream can
    /// outlive every frame, so holding the frame's scopes for it would hold
    /// them forever.
    pub(super) fn has_pending_replies(&self) -> bool {
        self.continuations
            .values()
            .any(|c| !c.repeating && !c.stream)
    }

    /// Whether call `id` still waits for an answer, or a stream for items.
    pub(super) fn is_open(&self, id: u64) -> bool {
        self.continuations.contains_key(&id)
    }

    /// Has the answers of call `id` read as `method` describes them.
    pub(super) fn answered_as(
        &mut self,
        id: u64,
        method: Option<&'static byard_core::bridge::contract::MethodRef>,
    ) {
        if let Some(call) = self.continuations.get_mut(&id) {
            call.answer = method;
        }
    }

    /// A fresh continuation id with nothing registered under it.
    ///
    /// For a reply that resumes no action: a native view's request is answered
    /// by handing the value to the view, so the id is a name for "who asked",
    /// not for "what to run" (RFC-0039).
    fn open_bare(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    /// A fresh id for a call with no arms, written at `span`.
    fn open_armless(&mut self, span: Span) -> u64 {
        let id = self.open_bare();
        self.armless.insert(id, Armless { span, guard: None });
        id
    }

    /// Has call `id` hold `guard` until it answers or is cancelled.
    fn hold(&mut self, id: u64, guard: ItemGuard) {
        if let Some(call) = self.continuations.get_mut(&id) {
            if !call.stream {
                call.guard = Some(guard);
            }
        } else if let Some(call) = self.armless.get_mut(&id) {
            call.guard = Some(guard);
        }
    }

    /// Registers `arms` under a fresh continuation id. `repeating` is `true`
    /// only for an `every` timer, whose ticks resume into the same action
    /// forever; everything else is one-shot.
    pub(super) fn open(
        &mut self,
        arms: Rc<RefCell<CallArms>>,
        origin: CallOrigin,
        repeating: bool,
        captured: Vec<(Symbol, Value)>,
    ) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.continuations.insert(
            id,
            Continuation {
                answer: None,
                arms,
                owner: origin.owner,
                inst: origin.inst,
                for_slot: origin.for_slot,
                span: origin.span,
                repeating,
                stream: false,
                latest: false,
                captured,
                call: None,
                guard: None,
            },
        );
        id
    }

    /// Registers `arms` as a stream subscription: a continuation that many
    /// items resume into before one `done`/`err` ends it (RFC-0070 §1).
    pub(super) fn open_stream(
        &mut self,
        arms: Rc<RefCell<CallArms>>,
        origin: CallOrigin,
        captured: Vec<(Symbol, Value)>,
        latest: bool,
    ) -> u64 {
        let id = self.open(arms, origin, false, captured);
        if let Some(continuation) = self.continuations.get_mut(&id) {
            continuation.stream = true;
            continuation.latest = latest;
        }
        id
    }
}

/// A timer on the app clock: the continuation its ticks resume into, when it is
/// next due, and its period.
pub(super) struct VirtualTimer {
    continuation: u64,
    due_ms: u64,
    period_ms: u64,
    every: bool,
}

/// A timer the engine armed for itself, not one a view wrote (RFC-0041 §6):
/// the handle whose drop cancels the task, and the continuation its ticks
/// resume into.
pub(super) struct EngineTimer {
    /// Dropping it aborts the task.
    _handle: TimerHandle,
    /// The id registered in the continuation table, withdrawn on cancel.
    continuation: u64,
}

/// The handle an `inject` binds when nothing provides the named type and
/// nothing could have (`byard check`, a headless test).
///
/// A real id would name some other controller; a `None` would make every call
/// on it lower to nothing and skip the checks the call site deserves. An id
/// that can never be registered gets both: the call lowers and is checked, and
/// if one is ever actually placed the dispatcher answers with the
/// `unregistered` error reply rather than dispatching to a stranger.
pub(super) const UNBOUND_CONTROLLER: ControllerId = ControllerId(u32::MAX);

impl Interpreter {
    /// Raises [`Bridge::action_depth`] for the duration of `lower`, marking
    /// everything lowered inside it as action position (RFC-0028 §4).
    pub(super) fn in_action_position<T>(&mut self, lower: impl FnOnce(&mut Self) -> T) -> T {
        self.bridge.action_depth += 1;
        let out = lower(self);
        self.bridge.action_depth -= 1;
        out
    }

    /// Whether a host has wired a controller registry in. `false` under
    /// `byard check` and in headless tests, where an unresolved `inject` is
    /// unknowable rather than wrong.
    pub(super) fn has_dispatcher(&self) -> bool {
        self.bridge.dispatcher.is_some()
    }

    /// Wires this interpreter to the async world and seeds one ambient
    /// controller handle per registered controller, so `inject Http as http`
    /// resolves (RFC-0028 §3).
    ///
    /// Call once, before [`lower_view`](Interpreter::lower_view): `inject`
    /// resolves against the ambient chain at lower time, so a handle provided
    /// afterwards would be invisible to the view that wanted it.
    pub fn set_dispatcher(&mut self, dispatcher: Dispatcher) {
        self.wake_hub = std::sync::Arc::clone(dispatcher.wake_hub());
        self.bridge.dispatcher = Some(dispatcher);
        self.provide_controllers();
    }

    /// Declares that `names` will be provided at run time, without wiring a
    /// live dispatcher (RFC-0028 §3).
    ///
    /// This is what lets `byard check` resolve `inject Http as http` and check
    /// the calls on it. The framework's own capabilities are knowable
    /// statically, unlike an app's, so treating them as unknown would report a
    /// warning on the one half of the controller vocabulary the checker can be
    /// certain about.
    ///
    /// The handles are unbound: a checker never places a call, and if some
    /// other caller did, the dispatcher would answer with the `unregistered`
    /// error reply rather than dispatching to a stranger.
    pub fn declare_controllers(&mut self, names: &[&str]) {
        // After those that were declared before: each keeps its own.
        let first = self.bridge.declared_names.len();
        for (index, name) in names.iter().enumerate() {
            let sentinel = u32::MAX - 1 - u32::try_from(first + index).unwrap_or(0);
            // Only a capability's methods are known here: an app's own
            // controller, declared for a preview (RFC-0077 §7), says nothing
            // of which of its methods are streams.
            if !byard_core::cap::methods_of(name).is_empty() {
                self.bridge
                    .declared_streams
                    .insert(sentinel, byard_core::cap::stream_methods_of(name));
            }
            self.bridge
                .declared_names
                .insert(sentinel, Symbol::intern(name));
            self.env.provide(
                Symbol::intern(name),
                Value::Controller(ControllerId(sentinel)),
            );
        }
    }

    /// Seeds one ambient `Value::Controller` per registered controller into
    /// the root environment, so `resolve_inject` (unchanged since RFC-0002)
    /// finds a handle where it used to find only values. The ones a check or
    /// a preview [declared](Self::declare_controllers) come first, so a reload
    /// keeps them and one that is registered as well is the one found.
    pub(super) fn provide_controllers(&mut self) {
        for (&id, name) in &self.bridge.declared_names {
            self.env
                .provide(name.clone(), Value::Controller(ControllerId(id)));
        }
        if let Some(dispatcher) = &self.bridge.dispatcher {
            for (index, name) in dispatcher.registry().names().enumerate() {
                let id = ControllerId(u32::try_from(index).unwrap_or(u32::MAX));
                self.env
                    .provide(Symbol::intern(name), Value::Controller(id));
            }
        }
    }

    /// Whether a call's receiver resolves to anything at all, so a diagnostic
    /// about the *call* is not raised on top of one about its `inject`.
    pub(super) fn receiver_is_bound(&self, callee: &Expr) -> bool {
        let Expr::Member { base, .. } = callee else {
            return true;
        };
        let Expr::Ident(receiver, _) = base.as_ref() else {
            return true;
        };
        self.env.lookup(receiver).is_some()
    }

    /// The `ControllerId` bound to `name` in the current environment, if that
    /// name resolves to a controller handle at all.
    fn controller_handle(&self, name: &Symbol) -> Option<ControllerId> {
        match self.env.lookup(name) {
            Some(Value::Controller(id)) => Some(*id),
            _ => None,
        }
    }

    /// Lowers a call's `ok`/`err` arms and remembers what they may read.
    ///
    /// The arms are lowered **here**, once, in the environment the call was
    /// written in. Lowering them when the reply lands would be lowering them
    /// somewhere else: the row, the branch, the instance the call belongs to
    /// may all be out of scope by then, and the arm would resolve `t` against
    /// an environment that no longer has one.
    ///
    /// A parameter of the function the call is written in is the one name an
    /// arm must not resolve there: a parameter reads its argument each time it
    /// is read, and by the time the answer arrives the argument may have moved
    /// on (`search(query)` while the user keeps typing). The capture holds
    /// those values from when the call was placed.
    pub(super) fn lower_result_arms(
        &mut self,
        written: WrittenArms<'_>,
    ) -> (Option<Rc<RefCell<CallArms>>>, ArmCapture) {
        let wanted = written.each.is_some()
            || written.done.is_some()
            || written.ok.is_some()
            || written.err.is_some();
        let in_scope = if wanted {
            self.inlined_params.clone()
        } else {
            Vec::new()
        };
        // Names held on the stack where the call is written, a block's `let`
        // or an enclosing arm's captures, are gone by the time the reply
        // lands, so the call holds on to their values too.
        let held: Vec<Symbol> = if wanted {
            self.lambda_params
                .iter()
                .filter(|n| !in_scope.iter().any(|(p, _)| p == *n))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let shadowed = self.lambda_params.len();
        self.lambda_params
            .extend(in_scope.iter().map(|(name, _)| name.clone()));
        let arms = if wanted {
            let lower = |interp: &mut Self, arm: &ResultArm| {
                interp
                    .lower_action(&arm.action, Some(arm.binding.clone()))
                    .ok()
            };
            let each = written.each.and_then(|arm| lower(self, arm));
            // `done` has no payload: no binding to install.
            let done = written
                .done
                .and_then(|arm| self.lower_action(&arm.action, None).ok());
            let ok = written.ok.and_then(|arm| lower(self, arm));
            let err = written.err.and_then(|arm| lower(self, arm));
            Some(Rc::new(RefCell::new(CallArms {
                each,
                done,
                ok,
                err,
            })))
        } else {
            None
        };
        self.lambda_params.truncate(shadowed);
        (arms, ArmCapture { in_scope, held })
    }

    /// Lowers `receiver.method(args)` when `receiver` is a controller handle,
    /// with optional result arms (RFC-0028 §4). Returns `None` when the
    /// receiver is not a controller, so the caller falls through to the
    /// ordinary member-call paths (collection methods, `anim.*`).
    ///
    /// `payload_name` is the payload of the action the call is written in
    /// (`drag_end(e) => rec.say(e.dx)`), so an argument reads it as any other
    /// expression in that action does. The arms bind their own payload and
    /// do not see it.
    pub(super) fn lower_controller_call(
        &mut self,
        callee: &Expr,
        args: &[Arg],
        payload_name: Option<&Symbol>,
        arms: WrittenArms<'_>,
        call_latest: bool,
        span: Span,
    ) -> Option<Lowered> {
        let Expr::Member { base, field, .. } = callee else {
            return None;
        };
        let Expr::Ident(receiver, _) = base.as_ref() else {
            return None;
        };
        let controller = self.controller_handle(receiver)?;

        // RFC-0028 §4: a call is legal only in action position. `action_depth`
        // is raised by `lower_action` and by a bare statement member, so
        // anything reached at depth zero, a `let`, a memo body, an attribute
        // value, is a projection, and a projection that could place a call
        // would place it again on every re-pull.
        if self.bridge.action_depth == 0 {
            self.errors.push(CompileError::EffectInPureContext {
                span,
                context: "a value position".to_string(),
            });
            return Some(Box::new(|_| Value::Unit));
        }

        let method = field.as_str().to_string();
        let known_is_stream = if let Some(dispatcher) = &self.bridge.dispatcher {
            dispatcher
                .registry()
                .get(controller)
                .map(|c| c.stream_methods().contains(&method.as_str()))
        } else {
            self.bridge
                .declared_streams
                .get(&controller.0)
                .map(|streams| streams.contains(&method.as_str()))
        };
        if let Some(is_stream) = known_is_stream {
            let wrote_each = arms.each.is_some() || arms.done.is_some();
            let wrote_ok = arms.ok.is_some();
            if wrote_each && !is_stream {
                self.errors.push(CompileError::NotAStream { span, method });
                return Some(Box::new(|_| Value::Unit));
            }
            if is_stream && wrote_ok {
                self.errors
                    .push(CompileError::StreamNeedsEach { span, method });
                return Some(Box::new(|_| Value::Unit));
            }
        }
        let descriptor = self
            .bridge
            .dispatcher
            .as_ref()
            .and_then(|d| d.registry().get(controller))
            .filter(|c| self.editions.strict(span, c.type_name()))
            .and_then(|c| c.descriptor());
        let contract = descriptor.and_then(|d| d.methods.iter().find(|m| m.name == method));
        let mut arg_computes: Vec<Lowered> = args
            .iter()
            .map(|a| self.lower_expr(&a.value, payload_name))
            .collect();

        let (arms, capture) = self.lower_result_arms(arms);

        let queue = Rc::clone(&self.bridge.queue);
        let diagnostics = Rc::clone(&self.bridge.diagnostics);
        let running_effect = Rc::clone(&self.bridge.running_effect);
        let item_guard = Rc::clone(&self.bridge.item_guard);
        let inst = self.cur_inst;
        let for_slot = self.anim_slot.row;
        Some(Box::new(move |ctx| {
            let mut host_args = Vec::with_capacity(arg_computes.len());
            let mut message = byard_core::bridge::Message::default();
            let mut checked = if descriptor.is_some() && contract.is_none() {
                Err(byard_core::cap::error(
                    "unknown_method",
                    &format!("unknown method `{method}`"),
                ))
            } else {
                Ok(contract)
            };
            for (index, compute) in arg_computes.iter_mut().enumerate() {
                let value = compute(ctx);
                if checked.is_err() {
                    continue;
                }
                if let Some(m) = contract {
                    match message.argument(m, index, &value) {
                        Ok(host) => host_args.push(host),
                        Err(error) => checked = Err(error),
                    }
                    continue;
                }
                let Some(host) = value_to_host(&value) else {
                    // A handle, a signal or a callback reached the boundary.
                    // The call is abandoned rather than truncated: sending
                    // `Unit` in its place would run the controller against
                    // arguments the author never wrote.
                    diagnostics
                        .borrow_mut()
                        .push(CompileError::NonDataControllerArg {
                            span,
                            method: method.clone(),
                        });
                    return Value::Unit;
                };
                host_args.push(host);
            }
            let captured = capture_arm_values(ctx, &capture);
            queue.borrow_mut().push(PendingCall {
                checked,
                controller,
                method: method.clone(),
                args: host_args,
                arms: arms.clone(),
                continuation: None,
                owner: running_effect.get(),
                inst,
                for_slot,
                call_latest,
                span,
                captured,
                guard: item_guard.borrow().as_ref().map(Arc::clone),
            });
            Value::Unit
        }))
    }

    /// Opens a continuation that delivers to a native view (RFC-0039).
    ///
    /// The generation is recorded with it, so a reply that arrives after the
    /// tree was lowered again finds a stale entry and is discarded rather than
    /// landing in whichever widget inherited the slot.
    pub(super) fn open_native_continuation(
        &mut self,
        slot: usize,
        key: byard_core::render::RequestKey,
    ) -> u64 {
        let id = self.bridge.open_bare();
        self.native_waiting.insert(
            id,
            super::NativeRequest {
                slot,
                generation: self.native_generation,
                key,
            },
        );
        id
    }

    /// Queues a native view's controller request (RFC-0039).
    pub(super) fn queue_native_call(
        &mut self,
        controller: ControllerId,
        method: &str,
        args: Vec<HostValue>,
        continuation: u64,
    ) {
        self.bridge.queue.borrow_mut().push(PendingCall {
            checked: Ok(None),
            controller,
            method: method.to_string(),
            args,
            arms: None,
            continuation: Some(continuation),
            owner: None,
            inst: 0,
            for_slot: 0,
            call_latest: false,
            span: Span::new(0, 0),
            captured: Vec::new(),
            guard: None,
        });
    }

    /// The registered controller named `name`, if the host provided one
    /// (RFC-0039).
    pub(super) fn controller_id_by_name(&self, name: &str) -> Option<ControllerId> {
        self.bridge.dispatcher.as_ref()?.registry().id_of(name)
    }

    /// Hands a reply to the native view that asked for it (RFC-0039), or
    /// reports that there was nobody left to hand it to.
    ///
    /// Returns whether a view took it, which is what tells the relay the frame
    /// is worth waking a waiting renderer for.
    fn deliver_native(&mut self, continuation_id: u64, payload: &HostValue) -> bool {
        let Some(request) = self.native_waiting.remove(&continuation_id) else {
            return false;
        };
        if request.generation != self.native_generation {
            // The view unmounted (a hot reload, a structural change) while its
            // answer was in flight. Dropped deliberately and quietly: this is
            // the expected end of a request, not a failure, and the slot may
            // now belong to a different widget entirely.
            return false;
        }
        let Some(entry) = self
            .native_views
            .get_mut(request.slot)
            .and_then(Option::as_mut)
        else {
            return false;
        };
        entry.view.on_result(request.key, payload);
        true
    }

    /// Schedules every call raised since the last drain (RFC-0028 §5 step 2).
    ///
    /// Called at the two `&mut self` points every frame passes through, so a
    /// call raised by an event handler, by a mount effect, or by another
    /// call's result arm all reach the pool inside the frame that raised them.
    pub(super) fn drain_calls(&mut self) {
        // Take the queue out first: a call's own arguments have already been
        // evaluated, so nothing here can push more, but taking it keeps the
        // `RefCell` un-borrowed across the spawn either way.
        let pending: Vec<PendingCall> = std::mem::take(&mut *self.bridge.queue.borrow_mut());
        for call in pending {
            if self.in_preview() || self.is_stood_in(call.controller) {
                self.place_stood_in(call);
                continue;
            }
            let Some(dispatcher) = self.bridge.dispatcher.clone() else {
                // Nothing to dispatch onto, so this is a check and not a run:
                // `byard check` renders every view to validate it, which runs
                // its `on mount` effects, and a checker that reported "this
                // call did not happen" would fail every correct data-backed
                // screen. The call is simply not placed.
                continue;
            };
            let controller = dispatcher.registry().get(call.controller);
            let is_stream = controller
                .as_ref()
                .is_some_and(|c| c.stream_methods().contains(&call.method.as_str()));
            let latest = controller
                .as_ref()
                .is_some_and(|c| c.latest_methods().contains(&call.method.as_str()));
            // A stream has no end to run to: one that its scope could not cancel
            // would go on for as long as the app does.
            let complete = !is_stream
                && controller
                    .as_ref()
                    .is_some_and(|c| c.completes_on_unmount(&call.method));
            let (wrote_each, wrote_ok) = call.arms.as_ref().map_or((false, false), |arms| {
                let arms = arms.borrow();
                (
                    arms.each.is_some() || arms.done.is_some(),
                    arms.ok.is_some(),
                )
            });
            // The arms and the method must agree (RFC-0070 §1). The runtime
            // knows the method's shape from the controller; a mismatch is
            // reported at the call rather than left as an arm that never runs.
            if wrote_each && !is_stream {
                self.errors.push(CompileError::NotAStream {
                    span: call.span,
                    method: call.method,
                });
                continue;
            }
            if is_stream && wrote_ok {
                self.errors.push(CompileError::StreamNeedsEach {
                    span: call.span,
                    method: call.method,
                });
                continue;
            }
            let latest_key = (call.inst, call.for_slot, call.span);
            if call.call_latest {
                if let Some(prev_id) = self.bridge.latest_calls.remove(&latest_key) {
                    // Dropping the previous continuation aborts its pool task
                    // without recording it as discarded: replacement is the
                    // point of `latest`.
                    self.bridge.continuations.remove(&prev_id);
                }
            }
            let origin = CallOrigin {
                owner: call.owner,
                inst: call.inst,
                for_slot: call.for_slot,
                span: call.span,
            };
            let continuation = match (call.continuation, call.arms) {
                // Already opened by whoever queued it (RFC-0039).
                (Some(id), _) => id,
                (None, Some(arms)) if is_stream => {
                    self.bridge.open_stream(arms, origin, call.captured, latest)
                }
                (None, Some(arms)) => self.bridge.open(arms, origin, false, call.captured),
                // A stream with no arms is still a subscription with a life:
                // it gets a continuation so unmounting can cancel it.
                (None, None) if is_stream => self.bridge.open_stream(
                    Rc::new(RefCell::new(CallArms::default())),
                    origin,
                    call.captured,
                    latest,
                ),
                // A fire-and-forget `latest` call also needs a continuation so
                // the next invocation can abort it.
                (None, None) if call.call_latest => self.bridge.open(
                    Rc::new(RefCell::new(CallArms::default())),
                    origin,
                    false,
                    call.captured,
                ),
                // Nothing to resume, and an error nobody handles all the same.
                (None, None) => self.bridge.open_armless(call.span),
            };
            if call.call_latest {
                self.bridge.latest_calls.insert(latest_key, continuation);
            }
            if let Some(guard) = call.guard {
                self.bridge.hold(continuation, guard);
            }
            // RFC-0077 §5: one branch while no tool watches calls.
            if self.inspect.state.calls.is_some() {
                self.inspect_log_dispatch(&super::inspect_state::DispatchedCall {
                    controller: call.controller,
                    method: &call.method,
                    args: &call.args,
                    continuation,
                    stream: is_stream,
                    inst: call.inst,
                    span: call.span,
                });
            }
            if let Ok(Some(m)) = &call.checked
                && let Some(slot) = self.bridge.continuations.get_mut(&continuation)
            {
                slot.answer = Some(m);
            }
            let handle = dispatcher.spawn_view(
                call.controller,
                call.method,
                call.args,
                continuation,
                is_stream,
                call.checked,
            );
            if complete || !self.bridge.continuations.contains_key(&continuation) {
                // Nothing tracks it (or the method asked not to be
                // cancelled), so a dropped handle would abort work that was
                // meant to run.
                handle.detach();
            } else if let Some(continuation) = self.bridge.continuations.get_mut(&continuation) {
                continuation.call = Some(handle);
            }
        }
        self.drain_platform_commands();
    }

    /// Places `call` in a preview (RFC-0077 §7) or on what stands in for its
    /// controller: its continuation is opened as the dispatcher would open it,
    /// and the preview or the stand-in answers it, or leaves it waiting. Cold:
    /// an app never runs a preview, and this keeps the dispatch loop it is
    /// called from small for the app.
    #[cold]
    #[inline(never)]
    fn place_stood_in(&mut self, call: PendingCall) {
        let origin = CallOrigin {
            owner: call.owner,
            inst: call.inst,
            for_slot: call.for_slot,
            span: call.span,
        };
        // Without a controller to ask, a call is a stream when its arms are a
        // stream's.
        let stream = call.arms.as_ref().is_some_and(|arms| {
            let arms = arms.borrow();
            arms.each.is_some() || arms.done.is_some()
        });
        let continuation = match (call.continuation, call.arms) {
            (Some(id), _) => id,
            (None, Some(arms)) if stream => {
                self.bridge.open_stream(arms, origin, call.captured, false)
            }
            (None, Some(arms)) => self.bridge.open(arms, origin, false, call.captured),
            (None, None) => 0,
        };
        if call.call_latest && continuation != 0 {
            let site = (call.inst, call.for_slot, call.span);
            if let Some(earlier) = self.bridge.latest_calls.insert(site, continuation) {
                self.bridge.continuations.remove(&earlier);
            }
        }
        self.answer_in_preview(
            call.controller,
            call.method,
            call.args,
            continuation,
            call.span,
        );
    }

    /// Delivers a URL or a file the system opened to the app (RFC-0073 §6).
    ///
    /// A URL goes through the deep-link routing every `NavStack` with
    /// `deep_link: true` already listens to, so a routed app needs no extra
    /// code; `on open(item)` is for apps that are not routed by URL. The item
    /// is `{ url: Str?, path: Str? }`, and only mounted handlers run.
    ///
    /// Returns whether anything took it, which is what a host logs when
    /// nothing did.
    pub fn apply_open(&mut self, url: Option<&str>, path: Option<&str>) -> bool {
        let mut took = url.is_some_and(|url| self.apply_deep_link(url));
        let payload = Value::Record(vec![
            (
                Symbol::intern("url"),
                url.map_or(Value::Unit, |url| Value::Str(url.to_string())),
            ),
            (
                Symbol::intern("path"),
                path.map_or(Value::Unit, |path| Value::Str(path.to_string())),
            ),
        ]);
        took |= self.deliver_to_effects(|kind| matches!(kind, EffectKind::Open), &payload);
        took
    }

    /// Delivers the `id` of a clicked system notification to the mounted
    /// `on notification_click(id)` handlers (RFC-0073 §5).
    ///
    /// Returns whether any handler took it.
    pub fn apply_notification_click(&mut self, id: &str) -> bool {
        self.deliver_to_effects(
            |kind| matches!(kind, EffectKind::NotificationClick),
            &Value::Str(id.to_string()),
        )
    }

    /// Runs every mounted effect of `wanted` with `payload` bound, and
    /// schedules what they called. Returns whether any ran.
    fn deliver_to_effects(
        &mut self,
        wanted: impl Fn(&EffectKind) -> bool,
        payload: &Value,
    ) -> bool {
        let mut took = false;
        for index in 0..self.bridge.effects.len() {
            let slot = &self.bridge.effects[index];
            if !slot.mounted || !wanted(&slot.kind) {
                continue;
            }
            let action = Rc::clone(&slot.action);
            self.bridge.running_effect.set(Some(index));
            if let Some(run) = action.borrow_mut().ok.as_mut() {
                run(&mut self.ctx, Some(payload));
            }
            self.bridge.running_effect.set(None);
            took = true;
        }
        self.drain_calls();
        took
    }

    /// Applies everything the pool completed since the last tick (RFC-0028 §5
    /// step 4). Returns whether any of it ran an arm, which is what tells the
    /// relay whether the frame is worth waking a `Wait`-mode renderer for.
    ///
    /// A batch is applied whole before anything re-evaluates: a thousand
    /// stream items arriving together run a thousand `each` arms and then one
    /// pull, one frame (RFC-0070 §1 "Batching").
    #[must_use]
    pub fn apply_io_results(&mut self, results: Vec<IoResult>) -> bool {
        // A `latest` stream keeps one item per subscription in this batch:
        // the newest. The others are dropped here, which also releases their
        // queue slots.
        let newest: HashMap<u64, usize> = results
            .iter()
            .enumerate()
            .filter_map(|(index, result)| {
                let item = result.downcast_ref::<StreamItem>()?;
                let continuation = self.bridge.continuations.get(&item.continuation_id)?;
                continuation.latest.then_some((item.continuation_id, index))
            })
            .collect();
        let mut applied = false;
        for (index, result) in results.into_iter().enumerate() {
            let result = match result.downcast::<ControllerReply>() {
                Ok(reply) => {
                    if self.inspect.state.calls.is_some() {
                        let phase = match &reply.result {
                            Ok(value) => CallPhase::Done(Shown::from_host(value)),
                            Err(error) => CallPhase::Failed(Shown::from_host(error)),
                        };
                        self.inspect_log_answer(reply.continuation_id, phase, true, None);
                    }
                    applied |= self.resume(reply.continuation_id, reply.result);
                    continue;
                }
                Err(other) => other,
            };
            // RFC-0077 §5: what the dispatcher sends in place of a reply
            // while a tool logs calls, with when the pool ran the call.
            let result = match result.downcast::<TimedReply>() {
                Ok(timed) => {
                    let TimedReply { reply, pool } = *timed;
                    if self.inspect.state.calls.is_some() {
                        let phase = match &reply.result {
                            Ok(value) => CallPhase::Done(Shown::from_host(value)),
                            Err(error) => CallPhase::Failed(Shown::from_host(error)),
                        };
                        self.inspect_log_answer(reply.continuation_id, phase, true, Some(pool));
                    }
                    applied |= self.resume(reply.continuation_id, reply.result);
                    continue;
                }
                Err(other) => other,
            };
            let result = match result.downcast::<StreamItem>() {
                Ok(item) => {
                    if newest
                        .get(&item.continuation_id)
                        .is_some_and(|&last| last != index)
                    {
                        continue;
                    }
                    if self.inspect.state.calls.is_some() {
                        let phase = CallPhase::Item(Shown::from_host(&item.item));
                        self.inspect_log_answer(item.continuation_id, phase, false, None);
                    }
                    applied |= self.stream_item(*item);
                    continue;
                }
                Err(other) => other,
            };
            let result = match result.downcast::<StreamEnd>() {
                Ok(end) => {
                    if self.inspect.state.calls.is_some() {
                        self.inspect_log_answer(
                            end.continuation_id,
                            CallPhase::Done(Shown::Unit),
                            true,
                            None,
                        );
                    }
                    applied |= self.stream_end(*end);
                    continue;
                }
                Err(other) => other,
            };
            let result = match result.downcast::<StreamError>() {
                Ok(error) => {
                    if self.inspect.state.calls.is_some() {
                        let phase = CallPhase::Failed(Shown::from_host(&error.error));
                        self.inspect_log_answer(error.continuation_id, phase, true, None);
                    }
                    applied |= self.stream_error(*error);
                    continue;
                }
                Err(other) => other,
            };
            // RFC-0029 §5: a timer tick is a zero-argument reply, delivered
            // through this same path so there is exactly one place where async
            // work becomes a `var` write.
            if let Ok(tick) = result.downcast::<TimerTick>() {
                applied |= self.fire_timer(tick.continuation_id);
            }
        }
        // A result arm may itself have called a controller, or raised a
        // command; both are drained here, commands first so a controller call
        // one of their arms makes reaches the pool in this same pass.
        self.drain_commands();
        self.drain_calls();
        applied
    }

    /// Runs the `each` arm of a stream item.
    ///
    /// By value though not every field is read: the queue permit the message
    /// carries is released by dropping it, which is the whole point of the
    /// message owning it.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the message owns the queue permit, released when it is dropped"
    )]
    pub(super) fn stream_item(&mut self, item: StreamItem) -> bool {
        let Some(continuation) = self.bridge.continuations.get(&item.continuation_id) else {
            // The subscription ended between the item being queued and this
            // drain. Silent, like a timer tick that lands late.
            return false;
        };
        let arms = Rc::clone(&continuation.arms);
        let captured = continuation.captured.clone();
        let span = continuation.span;
        let mut arms = arms.borrow_mut();
        let Some(arm) = arms.each.as_mut() else {
            return false;
        };
        let value = crate::interp::bridge::answer_value(item.item, continuation.answer, true);
        let strict = continuation.answer.is_some();
        self.bridge.item_guard.replace(item.guard);
        let failure = self.run_arm(arm, &captured, Some(&value));
        self.bridge.item_guard.take();
        if let Some((path, why)) = failure {
            drop(arms);
            if strict {
                let message = if path.is_empty() {
                    why
                } else {
                    format!("`{path}` {why}")
                };
                return self.stream_error(StreamError {
                    continuation_id: item.continuation_id,
                    error: HostValue::Record(vec![
                        ("kind".into(), HostValue::Str("shape".into())),
                        ("message".into(), HostValue::Str(message)),
                        ("path".into(), HostValue::Str(path)),
                    ]),
                });
            }
            self.report_shape_failure(span, &path, &why);
        }
        true
    }

    /// Runs the `done` arm of a stream that ended, and forgets the
    /// subscription.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "an io-result message is consumed, not inspected in place"
    )]
    fn stream_end(&mut self, end: StreamEnd) -> bool {
        let Some(continuation) = self.bridge.continuations.remove(&end.continuation_id) else {
            return false;
        };
        let Continuation { arms, captured, .. } = continuation;
        let mut arms = arms.borrow_mut();
        let Some(arm) = arms.done.as_mut() else {
            return false;
        };
        self.run_arm(arm, &captured, None);
        true
    }

    /// Runs the `err` arm of a stream that failed, and forgets the
    /// subscription. A failure nobody handled is reported, as a call's is.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "an io-result message is consumed, not inspected in place"
    )]
    fn stream_error(&mut self, error: StreamError) -> bool {
        let Some(continuation) = self.bridge.continuations.remove(&error.continuation_id) else {
            return false;
        };
        let Continuation {
            arms,
            captured,
            span,
            ..
        } = continuation;
        let value = crate::interp::bridge::answer_value(error.error, continuation.answer, false);
        let mut arms = arms.borrow_mut();
        let Some(arm) = arms.err.as_mut() else {
            drop(arms);
            self.report_unhandled_error(&value, span);
            return false;
        };
        if let Some((path, why)) = self.run_arm(arm, &captured, Some(&value)) {
            drop(arms);
            self.report_shape_failure(span, &path, &why);
        }
        true
    }

    /// Installs an arm's captured values, runs it with `payload`, and returns
    /// the shape failure it raised, if a `value as Type` did not fit.
    fn run_arm(
        &mut self,
        arm: &mut Action,
        captured: &[(Symbol, Value)],
        payload: Option<&Value>,
    ) -> Option<(String, String)> {
        let base = super::LAMBDA_ARGS.with(|args| {
            let mut args = args.borrow_mut();
            let base = args.len();
            args.extend(captured.iter().cloned());
            base
        });
        super::IN_ARM.with(|n| n.set(n.get() + 1));
        super::SHAPE_FAILURE.with(|f| *f.borrow_mut() = None);
        arm(&mut self.ctx, payload);
        super::IN_ARM.with(|n| n.set(n.get().saturating_sub(1)));
        let failure = super::SHAPE_FAILURE.with(|f| f.borrow_mut().take());
        super::LAMBDA_ARGS.with(|args| args.borrow_mut().truncate(base));
        failure
    }

    /// Reports a shape failure at `span`, the same message `resume` gives an
    /// `err` arm.
    fn report_shape_failure(&mut self, span: Span, path: &str, why: &str) {
        let message = if path.is_empty() {
            why.to_string()
        } else {
            format!("`{path}` {why}")
        };
        self.errors
            .push(CompileError::ControllerCallFailed { span, message });
    }

    /// Runs the arm `continuation_id` names, binding `result`'s payload.
    pub(super) fn resume(
        &mut self,
        continuation_id: u64,
        result: Result<HostValue, HostValue>,
    ) -> bool {
        // A call with no arms: there is nothing to run, and an error is one
        // nobody handled, as when only an `ok` arm was written. Except that
        // what it was about is `gone`: a notification dismissed as it expires
        // is what the view wanted, and it has said it does not care (RFC-0083
        // §4).
        if let Some(Armless { span, .. }) = self.bridge.armless.remove(&continuation_id) {
            if let Err(error) = result
                && !is_gone(&error)
            {
                self.report_unhandled_error(&host_to_value(&error), span);
            }
            return false;
        }
        // RFC-0039: a native view's request. Both outcomes reach the view; a
        // widget that asked for a tile wants to know that the tile failed as
        // much as it wants the tile, and it has no `err` arm to write.
        if self.native_waiting.contains_key(&continuation_id) {
            let (Ok(payload) | Err(payload)) = result;
            return self.deliver_native(continuation_id, &payload);
        }
        let Some(continuation) = self.bridge.continuations.remove(&continuation_id) else {
            // Its view unmounted, or a hot reload replaced the program.
            // Never applied to a stale `var`; reported so the
            // developer does not read the silence as "no answer came back",
            // and reported **at the call that was dropped**, which is the only
            // place the message is actionable.
            if let Some(span) = self.bridge.discarded.remove(&continuation_id) {
                self.errors
                    .push(CompileError::DiscardedControllerReply { span });
            }
            return false;
        };
        let span = continuation.span;
        let captured = continuation.captured;
        let (payload, is_ok) = match result {
            Ok(value) => (value, true),
            Err(value) => (value, false),
        };
        let value = crate::interp::bridge::answer_value(payload, continuation.answer, is_ok);
        let mut arms = continuation.arms.borrow_mut();
        let arm = if is_ok {
            arms.ok.as_mut()
        } else {
            arms.err.as_mut()
        };
        let Some(arm) = arm else {
            // The other arm was written but not this one. A success nobody
            // asked about is fine; an *error* nobody asked about is a silent
            // failure, so it is surfaced, here as for a call with no arms.
            drop(arms);
            if !is_ok {
                self.report_unhandled_error(&value, span);
            }
            return false;
        };
        self.bridge.item_guard.replace(continuation.guard);
        let failure = self.run_arm(arm, &captured, Some(&value));
        // A `value as Type` in the arm met a reply of another shape: that is
        // an error of the call, told to its `err` arm as one of kind `shape`.
        if let (true, Some((path, why))) = (is_ok, failure) {
            let message = if path.is_empty() {
                why
            } else {
                format!("`{path}` {why}")
            };
            if let Some(err) = arms.err.as_mut() {
                let record = Value::Record(vec![
                    (Symbol::intern("kind"), Value::Str("shape".to_string())),
                    (Symbol::intern("message"), Value::Str(message)),
                    (Symbol::intern("path"), Value::Str(path)),
                ]);
                let _ = self.run_arm(err, &captured, Some(&record));
            } else {
                drop(arms);
                self.errors
                    .push(CompileError::ControllerCallFailed { span, message });
            }
        }
        self.bridge.item_guard.take();
        true
    }

    /// Surfaces a controller error whose call site wrote no `err` arm.
    fn report_unhandled_error(&mut self, value: &Value, span: Span) {
        let message = match value {
            Value::Record(fields) => fields
                .iter()
                .find(|(k, _)| k.as_str() == "message")
                .and_then(|(_, v)| match v {
                    Value::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "the controller call failed".to_string()),
            Value::Str(s) => s.clone(),
            _ => "the controller call failed".to_string(),
        };
        self.errors
            .push(CompileError::ControllerCallFailed { span, message });
    }

    /// Runs a timer's action (RFC-0029 §5). Wired in a later slice; the
    /// delivery path is shared with [`resume`](Self::resume) so the two can
    /// never drift.
    fn fire_timer(&mut self, continuation_id: u64) -> bool {
        let Some(continuation) = self.bridge.continuations.get(&continuation_id) else {
            // Its scope unmounted between the tick being queued and this drain.
            // Silently dropped rather than reported: unlike a controller reply,
            // a timer tick that lands one frame late is an ordinary race, not a
            // sign that something went wrong.
            return false;
        };
        let arms = Rc::clone(&continuation.arms);
        // An `after` fires once. Removing the continuation here, rather than
        // relying on the task having ended, means a duplicate delivery can
        // never run a one-shot action twice.
        if !continuation.repeating {
            self.bridge.continuations.remove(&continuation_id);
        }
        let mut arms = arms.borrow_mut();
        let Some(arm) = arms.ok.as_mut() else {
            return false;
        };
        arm(&mut self.ctx, None);
        true
    }

    // ── structural effects (RFC-0028 §4b) ────────────────────────────────

    /// Registers a lowered lifecycle effect and returns its slot index.
    pub(super) fn register_effect(&mut self, kind: EffectKind, action: Action) -> usize {
        let index = self.bridge.effects.len();
        self.bridge.effects.push(EffectSlot {
            kind,
            action: Rc::new(RefCell::new(CallArms {
                each: None,
                done: None,
                ok: Some(action),
                err: None,
            })),
            // Not `frame_seq`: an effect lowered mid-reconcile must still be
            // *visited* to count as mounted, so the sweep sees one consistent
            // rule rather than a lowering-order exception.
            seen: 0,
            mounted: false,
            mount_order: 0,
            timer: None,
            continuation: None,
            last: Vec::new(),
        });
        index
    }

    /// Lets go of the closure and watched memos of an effect whose node is gone
    /// (its screen was popped). The slot stays, so the indices of the others do
    /// not move, but it is inert: nothing visits it, so it never mounts again.
    ///
    /// Left alone if it is still mounted, which only happens when the walk
    /// reached it after all; its unmount edge has to run first.
    pub(super) fn release_effect(&mut self, index: usize) {
        let Some(mounted) = self.bridge.effects.get(index).map(|s| s.mounted) else {
            return;
        };
        if mounted {
            return;
        }
        self.shortcut_unmounted(index);
        let Some(slot) = self.bridge.effects.get_mut(index) else {
            return;
        };
        slot.kind = EffectKind::Mount;
        slot.action = Rc::new(RefCell::new(CallArms {
            each: None,
            done: None,
            ok: None,
            err: None,
        }));
        slot.last = Vec::new();
    }

    /// Records that effect `index` was reached by this frame's structural
    /// walk, i.e. its scope is mounted.
    pub(super) fn mark_effect_seen(&mut self, index: usize) {
        let frame = self.frame_seq;
        if let Some(slot) = self.bridge.effects.get_mut(index) {
            slot.seen = frame;
        }
    }

    /// Runs the mount and unmount edges this frame's walk revealed, then
    /// schedules anything they called (RFC-0028 §4b).
    ///
    /// Unmounts run before mounts: a `when` flip is one scope leaving and
    /// another arriving, and the leaving one's teardown has to happen before
    /// the arriving one's setup, or a screen that releases a resource on
    /// unmount would release the one its replacement had just acquired.
    pub(super) fn settle_effects(&mut self) -> bool {
        let frame = self.frame_seq;
        let mut unmounted = Vec::new();
        let mut mounted = Vec::new();
        for (index, slot) in self.bridge.effects.iter_mut().enumerate() {
            let live = slot.seen == frame;
            if slot.mounted && !live {
                slot.mounted = false;
                unmounted.push(index);
            } else if !slot.mounted && live {
                slot.mounted = true;
                self.bridge.next_mount_order += 1;
                slot.mount_order = self.bridge.next_mount_order;
                mounted.push(index);
            }
        }
        let fired_unmount = !unmounted.is_empty();
        for index in unmounted {
            // A scope that is gone cannot be resumed into, so anything it had
            // in flight is dropped now rather than applied to its corpse
            // (nothing survives the scope that started it).
            self.bridge
                .continuations
                .retain(|_, c| c.owner != Some(index));
            self.disarm_timer(index);
            self.shortcut_unmounted(index);
            if let Some(slot) = self.bridge.effects.get_mut(index) {
                slot.last.clear();
            }
            self.run_effect(index, &EffectKind::Unmount);
        }
        let fired = !mounted.is_empty();
        for index in mounted {
            self.arm_timer(index);
            self.shortcut_mounted(index);
            self.run_effect(index, &EffectKind::Mount);
        }
        let fired_change = self.settle_changes();
        self.drain_calls();
        fired || fired_unmount || fired_change
    }

    /// Runs every mounted `on change` whose watched values moved.
    ///
    /// After the mount edges, so a value an `on mount` wrote is part of what
    /// the scope starts from rather than a change to it.
    fn settle_changes(&mut self) -> bool {
        let mut fired = false;
        for index in 0..self.bridge.effects.len() {
            let slot = &self.bridge.effects[index];
            let EffectKind::Change { watched } = &slot.kind else {
                continue;
            };
            if !slot.mounted {
                continue;
            }
            let starting = slot.last.is_empty();
            if !starting && !watched.iter().any(|&memo| self.ctx.is_dirty(memo)) {
                continue;
            }
            let watched = watched.clone();
            let now: Vec<Value> = watched
                .iter()
                .map(|&memo| self.ctx.read_memo(memo))
                .collect();
            let slot = &mut self.bridge.effects[index];
            let moved = !starting && slot.last != now;
            slot.last = now;
            if !moved {
                continue;
            }
            fired = true;
            let action = Rc::clone(&slot.action);
            self.bridge.running_effect.set(Some(index));
            if let Some(run) = action.borrow_mut().ok.as_mut() {
                run(&mut self.ctx, None);
            }
            self.bridge.running_effect.set(None);
        }
        fired
    }

    /// Arms effect `index`'s timer, if it is one (RFC-0029 §5).
    ///
    /// The action is registered as a continuation first, so a tick is resumed
    /// through exactly the same path a controller reply is: one delivery
    /// mechanism, one consistency boundary, one waker amendment. A timer tick
    /// really is a zero-argument reply, and giving it a second path would mean
    /// a second set of ordering and leak rules to keep in step with the first.
    fn arm_timer(&mut self, index: usize) {
        let Some(slot) = self.bridge.effects.get(index) else {
            return;
        };
        let EffectKind::Timer { every, dur } = slot.kind else {
            return;
        };
        // The delay is read when the scope mounts. A number of milliseconds,
        // or nothing worth arming.
        let dur_ms = match self.ctx.read_memo(dur) {
            Value::Int(n) => u64::try_from(n).unwrap_or(0),
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Value::Float(f) if f >= 0.0 => f as u64,
            _ => 0,
        };
        let arms = Rc::clone(&slot.action);
        if self.bridge.virtual_timers.is_some() {
            if dur_ms == 0 {
                return;
            }
            let continuation =
                self.bridge
                    .open(arms, CallOrigin::detached(Some(index)), every, Vec::new());
            let first = u64::from(self.now_ms) + dur_ms;
            if let Some(timers) = self.bridge.virtual_timers.as_mut() {
                timers.push(VirtualTimer {
                    continuation,
                    due_ms: first,
                    period_ms: dur_ms,
                    every,
                });
            }
            if let Some(slot) = self.bridge.effects.get_mut(index) {
                slot.continuation = Some(continuation);
            }
            return;
        }
        let Some(dispatcher) = self.bridge.dispatcher.clone() else {
            // A check, not a run (see `drain_calls`): there is no runtime to
            // arm against and nothing is waiting for a tick.
            return;
        };
        let continuation =
            self.bridge
                .open(arms, CallOrigin::detached(Some(index)), every, Vec::new());
        let Some(handle) = dispatcher.spawn_timer(every, dur_ms, continuation) else {
            // The driver refused it (a zero interval). Nothing will ever
            // resume this continuation, so it is withdrawn rather than left
            // sitting in the table for as long as the scope stays mounted,
            // where it would be a small leak and would quietly inflate
            // `outstanding_continuations`, which is the number the tests read.
            self.bridge.continuations.remove(&continuation);
            return;
        };
        if let Some(slot) = self.bridge.effects.get_mut(index) {
            slot.continuation = Some(continuation);
            slot.timer = Some(handle);
        }
    }

    /// Arms a repeating timer that runs `tick` every `period_ms` and belongs to
    /// the engine rather than to a view (RFC-0041 §6: the caret's blink).
    ///
    /// It travels the path a written `every` does: a continuation, a Tokio
    /// task, a [`TimerTick`] on the reply channel, and one wake of the logic
    /// thread per tick, which is the whole cost of it. `None` where there is
    /// no dispatcher (`byard check`, a headless shot, a test that wired none):
    /// the caller then has no animation to run, which is what those want.
    pub(super) fn arm_engine_timer(&mut self, period_ms: u64, tick: Action) -> Option<EngineTimer> {
        let dispatcher = self.bridge.dispatcher.clone()?;
        let arms = Rc::new(RefCell::new(CallArms {
            each: None,
            done: None,
            ok: Some(tick),
            err: None,
        }));
        let continuation = self
            .bridge
            .open(arms, CallOrigin::detached(None), true, Vec::new());
        let Some(handle) = dispatcher.spawn_timer(true, period_ms, continuation) else {
            self.bridge.continuations.remove(&continuation);
            return None;
        };
        self.bridge.engine_timers += 1;
        Some(EngineTimer {
            _handle: handle,
            continuation,
        })
    }

    /// Cancels a timer from [`arm_engine_timer`](Self::arm_engine_timer): the
    /// task is aborted by dropping its handle, and a tick already queued
    /// finds no continuation and is dropped.
    pub(super) fn cancel_engine_timer(&mut self, timer: EngineTimer) {
        let continuation = timer.continuation;
        // Dropping the handle is what aborts the task.
        drop(timer);
        if self.bridge.continuations.remove(&continuation).is_some() {
            self.bridge.engine_timers = self.bridge.engine_timers.saturating_sub(1);
        }
    }

    /// Makes the timers a view writes (`after`, `every`) follow the app clock:
    /// they fire as the host
    /// moves the clock with `set_now_ms`, instead of in real time. For a
    /// headless run, where a frame is a fixed step and a wait is a count of them.
    pub fn use_virtual_timers(&mut self) {
        self.bridge.virtual_timers.get_or_insert_with(Vec::new);
    }

    /// Whether a timer on the app clock is still waiting to fire.
    #[must_use]
    pub fn has_pending_virtual_timers(&self) -> bool {
        self.next_due_ms().is_some()
            || self.bridge.virtual_timers.as_ref().is_some_and(|t| {
                t.iter()
                    .any(|t| self.bridge.continuations.contains_key(&t.continuation))
            })
    }

    /// When the next timer on the app clock is due, in ms of app time, or
    /// `None` when none is waiting. A headless runner that skips idle frames
    /// stops there, so the timer fires on the frame it is due.
    #[must_use]
    pub fn next_virtual_timer_ms(&self) -> Option<u64> {
        let timer = self.bridge.virtual_timers.as_ref().and_then(|t| {
            t.iter()
                .filter(|t| self.bridge.continuations.contains_key(&t.continuation))
                .map(|t| t.due_ms)
                .min()
        });
        // A preview's reply follows the app clock too (RFC-0077 §7).
        match (timer, self.next_due_ms()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Fires the timers on the app clock that are due at `now_ms`.
    pub(super) fn fire_due_timers(&mut self, now_ms: u64) {
        let Some(timers) = self.bridge.virtual_timers.as_mut() else {
            return;
        };
        // A scope that unmounted took its continuation with it.
        timers.retain(|t| self.bridge.continuations.contains_key(&t.continuation));
        let mut due = Vec::new();
        for t in timers.iter_mut() {
            // A frame is 16 ms, so a period shorter than that fires once a frame.
            if t.due_ms <= now_ms {
                due.push(t.continuation);
                if t.every {
                    t.due_ms = now_ms + t.period_ms;
                }
            }
        }
        timers.retain(|t| t.every || t.due_ms > now_ms);
        for id in due {
            self.fire_timer(id);
        }
    }

    /// Cancels effect `index`'s timer and forgets its continuation.
    fn disarm_timer(&mut self, index: usize) {
        if let Some(slot) = self.bridge.effects.get_mut(index) {
            // Dropping the handle aborts the Tokio task.
            slot.timer = None;
            slot.continuation = None;
        }
    }

    /// Runs effect `index` if it fires on `edge`.
    fn run_effect(&mut self, index: usize, edge: &EffectKind) {
        let Some(slot) = self.bridge.effects.get(index) else {
            return;
        };
        // A timer has no mount/unmount action of its own: arming and
        // cancelling *is* its lifecycle, and `arm_timer`/`disarm_timer` own it.
        if !matches!(
            (&slot.kind, edge),
            (EffectKind::Mount, EffectKind::Mount) | (EffectKind::Unmount, EffectKind::Unmount)
        ) {
            return;
        }
        let action = Rc::clone(&slot.action);
        // Attributed while an `on mount` runs, so a call it places is owned
        // by it and dies with it. `on unmount` is NOT attributed to the
        // unmounting scope (RFC-0070 Q3), so a save on unmount completes.
        if matches!(edge, EffectKind::Mount) {
            self.bridge.running_effect.set(Some(index));
        }
        let mut arms = action.borrow_mut();
        if let Some(run) = arms.ok.as_mut() {
            run(&mut self.ctx, None);
        }
        drop(arms);
        self.bridge.running_effect.set(None);
    }

    /// Runs every mounted `on memory_pressure(level)` effect in mount order
    /// (RFC-0072 §4).
    pub(super) fn run_memory_pressure_effects(&mut self, level: byard_core::MemoryPressure) {
        let mut mounted: Vec<(u64, usize)> = self
            .bridge
            .effects
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                (slot.mounted && matches!(slot.kind, EffectKind::MemoryPressure))
                    .then_some((slot.mount_order, index))
            })
            .collect();
        mounted.sort_unstable_by_key(|&(order, _)| order);
        let payload = Value::Str(level.as_str().to_string());
        for (_, index) in mounted {
            let Some(slot) = self.bridge.effects.get(index) else {
                continue;
            };
            let action = Rc::clone(&slot.action);
            self.bridge.running_effect.set(Some(index));
            if let Some(run) = action.borrow_mut().ok.as_mut() {
                run(&mut self.ctx, Some(&payload));
            }
            self.bridge.running_effect.set(None);
        }
    }

    /// Moves diagnostics raised inside lowered closures onto the error list.
    pub(super) fn drain_closure_diagnostics(&mut self) {
        let raised: Vec<CompileError> = std::mem::take(&mut *self.bridge.diagnostics.borrow_mut());
        self.errors.extend(raised);
    }

    /// Drops every outstanding continuation and forgets every effect's mount
    /// state, so a reloaded program starts its lifecycles over (RFC-0028 §5,
    /// "a view unmount drops pending continuations").
    pub(super) fn reset_bridge_state(&mut self) {
        self.remember_discarded(|_| true);
        self.bridge.latest_calls.clear();
        self.bridge.effects.clear();
        // Every shortcut entry names an effect that is about to be gone.
        self.shortcuts = None;
        self.bridge.queue.borrow_mut().clear();
        // The caret's blink is a continuation too, and the one just dropped:
        // the next frame that draws a focused field starts it again.
        self.blink = None;
        self.bridge.engine_timers = 0;
        self.caret_off.set(false);
    }

    /// Cancels every continuation placed inside `range` of instance `owner`
    /// (or any view instance it called from within `range`), used when a
    /// `when` branch or `nav` route unmounts (RFC-0070 §2).
    pub(super) fn cancel_in_range(&mut self, range: Span, owner: u32) {
        if range.end <= range.start {
            return;
        }
        let inside = |span: Span| span.start >= range.start && span.end <= range.end;
        let instances = &self.instances;
        self.bridge.continuations.retain(|_, c| {
            if c.repeating || c.span.end <= c.span.start {
                return true;
            }
            let (mut at, mut call) = (c.inst, None);
            while at != owner {
                if at == 0 {
                    return true;
                }
                let (parent, span) = instances.call(at);
                (at, call) = (parent, Some(span));
            }
            !inside(call.unwrap_or(c.span))
        });
    }

    /// Cancels every continuation placed inside any of the `for` row slots in
    /// `dead` (RFC-0070 §2).
    pub(super) fn cancel_for_slots(&mut self, dead: &std::collections::HashSet<u32>) {
        if dead.is_empty() {
            return;
        }
        self.bridge
            .continuations
            .retain(|_, c| c.for_slot == 0 || !dead.contains(&c.for_slot));
    }

    /// Drops every continuation matching `doomed`, keeping its call site so a
    /// reply that arrives afterwards can be reported where it was written.
    fn remember_discarded(&mut self, doomed: impl Fn(&Continuation) -> bool) {
        let ids: Vec<u64> = self
            .bridge
            .continuations
            .iter()
            .filter(|(_, c)| doomed(c))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(continuation) = self.bridge.continuations.remove(&id) {
                // A repeating continuation is a timer's, and a stream's is a
                // subscription: their tasks are aborted alongside them, so a
                // tick or item that still lands is an ordinary race rather
                // than an answer nobody will hear, and reporting it would put
                // a diagnostic on every screen that closes.
                if !continuation.repeating && !continuation.stream {
                    self.bridge.discarded.insert(id, continuation.span);
                }
            }
        }
    }

    /// How many controller replies are still outstanding. Test-facing: the
    /// direct witness that a continuation is one-shot and that an unmount
    /// takes its scope's calls with it.
    #[must_use]
    pub fn outstanding_continuations(&self) -> usize {
        self.bridge
            .continuations
            .len()
            .saturating_sub(self.bridge.engine_timers)
    }

    /// How many calls with one reply are waiting for it: those of
    /// [`outstanding_continuations`](Self::outstanding_continuations) that are
    /// no stream, which stays open for as long as what asked for it is on
    /// screen. Test-facing: what a harness waits for.
    #[must_use]
    pub fn outstanding_replies(&self) -> usize {
        let calls = self.bridge.continuations.values();
        calls
            .filter(|c| !c.repeating && c.arms.borrow().each.is_none())
            .count()
    }

    /// How many requests native views have made that are not yet answered
    /// (RFC-0039). Test-facing, like its sibling above: what a harness waits
    /// on to know a view has everything it asked for.
    #[must_use]
    pub fn outstanding_native_requests(&self) -> usize {
        self.native_waiting.len()
    }

    /// How many structural effects are currently mounted. Test-facing, the
    /// witness for the `on mount`/`on unmount` edges.
    #[must_use]
    pub fn mounted_effects(&self) -> usize {
        self.bridge.effects.iter().filter(|e| e.mounted).count()
    }
}

/// Whether a call ended because what it was about is no longer there.
fn is_gone(error: &HostValue) -> bool {
    matches!(error.field("kind"), Some(HostValue::Str(kind)) if kind == "gone")
}
