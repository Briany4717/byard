//! # Relay
//!
//! Thread management and the double-buffered frame swap (RFC-0001 §5.1, §5.2).
//!
//! [`Relay`] is the single point of contact between the **logic thread**
//! (Evaluator + Atlas, produces frames) and the **render thread** (Encoder,
//! consumes frames). It owns three things:
//!
//! - a lock-free publish/subscribe slot for the latest [`RenderFrame`],
//! - a bounded recycle pool so steady-state operation reuses `RenderFrame`
//!   heap allocations instead of reallocating every frame, and
//! - the Tokio runtime backing the async I/O pool (file loads, network,
//!   timers, anything that must not block either the logic or render
//!   thread), plus the two `tokio::sync::mpsc` channels that pool uses to
//!   hand completed results back (RFC-0001 §5.1, row 3).
//!
//! ## Why there are two result channels, not one
//!
//! The pool serves two different consumers, and they run on different
//! threads. A controller reply has to reach the **logic** thread, which is
//! the only place a `Signal` may be written; a decoded image has to
//! reach the **render** thread, which is the only place a texture may be
//! uploaded. A single channel would mean each thread receiving the other's
//! traffic and having to put it back, which RFC-0028 §7 rejects on the
//! grounds that re-queueing invites livelock and ordering surprises between
//! two consumers. So the channel is split by destination: `io_result_*` is
//! drained by the logic thread, `decode_result_*` by the render thread, and
//! neither ever sees a message addressed to the other.
//!
//! ## Why each channel still carries `Box<dyn Any + Send>`
//!
//! Splitting by *thread* is not the same as naming a concrete payload type.
//! `byard-core` cannot name `ControllerReply`'s continuation semantics, or a
//! future capability's reply shape, without pinning `Relay` to one consumer's
//! vocabulary. Type erasure at the channel keeps `Relay` concrete for every
//! caller while still giving each consumer a working, tested delivery
//! mechanism: a sender sends `Box::new(value) as Box<dyn Any + Send>` and the
//! receiving thread downcasts on receipt.
//!
//! ## Why `arc-swap`, not hand-rolled `unsafe`
//!
//! An earlier draft of this module used a raw `AtomicPtr<RenderFrame>` with
//! manual `Box::into_raw`/`Box::from_raw`. `CONTRIBUTING.md`'s bar for new
//! `unsafe` is: *"could this be done in safe code without significant cost
//! or correctness loss?"* Here the answer is yes, [`arc_swap::ArcSwapOption`]
//! is a published, audited, lock-free swap primitive with the same
//! single-instruction-exchange performance characteristics, so introducing
//! a new `#![allow(unsafe_code)]` module would have bought nothing. The
//! issue's own task list asks for `Arc<RenderFrame>` specifically, which is
//! exactly what `ArcSwapOption<RenderFrame>` stores.
//!
//! ## Why `Relay` does not own its logic thread's `JoinHandle`
//!
//! The logic thread closure must hold a strong `Arc<Relay>` to call back
//! into `acquire_recycled`/`publish`/`is_shutdown`. If `Relay` also stored
//! its own `JoinHandle` for that same thread, dropping the *last* external
//! `Arc<Relay>` would never actually run `Relay`'s drop glue, the thread's
//! own clone keeps the refcount above zero, so a join-on-drop inside
//! `Relay` itself would either never fire or, worse, fire from inside the
//! thread it's trying to join (a deadlock). [`Relay::spawn_logic_thread`]
//! therefore returns the [`JoinHandle`] to the caller, exactly as
//! `std::thread::spawn` does. The owner of that handle (today: a test;
//! eventually: [`crate::engine::Engine`]) is responsible for calling
//! [`Relay::request_shutdown`] and then joining before dropping its own
//! `Arc<Relay>`. This mirrors the issue's literal acceptance criterion
//! ("dropping the engine joins all threads cleanly") at the layer that can
//! actually guarantee it.
//!
//! ## Engine integration
//!
//! [`crate::engine::Engine`] owns an `Arc<Relay>`, spawns the logic thread
//! in [`Engine::start_logic`](crate::engine::Engine::start_logic), and reads the latest frame via
//! [`Relay::current`] in [`Engine::render_latest`](crate::engine::Engine::render_latest). `Engine`'s `Drop` impl
//! calls [`Relay::request_shutdown`] and joins the logic thread before
//! releasing the last `Arc<Relay>`.
//!
//! [`Engine::start_logic`](crate::engine::Engine::start_logic) does not use [`Relay::spawn_logic_thread`]
//! directly. The tick state it needs to capture, a `ReactiveLabel`, holds
//! a [`crate::evaluator::Signal`], which is intentionally `!Send` per
//! RFC-0001 §5.1 (signals are never accessed outside the logic thread; the
//! compiler enforces this). A `FnMut + Send` closure therefore cannot
//! capture `ReactiveLabel`. Instead, `start_logic` spawns via
//! `std::thread::Builder` and constructs the `ReactiveLabel` inside the
//! thread body, following the same `acquire_recycled → tick → publish →
//! yield_now → is_shutdown` loop that [`Relay::spawn_logic_thread`] would
//! have supplied.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, Weak};
use std::thread::{self, JoinHandle};

use arc_swap::ArcSwapOption;
use crossbeam_channel::{Receiver, Sender, bounded};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::ByardError;
use crate::InputEvent;
use crate::LogicRuntime;
use crate::evaluator::ViewArena;
use crate::frame::RenderFrame;
use crate::surface::{SurfaceChange, SurfaceId};

/// A type-erased result delivered from the async I/O pool back to the
/// **logic** thread, a controller reply or a timer tick (RFC-0028 §7). See
/// the module-level docs for why this is `Box<dyn Any + Send>` rather than a
/// generic parameter on [`Relay`].
pub type IoResult = Box<dyn Any + Send>;

/// A type-erased result delivered from the async I/O pool back to the
/// **render** thread, today an image decode (RFC-0028 §7). Same erasure, a
/// different destination, see [`IoResult`].
pub type DecodeResult = Box<dyn Any + Send>;

/// How long a quitting app waits for the controller calls it still has
/// running. Enough for any write to disk and most to a server, and short
/// enough that a call that never answers does not keep the app open.
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The controller calls that have to end before the app does.
#[derive(Default)]
struct Calls {
    reads: std::sync::OnceLock<tokio::sync::watch::Sender<bool>>,
    running: Mutex<usize>,
    ended: Condvar,
    /// A wait ran out of time: the next one does not wait again.
    gave_up: AtomicBool,
    /// Hooks run after `EXIT_GRACE` finishes, before the I/O runtime drops.
    #[cfg(feature = "process-controllers")]
    shutdown_hooks: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

/// One running call that the app waits for as it quits. Dropping it, which a
/// call does as it ends or is abandoned, is what stops the wait.
pub(crate) struct CallGuard(Arc<Calls>);

impl Drop for CallGuard {
    fn drop(&mut self) {
        let mut running = self
            .0
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *running -= 1;
        self.0.ended.notify_all();
    }
}

/// Capacity of the frame recycle pool.
///
/// Two is the minimum that allows one frame to be "in flight" with the
/// render thread while the logic thread recycles another, the literal
/// "double" in double-buffered. Raising this trades a little memory for
/// more slack when the render thread holds a frame longer than usual.
const RECYCLE_POOL_SIZE: usize = 2;

// Compile-time invariant, not a runtime check: `bounded(0)` would make the
// recycle channel permanently full from construction, so every
// `acquire_recycled` would allocate and `publish` could never recycle.
// Asserting this on the constant itself (rather than as a `#[test]`) is
// clippy's own suggested form (`clippy::assertions_on_constants`) and fails
// the build immediately if anyone ever sets this to 0.
const _: () = assert!(RECYCLE_POOL_SIZE > 0);

/// How long an *idle* logic tick parks before re-checking for work.
///
/// This is now only a **fallback** bound, not the delivery latency: an I/O
/// result or timer tick opens the [`IdleGate`] and the parked thread wakes
/// immediately (RFC-0029 §2). The timeout remains so a signal lost to a race
/// (a result queued in the instant between the emptiness check and the park)
/// can never hang the loop, and so a caller that hands the logic thread work
/// by some other means keeps its old ≤6 ms responsiveness.
const IDLE_PARK: std::time::Duration = std::time::Duration::from_millis(6);

/// The longest an animating logic tick waits for its frame to be drawn
/// before ticking again anyway: a frame at 60 Hz.
///
/// An animation advances once per frame the screen shows. The logic thread
/// therefore waits, after publishing a frame that only an animation asked
/// for, until the render thread has drawn it, which paces the animation to
/// the display (120 Hz on a 120 Hz panel, because the render thread's
/// acquire is). Without the wait it ticked as fast as it could, thousands of
/// times a second, each tick computing a frame the display would never show.
const FRAME_PACE: std::time::Duration = std::time::Duration::from_millis(16);

/// How long an animating tick waits once frames have stopped being drawn: a
/// hidden, minimised or occluded window, or no renderer at all. Its
/// animations still advance, ten times a second, and the next frame that is
/// drawn wakes the thread at once, so a display merely slower than
/// [`FRAME_PACE`] loses nothing.
const UNSEEN_PACE: std::time::Duration = std::time::Duration::from_millis(100);

/// The rendezvous between a sleeping logic thread and the async pool
/// (RFC-0029 §2, resolved question "idle parking vs latency").
///
/// Before this, an idle tick parked for a flat [`IDLE_PARK`], so a network
/// reply or a timer tick that landed just after the park was invisible for up
/// to 6 ms, an eternity to add to a result the pool already has in hand, and
/// worse, a latency the developer cannot see or attribute. A condvar makes
/// the wake edge-triggered instead: whoever queues work for the logic thread
/// opens the gate.
///
/// The flag is what makes it a *gate* rather than a bare condvar: a result
/// that arrives while the logic thread is still working (not yet parked)
/// leaves the flag set, so the following park returns at once instead of
/// sleeping through work that is already queued. Missing that is the classic
/// lost-wakeup bug, and it is exactly the case a busy tick produces.
#[derive(Debug, Default)]
struct IdleGate {
    /// Set when work has been queued and not yet observed by the logic thread.
    pending: Mutex<bool>,
    /// Signalled on every [`IdleGate::signal`].
    woken: std::sync::Condvar,
}

impl IdleGate {
    /// Records that work is queued and wakes a parked logic thread.
    fn signal(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        *pending = true;
        drop(pending);
        self.woken.notify_all();
    }

    /// Parks until [`signal`](Self::signal) is called or `timeout` elapses,
    /// clearing the pending flag. Returns immediately when work was queued
    /// while the caller was busy. Whether it was signalled (rather than
    /// timed out) is returned.
    fn park(&self, timeout: std::time::Duration) -> bool {
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let mut pending = if *pending {
            pending
        } else {
            self.woken
                .wait_timeout(pending, timeout)
                .unwrap_or_else(PoisonError::into_inner)
                .0
        };
        let signalled = *pending;
        *pending = false;
        signalled
    }
}

/// The sender an async task uses to hand a completed result to the **logic**
/// thread (RFC-0028 §5 step 2, RFC-0029 §2).
///
/// A thin wrapper over the channel sender rather than the sender itself,
/// because delivering a result has two halves that must not be separable:
/// queueing the payload, and waking the thread that will apply it. A caller
/// that had the raw sender could do the first and forget the second, and the
/// symptom, a result that appears up to one park late, only under idle, is
/// the kind of latency bug that gets attributed to the network instead.
struct IoSenderInner {
    tx: UnboundedSender<IoResult>,
    idle: Arc<IdleGate>,
    calls: Arc<Calls>,
    wake_hub: Arc<WakeHub>,
}

/// Sender half of the logic-thread result channel: queues an [`IoResult`] and
/// wakes the logic thread if it is parked (RFC-0028 §7).
#[derive(Clone)]
pub struct IoSender(Arc<IoSenderInner>);

impl IoSender {
    /// Shares this sender handle without copying its underlying channels.
    #[must_use]
    pub(crate) fn share(&self) -> Self {
        Self(Arc::clone(&self.0))
    }

    /// Returns the shared [`WakeHub`] associated with the owning [`Relay`].
    #[must_use]
    pub fn wake_hub(&self) -> &Arc<WakeHub> {
        &self.0.wake_hub
    }

    /// Only readers subscribe. Quit can drop them even while writes drain.
    pub(crate) fn on_exit(&self) -> tokio::sync::watch::Receiver<bool> {
        self.0
            .calls
            .reads
            .get_or_init(|| tokio::sync::watch::Sender::new(false))
            .subscribe()
    }

    /// Counts one more call that the app has to see end before it quits.
    pub(crate) fn hold_exit(&self) -> CallGuard {
        *self
            .0
            .calls
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner) += 1;
        CallGuard(Arc::clone(&self.0.calls))
    }

    /// Registers a hook to run at the end of [`Relay::finish_calls`], after
    /// the grace period completes and before the I/O runtime drops.
    #[cfg(feature = "process-controllers")]
    pub(crate) fn on_shutdown(&self, hook: impl FnOnce() + Send + 'static) {
        self.0
            .calls
            .shutdown_hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Box::new(hook));
    }

    /// Queues `result` for the logic thread and wakes it if it is parked.
    ///
    /// # Errors
    ///
    /// Returns the undelivered payload if the receiving `Relay` has been
    /// dropped (the app is shutting down), never panics.
    pub fn send(
        &self,
        result: IoResult,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<IoResult>> {
        self.0.tx.send(result)?;
        self.0.idle.signal();
        Ok(())
    }
}

/// One surface's place in the relay: the latest frame published for it and the
/// version of the last frame the render thread encoded for it (RFC-0068 §5).
///
/// Both halves are per surface because a surface that did not change is neither
/// painted nor presented, so what has been drawn is a fact about one surface.
/// The version counter that stamps the frames is the relay's and is shared, so
/// versions never repeat across slots.
#[derive(Default)]
struct FrameSlot {
    latest: ArcSwapOption<RenderFrame>,
    /// The [`RenderFrame::version`] of the last frame the render thread
    /// actually encoded, or `0` before the first one.
    ///
    /// [`Relay::publish`] compares it against the version of the frame it is
    /// about to replace, to decide whether that frame still carries dirty bits
    /// nobody has acted on (RFC-0032 §R3 step 6).
    ///
    /// **A version and not a flag.** A flag answers "has *something* been
    /// rendered", and the two threads run free of each other: the render
    /// thread reads a frame, spends milliseconds encoding it, and marks
    /// afterwards, by which time the logic thread may have published one or
    /// more newer frames into the slot. A flag set at that moment claims those
    /// frames were drawn, and the next publish drops their dirty bits. The
    /// version names the frame the mark is *about*, so a mark that lands late
    /// can only ever clear the frame it belongs to.
    rendered_version: AtomicU64,
}

/// What one tick of a multi-surface program did, as far as the relay loop
/// needs to know (RFC-0068 §5): the loop wakes the render thread only for a
/// tick that gave it something, so a still program wakes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurfaceTick {
    /// How many surfaces were painted and published.
    pub painted: u32,
    /// Whether a surface's accessibility tree differs from the one last sent.
    pub access_changed: bool,
}

/// Owns the atomic frame swap, the frame recycle pool, and the async I/O
/// runtime described in RFC-0001 §5.
///
/// `Relay` is cheap to share: wrap it in `Arc<Relay>` and clone the `Arc`
/// into both the logic-thread closure and the render-thread owner (e.g.
/// `Engine`). All methods take `&self` and never block the caller for
/// longer than an atomic load/store or a non-blocking channel operation.
pub struct Relay {
    /// The frame slot of [`SurfaceId::MAIN`], the one surface every program
    /// has. Inline, so a single-surface program's publish and read are the
    /// same two loads they have always been: no map, no lock, no lookup
    /// (RFC-0068 §10).
    main: FrameSlot,
    /// The slots of every other surface, created when a surface is. Empty, and
    /// never locked, for a program with one surface.
    others: RwLock<Vec<(SurfaceId, Arc<FrameSlot>)>>,
    /// What the logic thread asks the main thread to do about surfaces
    /// (RFC-0068 §5), in order. Nothing is ever sent in a single-surface
    /// program.
    surface_tx: Sender<SurfaceChange>,
    surface_rx: Receiver<SurfaceChange>,
    /// What the logic thread asks the main thread to do about menus
    /// (RFC-0071 §3), in order. Nothing is ever sent by a program with no menu.
    menu_tx: Sender<crate::menu::MenuChange>,
    menu_rx: Receiver<crate::menu::MenuChange>,
    drag_out_tx: Sender<crate::DragOutRequest>,
    drag_out_rx: Receiver<crate::DragOutRequest>,
    recycle_tx: Sender<RenderFrame>,
    recycle_rx: Receiver<RenderFrame>,
    shutdown: AtomicBool,
    /// Whether an assistive technology is listening to the window (RFC-0042).
    /// Set and cleared by the platform thread, read once per frame by the
    /// logic thread in [`acquire_recycled`](Self::acquire_recycled): that
    /// relaxed load is the entire cost of the accessibility tree while
    /// nothing listens.
    access_active: AtomicBool,
    /// Where the logic thread hands its frame records to an inspect server,
    /// and whether one wants them (RFC-0077 §3). Its flag is read once per
    /// frame in [`acquire_recycled`](Self::acquire_recycled), like
    /// `access_active`; nothing else of it is touched while nobody inspects.
    inspect: Arc<crate::inspect::InspectChannel>,
    io_runtime: tokio::runtime::Runtime,
    calls: Arc<Calls>,
    io_sender: IoSender,
    // `tokio::sync::mpsc::UnboundedReceiver` only allows a single consumer
    // and needs `&mut self` to poll, so it is not `Sync` on its own. The
    // `Mutex` exists purely to grant `&self` access for the very short
    // `try_recv` in `Relay::try_recv_io_result`, it is never held across
    // an `.await` and never contended in practice (one logic thread polls
    // it once per tick), so it does not reintroduce blocking in any
    // meaningful sense.
    io_result_rx: Mutex<UnboundedReceiver<IoResult>>,
    decode_result_tx: UnboundedSender<DecodeResult>,
    // The render thread's half of the split (RFC-0028 §7). Same single-consumer
    // `Mutex` rationale as `io_result_rx` above; the two are never locked
    // together, and each is polled by exactly one thread.
    decode_result_rx: Mutex<UnboundedReceiver<DecodeResult>>,
    input_tx: crossbeam_channel::Sender<InputEvent>,
    input_rx: crossbeam_channel::Receiver<InputEvent>,
    /// What the logic thread asks the main thread to do to a platform view
    /// (RFC-0069 §2), in order. A change must not be lost when frames are
    /// skipped, which is why it is a queue of its own and not carried by a
    /// frame.
    platform_changes: PlatformChangeSender,
    /// Persistent textures the render thread evicted, for the logic thread to
    /// hand to the views that owned them (RFC-0069 §10a). Empty unless a view
    /// uses persistent textures.
    texture_lost_tx: crossbeam_channel::Sender<crate::render::TextureLost>,
    texture_lost_rx: crossbeam_channel::Receiver<crate::render::TextureLost>,
    /// External-texture capabilities probed from the active GPU adapter/device
    /// (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    external_support: arc_swap::ArcSwapOption<crate::render::ExternalSupport>,
    // Invoked by the logic thread after it publishes a frame that changed in
    // response to input, so a `Wait`-mode (event-driven) render loop knows to
    // wake and present it. `None` until a host installs one via
    // [`Relay::set_frame_waker`]; a continuously-redrawing (`Poll`) host can
    // leave it unset. Set rarely (once at startup), read once per published
    // frame, the mutex is never contended.
    frame_waker: Arc<Mutex<Option<FrameWaker>>>,
    /// Monotonic count of frames published through [`Relay::publish`], stamped
    /// onto each frame as its [`RenderFrame::version`]. The encoder uses the
    /// gap between consecutive versions it *encodes* to detect that the render
    /// thread skipped a frame, and therefore possibly a dirty bit
    /// (RFC-0001 §5.2).
    /// The gate an idle logic tick parks on, and that a completed I/O result
    /// or timer tick opens (RFC-0029 §2). See [`IdleGate`].
    idle: Arc<IdleGate>,
    wake_hub: Arc<WakeHub>,
    next_wake: Mutex<Option<std::time::Instant>>,
    publish_seq: AtomicU64,
}

/// Shared wake state owned by a [`Relay`] (or a standalone interpreter in unit
/// tests), signalled by [`Wake`] from any thread (RFC-0070 §3).
#[derive(Debug, Default)]
pub struct WakeHub {
    frame: AtomicBool,
    view: AtomicBool,
    closed: AtomicBool,
    idle: Arc<IdleGate>,
}

impl WakeHub {
    /// Creates a standalone `WakeHub` not tied to a [`Relay`].
    #[must_use]
    pub fn standalone() -> Self {
        Self::default()
    }

    fn with_idle(idle: Arc<IdleGate>) -> Self {
        Self {
            frame: AtomicBool::new(false),
            view: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            idle,
        }
    }

    /// Marks the hub closed so any subsequent [`Wake`] calls become no-ops.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Returns whether this hub has been closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Atomically takes `(frame_woken, view_woken)`, clearing both flags.
    #[must_use]
    pub fn take(&self) -> (bool, bool) {
        (
            self.frame.swap(false, Ordering::AcqRel),
            self.view.swap(false, Ordering::AcqRel),
        )
    }

    /// Returns whether either a frame wake or a view wake is currently pending.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.frame.load(Ordering::Acquire) || self.view.load(Ordering::Acquire)
    }

    /// Builds a [`Wake`] bound to `slot` and this hub.
    #[must_use]
    pub fn wake_for(self: &Arc<Self>, slot: &Arc<WakeSlot>) -> Wake {
        Wake {
            hub: Arc::downgrade(self),
            slot: Arc::downgrade(slot),
        }
    }

    /// Builds a [`Wake`] bound to this hub with no native-view slot.
    #[must_use]
    pub fn frame_wake(self: &Arc<Self>) -> Wake {
        Wake {
            hub: Arc::downgrade(self),
            slot: Weak::new(),
        }
    }
}

/// Per-native-view wake slot owned by the live view entry on the logic thread.
///
/// [`Wake`] holds only a [`Weak`] reference to this slot, so once the view
/// unmounts and drops its slot, [`Wake::view`] sees `None` and becomes a no-op.
#[derive(Debug, Default)]
pub struct WakeSlot {
    dirty: AtomicBool,
}

impl WakeSlot {
    /// Creates a clean `WakeSlot`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Atomically reads and clears the view's dirty flag.
    #[must_use]
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// Returns whether this view's dirty flag is currently set.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }
}

/// A thread-safe handle that asks the app for another frame, or for one
/// native view to render again (RFC-0070 §3).
///
/// Obtained from [`AttachCtx::wake`](crate::render::AttachCtx::wake) inside
/// [`NativeView::attach`](crate::render::NativeView::attach). `Wake` is
/// `Send + Sync + Clone`, so a view can move it to a worker thread, a decoder,
/// or a callback.
///
/// Any number of wakes between two frames are coalesced into one frame. After
/// the view unmounts or the app exits, waking is a no-op.
#[derive(Clone, Debug)]
pub struct Wake {
    hub: Weak<WakeHub>,
    slot: Weak<WakeSlot>,
}

impl Wake {
    /// Asks for one frame for the whole program.
    ///
    /// Multiple calls before the next frame are coalesced into one frame. Once
    /// the app exits, this is a no-op.
    pub fn frame(&self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        if hub.closed.load(Ordering::Acquire) {
            return;
        }
        if !hub.frame.swap(true, Ordering::AcqRel) {
            hub.idle.signal();
        }
    }

    /// Asks for this native view to render again in the next frame (implies a
    /// frame).
    ///
    /// Multiple calls before the next frame are coalesced into one frame. Once
    /// the view unmounts or the app exits, this is a no-op.
    pub fn view(&self) {
        let Some(slot) = self.slot.upgrade() else {
            return;
        };
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        if hub.closed.load(Ordering::Acquire) {
            return;
        }
        slot.dirty.store(true, Ordering::Release);
        if !hub.view.swap(true, Ordering::AcqRel) {
            hub.idle.signal();
        }
    }
}

/// A host-installed callback the logic thread fires after publishing a changed
/// frame (see [`Relay::set_frame_waker`]). The platform layer points it at its
/// event loop's wake primitive (e.g. a winit `EventLoopProxy`) so an
/// event-driven render thread redraws exactly when there is something new to
/// show, no busy polling, no stale frame after an input.
pub type FrameWaker = Arc<dyn Fn() + Send + Sync>;

/// A `Send` handle that pushes an input event into the logic thread's queue
/// (RFC-0069 §2).
///
/// A platform view is made on the main thread but its events belong to the
/// element in the logic thread's tree, so the handle it raises them with
/// crosses back through the same queue a pointer event does.
#[derive(Clone, Debug)]
pub struct InputSender {
    tx: crossbeam_channel::Sender<InputEvent>,
    /// The gate of the logic thread that reads the queue, when it has one.
    idle: Option<Arc<IdleGate>>,
}

impl InputSender {
    /// A handle over `tx`, the relay's input queue.
    #[must_use]
    pub fn new(tx: crossbeam_channel::Sender<InputEvent>) -> Self {
        Self { tx, idle: None }
    }

    /// Acknowledges each destroy request after the host has applied a batch
    /// of changes, including requests for views that failed to mount.
    /// Returns whether any acknowledgements were queued for the logic thread.
    pub fn finish_platform_changes(&self, changes: &[crate::render::PlatformViewChange]) -> bool {
        let mut sent = false;
        for change in changes {
            if let crate::render::PlatformViewChange::Destroy { view } = change {
                self.send(InputEvent {
                    kind: crate::EventKind::PlatformEvent,
                    payload: Some(crate::InputPayload::PlatformDestroyed { view: *view }),
                    ..InputEvent::default()
                });
                sent = true;
            }
        }
        sent
    }

    /// Queues `event` for the next logic tick.
    pub fn send(&self, event: InputEvent) {
        let _ = self.tx.send(event);
        if let Some(idle) = &self.idle {
            idle.signal();
        }
    }
}

/// Ordered queue of [`PlatformViewChange`](crate::render::PlatformViewChange)s
/// from the logic thread to the main thread (RFC-0069 §2).
#[derive(Clone, Debug, Default)]
pub struct PlatformChangeSender(Arc<Mutex<Vec<crate::render::PlatformViewChange>>>);

impl PlatformChangeSender {
    /// Creates an empty platform-view change queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues one change to a platform view for the main thread, in order.
    pub fn send(&self, change: crate::render::PlatformViewChange) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(change);
    }

    /// Takes every platform-view change queued since the last drain, in order.
    #[must_use]
    pub fn drain(&self) -> Vec<crate::render::PlatformViewChange> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Relay {
    /// Creates a new `Relay` with an empty frame slot, a seeded recycle
    /// pool, and a freshly started multi-threaded Tokio runtime for async
    /// I/O.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::RuntimeCreation`] if the OS refuses to start
    /// the Tokio runtime's worker threads (e.g. thread-creation resource
    /// limits).
    #[must_use = "ignoring the returned Relay drops it immediately, shutting down its I/O runtime"]
    pub fn new() -> Result<Self, ByardError> {
        // Before the first worker thread gets an arena of its own.
        crate::telemetry::fix_heap_thresholds();
        let (recycle_tx, recycle_rx) = bounded(RECYCLE_POOL_SIZE);
        for _ in 0..RECYCLE_POOL_SIZE {
            // Channel was just created with this exact capacity, cannot be full.
            let _ = recycle_tx.try_send(RenderFrame::new());
        }

        // RFC-0029 O1: the `runtime-io` feature turns on Tokio's `net` and
        // `time` drivers, which is what a socket or a `tokio::time::sleep`
        // needs to exist at all (without them either panics with "no reactor
        // running"). It is default-on because every capability RFC-0029 adds
        // depends on it; a headless or embedded build that wants none of them
        // drops the feature and gets the original compute-only runtime back,
        // with no `net`/`time` code compiled in.
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.thread_name("byard-io-worker");
        #[cfg(feature = "runtime-io")]
        builder.enable_all();
        let io_runtime = builder
            .build()
            .map_err(|e| ByardError::RuntimeCreation(e.to_string()))?;

        let (io_result_tx, io_result_rx) = mpsc::unbounded_channel();
        let (decode_result_tx, decode_result_rx) = mpsc::unbounded_channel();
        let (input_tx, input_rx) = crossbeam_channel::unbounded();
        let (surface_tx, surface_rx) = crossbeam_channel::unbounded();
        let (menu_tx, menu_rx) = crossbeam_channel::unbounded();
        let platform_changes = PlatformChangeSender::new();
        let (texture_lost_tx, texture_lost_rx) = crossbeam_channel::unbounded();
        let (drag_out_tx, drag_out_rx) = crossbeam_channel::unbounded();
        let idle = Arc::new(IdleGate::default());
        let wake_hub = Arc::new(WakeHub::with_idle(Arc::clone(&idle)));
        let inspect_idle = Arc::clone(&idle);
        let inspect = Arc::new(crate::inspect::InspectChannel::new(Arc::new(move || {
            inspect_idle.signal();
        })));

        let calls: Arc<Calls> = Arc::default();
        let io_sender = IoSender(Arc::new(IoSenderInner {
            tx: io_result_tx,
            idle: Arc::clone(&idle),
            calls: Arc::clone(&calls),
            wake_hub: Arc::clone(&wake_hub),
        }));

        Ok(Self {
            main: FrameSlot::default(),
            others: RwLock::new(Vec::new()),
            surface_tx,
            surface_rx,
            menu_tx,
            menu_rx,
            platform_changes,
            drag_out_tx,
            drag_out_rx,
            recycle_tx,
            recycle_rx,
            shutdown: AtomicBool::new(false),
            access_active: AtomicBool::new(false),
            inspect,
            io_runtime,
            calls,
            io_sender,
            io_result_rx: Mutex::new(io_result_rx),
            decode_result_tx,
            decode_result_rx: Mutex::new(decode_result_rx),
            input_tx,
            input_rx,
            texture_lost_tx,
            texture_lost_rx,
            #[cfg(feature = "external-textures")]
            external_support: arc_swap::ArcSwapOption::empty(),
            frame_waker: Arc::new(Mutex::new(None)),
            idle,
            wake_hub,
            next_wake: Mutex::new(None),
            publish_seq: AtomicU64::new(0),
        })
    }

    /// Earliest monotonic deadline requested by the logic runtime, if any.
    #[must_use]
    pub fn next_wake(&self) -> Option<std::time::Instant> {
        *self
            .next_wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Pushes an input event into the logic queue and wakes the logic thread.
    pub fn push_input(&self, event: InputEvent) {
        let _ = self.input_tx.send(event);
        self.idle.signal();
    }

    /// A `Send` handle that pushes into the same input queue
    /// [`push_input`](Self::push_input) does, for a platform view raising its
    /// events from the main thread (RFC-0069 §2).
    #[must_use]
    pub fn input_sender(&self) -> InputSender {
        InputSender {
            tx: self.input_tx.clone(),
            idle: Some(Arc::clone(&self.idle)),
        }
    }

    pub(crate) fn finish_platform_changes(&self, changes: &[crate::render::PlatformViewChange]) {
        if !changes.is_empty() && self.input_sender().finish_platform_changes(changes) {
            self.wake_logic();
        }
    }

    /// Queues one change to a platform view for the main thread, in order
    /// (RFC-0069 §2).
    pub fn push_platform_change(&self, change: crate::render::PlatformViewChange) {
        self.platform_changes.send(change);
    }

    /// A `Send` handle to the platform-view change queue, for the interpreter
    /// that mounts the views (RFC-0069 §2).
    #[must_use]
    pub fn platform_sender(&self) -> PlatformChangeSender {
        self.platform_changes.clone()
    }

    /// Takes every platform-view change queued since the last drain, in the
    /// order the logic thread made them.
    pub fn drain_platform_changes(&self) -> Vec<crate::render::PlatformViewChange> {
        self.platform_changes.drain()
    }

    /// The channel evicted persistent textures are reported through
    /// (RFC-0069 §10a): the render thread holds the sender, the logic thread
    /// drains it and hands each to the view that owned it.
    #[must_use]
    pub fn texture_lost_sender(&self) -> crossbeam_channel::Sender<crate::render::TextureLost> {
        self.texture_lost_tx.clone()
    }

    /// Drains any pending texture-lost notifications queued for the logic
    /// thread (RFC-0069 §10a, §10b).
    pub fn drain_texture_lost(&self, out: &mut Vec<crate::render::TextureLost>) {
        while let Ok(lost) = self.texture_lost_rx.try_recv() {
            out.push(lost);
        }
    }

    /// Installs the external-texture backend support probed from the active
    /// GPU device (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    pub fn set_external_support(&self, support: crate::render::ExternalSupport) {
        self.external_support.store(Some(Arc::new(support)));
    }

    /// Installs the callback fired after the logic thread publishes a frame
    /// that changed in response to input. See [`FrameWaker`].
    pub fn set_frame_waker(&self, waker: FrameWaker) {
        *self
            .frame_waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    /// A callback that fires whatever [`FrameWaker`] is installed when it
    /// runs, for work that finishes off both the logic and render threads (an
    /// image decode) and has to get a frame presented. Read at call time, so
    /// it can be handed out before the host installs its waker.
    #[must_use]
    pub fn renderer_wake(&self) -> FrameWaker {
        let slot = Arc::clone(&self.frame_waker);
        Arc::new(move || {
            let waker = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(waker) = waker {
                waker();
            }
        })
    }

    /// Fires the installed [`FrameWaker`], if any. The `Arc` is cloned out of
    /// the lock first so the (host-supplied) callback never runs while the
    /// mutex is held.
    fn wake_renderer(&self) {
        let waker = self
            .frame_waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(waker) = waker {
            waker();
        }
    }

    /// Returns a frame ready to be populated, preferring a recycled buffer
    /// over a fresh allocation.
    ///
    /// Never blocks: if the recycle pool is momentarily empty (the render
    /// thread is holding on to frames longer than usual), this allocates a
    /// new [`RenderFrame`] instead of waiting.
    #[must_use]
    pub fn acquire_recycled(&self) -> RenderFrame {
        let mut frame = self.recycle_rx.try_recv().unwrap_or_default();
        frame.clear();
        // RFC-0042: the one relaxed load an app pays per frame for being
        // accessible, and all it pays while no assistive technology listens.
        frame.set_access_wanted(self.access_active.load(Ordering::Relaxed));
        // RFC-0077 §9: the one relaxed load an app pays per frame for being
        // inspectable, and all it pays while no tool watches.
        frame.set_inspect_wanted(self.inspect.is_active());
        #[cfg(feature = "external-textures")]
        frame.set_external_support(self.external_support.load_full());
        frame
    }

    /// Tells the logic thread whether an assistive technology is listening
    /// (RFC-0042). While it is, every frame carries an accessibility tree;
    /// while it is not, none does and nothing is built.
    ///
    /// Called from the platform thread when the accessibility API connects
    /// and disconnects. Wakes the logic thread, so the first tree arrives now
    /// rather than at the end of its idle park.
    pub fn set_access_active(&self, active: bool) {
        if self.access_active.swap(active, Ordering::Relaxed) != active {
            self.idle.signal();
        }
    }

    /// Whether an assistive technology is listening (RFC-0042).
    #[must_use]
    pub fn access_active(&self) -> bool {
        self.access_active.load(Ordering::Relaxed)
    }

    /// The channel an inspect server reads this app's frame records from
    /// (RFC-0077 §3). The server turns recording on with
    /// [`InspectChannel::set_active`](crate::inspect::InspectChannel::set_active),
    /// which wakes the logic thread as [`set_access_active`](Self::set_access_active)
    /// does.
    #[must_use]
    pub fn inspect_channel(&self) -> &Arc<crate::inspect::InspectChannel> {
        &self.inspect
    }

    /// Publishes `frame` as the new latest frame, atomically replacing
    /// whatever was previously visible to readers.
    ///
    /// This is the "single atomic pointer exchange" from RFC-0001 §5.2: the
    /// swap is one lock-free operation, so a concurrent [`Relay::current`]
    /// call always observes either the entire old frame or the entire new
    /// one, never a partial mix of both.
    ///
    /// If the previous frame is not referenced anywhere else (the render
    /// thread already dropped its clone, or never took one), its `Vec`
    /// allocation is returned to the recycle pool for reuse. If the pool is
    /// momentarily full, the frame is dropped normally, a missed recycle
    /// opportunity, not a correctness issue. This call never blocks.
    ///
    /// Also drains the calling thread's telemetry ring into `frame`
    /// (RFC-0013 "Hand-off") before the swap, so every publish path, the
    /// Phase-1 demo loop, [`Relay::spawn_logic_thread`], and
    /// [`Relay::spawn_logic_from_view`] alike, piggybacks CPU samples on
    /// this same atomic exchange with no per-call-site wiring.
    pub fn publish(&self, frame: RenderFrame) {
        self.publish_slot(&self.main, frame);
    }

    /// [`publish`](Self::publish) for the surface `id`, creating its slot on
    /// the first frame published for it. A surface other than
    /// [`SurfaceId::MAIN`] is published through a read lock held for the
    /// lookup only; the swap itself is the same lock-free one.
    ///
    /// The logic thread must not publish for a surface after it has asked for
    /// its [`SurfaceChange::Destroy`]: the slot would be made again and live
    /// until the relay does.
    pub fn publish_to(&self, id: SurfaceId, frame: RenderFrame) {
        if id.is_main() {
            self.publish_slot(&self.main, frame);
            return;
        }
        let slot = self.slot_or_create(id);
        self.publish_slot(&slot, frame);
    }

    fn publish_slot(&self, slot: &FrameSlot, mut frame: RenderFrame) {
        // RFC-0030 §I1. This scope's own sample is written when the guard
        // drops, after `drain_telemetry` below, so it rides along with the
        // *next* tick's block rather than the one it timed. That one-tick lag
        // is inherent to measuring the hand-off from inside the hand-off, and
        // is preferable to the alternatives: hoisting the drain out of
        // `publish` would move telemetry wiring back to every call site
        // (RFC-0013 "Hand-off"), and timing only the swap would exclude the
        // drain, which is the part that can actually cost something.
        crate::profile_scope!("relay.publish");
        frame.drain_telemetry();
        // Stamp the publish sequence (RFC-0001 §5.2, generalised by RFC-0032).
        //
        // The relay is latest-wins: a slow render thread simply never sees
        // some published frames. That was harmless while every primitive was
        // emitted `dirty: true`, the encoder re-shaped everything on every
        // frame it *did* see. Now that the interpreter reports what actually
        // changed, a skipped frame is a lost dirty bit: the frame that carried
        // "this line's text changed" was dropped, and the next one truthfully
        // reports the line clean while the encoder's cached glyph buffer still
        // holds the string from two frames ago.
        //
        // Counting publishes here rather than asking each host to remember is
        // the point: this is the only place every published frame passes
        // through, so the counter cannot be forgotten by a new runtime.
        frame.set_version(
            self.publish_seq
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1),
        );
        // If the frame we are about to replace was never rendered, its dirty
        // bits describe changes nobody has drawn yet. Carry them forward
        // rather than dropping them, see `RenderFrame::merge_dirty_from` for
        // why the union is the correct operation and why the alternative
        // (detect the skip, redraw everything) gives the whole win back.
        if let Some(previous) = slot.latest.load_full() {
            if previous.version() != slot.rendered_version.load(Ordering::Relaxed) {
                frame.merge_dirty_from(&previous);
            }
        }
        let previous = slot.latest.swap(Some(Arc::new(frame)));
        if let Some(arc) = previous {
            if let Ok(reclaimed) = Arc::try_unwrap(arc) {
                let _ = self.recycle_tx.try_send(reclaimed);
            }
            // else: a reader still holds a clone of the old Arc. It will be
            // deallocated normally once that reader drops it, we simply
            // don't get to recycle its buffer this time.
        }
    }

    /// Records that the frame with this [`version`](RenderFrame::version) has
    /// been rendered, so a later [`publish`](Self::publish) that replaces *that
    /// frame* may drop its dirty bits instead of carrying them forward.
    ///
    /// Called by the render thread **after** the encode succeeds, not when the
    /// frame is fetched: a frame read and then abandoned (a lost surface, an
    /// occluded window) has not been drawn, and its dirty bits still have to
    /// reach the screen eventually.
    ///
    /// The version is what makes the late arrival harmless. Encoding takes
    /// milliseconds and the logic thread does not wait, so by the time this is
    /// called the slot usually holds a newer frame; naming the frame that was
    /// drawn means this can never be read as a claim about that newer one.
    pub fn mark_rendered(&self, version: u64) {
        self.mark_slot_rendered(&self.main, version);
    }

    /// [`mark_rendered`](Self::mark_rendered) for the surface `id`. A surface
    /// with no slot (it was destroyed meanwhile) is ignored.
    pub fn mark_rendered_for(&self, id: SurfaceId, version: u64) {
        if id.is_main() {
            self.mark_slot_rendered(&self.main, version);
        } else if let Some(slot) = self.slot(id) {
            self.mark_slot_rendered(&slot, version);
        }
    }

    fn mark_slot_rendered(&self, slot: &FrameSlot, version: u64) {
        // Monotonic: an out-of-order mark (two render threads, a retried
        // encode) must not walk the watermark backwards and make a frame that
        // was drawn look undrawn.
        slot.rendered_version.fetch_max(version, Ordering::Relaxed);
        // An animating logic thread waits for its frame to be drawn before
        // computing the next one: this is the frame it waits for.
        self.idle.signal();
    }

    /// Returns a clone of the current latest frame, or `None` if nothing
    /// has been published yet.
    ///
    /// Non-blocking and may be called concurrently from any number of
    /// threads, including while the logic thread is mid-[`Relay::publish`]
    ///, this is exactly the "render thread never blocks" guarantee.
    #[must_use]
    pub fn current(&self) -> Option<Arc<RenderFrame>> {
        self.main.latest.load_full()
    }

    /// [`current`](Self::current) for the surface `id`: `None` if nothing has
    /// been published for it, or it has no slot.
    #[must_use]
    pub fn current_for(&self, id: SurfaceId) -> Option<Arc<RenderFrame>> {
        if id.is_main() {
            return self.main.latest.load_full();
        }
        self.slot(id)?.latest.load_full()
    }

    /// The slot of a surface other than `MAIN`, if it has one.
    fn slot(&self, id: SurfaceId) -> Option<Arc<FrameSlot>> {
        self.others
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(slot_id, _)| *slot_id == id)
            .map(|(_, slot)| Arc::clone(slot))
    }

    fn slot_or_create(&self, id: SurfaceId) -> Arc<FrameSlot> {
        if let Some(slot) = self.slot(id) {
            return slot;
        }
        let mut others = self.others.write().unwrap_or_else(PoisonError::into_inner);
        // Another thread may have made it between the read and the write.
        if let Some((_, slot)) = others.iter().find(|(slot_id, _)| *slot_id == id) {
            return Arc::clone(slot);
        }
        let slot = Arc::new(FrameSlot::default());
        others.push((id, Arc::clone(&slot)));
        slot
    }

    /// Drops the frame slot of a destroyed surface, and with it the frame held
    /// there. [`SurfaceId::MAIN`]'s slot is not removable: it only forgets its
    /// frame.
    pub fn remove_surface(&self, id: SurfaceId) {
        if id.is_main() {
            self.main.latest.store(None);
            return;
        }
        self.others
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(slot_id, _)| *slot_id != id);
    }

    /// How many surfaces have a frame slot besides [`SurfaceId::MAIN`], which
    /// always has one. `0` for a single-surface program.
    #[must_use]
    pub fn extra_surface_count(&self) -> usize {
        self.others
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Asks the main thread to create, reconfigure or destroy a surface
    /// (RFC-0068 §5), and wakes it. Changes are applied in the order they are
    /// pushed. Called from the logic thread; only the main thread may touch the
    /// platform's windows, which is why this is a queue and not a call.
    pub fn push_surface_change(&self, change: SurfaceChange) {
        let _ = self.surface_tx.send(change);
        self.wake_renderer();
    }

    /// Takes every surface change queued so far, in order, without blocking.
    /// The main thread calls this when it is woken. Empty, and one channel
    /// check, for a single-surface program.
    pub fn drain_surface_changes(&self) -> impl Iterator<Item = SurfaceChange> + '_ {
        self.surface_rx.try_iter()
    }

    /// Asks the main thread to install, update or clear a menu bar, or to
    /// open, update or close a context menu (RFC-0071 §3), and wakes it.
    /// Changes are applied in the order they are pushed.
    pub fn push_menu_change(&self, change: crate::menu::MenuChange) {
        let _ = self.menu_tx.send(change);
        self.wake_renderer();
    }

    /// Takes every menu change queued so far, in order, without blocking.
    /// Empty, and one channel check, for a program with no menu.
    pub fn drain_menu_changes(&self) -> impl Iterator<Item = crate::menu::MenuChange> + '_ {
        self.menu_rx.try_iter()
    }

    /// Queues an OS drag-out request for the main thread (RFC-0073 §2) and
    /// wakes it.
    pub fn push_drag_out(&self, req: crate::DragOutRequest) {
        let _ = self.drag_out_tx.send(req);
        self.wake_renderer();
    }

    /// Takes the next pending OS drag-out request, if any, without blocking.
    #[must_use]
    pub fn take_drag_out(&self) -> Option<crate::DragOutRequest> {
        self.drag_out_rx.try_recv().ok()
    }

    /// Returns a sender that lets a consumer (e.g. the render thread, after
    /// it finishes drawing a frame) voluntarily return a `RenderFrame` to
    /// the recycle pool.
    ///
    /// Using this is optional, frames returned only via [`Relay::publish`]
    /// already keep the pool healthy in the common case where the render
    /// thread doesn't hold on to old frames.
    #[must_use]
    pub fn recycler(&self) -> Sender<RenderFrame> {
        self.recycle_tx.clone()
    }

    /// Returns a handle to the async I/O Tokio runtime.
    ///
    /// The handle is cheap to clone and can be used to spawn tasks from any
    /// thread, including from inside the logic thread's tick closure.
    #[must_use]
    pub fn io_handle(&self) -> tokio::runtime::Handle {
        self.io_runtime.handle().clone()
    }

    /// Returns a cloneable sender that tasks spawned on [`Relay::io_handle`]
    /// use to deliver a completed result back to the **logic** thread.
    ///
    /// Per RFC-0001 §5.1: "\[the Tokio pool\] sends results back to the
    /// logic thread via `tokio::sync::mpsc`." The payload is boxed and
    /// type-erased (see the module-level docs); the receiving side downcasts
    /// via [`Relay::try_recv_io_result`]. Sending also wakes a parked logic
    /// thread (RFC-0029 §2), which is why this hands out an [`IoSender`]
    /// rather than the bare channel sender.
    #[must_use]
    pub fn io_result_sender(&self) -> IoSender {
        self.io_sender.share()
    }

    /// Returns the shared [`WakeHub`] for this relay.
    #[must_use]
    pub fn wake_hub(&self) -> &Arc<WakeHub> {
        &self.wake_hub
    }

    /// Returns a [`Wake`] handle for requesting whole-program frames on this
    /// relay.
    #[must_use]
    pub fn wake(&self) -> Wake {
        self.wake_hub.frame_wake()
    }

    /// Atomically takes `(frame_woken, view_woken)` from the relay's wake hub.
    #[must_use]
    pub fn take_wakes(&self) -> (bool, bool) {
        self.wake_hub.take()
    }

    /// Returns whether a [`Wake`] request is currently pending on this relay.
    #[must_use]
    pub fn has_pending_wake(&self) -> bool {
        self.wake_hub.has_pending()
    }

    /// Non-blocking poll for the next completed I/O result, if any.
    ///
    /// Intended to be called once per logic-thread tick. Never blocks:
    /// returns `None` immediately if no result has arrived yet, mirroring
    /// every other `Relay` accessor's "never blocks" guarantee.
    #[must_use]
    pub fn try_recv_io_result(&self) -> Option<IoResult> {
        self.io_result_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_recv()
            .ok()
    }

    /// Returns a cloneable sender for results addressed to the **render**
    /// thread, today an image decode (RFC-0028 §7).
    #[must_use]
    pub fn decode_result_sender(&self) -> UnboundedSender<DecodeResult> {
        self.decode_result_tx.clone()
    }

    /// Non-blocking poll for the next completed decode, if any. The render
    /// thread's counterpart to [`Relay::try_recv_io_result`].
    #[must_use]
    pub fn try_recv_decode_result(&self) -> Option<DecodeResult> {
        self.decode_result_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_recv()
            .ok()
    }

    /// Opens the idle gate, waking a parked logic thread now rather than at
    /// the end of its `IDLE_PARK` fallback (RFC-0029 §2).
    ///
    /// [`IoSender::send`] already does this for every delivered result; this
    /// is for the sources that hand the logic thread work without going
    /// through that channel, a timer driver arming its first tick, a host
    /// pushing a reload.
    pub fn wake_logic(&self) {
        self.idle.signal();
    }

    /// Returns `true` once [`Relay::request_shutdown`] has been called.
    #[must_use]
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    /// Waits for the controller calls still running, so that quitting does
    /// not cut off a write that was asked for. A call whose controller says it
    /// is [abandoned on exit](crate::bridge::Controller::abandoned_on_exit) is
    /// not waited for, and none is for more than a couple of seconds.
    ///
    /// A `Relay` does this as it is dropped; a host calls it itself when its
    /// process may end without dropping anything.
    pub fn finish_calls(&self) {
        if let Some(reads) = self.calls.reads.get() {
            reads.send_replace(true);
        }
        if self.calls.gave_up.load(Ordering::Relaxed) {
            return;
        }
        let running = self
            .calls
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (running, waited) = self
            .calls
            .ended
            .wait_timeout_while(running, EXIT_GRACE, |running| *running > 0)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            self.calls.gave_up.store(true, Ordering::Relaxed);
            eprintln!(
                "byard: quit with {} controller call(s) still running after {} s",
                *running,
                EXIT_GRACE.as_secs()
            );
        }
        drop(running);
        #[cfg(feature = "process-controllers")]
        {
            let hooks = std::mem::take(
                &mut *self
                    .calls
                    .shutdown_hooks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            for hook in hooks {
                hook();
            }
        }
    }

    /// Signals the logic thread (and any other cooperating loop) to stop.
    ///
    /// Idempotent, calling this more than once has no additional effect.
    /// Does not itself join any thread; pair with the [`JoinHandle`]
    /// returned by [`Relay::spawn_logic_thread`].
    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.wake_hub.close();
        self.idle.signal();
    }

    /// Whether anything waits in a queue the logic thread reads.
    fn has_queued_work(&self) -> bool {
        self.has_pending_wake()
            || !self.input_rx.is_empty()
            || !self.texture_lost_rx.is_empty()
            || !self
                .io_result_rx
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
    }

    /// Keeps the logic thread asleep while nothing on screen can change.
    ///
    /// A tick evaluates and lays out the whole view. At rest that work gives
    /// the frame already on screen, and a large view takes longer than
    /// [`IDLE_PARK`] to evaluate, so ticking on kept a core busy for nothing.
    /// Returns at once when the runtime is not at rest, and otherwise when
    /// something is signalled or queued, or the runtime has news.
    fn rest(&self, runtime: &dyn crate::LogicRuntime) {
        while !self.is_shutdown() && !self.has_queued_work() {
            let Some(look_again) = runtime.at_rest() else {
                return;
            };
            if self.idle.park(look_again) {
                return;
            }
        }
    }

    /// Spawns the logic thread: a loop that acquires a recycled frame, lets
    /// `tick` populate it, publishes it, and repeats until
    /// [`Relay::request_shutdown`] is called.
    ///
    /// `tick` is intentionally unpaced, it runs back-to-back with no
    /// sleep, because RFC-0001 does not yet specify a fixed tick rate.
    /// Callers that need pacing (vsync-driven redraw, a fixed-hz simulation
    /// step, etc.) should implement it inside `tick` itself, or wait on an
    /// external signal before returning. A future sub-issue may add a
    /// `Relay::run_at(hz, tick)` helper once that policy is decided.
    ///
    /// The caller owns the returned [`JoinHandle`], see the module-level
    /// docs for why `Relay` cannot safely join its own logic thread.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::ThreadSpawn`] if the OS refuses to create the
    /// thread.
    pub fn spawn_logic_thread<F>(
        relay: &Arc<Relay>,
        mut tick: F,
    ) -> Result<JoinHandle<()>, ByardError>
    where
        F: FnMut(&mut RenderFrame) + Send + 'static,
    {
        let relay = Arc::clone(relay);
        thread::Builder::new()
            .name("byard-logic-thread".to_string())
            .spawn(move || {
                while !relay.is_shutdown() {
                    let mut frame = relay.acquire_recycled();
                    tick(&mut frame);
                    relay.publish(frame);
                    thread::yield_now();
                }
            })
            .map_err(|e| ByardError::ThreadSpawn(e.to_string()))
    }

    /// Spawns the logic thread from a `build` factory that constructs a
    /// [`LogicRuntime`] **inside** the thread, then drives it
    /// `acquire_recycled → evaluate_tick → publish` until shutdown
    /// (RFC-0002 §"Integration with Engine", RFC-0003 §8).
    ///
    /// This is the generalization of [`Relay::spawn_logic_thread`] for a
    /// stateful interpreter: the running runtime holds `!Send` data
    /// (`Signal`s, a `ViewArena`, a logic-thread-local reactive scope), so it
    /// can never cross a thread boundary. Only the **factory** is bounded
    /// `Send + 'static`, it closes over plain owned data (a
    /// `CompiledView`) and is moved into the thread, where it builds the arena
    /// and the borrowing runtime in place. The `for<'a>` HRTB ties the
    /// runtime's borrow to the thread-local arena's lifetime.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::ThreadSpawn`] if the OS refuses to create the
    /// thread.
    pub fn spawn_logic_from_view<F>(
        relay: &Arc<Relay>,
        build: F,
    ) -> Result<JoinHandle<()>, ByardError>
    where
        F: for<'a> FnOnce(&'a ViewArena) -> Box<dyn LogicRuntime + 'a> + Send + 'static,
    {
        let relay = Arc::clone(relay);
        thread::Builder::new()
            .name("byard-logic-thread".to_string())
            .spawn(move || {
                // The arena and the runtime that borrows it both live for the
                // thread body only; neither is ever observed off this thread.
                let arena = ViewArena::new();
                let mut runtime = build(&arena);
                // Whether the last frame an animation asked for was drawn.
                let mut seen = true;
                // The hash of the accessibility tree last published, if any.
                let mut last_tree: Option<u64> = None;
                // Decided once: whether the program has windows of its own.
                let multi = runtime.multi_surface();
                // Whether the single surface of a single-surface program is
                // currently hidden (RFC-0072 §3).
                let mut hidden = false;
                // Whether the last tick asked for another frame. Seeded
                // `true`: before the first tick, a host draws as if it did.
                let mut moving = true;
                // Reused across ticks: the textures the render thread evicted.
                let mut texture_lost = Vec::new();
                while !relay.is_shutdown() {
                    let (frame_woken, view_woken) = relay.take_wakes();
                    if frame_woken || view_woken {
                        runtime.on_wake(frame_woken, view_woken);
                    }
                    // Persistent textures evicted since the last tick
                    // (RFC-0069 §10a), handed to the views that owned them
                    // before this tick draws again.
                    texture_lost.clear();
                    while let Ok(lost) = relay.texture_lost_rx.try_recv() {
                        texture_lost.push(lost);
                    }
                    if !texture_lost.is_empty() {
                        runtime.on_texture_lost(&texture_lost);
                    }
                    // Tick step 0 (RFC-0028 §6): apply everything the async
                    // pool completed *before* input is processed and before
                    // the pull, so a reply and a same-tick input mark together
                    // and the frame reflects both coherently. A result that
                    // lands mid-frame simply waits for the next tick; it never
                    // arrives mid-pull, which is what makes the tick the
                    // consistency boundary D1 promises.
                    let mut results = Vec::new();
                    while let Some(result) = relay.try_recv_io_result() {
                        results.push(result);
                    }
                    let applied = (!results.is_empty() && runtime.apply_io_results(results))
                        || runtime.advance_timers(std::time::Instant::now());
                    let mut inputs = Vec::new();
                    while let Ok(ev) = relay.input_rx.try_recv() {
                        inputs.push(ev);
                    }
                    // The reactive interpreter computes its own dirty set; the
                    // engine-level dirty-target plumbing is wired in a later
                    // phase, so pass an empty slice for now.
                    let had_input = !inputs.is_empty();
                    let (tree_changed, painted) = if multi {
                        // RFC-0068 §5: each surface that has something new is
                        // painted into a frame of its own and published to
                        // its slot by the runtime; a surface with nothing new
                        // costs nothing and wakes nothing.
                        let tick = runtime.evaluate_surfaces(&relay, &inputs);
                        for change in runtime.take_menu_changes() {
                            relay.push_menu_change(change);
                        }
                        (tick.access_changed, tick.painted > 0)
                    } else if hidden && !had_input && !applied {
                        (false, false)
                    } else {
                        let mut frame = relay.acquire_recycled();
                        runtime.evaluate_tick(&mut frame, &inputs, &[]);
                        for change in runtime.take_menu_changes() {
                            relay.push_menu_change(change);
                        }
                        hidden = runtime.is_surface_hidden();
                        if hidden {
                            (false, false)
                        } else {
                            // RFC-0042: a tree that differs from the last one sent
                            // is news the render thread must hear, even on an idle
                            // tick with no input, or the platform would learn of it
                            // only at the next redraw for some other reason. `None`
                            // (the common case) costs nothing.
                            let tree_hash =
                                frame.access().map(crate::access::AccessTree::content_hash);
                            let tree_changed = tree_hash.is_some() && tree_hash != last_tree;
                            last_tree = tree_hash;
                            relay.publish(frame);
                            (tree_changed, true)
                        }
                    };
                    let more = runtime.wants_another_frame();
                    let wake = runtime.next_wake();
                    *relay
                        .next_wake
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = wake;
                    if let Some(req) = runtime.take_drag_out() {
                        relay.push_drag_out(req);
                    }
                    let woken = if runtime.handles_wake() {
                        runtime.was_woken()
                    } else {
                        frame_woken || view_woken
                    };

                    // Idle throttle: a UI with no pending input re-publishes an
                    // identical frame every iteration, so a tight `yield_now`
                    // spin would peg a core at 100% (heat → thermal throttling →
                    // sluggish input). When input *is* waiting we loop at full
                    // speed so bursts drain immediately; only an idle tick parks
                    // briefly, capping idle CPU while keeping first-input latency
                    // under one short park. (RFC-0001 leaves pacing to the caller.)
                    // The frame in which motion stops (the first frame too:
                    // a host keeps drawing until it hears otherwise) is
                    // published after the host saw its last "keep going", so
                    // nothing would ask for it to be drawn. A compositor that
                    // sends no event of its own, Wayland before the window
                    // first maps, would then never show it.
                    let settled = moving && !more;
                    moving = more;
                    if tree_changed || settled {
                        relay.wake_renderer();
                    }
                    if (painted && (had_input || applied || woken)) || more {
                        // The frame just published reflects this input, an async
                        // result, or an explicit `Wake` from another thread.
                        // Either way, wake an event-driven (`Wait`-mode) render
                        // thread so it presents the update now rather than
                        // showing the stale frame until the next unrelated OS
                        // event.
                        //
                        // The `applied` half is RFC-0029 §2: without it a
                        // network reply or a timer tick would update state and
                        // then sit unseen, which reads as "the app ignored the
                        // response" and is indistinguishable from a bug in the
                        // request.
                        //
                        // `more` is the same promise for a change with no
                        // event behind it at all: an animation in flight, or
                        // an `on measure` whose write only the next tick shows.
                        relay.wake_renderer();
                        if had_input || applied || woken {
                            // A burst of input, replies, or wakes drains promptly.
                            thread::yield_now();
                        } else {
                            // Only an animation asked: the next tick waits
                            // for this frame to be drawn (see FRAME_PACE),
                            // or, while nothing is being drawn, for longer.
                            seen = relay.idle.park(if seen { FRAME_PACE } else { UNSEEN_PACE });
                        }
                    } else {
                        seen = true;
                        // Edge-triggered, with a timeout only as a lost-signal
                        // backstop (RFC-0029 §2): a result queued by the pool
                        // opens this gate immediately instead of waiting out
                        // the park.
                        //
                        // This tick found nothing to do, so the next would not
                        // either: it runs only once there is something.
                        if !relay.idle.park(IDLE_PARK) {
                            relay.rest(&*runtime);
                        }
                    }
                }
            })
            .map_err(|e| ByardError::ThreadSpawn(e.to_string()))
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.wake_hub.close();
        self.finish_calls();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Rect;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    /// Static assertion: `Relay` must be safely shareable across threads
    /// behind an `Arc`, mirroring the `assert_send_sync`-style checks
    /// already used elsewhere in this crate (see `frame.rs`'s `TargetId`
    /// tests).
    #[test]
    fn relay_is_send_and_sync() {
        const fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Relay>();
    }

    #[test]
    fn new_relay_succeeds() {
        assert!(Relay::new().is_ok());
    }

    #[test]
    fn new_relay_has_no_latest_frame_initially() {
        let relay = Relay::new().unwrap();
        assert!(relay.current().is_none());
    }

    #[test]
    fn new_relay_is_not_shutdown_initially() {
        let relay = Relay::new().unwrap();
        assert!(!relay.is_shutdown());
    }

    #[test]
    fn acquire_recycled_returns_empty_frame() {
        let relay = Relay::new().unwrap();
        let frame = relay.acquire_recycled();
        assert!(frame.rects().is_empty(), "{:?}", frame.rects());
    }

    #[test]
    fn current_returns_none_before_any_publish() {
        let relay = Relay::new().unwrap();
        assert!(relay.current().is_none());
    }

    #[test]
    fn publish_then_current_returns_published_content() {
        let relay = Relay::new().unwrap();
        let mut frame = relay.acquire_recycled();
        frame.push_rect(Rect::new(1.0, 2.0, 3.0, 4.0), false);
        relay.publish(frame);

        let observed = relay.current().expect("frame was published");
        assert_eq!(observed.rects().len(), 1);
        assert_eq!(observed.rects()[0], Rect::new(1.0, 2.0, 3.0, 4.0));
    }

    #[test]
    fn publish_drains_the_calling_threads_telemetry_ring_into_the_frame() {
        // RFC-0013 "Hand-off": Relay::publish is the single choke point every
        // logic-thread loop passes through, so profiling a scope right before
        // publishing must show up on the published frame with no extra
        // wiring at the call site.
        let _ = crate::telemetry::drain_samples(); // isolate from other tests
        let relay = Relay::new().unwrap();
        let frame = relay.acquire_recycled();
        {
            crate::profile_scope!("relay.test.publish_drains_telemetry");
        }
        relay.publish(frame);

        let observed = relay.current().expect("frame was published");
        #[cfg(feature = "telemetry")]
        assert_eq!(
            observed.telemetry().samples.len(),
            1,
            "the scope profiled before publish must ride the same frame"
        );
        #[cfg(not(feature = "telemetry"))]
        assert!(observed.telemetry().samples.is_empty());
    }

    /// A text line the producer reported as changed.
    fn dirty_line(text: &str) -> crate::frame::TextLine {
        crate::frame::TextLine {
            align: crate::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            x: 0.0,
            y: 0.0,
            text: text.to_string(),
            font_size: 12.0,
            weight: 400,
            family: None,
            variations: None,
            color: [1.0; 4],
            dirty: true,
        }
    }

    /// The same line, reported unchanged.
    fn clean_line(text: &str) -> crate::frame::TextLine {
        crate::frame::TextLine {
            align: crate::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            dirty: false,
            ..dirty_line(text)
        }
    }

    /// RFC-0042 "Cost": a frame asks for an accessibility tree only while an
    /// assistive technology listens, and stops asking the moment it goes.
    #[test]
    fn a_frame_asks_for_a_tree_only_while_an_assistive_technology_listens() {
        let relay = Relay::new().unwrap();
        assert!(!relay.access_active());
        assert!(!relay.acquire_recycled().access_wanted());

        relay.set_access_active(true);
        assert!(relay.access_active());
        let frame = relay.acquire_recycled();
        assert!(frame.access_wanted());
        // Recycling does not carry the request over to a later frame.
        relay.publish(frame);
        relay.set_access_active(false);
        assert!(!relay.acquire_recycled().access_wanted());
    }

    #[test]
    fn multiple_publishes_overwrite_rather_than_merge() {
        let relay = Relay::new().unwrap();

        let mut a = relay.acquire_recycled();
        a.push_rect(Rect::new(0.0, 0.0, 1.0, 1.0), false);
        relay.publish(a);

        let mut b = relay.acquire_recycled();
        b.push_rect(Rect::new(9.0, 9.0, 9.0, 9.0), false);
        b.push_rect(Rect::new(8.0, 8.0, 8.0, 8.0), false);
        relay.publish(b);

        let observed = relay.current().unwrap();
        assert_eq!(observed.rects().len(), 2);
        assert_eq!(observed.rects()[0], Rect::new(9.0, 9.0, 9.0, 9.0));
    }

    /// The dirty bits of a frame nobody drew are carried into its replacement,
    /// so a logic thread that outruns the display loses nothing (RFC-0032 §R3
    /// step 6).
    #[test]
    fn an_unrendered_frames_dirty_bits_survive_into_its_replacement() {
        let relay = Relay::new().unwrap();
        let mut a = relay.acquire_recycled();
        a.push_text(dirty_line("changed"));
        relay.publish(a);

        // Nobody rendered it. The next frame reports the line clean, because
        // the producer compares against what it last published, not against
        // what was last drawn.
        let mut b = relay.acquire_recycled();
        b.push_text(clean_line("changed"));
        relay.publish(b);

        assert!(
            relay.current().unwrap().texts()[0].dirty,
            "the change nobody drew is still owed"
        );
    }

    /// RFC-0068 §5: every surface has its own frame slot, so what one publishes
    /// is never what another reads.
    #[test]
    fn each_surface_has_its_own_frame_slot() {
        let relay = Relay::new().unwrap();
        let bar = SurfaceId::new(1);
        assert!(relay.current_for(bar).is_none());

        let mut main = relay.acquire_recycled();
        main.push_text(dirty_line("main"));
        relay.publish(main);
        let mut other = relay.acquire_recycled();
        other.push_text(dirty_line("bar"));
        relay.publish_to(bar, other);

        assert_eq!(relay.current().unwrap().texts()[0].text, "main");
        assert_eq!(
            relay.current_for(SurfaceId::MAIN).unwrap().texts()[0].text,
            "main"
        );
        assert_eq!(relay.current_for(bar).unwrap().texts()[0].text, "bar");
        assert!(relay.current_for(SurfaceId::new(2)).is_none());
        assert_eq!(relay.extra_surface_count(), 1);
    }

    /// Versions are stamped from one counter, so no two frames of the program
    /// share one, whichever surface they are for.
    #[test]
    fn frames_of_different_surfaces_never_share_a_version() {
        let relay = Relay::new().unwrap();
        let bar = SurfaceId::new(1);
        relay.publish(relay.acquire_recycled());
        relay.publish_to(bar, relay.acquire_recycled());
        relay.publish(relay.acquire_recycled());
        let versions = [
            relay.current().unwrap().version(),
            relay.current_for(bar).unwrap().version(),
        ];
        assert_ne!(versions[0], versions[1]);
    }

    /// The dirty-bit carry-forward is per surface: drawing one surface's frame
    /// says nothing about another's, and a frame nobody drew on one surface
    /// still owes its changes however often the other is drawn.
    #[test]
    fn a_surface_that_was_not_drawn_keeps_its_owed_dirty_bits() {
        let relay = Relay::new().unwrap();
        let bar = SurfaceId::new(1);
        let mut a = relay.acquire_recycled();
        a.push_text(dirty_line("changed"));
        relay.publish_to(bar, a);
        // The main surface is drawn, which must not clear the bar's debt.
        relay.publish(relay.acquire_recycled());
        relay.mark_rendered(relay.current().unwrap().version());

        let mut b = relay.acquire_recycled();
        b.push_text(clean_line("changed"));
        relay.publish_to(bar, b);
        assert!(
            relay.current_for(bar).unwrap().texts()[0].dirty,
            "the bar's change nobody drew is still owed"
        );

        // Once the bar's own frame is drawn, its bits are not carried again.
        relay.mark_rendered_for(bar, relay.current_for(bar).unwrap().version());
        let mut c = relay.acquire_recycled();
        c.push_text(clean_line("changed"));
        relay.publish_to(bar, c);
        assert!(!relay.current_for(bar).unwrap().texts()[0].dirty);
    }

    #[test]
    fn a_removed_surface_gives_back_its_slot_and_main_keeps_only_its_place() {
        let relay = Relay::new().unwrap();
        let bar = SurfaceId::new(1);
        relay.publish_to(bar, relay.acquire_recycled());
        assert_eq!(relay.extra_surface_count(), 1);
        relay.remove_surface(bar);
        assert_eq!(relay.extra_surface_count(), 0);
        assert!(relay.current_for(bar).is_none());
        // A mark for a surface that is gone is ignored, not a panic.
        relay.mark_rendered_for(bar, 3);

        relay.publish(relay.acquire_recycled());
        relay.remove_surface(SurfaceId::MAIN);
        assert!(relay.current().is_none());
    }

    /// RFC-0068 §10: a program with one surface never touches the vector of
    /// the others, and never queues a change.
    #[test]
    fn a_single_surface_program_makes_no_slot_but_main() {
        let relay = Relay::new().unwrap();
        for _ in 0..3 {
            relay.publish(relay.acquire_recycled());
            relay.mark_rendered(relay.current().unwrap().version());
        }
        assert_eq!(relay.extra_surface_count(), 0);
        assert_eq!(relay.drain_surface_changes().count(), 0);
    }

    #[test]
    fn surface_changes_reach_the_main_thread_in_order_and_wake_it() {
        let relay = Relay::new().unwrap();
        let woken = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&woken);
        relay.set_frame_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let bar = SurfaceId::new(1);
        let spec = crate::SurfaceSpec::new();
        relay.push_surface_change(SurfaceChange::Create {
            id: bar,
            spec: spec.clone(),
        });
        relay.push_surface_change(SurfaceChange::Configure {
            id: bar,
            spec: spec.clone(),
        });
        relay.push_surface_change(SurfaceChange::Destroy { id: bar });
        assert_eq!(woken.load(Ordering::SeqCst), 3);

        let drained: Vec<_> = relay.drain_surface_changes().collect();
        assert_eq!(
            drained,
            vec![
                SurfaceChange::Create {
                    id: bar,
                    spec: spec.clone()
                },
                SurfaceChange::Configure { id: bar, spec },
                SurfaceChange::Destroy { id: bar },
            ]
        );
        assert_eq!(relay.drain_surface_changes().count(), 0, "drained once");
    }

    /// RFC-0071 §3: a menu change travels the same way a surface change does,
    /// in order, and wakes an event-driven host.
    #[test]
    fn menu_changes_reach_the_main_thread_in_order_and_wake_it() {
        use crate::menu::{ContextMenuDesc, MenuChange};

        let relay = Relay::new().unwrap();
        let woken = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&woken);
        relay.set_frame_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let surface = SurfaceId::MAIN;
        let menu = ContextMenuDesc {
            enabled: true,
            entries: Vec::new(),
        };
        relay.push_menu_change(MenuChange::SetMenuBar {
            surface,
            bar: Some(crate::MenuBarDesc::default()),
        });
        relay.push_menu_change(MenuChange::OpenContextMenu {
            surface,
            pos: (3.0, 4.0),
            menu: menu.clone(),
        });
        relay.push_menu_change(MenuChange::UpdateContextMenu {
            surface,
            menu: menu.clone(),
        });
        relay.push_menu_change(MenuChange::CloseContextMenu { surface });
        assert_eq!(woken.load(Ordering::SeqCst), 4);

        let drained: Vec<_> = relay.drain_menu_changes().collect();
        assert_eq!(
            drained,
            vec![
                MenuChange::SetMenuBar {
                    surface,
                    bar: Some(crate::MenuBarDesc::default())
                },
                MenuChange::OpenContextMenu {
                    surface,
                    pos: (3.0, 4.0),
                    menu: menu.clone()
                },
                MenuChange::UpdateContextMenu { surface, menu },
                MenuChange::CloseContextMenu { surface },
            ]
        );
        assert_eq!(relay.drain_menu_changes().count(), 0, "drained once");
    }

    /// A placement is sent once, when it changes: a newer frame published
    /// over one that was never drawn still carries it, or a view created
    /// in that frame would never leave its hidden start.
    #[test]
    fn a_placement_in_a_skipped_frame_rides_the_next_one() {
        use crate::render::{Placement, PlatformViewId};
        let relay = Relay::new().unwrap();
        let placed = |view, x| {
            Placement::new(
                PlatformViewId::new(view),
                crate::frame::Rect::new(x, 0.0, 10.0, 10.0),
            )
        };

        let mut first = relay.acquire_recycled();
        first.push_placement(placed(1, 5.0));
        first.push_placement(placed(2, 5.0));
        relay.publish(first);
        // Published over the first before the render thread drew it: view 1
        // moved again, view 2 did not and so is not in this frame.
        let mut second = relay.acquire_recycled();
        second.push_placement(placed(1, 9.0));
        relay.publish(second);

        let latest = relay.current().unwrap();
        assert_eq!(latest.placements(), &[placed(2, 5.0), placed(1, 9.0)]);

        // Once drawn, a frame owes nothing to the next.
        relay.mark_rendered(latest.version());
        relay.publish(relay.acquire_recycled());
        assert_eq!(relay.current().unwrap().placements(), []);
    }

    /// A surface's slot can be published to from the logic thread while the
    /// render thread reads another's.
    #[test]
    fn surfaces_publish_and_read_concurrently() {
        let relay = Arc::new(Relay::new().unwrap());
        let bar = SurfaceId::new(1);
        let writer = {
            let relay = Arc::clone(&relay);
            thread::spawn(move || {
                for _ in 0..200 {
                    relay.publish_to(bar, relay.acquire_recycled());
                    relay.publish(relay.acquire_recycled());
                }
            })
        };
        for _ in 0..200 {
            let _ = relay.current_for(bar);
            let _ = relay.current();
        }
        writer.join().unwrap();
        assert!(relay.current_for(bar).is_some() && relay.current().is_some());
    }

    /// The mark names the frame it is about, so a mark that lands after newer
    /// frames have been published cannot clear *their* dirty bits.
    ///
    /// This is the real interleaving, not a contrived one: encoding takes
    /// milliseconds, the logic thread does not wait for it, and the render
    /// thread marks when it finishes. A flag set at that moment says "the frame
    /// in the slot has been drawn" about a frame it never saw.
    #[test]
    fn a_late_mark_cannot_claim_a_frame_it_never_saw() {
        let relay = Relay::new().unwrap();

        let mut drawn = relay.acquire_recycled();
        drawn.push_text(clean_line("steady"));
        relay.publish(drawn);
        let encoding = relay.current().unwrap();
        let encoding_version = encoding.version();

        // Mid-encode, the logic thread publishes a frame carrying a change.
        let mut changed = relay.acquire_recycled();
        changed.push_text(dirty_line("edited"));
        relay.publish(changed);

        // The encode finishes now, and marks the frame it actually drew.
        relay.mark_rendered(encoding_version);

        // The next frame is clean at the producer, as before.
        let mut after = relay.acquire_recycled();
        after.push_text(clean_line("edited"));
        relay.publish(after);

        assert!(
            relay.current().unwrap().texts()[0].dirty,
            "the edit was never drawn, so it is still owed"
        );
    }

    /// And the other direction: a frame that *was* drawn does not keep
    /// re-reporting itself, which would hand back the whole incremental path.
    #[test]
    fn a_rendered_frames_dirty_bits_are_not_carried_forward() {
        let relay = Relay::new().unwrap();
        let mut a = relay.acquire_recycled();
        a.push_text(dirty_line("changed"));
        relay.publish(a);
        relay.mark_rendered(relay.current().unwrap().version());

        let mut b = relay.acquire_recycled();
        b.push_text(clean_line("changed"));
        relay.publish(b);

        assert!(
            !relay.current().unwrap().texts()[0].dirty,
            "a drawn change is settled"
        );
    }

    #[test]
    fn current_can_be_called_repeatedly_without_consuming() {
        let relay = Relay::new().unwrap();
        let mut frame = relay.acquire_recycled();
        frame.push_rect(Rect::new(1.0, 1.0, 1.0, 1.0), false);
        relay.publish(frame);

        let first = relay.current().unwrap();
        let second = relay.current().unwrap();
        assert_eq!(first.rects(), second.rects());
    }

    #[test]
    fn holding_an_old_arc_keeps_its_content_unchanged_across_later_publishes() {
        let relay = Relay::new().unwrap();

        let mut a = relay.acquire_recycled();
        a.push_rect(Rect::new(1.0, 1.0, 1.0, 1.0), false);
        relay.publish(a);
        let held = relay.current().unwrap(); // render thread "holds" this Arc

        let mut b = relay.acquire_recycled();
        b.push_rect(Rect::new(2.0, 2.0, 2.0, 2.0), false);
        relay.publish(b);

        // The Arc the test is still holding must be unaffected by the swap.
        assert_eq!(held.rects()[0], Rect::new(1.0, 1.0, 1.0, 1.0));
        // But a fresh read sees the new frame.
        assert_eq!(
            relay.current().unwrap().rects()[0],
            Rect::new(2.0, 2.0, 2.0, 2.0)
        );
    }

    #[test]
    fn acquired_recycled_frame_is_always_empty_even_if_reused_buffer_had_content() {
        let relay = Relay::new().unwrap();

        // Publish a frame with content, then publish a second one so the
        // first (uncloned) Arc is reclaimed into the recycle pool.
        let mut a = relay.acquire_recycled();
        a.push_rect(Rect::new(5.0, 5.0, 5.0, 5.0), false);
        relay.publish(a);
        let b = relay.acquire_recycled();
        relay.publish(b);

        // Drain the pool looking for a previously-used buffer; every frame
        // handed back by acquire_recycled must be empty regardless of what
        // it held before.
        for _ in 0..RECYCLE_POOL_SIZE {
            let frame = relay.acquire_recycled();
            assert!(frame.rects().is_empty(), "{:?}", frame.rects());
        }
    }

    #[test]
    fn acquire_recycled_falls_back_to_allocation_when_pool_is_empty() {
        let relay = Relay::new().unwrap();

        // Drain the pool completely without returning anything.
        for _ in 0..RECYCLE_POOL_SIZE {
            let _ = relay.acquire_recycled();
        }

        // One more acquire must still succeed (falls back to a fresh
        // allocation) rather than panicking or blocking.
        let frame = relay.acquire_recycled();
        assert!(frame.rects().is_empty(), "{:?}", frame.rects());
    }

    #[test]
    fn publish_does_not_block_when_recycle_pool_is_already_full() {
        let relay = Relay::new().unwrap();

        // Saturate the pool directly (test is in the same module, so it can
        // see the private fields).
        for _ in 0..8 {
            let _ = relay.recycle_tx.try_send(RenderFrame::new());
        }

        let frame = relay.acquire_recycled();
        let start = Instant::now();
        relay.publish(frame); // must use try_send internally, never block
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn recycler_handle_can_manually_return_a_frame() {
        let relay = Relay::new().unwrap();
        // `Relay::new()` seeds the bounded(RECYCLE_POOL_SIZE) channel to full
        // capacity, so a slot must be drained before a manual return has
        // room to land.
        let _ = relay.acquire_recycled();
        let recycler = relay.recycler();

        let mut frame = RenderFrame::new();
        frame.push_rect(Rect::new(1.0, 1.0, 1.0, 1.0), false);
        frame.clear();
        assert!(recycler.try_send(frame).is_ok());
    }

    #[test]
    fn request_shutdown_is_idempotent() {
        let relay = Relay::new().unwrap();
        relay.request_shutdown();
        relay.request_shutdown();
        assert!(relay.is_shutdown());
    }

    #[test]
    fn io_handle_can_run_a_future_to_completion() {
        let relay = Relay::new().unwrap();
        let result = relay.io_handle().block_on(async { 21 + 21 });
        assert_eq!(result, 42);
    }

    #[test]
    fn try_recv_io_result_returns_none_when_empty() {
        let relay = Relay::new().unwrap();
        assert!(relay.try_recv_io_result().is_none());
    }

    #[test]
    fn io_result_sent_then_received_round_trips_through_downcast() {
        let relay = Relay::new().unwrap();
        let tx = relay.io_result_sender();

        tx.send(Box::new(42_i32)).unwrap();

        let result = relay
            .try_recv_io_result()
            .expect("a result was sent and should be receivable");
        let value = result
            .downcast::<i32>()
            .expect("payload was sent as i32, should downcast back to i32");
        assert_eq!(*value, 42);
    }

    #[test]
    fn io_result_downcast_to_wrong_type_fails_without_panicking() {
        let relay = Relay::new().unwrap();
        let tx = relay.io_result_sender();

        tx.send(Box::new(42_i32)).unwrap();

        let result = relay.try_recv_io_result().unwrap();
        let failed = result.downcast::<String>();
        assert!(
            failed.is_err(),
            "downcasting to the wrong type must fail, not panic"
        );
    }

    #[test]
    fn multiple_io_results_are_received_in_fifo_order() {
        let relay = Relay::new().unwrap();
        let tx = relay.io_result_sender();

        tx.send(Box::new(1_i32)).unwrap();
        tx.send(Box::new(2_i32)).unwrap();
        tx.send(Box::new(3_i32)).unwrap();

        let mut observed = Vec::new();
        while let Some(result) = relay.try_recv_io_result() {
            observed.push(*result.downcast::<i32>().unwrap());
        }
        assert_eq!(observed, vec![1, 2, 3]);
    }

    #[test]
    fn io_result_sender_is_cloneable_and_both_clones_deliver_to_the_same_receiver() {
        let relay = Relay::new().unwrap();
        let tx_a = relay.io_result_sender();
        let tx_b = tx_a.clone();

        tx_a.send(Box::new("from-a".to_string())).unwrap();
        tx_b.send(Box::new("from-b".to_string())).unwrap();

        let first = *relay
            .try_recv_io_result()
            .unwrap()
            .downcast::<String>()
            .unwrap();
        let second = *relay
            .try_recv_io_result()
            .unwrap()
            .downcast::<String>()
            .unwrap();
        assert_eq!(first, "from-a");
        assert_eq!(second, "from-b");
    }

    #[test]
    fn io_result_sent_from_a_spawned_async_task_is_received_after_it_completes() {
        let relay = Relay::new().unwrap();
        let tx = relay.io_result_sender();

        let task = relay.io_handle().spawn(async move {
            tx.send(Box::new(99_i32)).unwrap();
        });
        relay.io_handle().block_on(task).unwrap();

        let result = relay
            .try_recv_io_result()
            .expect("spawned task should have sent a result");
        assert_eq!(*result.downcast::<i32>().unwrap(), 99);
    }

    #[test]
    fn real_image_decode_on_the_io_pool_is_received_after_it_completes() {
        // The async-decode shape end-to-end at the relay level: a deliberately slow
        // (sleep + real decode) task on the I/O pool reports its result back
        // through the type-erased channel, exactly as `TextureCache::ensure`
        // does, proving a blocking `image` decode never touches the caller.
        use std::io::Cursor;

        let relay = Relay::new().unwrap();
        let tx = relay.io_result_sender();

        // A tiny PNG, encoded in-memory so the test needs no fixture file.
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let task = relay.io_handle().spawn(async move {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
            let dims = (decoded.width(), decoded.height());
            tx.send(Box::new(dims)).unwrap();
        });
        relay.io_handle().block_on(task).unwrap();

        let result = relay
            .try_recv_io_result()
            .expect("decode task should have sent its result");
        assert_eq!(*result.downcast::<(u32, u32)>().unwrap(), (4, 4));
    }

    #[test]
    fn dropping_relay_with_unconsumed_io_results_does_not_panic() {
        let relay = Relay::new().unwrap();
        let tx = relay.io_result_sender();
        tx.send(Box::new(1_i32)).unwrap();
        drop(relay); // must not panic even with an undrained result queued
    }

    #[test]
    fn io_result_sender_outliving_the_relay_does_not_panic_on_send() {
        let relay = Relay::new().unwrap();
        let tx = relay.io_result_sender();
        drop(relay);
        // The receiver is gone now; sending into a closed channel must
        // return an error, not panic.
        assert!(tx.send(Box::new(1_i32)).is_err());
    }

    #[test]
    fn spawn_logic_thread_runs_tick_at_least_once() {
        let relay = Arc::new(Relay::new().unwrap());
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = Arc::clone(&counter);
        let (tick_tx, tick_rx) = bounded(1);

        let handle = Relay::spawn_logic_thread(&relay, move |_frame| {
            counter_clone.fetch_add(1, Ordering::SeqCst);
            let _ = tick_tx.try_send(());
        })
        .expect("thread spawn should succeed in tests");

        tick_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("logic thread should run at least one tick");
        relay.request_shutdown();
        handle.join().expect("logic thread must not panic");

        assert!(counter.load(Ordering::SeqCst) > 0);
    }

    #[test]
    fn spawn_logic_thread_uses_the_documented_thread_name() {
        let relay = Arc::new(Relay::new().unwrap());
        let (name_tx, name_rx) = bounded(1);

        let handle = Relay::spawn_logic_thread(&relay, move |_frame| {
            let _ = name_tx.try_send(thread::current().name().unwrap_or_default().to_string());
        })
        .unwrap();

        let name = name_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("tick should run and report a thread name");
        relay.request_shutdown();
        handle.join().unwrap();

        assert_eq!(name, "byard-logic-thread");
    }

    #[test]
    fn shutdown_then_join_pattern_completes_without_hanging() {
        let relay = Arc::new(Relay::new().unwrap());
        let handle = Relay::spawn_logic_thread(&relay, |_frame| {}).unwrap();

        relay.request_shutdown();
        // If this hangs, the test runner's own timeout will catch it, that
        // is the acceptable failure signal for "does not join cleanly".
        handle
            .join()
            .expect("logic thread must join after shutdown");
    }

    #[test]
    fn render_thread_never_blocks_while_logic_thread_publishes_continuously() {
        let relay = Arc::new(Relay::new().unwrap());
        let handle = Relay::spawn_logic_thread(&relay, |frame| {
            frame.push_rect(Rect::new(0.0, 0.0, 1.0, 1.0), false);
        })
        .unwrap();

        // Hammer `current()` from the "render thread" (this thread) while
        // the logic thread is publishing as fast as it can. The assertion
        // is on the *total* wall time for many calls, not on any single
        // call, a per-iteration millisecond bound is flaky under
        // scheduler jitter; a generous aggregate bound is not.
        let start = Instant::now();
        for _ in 0..2000 {
            let _ = relay.current();
        }
        let elapsed = start.elapsed();

        relay.request_shutdown();
        handle.join().unwrap();

        assert!(
            elapsed < Duration::from_secs(2),
            "2000 non-blocking reads took {elapsed:?}, render thread appears to be blocking"
        );
    }

    #[test]
    fn frame_content_is_never_torn_under_concurrent_publish_and_read() {
        let relay = Arc::new(Relay::new().unwrap());
        let generation = Arc::new(AtomicUsize::new(0));
        let generation_clone = Arc::clone(&generation);

        // Each published frame encodes a single monotonic "generation"
        // value into every rect it contains. If the swap were ever
        // non-atomic, a reader could observe a frame built from two
        // different generations, this test asserts that never happens.
        let handle = Relay::spawn_logic_thread(&relay, move |frame| {
            let generation_value = generation_clone.fetch_add(1, Ordering::SeqCst);
            #[allow(clippy::cast_precision_loss)]
            let generation_f = generation_value as f32;
            for _ in 0..4 {
                frame.push_rect(Rect::new(generation_f, generation_f, 1.0, 1.0), false);
            }
        })
        .unwrap();

        for _ in 0..500 {
            if let Some(observed) = relay.current() {
                let rects = observed.rects();
                if let Some(first) = rects.first() {
                    #[allow(clippy::float_cmp)]
                    let consistent = rects.iter().all(|r| r.x == first.x);
                    assert!(consistent, "observed a torn frame: {rects:?}");
                }
            }
        }

        relay.request_shutdown();
        handle.join().unwrap();
    }

    #[test]
    fn current_never_returns_none_once_something_has_been_published() {
        let relay = Arc::new(Relay::new().unwrap());
        let mut seed = relay.acquire_recycled();
        seed.push_rect(Rect::new(0.0, 0.0, 1.0, 1.0), false);
        relay.publish(seed);

        let mut readers = Vec::new();
        for _ in 0..8 {
            let relay = Arc::clone(&relay);
            readers.push(thread::spawn(move || {
                for _ in 0..100 {
                    assert!(relay.current().is_some());
                }
            }));
        }
        for reader in readers {
            reader.join().unwrap();
        }
    }

    #[test]
    fn stress_many_publish_acquire_cycles_without_panicking() {
        let relay = Relay::new().unwrap();
        for i in 0..10_000 {
            let mut frame = relay.acquire_recycled();
            #[allow(clippy::cast_precision_loss)]
            frame.push_rect(Rect::new(i as f32, 0.0, 1.0, 1.0), false);
            relay.publish(frame);
        }
        assert_eq!(relay.current().unwrap().rects().len(), 1);
    }

    #[test]
    fn dropping_relay_with_unconsumed_latest_frame_does_not_panic() {
        let relay = Relay::new().unwrap();
        let mut frame = relay.acquire_recycled();
        frame.push_rect(Rect::new(1.0, 1.0, 1.0, 1.0), false);
        relay.publish(frame);
        drop(relay); // must not panic
    }

    #[test]
    fn dropping_relay_after_clean_shutdown_and_join_does_not_panic() {
        let relay = Arc::new(Relay::new().unwrap());
        let handle = Relay::spawn_logic_thread(&relay, |_frame| {}).unwrap();
        relay.request_shutdown();
        handle.join().unwrap();
        drop(relay); // last Arc, runs Relay's drop glue, must not panic
    }

    #[test]
    fn two_relays_are_fully_independent() {
        let a = Relay::new().unwrap();
        let b = Relay::new().unwrap();

        let mut fa = a.acquire_recycled();
        fa.push_rect(Rect::new(1.0, 1.0, 1.0, 1.0), false);
        a.publish(fa);

        assert!(a.current().is_some());
        assert!(b.current().is_none());
    }

    // ── spawn_logic_from_view: the !Send-runtime / Send-factory contract ──

    /// A minimal `!Send` `LogicRuntime`: it holds a [`Signal`] (which is `!Send`
    /// by construction, RFC-0001 §5.1), proving a stateful interpreter can run
    /// on the logic thread without ever crossing a thread boundary.
    struct CounterRuntime<'a> {
        signal: crate::evaluator::Signal<'a, i64>,
        hits: Arc<AtomicUsize>,
    }

    impl LogicRuntime for CounterRuntime<'_> {
        fn evaluate_tick(
            &mut self,
            frame: &mut RenderFrame,
            _input_events: &[InputEvent],
            _dirty: &[crate::frame::TargetId],
        ) {
            self.signal.write(|v| *v += 1);
            #[allow(clippy::cast_sign_loss)]
            frame.set_version(self.signal.read(|v| *v as u64));
            self.hits.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A runtime with nothing moving, which counts its ticks and their input.
    struct Still {
        ticks: Arc<AtomicUsize>,
        inputs: Arc<AtomicUsize>,
        rests: bool,
    }

    impl crate::LogicRuntime for Still {
        fn evaluate_tick(
            &mut self,
            _frame: &mut RenderFrame,
            input_events: &[InputEvent],
            _dirty: &[crate::frame::TargetId],
        ) {
            self.ticks.fetch_add(1, Ordering::SeqCst);
            self.inputs.fetch_add(input_events.len(), Ordering::SeqCst);
        }

        fn at_rest(&self) -> Option<Duration> {
            self.rests.then_some(Duration::from_secs(60))
        }
    }

    /// Runs a [`Still`] until its ticks stop, or for a while when they never
    /// do, then hands the test its counters.
    fn with_still(rests: bool, check: impl FnOnce(&Relay, &AtomicUsize, &AtomicUsize)) {
        let relay = Arc::new(Relay::new().unwrap());
        let (ticks, inputs) = (Arc::default(), Arc::default());
        let (t, i) = (Arc::clone(&ticks), Arc::clone(&inputs));
        let handle = Relay::spawn_logic_from_view(&relay, move |_| {
            Box::new(Still {
                ticks: t,
                inputs: i,
                rests,
            })
        })
        .unwrap();
        thread::sleep(Duration::from_millis(400));
        check(&relay, &ticks, &inputs);
        relay.request_shutdown();
        handle.join().unwrap();
    }

    /// Waits until `count` reaches `at_least`.
    fn reaches(count: &AtomicUsize, at_least: usize) {
        let start = Instant::now();
        while count.load(Ordering::SeqCst) < at_least {
            assert!(start.elapsed() < Duration::from_secs(5), "{count:?}");
            thread::yield_now();
        }
    }

    #[test]
    fn a_runtime_at_rest_is_not_ticked_until_something_happens() {
        with_still(true, |relay, ticks, inputs| {
            let settled = ticks.load(Ordering::SeqCst);
            assert!(settled >= 1, "it is evaluated at start");
            thread::sleep(Duration::from_millis(200));
            assert_eq!(ticks.load(Ordering::SeqCst), settled);

            relay.push_input(InputEvent::default());
            reaches(inputs, 1);
            relay.input_sender().send(InputEvent::default());
            reaches(inputs, 2);

            thread::sleep(Duration::from_millis(200));
            let settled = ticks.load(Ordering::SeqCst);
            relay.wake_logic();
            reaches(ticks, settled + 1);
        });
    }

    #[test]
    fn a_runtime_that_does_not_say_it_rests_ticks_on() {
        with_still(false, |_, ticks, _| {
            let before = ticks.load(Ordering::SeqCst);
            reaches(ticks, before + 5);
        });
    }

    #[test]
    fn spawn_logic_from_view_builds_a_non_send_runtime_and_ticks() {
        let relay = Arc::new(Relay::new().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_factory = Arc::clone(&hits);

        // The factory is `Send` (it captures only an `Arc<AtomicUsize>`); the
        // runtime it builds borrows the thread-local arena and is `!Send`.
        let handle = Relay::spawn_logic_from_view(&relay, move |arena| {
            Box::new(CounterRuntime {
                signal: crate::evaluator::Signal::new_in(arena, 0_i64),
                hits: hits_factory,
            })
        })
        .expect("thread spawn should succeed in tests");

        // Wait until at least one tick has run.
        let start = Instant::now();
        while hits.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        handle.join().expect("logic thread must not panic");

        assert!(
            hits.load(Ordering::SeqCst) >= 1,
            "the !Send runtime must have ticked at least once"
        );
        assert!(
            relay.current().is_some(),
            "ticking must have published at least one frame"
        );
    }

    #[test]
    fn a_texture_lost_notice_reaches_the_runtime_before_its_next_tick() {
        struct Listener {
            seen: Arc<std::sync::Mutex<Vec<u64>>>,
            ticks: Arc<AtomicUsize>,
        }

        impl LogicRuntime for Listener {
            fn on_texture_lost(&mut self, lost: &[crate::render::TextureLost]) {
                self.seen
                    .lock()
                    .unwrap()
                    .extend(lost.iter().map(|item| item.key.raw()));
            }

            fn evaluate_tick(
                &mut self,
                _frame: &mut RenderFrame,
                _input_events: &[InputEvent],
                _dirty: &[crate::frame::TargetId],
            ) {
                self.ticks.fetch_add(1, Ordering::SeqCst);
            }
        }

        let relay = Arc::new(Relay::new().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ticks = Arc::new(AtomicUsize::new(0));
        let (seen_factory, ticks_factory) = (Arc::clone(&seen), Arc::clone(&ticks));
        let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
            Box::new(Listener {
                seen: seen_factory,
                ticks: ticks_factory,
            })
        })
        .unwrap();

        relay
            .texture_lost_sender()
            .send(crate::render::TextureLost {
                view: crate::render::NativeViewId::new(1),
                key: crate::render::TextureKey::new(7),
            })
            .unwrap();

        let start = Instant::now();
        while seen.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        handle.join().unwrap();

        assert_eq!(*seen.lock().unwrap(), vec![7]);
        assert!(
            ticks.load(Ordering::SeqCst) > 0,
            "the runtime ticked while the notice was delivered"
        );
    }

    /// A still program with no input: its first frame is all it ever draws,
    /// and nothing but the logic thread knows that frame is there.
    #[test]
    fn a_still_first_frame_wakes_the_renderer_once_it_is_published() {
        let relay = Arc::new(Relay::new().unwrap());
        let seen_frame = Arc::new(AtomicUsize::new(0));
        let woken = Arc::new(AtomicUsize::new(0));
        let (seen, count, reader) = (
            Arc::clone(&seen_frame),
            Arc::clone(&woken),
            Arc::clone(&relay),
        );
        relay.set_frame_waker(Arc::new(move || {
            if reader.current().is_some() {
                seen.fetch_add(1, Ordering::SeqCst);
            }
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_factory = Arc::clone(&hits);
        let handle = Relay::spawn_logic_from_view(&relay, move |arena| {
            Box::new(CounterRuntime {
                signal: crate::evaluator::Signal::new_in(arena, 0_i64),
                hits: hits_factory,
            })
        })
        .expect("thread spawn should succeed in tests");

        let start = Instant::now();
        while woken.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        // A few more idle ticks: a settled program wakes nobody again.
        while hits.load(Ordering::SeqCst) < 3 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        handle.join().expect("logic thread must not panic");

        assert_eq!(
            woken.load(Ordering::SeqCst),
            1,
            "woken once, for the first frame"
        );
        assert_eq!(
            seen_frame.load(Ordering::SeqCst),
            1,
            "the wake comes after the frame is published"
        );
    }

    // ── RFC-0068 §5: a multi-surface runtime publishes to each surface's slot ──

    /// A program of two windows: the first tick opens both and draws both, and
    /// every later tick has nothing new for either.
    struct TwoWindows {
        ticks: Arc<AtomicUsize>,
    }

    impl LogicRuntime for TwoWindows {
        fn evaluate_tick(
            &mut self,
            _frame: &mut RenderFrame,
            _input_events: &[InputEvent],
            _dirty: &[crate::frame::TargetId],
        ) {
            panic!("a multi-surface program is driven by `evaluate_surfaces`");
        }

        fn multi_surface(&self) -> bool {
            true
        }

        fn evaluate_surfaces(
            &mut self,
            relay: &Relay,
            _input_events: &[InputEvent],
        ) -> SurfaceTick {
            if self.ticks.fetch_add(1, Ordering::SeqCst) > 0 {
                return SurfaceTick::default();
            }
            for n in 1..=2_u32 {
                let id = SurfaceId::new(n);
                relay.push_surface_change(SurfaceChange::Create {
                    id,
                    spec: crate::SurfaceSpec::window(format!("window {n}")),
                });
                let mut frame = relay.acquire_recycled();
                frame.push_rect(
                    Rect::new(0.0, 0.0, 10.0 * f32::from(u16::try_from(n).unwrap()), 1.0),
                    false,
                );
                relay.publish_to(id, frame);
            }
            SurfaceTick {
                painted: 2,
                access_changed: false,
            }
        }
    }

    #[test]
    fn a_multi_surface_runtime_publishes_each_surface_to_its_own_slot() {
        let relay = Arc::new(Relay::new().unwrap());
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_factory = Arc::clone(&ticks);
        let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
            Box::new(TwoWindows {
                ticks: ticks_factory,
            })
        })
        .expect("thread spawn should succeed in tests");
        let start = Instant::now();
        while ticks.load(Ordering::SeqCst) < 3 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        handle.join().expect("logic thread must not panic");

        // `evaluate_tick` panics, so the loop never called it: both frames
        // came from `evaluate_surfaces`, one per slot.
        let first = relay
            .current_for(SurfaceId::new(1))
            .expect("window 1 drawn");
        let second = relay
            .current_for(SurfaceId::new(2))
            .expect("window 2 drawn");
        assert_eq!(first.rects()[0], Rect::new(0.0, 0.0, 10.0, 1.0));
        assert_eq!(second.rects()[0], Rect::new(0.0, 0.0, 20.0, 1.0));
        // MAIN has no frame: a program of windows has no implicit one.
        assert!(relay.current().is_none());
        let changes: Vec<SurfaceChange> = relay.drain_surface_changes().collect();
        assert_eq!(
            changes.iter().map(SurfaceChange::id).collect::<Vec<_>>(),
            [SurfaceId::new(1), SurfaceId::new(2)]
        );
    }

    #[test]
    fn a_still_multi_surface_tick_wakes_nobody() {
        let relay = Arc::new(Relay::new().unwrap());
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        relay.set_frame_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_factory = Arc::clone(&ticks);
        let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
            Box::new(TwoWindows {
                ticks: ticks_factory,
            })
        })
        .expect("thread spawn should succeed in tests");
        let start = Instant::now();
        while ticks.load(Ordering::SeqCst) < 20 && start.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(1));
        }
        relay.request_shutdown();
        handle.join().expect("logic thread must not panic");
        assert!(ticks.load(Ordering::SeqCst) >= 20, "the loop kept ticking");
        // The first tick pushed two surface changes, which wake the renderer
        // once each, and published the first frames, which wakes it once
        // more; the idle ticks after it drew nothing and woke nothing.
        assert_eq!(wakes.load(Ordering::SeqCst), 3);
    }

    // ── RFC-0028 §7: two channels, one per destination thread ────────────

    #[test]
    fn a_decode_result_never_reaches_the_logic_threads_drain() {
        // The whole point of the split: the render thread's traffic must be
        // invisible to the logic thread, so neither has to recognise and
        // re-queue the other's messages.
        let relay = Relay::new().unwrap();
        relay
            .decode_result_sender()
            .send(Box::new(7_i32))
            .expect("decode channel accepts a result");

        assert!(
            relay.try_recv_io_result().is_none(),
            "the logic drain must not see a decode result"
        );
        assert_eq!(
            *relay
                .try_recv_decode_result()
                .expect("the render drain sees it")
                .downcast::<i32>()
                .unwrap(),
            7
        );
    }

    #[test]
    fn a_controller_reply_never_reaches_the_render_threads_drain() {
        let relay = Relay::new().unwrap();
        relay.io_result_sender().send(Box::new(9_i32)).unwrap();

        assert!(
            relay.try_recv_decode_result().is_none(),
            "the render drain must not see a controller reply"
        );
        assert!(relay.try_recv_io_result().is_some());
    }

    // ── RFC-0029 O1/§2: the runtime can do I/O, and idle wakes on it ─────

    #[test]
    #[cfg(feature = "runtime-io")]
    fn the_io_pool_can_sleep_on_the_time_driver() {
        // Without `.enable_all()` this panics with "there is no reactor
        // running", which is exactly the state RFC-0029 O1 found the runtime
        // in. It is the single precondition for every capability that follows.
        let relay = Relay::new().unwrap();
        let elapsed = relay.io_handle().block_on(async {
            let start = Instant::now();
            tokio::time::sleep(Duration::from_millis(5)).await;
            start.elapsed()
        });
        assert!(
            elapsed >= Duration::from_millis(4),
            "the timer actually slept"
        );
    }

    #[test]
    fn a_result_queued_while_the_logic_thread_was_busy_does_not_sleep_through_the_park() {
        // The lost-wakeup case: work arrives before the thread parks. A bare
        // condvar would sleep for the full fallback; the gate's pending flag
        // means the park returns at once.
        let gate = IdleGate::default();
        gate.signal();
        let start = Instant::now();
        gate.park(Duration::from_secs(30));
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "a pre-signalled gate must not park"
        );
    }

    /// RFC-0077 §3 and §9: a tool starting to watch wakes the logic thread
    /// once, so the next frame is recorded; the frames presented while it
    /// watches wake the inspect server, never the logic thread.
    #[test]
    fn presenting_a_frame_a_tool_watches_does_not_wake_the_logic_thread() {
        let relay = Relay::new().unwrap();
        let channel = Arc::clone(relay.inspect_channel());
        let server_wakes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&server_wakes);
        channel.set_server_waker(Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        // Nobody watching: a presented frame costs one load and wakes nobody.
        channel.note_presented();
        assert_eq!(server_wakes.load(Ordering::SeqCst), 0);
        assert!(!relay.idle.park(Duration::from_millis(1)));

        channel.set_active(true);
        assert!(
            relay.idle.park(Duration::from_millis(1)),
            "attaching wakes the logic thread"
        );
        assert!(relay.acquire_recycled().inspect_wanted());
        for _ in 0..100 {
            channel.note_presented();
        }
        assert_eq!(server_wakes.load(Ordering::SeqCst), 100);
        assert!(
            !relay.idle.park(Duration::from_millis(20)),
            "a presented frame woke the logic thread"
        );
        channel.set_active(false);
        assert!(!relay.acquire_recycled().inspect_wanted());
    }

    #[test]
    fn parking_ends_the_moment_a_result_is_sent() {
        let relay = Arc::new(Relay::new().unwrap());
        let sender = relay.io_result_sender();
        let park_relay = Arc::clone(&relay);

        let parked = thread::spawn(move || {
            let start = Instant::now();
            // A 30 s fallback: if the wake did not work this test fails on
            // duration rather than hanging the suite.
            park_relay.idle.park(Duration::from_secs(30));
            start.elapsed()
        });

        thread::sleep(Duration::from_millis(20));
        sender.send(Box::new(1_i32)).unwrap();

        let waited = parked.join().expect("the parked thread must not panic");
        assert!(
            waited < Duration::from_secs(5),
            "sending a result must wake the parked logic thread, waited {waited:?}"
        );
    }

    /// A runtime that records what it was handed at tick step 0 and reports
    /// whether it changed anything, the two halves of the `LogicRuntime`
    /// contract this phase adds.
    struct DrainingRuntime {
        applied: Arc<AtomicUsize>,
        changed: bool,
    }

    impl LogicRuntime for DrainingRuntime {
        fn evaluate_tick(
            &mut self,
            _frame: &mut RenderFrame,
            _input_events: &[InputEvent],
            _dirty: &[crate::frame::TargetId],
        ) {
        }

        fn apply_io_results(&mut self, results: Vec<crate::relay::IoResult>) -> bool {
            self.applied.fetch_add(results.len(), Ordering::SeqCst);
            self.changed
        }
    }

    #[test]
    fn the_logic_loop_drains_io_results_into_the_runtime() {
        // The gap RFC-0028 §5 step 3 names: the channel had a sender and a
        // receiver and nothing on the logic side ever called it.
        let relay = Arc::new(Relay::new().unwrap());
        let applied = Arc::new(AtomicUsize::new(0));
        let applied_rt = Arc::clone(&applied);

        let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
            Box::new(DrainingRuntime {
                applied: applied_rt,
                changed: true,
            })
        })
        .unwrap();

        relay.io_result_sender().send(Box::new(1_i32)).unwrap();

        let start = Instant::now();
        while applied.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        relay.wake_logic();
        handle.join().unwrap();

        assert_eq!(applied.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_applied_result_wakes_a_wait_mode_render_loop_with_no_input_at_all() {
        // RFC-0029 §2: without this, a network reply or a timer tick updates
        // state and then sits unseen until some unrelated OS event repaints.
        let relay = Arc::new(Relay::new().unwrap());
        let woke = Arc::new(AtomicUsize::new(0));
        let woke_cb = Arc::clone(&woke);
        relay.set_frame_waker(Arc::new(move || {
            woke_cb.fetch_add(1, Ordering::SeqCst);
        }));

        let handle = Relay::spawn_logic_from_view(&relay, |_arena| {
            Box::new(DrainingRuntime {
                applied: Arc::new(AtomicUsize::new(0)),
                changed: true,
            })
        })
        .unwrap();

        relay.io_result_sender().send(Box::new(1_i32)).unwrap();

        let start = Instant::now();
        while woke.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        relay.wake_logic();
        handle.join().unwrap();

        assert!(
            woke.load(Ordering::SeqCst) >= 1,
            "an I/O-applied tick must wake the renderer"
        );
    }

    /// A runtime whose first `frames` ticks each ask for another, the way an
    /// `on measure` write or an animation does, with no input and no reply.
    struct AskingRuntime {
        frames: usize,
    }

    impl LogicRuntime for AskingRuntime {
        fn evaluate_tick(
            &mut self,
            _frame: &mut RenderFrame,
            _input_events: &[InputEvent],
            _dirty: &[crate::frame::TargetId],
        ) {
            self.frames = self.frames.saturating_sub(1);
        }

        fn wants_another_frame(&self) -> bool {
            self.frames > 0
        }
    }

    /// Runs an `AskingRuntime` until it settles and returns how many times it
    /// woke the renderer.
    fn wakes_for(frames: usize, expected: usize) -> usize {
        let relay = Arc::new(Relay::new().unwrap());
        let woke = Arc::new(AtomicUsize::new(0));
        let woke_cb = Arc::clone(&woke);
        relay.set_frame_waker(Arc::new(move || {
            woke_cb.fetch_add(1, Ordering::SeqCst);
        }));
        let handle =
            Relay::spawn_logic_from_view(&relay, move |_arena| Box::new(AskingRuntime { frames }))
                .unwrap();
        // Every asked-for tick first (with no renderer, each waits out its
        // pace, and a loaded machine can take far longer than the paces add
        // up to), then many idle parks: a settled runtime must stay asleep
        // through them.
        let start = Instant::now();
        while woke.load(Ordering::SeqCst) < expected && start.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(FRAME_PACE + UNSEEN_PACE * 3);
        relay.request_shutdown();
        relay.wake_logic();
        handle.join().unwrap();
        woke.load(Ordering::SeqCst)
    }

    /// A runtime that always wants another frame, as a running animation
    /// does, counting its ticks.
    struct Animating {
        ticks: Arc<AtomicUsize>,
    }

    impl LogicRuntime for Animating {
        fn evaluate_tick(
            &mut self,
            _frame: &mut RenderFrame,
            _input_events: &[InputEvent],
            _dirty: &[crate::frame::TargetId],
        ) {
            self.ticks.fetch_add(1, Ordering::SeqCst);
        }

        fn wants_another_frame(&self) -> bool {
            true
        }
    }

    /// Runs an animation for `run`, with a renderer that draws the latest
    /// frame every `draw_every` when there is one (`None`: no renderer, as
    /// for a hidden window), and returns how many ticks the logic thread made,
    /// how many frames the renderer drew, and how many whole `FRAME_PACE`s
    /// went by between one drawing and the next, each of which the logic
    /// thread may answer with a tick of its own.
    fn animation_ticks(run: Duration, draw_every: Option<Duration>) -> (usize, usize, usize) {
        let relay = Arc::new(Relay::new().unwrap());
        let ticks = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&ticks);
        let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
            Box::new(Animating { ticks: counted })
        })
        .unwrap();
        let start = Instant::now();
        let mut drawn = 0;
        let mut overdue = 0;
        let mut last_draw = start;
        while start.elapsed() < run {
            match draw_every {
                Some(period) => {
                    thread::sleep(period);
                    if let Some(frame) = relay.current() {
                        drawn += 1;
                        let waited = last_draw.elapsed().as_nanos() / FRAME_PACE.as_nanos();
                        overdue += usize::try_from(waited).unwrap();
                        last_draw = Instant::now();
                        relay.mark_rendered(frame.version());
                    }
                }
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
        relay.request_shutdown();
        relay.wake_logic();
        handle.join().unwrap();
        (ticks.load(Ordering::SeqCst), drawn, overdue)
    }

    /// An animation ticks once per frame drawn, not as fast as the thread can
    /// go and not slower: about as many ticks as frames the display drew.
    /// Counted against the frames actually drawn, so a loaded machine that
    /// draws fewer is held to fewer. (A tick can miss a frame drawn the
    /// instant before it published, hence half.) A machine that holds a draw
    /// back past `FRAME_PACE` gets the tick the logic thread then makes
    /// without it, which is why the overdue ones are allowed on top.
    #[test]
    fn an_animation_ticks_once_per_frame_drawn() {
        let (ticks, drawn, overdue) =
            animation_ticks(Duration::from_millis(300), Some(Duration::from_millis(5)));
        assert!(
            ticks <= drawn + overdue + 3 && ticks * 2 + 3 >= drawn,
            "{ticks} ticks for {drawn} frames drawn, {overdue} overdue"
        );
    }

    /// With no frame being drawn (a hidden window), an animation slows to a
    /// tick every `UNSEEN_PACE` instead of spinning.
    #[test]
    fn an_animation_nobody_sees_ticks_slowly() {
        let (ticks, ..) = animation_ticks(Duration::from_millis(500), None);
        assert!((3..=8).contains(&ticks), "{ticks} ticks in 500 ms unseen");
    }

    /// A display slower than the frame pace (here a frame every 25 ms) keeps
    /// the animation at its rate: a late frame is not an unseen one.
    #[test]
    fn a_slow_display_is_not_mistaken_for_a_hidden_window() {
        let (ticks, drawn, _) =
            animation_ticks(Duration::from_millis(500), Some(Duration::from_millis(25)));
        assert!(
            ticks * 2 + 3 >= drawn,
            "{ticks} ticks for {drawn} frames drawn"
        );
    }

    #[test]
    fn a_runtime_that_wants_another_frame_wakes_the_renderer_with_no_input() {
        // The frame that shows an `on measure` write has no event behind it;
        // without this it waited for the next mouse move.
        // One wake per tick that asked for another, and one for the frame
        // in which it stopped asking, which nothing else would draw.
        assert_eq!(
            wakes_for(3, 3),
            3,
            "one wake per tick that asked for another"
        );
        assert_eq!(
            wakes_for(0, 1),
            1,
            "a runtime that never asks is woken for its first frame only"
        );
    }

    #[test]
    fn a_result_that_changed_nothing_does_not_cost_a_repaint() {
        // The other direction of the same rule: `apply_io_results` reporting
        // `false` means no `var` moved, so there is nothing new to present.
        let relay = Arc::new(Relay::new().unwrap());
        let woke = Arc::new(AtomicUsize::new(0));
        let woke_cb = Arc::clone(&woke);
        relay.set_frame_waker(Arc::new(move || {
            woke_cb.fetch_add(1, Ordering::SeqCst);
        }));
        let applied = Arc::new(AtomicUsize::new(0));
        let applied_rt = Arc::clone(&applied);

        let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
            Box::new(DrainingRuntime {
                applied: applied_rt,
                changed: false,
            })
        })
        .unwrap();

        relay.io_result_sender().send(Box::new(1_i32)).unwrap();
        let start = Instant::now();
        while applied.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        relay.wake_logic();
        handle.join().unwrap();

        // The one wake is the first frame's.
        assert_eq!(
            woke.load(Ordering::SeqCst),
            1,
            "a reply that wrote nothing must not wake the renderer"
        );
    }

    #[test]
    fn frame_waker_fires_after_an_input_bearing_tick() {
        // The wake-on-publish contract (Wait-mode redraw): after the logic
        // thread processes input and publishes, it must fire the installed
        // waker so an event-driven render loop knows to present the update.
        let relay = Arc::new(Relay::new().unwrap());
        let woke = Arc::new(AtomicUsize::new(0));
        let woke_cb = Arc::clone(&woke);
        relay.set_frame_waker(Arc::new(move || {
            woke_cb.fetch_add(1, Ordering::SeqCst);
        }));

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_factory = Arc::clone(&hits);
        let handle = Relay::spawn_logic_from_view(&relay, move |arena| {
            Box::new(CounterRuntime {
                signal: crate::evaluator::Signal::new_in(arena, 0_i64),
                hits: hits_factory,
            })
        })
        .expect("thread spawn should succeed in tests");

        // Feed an input event; the next (input-bearing) tick must wake.
        relay.push_input(InputEvent::new(
            crate::SurfaceId::MAIN,
            crate::platform::EventKind::PointerDown,
            (1.0, 1.0),
            (0.0, 0.0),
            None,
            0,
            crate::KeyModifiers::default(),
        ));

        let start = Instant::now();
        while woke.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
            thread::yield_now();
        }
        relay.request_shutdown();
        handle.join().expect("logic thread must not panic");

        assert!(
            woke.load(Ordering::SeqCst) >= 1,
            "an input-bearing tick must fire the frame waker"
        );
    }

    #[test]
    fn wake_is_send_sync_clone_and_coalesces_between_frames() {
        const fn assert_send_sync_clone<T: Send + Sync + Clone>() {}
        assert_send_sync_clone::<Wake>();

        let relay = Arc::new(Relay::new().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        relay.set_frame_waker(Arc::new(move || {
            hits_cb.fetch_add(1, Ordering::SeqCst);
        }));

        // 10,000 frame wakes before a single drain collapse to one wake.
        let wake = relay.wake();
        let worker = thread::spawn(move || {
            for _ in 0..10_000 {
                wake.frame();
            }
        });
        worker.join().unwrap();

        assert!(relay.has_pending_wake());
        assert_eq!(relay.take_wakes(), (true, false));
        assert!(!relay.has_pending_wake());
        assert_eq!(relay.take_wakes(), (false, false));

        // After shutdown, both wake.frame() and wake.view() are no-ops.
        let slot = Arc::new(WakeSlot::new());
        let view_wake = relay.wake_hub().wake_for(&slot);
        let frame_wake = relay.wake();
        relay.request_shutdown();
        view_wake.view();
        frame_wake.frame();
        assert!(!slot.is_dirty());
        assert!(!relay.has_pending_wake());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
}
