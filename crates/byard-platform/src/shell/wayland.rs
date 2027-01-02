//! Main-thread access to the shell connection. Keep callbacks short. Never
//! read the socket, roundtrip, destroy a borrowed role, attach a buffer or
//! commit a Byard surface. Use [`WaylandContext::request_commit`] instead.

pub use super::Shell as LoopState;
pub use byard_core::{ScreenInfo, SurfaceId};
pub use sctk::reexports::{calloop, protocols_wlr as wayland_protocols_wlr};
pub use smithay_client_toolkit as sctk;
pub use {wayland_client, wayland_protocols};

use super::{Role, Shell, Surf, outputs};

use calloop::LoopHandle;
use sctk::{
    session_lock::SessionLockSurface,
    shell::{
        wlr_layer::LayerSurface,
        xdg::{popup::Popup, window::Window},
    },
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::ObjectId,
    globals::{BindError, GlobalList},
    protocol::{wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface},
};
use wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::XdgActivationV1,
};

/// One extension per registration. Hooks run in registration order.
/// A panic in a hook or queue disables that extension.
pub trait WaylandExtension: 'static {
    /// The registry is ready, before the first surface.
    fn connected(&mut self, _cx: &mut WaylandContext<'_>) {}
    /// The role exists and has yet to make its initial commit.
    fn surface_created(&mut self, _cx: &mut WaylandContext<'_>, _surface: &SurfaceHandle<'_>) {}
    /// The compositor configured this size.
    fn surface_configured(&mut self, _cx: &mut WaylandContext<'_>, _surface: &SurfaceHandle<'_>) {}
    /// A rendered frame is about to be presented.
    fn before_commit(&mut self, _cx: &mut WaylandContext<'_>, _surface: &SurfaceHandle<'_>) {}
    /// Last chance to release objects attached to the surface.
    fn surface_destroyed(&mut self, _cx: &mut WaylandContext<'_>, _surface: &SurfaceHandle<'_>) {}
    /// The full list of screens at startup and after changes.
    fn screens_changed(&mut self, _cx: &mut WaylandContext<'_>, _screens: &[ScreenInfo]) {}
    /// Release objects for the withdrawn registry name.
    fn global_removed(&mut self, _cx: &mut WaylandContext<'_>, _name: u32, _interface: &str) {}
    /// A key, pointer button or touch press, before the application handles it.
    fn input(&mut self, _cx: &mut WaylandContext<'_>, _surface: &SurfaceHandle<'_>) {}
}

/// Borrowed role, owned by Byard.
pub enum SurfaceKind<'a> {
    /// A panel.
    Layer(&'a LayerSurface),
    /// An xdg toplevel.
    Window(&'a Window),
    /// An xdg popup.
    Popup(&'a Popup),
    /// What covers a screen while the session is locked.
    Lock(&'a SessionLockSurface),
}
/// Dereferences to the raw surface for generated protocol requests.
/// Direct buffer attachment through this handle is rejected. Raw protocol
/// access through a role cannot be intercepted by the client library.
pub struct BorrowedSurface<'a>(&'a WlSurface);
impl std::ops::Deref for BorrowedSurface<'_> {
    type Target = WlSurface;
    fn deref(&self) -> &WlSurface {
        self.0
    }
}
impl BorrowedSurface<'_> {
    /// Byard owns buffer attachment. This request is never sent.
    ///
    /// # Panics
    /// In debug builds, to identify the offending extension.
    pub fn attach(
        &self,
        _buffer: Option<&wayland_client::protocol::wl_buffer::WlBuffer>,
        _x: i32,
        _y: i32,
    ) {
        debug_assert!(false, "only Byard may attach a buffer to its surface");
    }
}

/// A live surface, borrowed for a hook.
pub struct SurfaceHandle<'a> {
    id: SurfaceId,
    surf: &'a Surf,
    screen: Option<&'a str>,
    wl: BorrowedSurface<'a>,
}
impl SurfaceHandle<'_> {
    /// The engine surface id.
    #[must_use]
    pub fn id(&self) -> SurfaceId {
        self.id
    }
    /// The Byld name, falling back to namespace or title.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        let spec = &self.surf.spec;
        [&spec.name, &spec.title]
            .into_iter()
            .find(|s| !s.is_empty())
            .map(String::as_str)
    }
    /// The most recently entered screen still occupied, named as in `screens`.
    /// Before the first enter, only a panel with a live requested output has one.
    #[must_use]
    pub fn screen(&self) -> Option<&str> {
        self.screen
    }
    /// Logical pixels, zero until the first configure.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        self.surf.logical
    }
    /// Current buffer scale including any fractional part.
    #[must_use]
    pub fn scale(&self) -> f64 {
        self.surf.scale
    }
    /// The borrowed protocol object.
    #[must_use]
    pub fn wl_surface(&self) -> &BorrowedSurface<'_> {
        &self.wl
    }
    /// The role that Byard assigned.
    #[must_use]
    pub fn kind(&self) -> SurfaceKind<'_> {
        match &self.surf.role {
            Role::Layer(l) => SurfaceKind::Layer(l),
            Role::Window(w) => SurfaceKind::Window(w),
            Role::Popup(p) => SurfaceKind::Popup(p),
            Role::Lock(l) => SurfaceKind::Lock(l.role()),
        }
    }
}

type Pending = Box<dyn FnMut(&mut Context<'_>) -> Result<(), wayland_client::DispatchError>>;

/// The live registry paired with an extension queue. Binding through this
/// view associates diagnostics with the extension even if it ignores errors.
pub struct QueueGlobals<'a> {
    list: &'a GlobalList,
    owner: &'static str,
    bound: &'a std::cell::RefCell<Vec<u32>>,
}
impl std::ops::Deref for QueueGlobals<'_> {
    type Target = GlobalList;
    fn deref(&self) -> &GlobalList {
        self.list
    }
}
impl QueueGlobals<'_> {
    /// Bind a singleton using the same version negotiation as [`GlobalList::bind`].
    ///
    /// # Errors
    /// Returns the registry error for absent or unsupported globals.
    pub fn bind<I, S, U>(
        &self,
        qh: &QueueHandle<S>,
        versions: std::ops::RangeInclusive<u32>,
        data: U,
    ) -> Result<I, BindError>
    where
        I: Proxy + 'static,
        S: Dispatch<I, U> + 'static,
        U: Send + Sync + 'static,
    {
        let interface = I::interface().name;
        let object = self.list.bind(qh, versions, data).inspect_err(|error| {
            eprintln!(
                "Wayland extension {} cannot bind {interface}: {error}",
                self.owner
            );
        })?;
        if let Some(name) = self.list.contents().with_list(|list| {
            list.iter()
                .find(|g| g.interface == interface)
                .map(|g| g.name)
        }) {
            let mut bound = self.bound.borrow_mut();
            if !bound.contains(&name) {
                bound.push(name);
            }
        }
        Ok(object)
    }
}

/// The connection and the registration's queues.
pub struct WaylandContext<'a> {
    shared: &'a mut Shared,
    owner: &'static str,
    bound: &'a std::cell::RefCell<Vec<u32>>,
    queues: &'a mut Vec<Pending>,
}
impl WaylandContext<'_> {
    /// The connection shared with the application.
    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.shared.conn
    }
    /// All advertised globals and their current versions.
    #[must_use]
    pub fn globals(&self) -> &GlobalList {
        &self.shared.globals
    }
    /// Register sources on the main loop.
    #[must_use]
    pub fn loop_handle(&self) -> &LoopHandle<'static, LoopState> {
        &self.shared.handle
    }
    /// Reuse the live registry. Creating a queue never requires a round trip.
    /// Bind through this queue's handle to isolate events from other extensions
    /// using the same protocol.
    #[must_use]
    pub fn own_queue<S: 'static>(&self) -> (QueueGlobals<'_>, EventQueue<S>) {
        (
            QueueGlobals {
                list: self.globals(),
                owner: self.owner,
                bound: self.bound,
            },
            self.connection().new_event_queue(),
        )
    }
    /// Transfer dispatch to the shell. No second socket reader is installed.
    pub fn insert_queue<S: 'static>(&mut self, mut queue: EventQueue<S>, mut state: S) {
        self.queues.push(Box::new(move |cx| {
            if let std::task::Poll::Ready(Err(e)) = queue.poll_dispatch_pending(cx, &mut state) {
                return Err(e);
            }
            Ok(())
        }));
    }
    /// Coalesce changes until the next commit or the end of this turn.
    pub fn request_commit(&mut self, id: SurfaceId) {
        if !self.shared.commits.contains(&id) {
            self.shared.commits.push(id);
        }
    }

    /// Request a token for this surface's last press. Await it off the main
    /// loop. A nonempty token does not guarantee focus.
    pub fn activation_token(&mut self, surface: &SurfaceHandle<'_>) -> ActivationToken {
        let (mut tx, rx) = oneshot::channel();
        let qh = &self.shared.qh;
        match self.globals().bind::<XdgActivationV1, _, _>(qh, 1..=1, ()) {
            Err(_) => {
                let _ = tx.send(Err(ActivationError::Missing));
            }
            Ok(manager) => {
                if let Some((seat, serial)) = surface
                    .surf
                    .press
                    .as_ref()
                    .and_then(|(seat, n)| seat.upgrade().ok().map(|seat| (seat, *n)))
                {
                    let token = manager.get_activation_token(qh, ());
                    token.set_serial(serial, &seat);
                    token.set_surface(surface.wl_surface());
                    token.commit();
                    // Register once so dropping the future also wakes a sleeping shell.
                    let _ = tx.poll_closed(&mut Context::from_waker(&self.shared.waker));
                    self.shared.activations.push(Activation {
                        token,
                        tx,
                        deadline: Instant::now() + Duration::from_secs(5),
                    });
                } else {
                    let _ = tx.send(Err(ActivationError::NoInput));
                }
                manager.destroy();
            }
        }
        ActivationToken { rx }
    }
}

pub(super) type Press = (wayland_client::Weak<WlSeat>, u32);
/// A runtime-independent activation reply. Dropping it cancels the request.
#[must_use = "dropping the future cancels activation"]
pub struct ActivationToken {
    rx: oneshot::Receiver<Result<String, ActivationError>>,
}

impl Future for ActivationToken {
    type Output = Result<String, ActivationError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.rx)
            .poll(cx)
            .map(|reply| reply.unwrap_or(Err(ActivationError::Closed)))
    }
}

/// Why the shell could not supply an activation token.
#[derive(Debug, PartialEq, Eq)]
pub enum ActivationError {
    /// The activation global is unavailable.
    Missing,
    /// No press from a live seat on this surface.
    NoInput,
    /// The compositor supplied an empty token.
    Refused,
    /// The compositor did not reply within five seconds.
    TimedOut,
    /// The shell closed or dropped the pending request.
    Closed,
}
struct Activation {
    token: XdgActivationTokenV1,
    tx: oneshot::Sender<Result<String, ActivationError>>,
    deadline: Instant,
}

impl Activation {
    fn finish(self, result: Result<String, ActivationError>) {
        self.token.destroy();
        let _ = self.tx.send(result);
    }
}

wayland_client::delegate_noop!(Shell: ignore XdgActivationV1);
impl Dispatch<XdgActivationTokenV1, ()> for Shell {
    fn event(
        shell: &mut Self,
        proxy: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event
            && let Some(door) = &mut shell.door
            && let Some(index) = door
                .shared
                .activations
                .iter()
                .position(|request| &request.token == proxy)
        {
            door.shared
                .activations
                .swap_remove(index)
                .finish(if token.is_empty() {
                    Err(ActivationError::Refused)
                } else {
                    Ok(token)
                });
        }
    }
}

#[derive(Default)]
#[doc(hidden)]
pub struct Extensions(Vec<Entry>);
struct Entry {
    name: &'static str,
    extension: Box<dyn WaylandExtension>,
    bound: std::cell::RefCell<Vec<u32>>,
    queues: Vec<Pending>,
}

fn guarded<T>(name: &str, hook: &str, f: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => Some(value),
        Err(payload) => {
            eprintln!("Wayland extension {name} panicked in {hook}, disabling it");
            // A custom panic payload can itself panic on drop.
            if let Err(nested) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(nested);
            }
            None
        }
    }
}

impl Extensions {
    fn retain(&mut self, mut keep: impl FnMut(&mut Entry) -> bool) {
        let mut index = 0;
        while index < self.0.len() {
            if keep(&mut self.0[index]) {
                index += 1;
                continue;
            }
            let entry = self.0.remove(index);
            // Dropping the whole entry at once could unwind through a second panic.
            guarded(entry.name, "extension teardown", || drop(entry.extension));
            for queue in entry.queues {
                guarded(entry.name, "queue teardown", || drop(queue));
            }
        }
    }

    pub fn push<E: WaylandExtension>(&mut self, extension: E) {
        self.0.push(Entry {
            name: std::any::type_name::<E>(),
            extension: Box::new(extension),
            bound: std::cell::RefCell::default(),
            queues: Vec::new(),
        });
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

struct Shared {
    globals: GlobalList,
    conn: Connection,
    handle: LoopHandle<'static, Shell>,
    qh: QueueHandle<Shell>,
    commits: Vec<SurfaceId>,
    activations: Vec<Activation>,
    waker: Waker,
}
/// A requested output is only a hint until the compositor places the surface.
pub(super) enum Placement {
    Requested(ObjectId),
    Entered(Vec<ObjectId>),
}

impl Placement {
    pub(super) fn enter(&mut self, output: ObjectId) {
        match self {
            Self::Requested(_) => *self = Self::Entered(vec![output]),
            Self::Entered(outputs) if !outputs.contains(&output) => outputs.push(output),
            Self::Entered(_) => {}
        }
    }

    pub(super) fn leave(&mut self, output: &ObjectId) {
        match self {
            Self::Requested(id) if id == output => *self = Self::Entered(Vec::new()),
            Self::Entered(outputs) => outputs.retain(|id| id != output),
            Self::Requested(_) => {}
        }
    }

    fn current(&self) -> Option<&ObjectId> {
        match self {
            Self::Requested(id) => Some(id),
            Self::Entered(outputs) => outputs.last(),
        }
    }
}

pub(super) struct Door {
    names: Vec<(ObjectId, String)>,
    shared: Shared,
    extensions: Extensions,
}
struct QueueWake(calloop::LoopSignal);
impl Wake for QueueWake {
    fn wake(self: Arc<Self>) {
        self.0.wakeup();
    }
}

#[derive(Debug, Copy, Clone)]
pub(super) enum Hook {
    Created,
    Configured,
    BeforeCommit,
    Destroyed,
    Input,
}
impl Extensions {
    fn notify(
        &mut self,
        shared: &mut Shared,
        hook: &str,
        mut f: impl FnMut(&mut dyn WaylandExtension, &mut WaylandContext<'_>),
    ) {
        self.retain(|entry| {
            let mut cx = WaylandContext {
                shared,
                owner: entry.name,
                bound: &entry.bound,
                queues: &mut entry.queues,
            };
            guarded(entry.name, hook, || f(entry.extension.as_mut(), &mut cx)).is_some()
        });
    }
}

impl Door {
    pub(super) fn surface(&mut self, id: SurfaceId, surf: &Surf, hook: Hook) {
        let surface = &SurfaceHandle {
            id,
            surf,
            wl: BorrowedSurface(&surf.wl),
            screen: surf.placement.current().and_then(|id| {
                self.names
                    .iter()
                    .find(|(key, _)| key == id)
                    .map(|(_, name)| name.as_str())
            }),
        };
        let label = match hook {
            Hook::Created => "surface_created",
            Hook::Configured => "surface_configured",
            Hook::BeforeCommit => "before_commit",
            Hook::Destroyed => "surface_destroyed",
            Hook::Input => "input",
        };
        self.extensions
            .notify(&mut self.shared, label, |ext, cx| match hook {
                Hook::Created => ext.surface_created(cx, surface),
                Hook::Configured => ext.surface_configured(cx, surface),
                Hook::BeforeCommit => {
                    ext.before_commit(cx, surface);
                    debug_assert!(surf.wl.is_alive(), "extension destroyed Byard's surface");
                }
                Hook::Destroyed => ext.surface_destroyed(cx, surface),
                Hook::Input => ext.input(cx, surface),
            });
        if matches!(hook, Hook::Created | Hook::BeforeCommit | Hook::Destroyed) {
            self.shared.commits.retain(|v| *v != id);
        }
    }
    pub(super) fn screens(&mut self, screens: &[ScreenInfo]) {
        self.extensions
            .notify(&mut self.shared, "screens_changed", |ext, cx| {
                ext.screens_changed(cx, screens);
            });
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.shared.activations.iter().map(|r| r.deadline).min()
    }

    fn dispatch(&mut self) {
        if !self.shared.activations.is_empty() {
            let now = Instant::now();
            let requests = &mut self.shared.activations;
            for index in (0..requests.len()).rev() {
                if requests[index].tx.is_closed() {
                    requests.swap_remove(index).token.destroy();
                } else if requests[index].deadline <= now {
                    requests
                        .swap_remove(index)
                        .finish(Err(ActivationError::TimedOut));
                }
            }
        }
        let mut cx = Context::from_waker(&self.shared.waker);
        self.extensions.retain(|entry| {
            match guarded(entry.name, "queue dispatch", || {
                entry.queues.iter_mut().try_for_each(|poll| poll(&mut cx))
            }) {
                Some(Ok(())) => return true,
                Some(Err(e)) => eprintln!("Wayland extension {} queue failed: {e}", entry.name),
                None => {}
            }
            false
        });
    }
}

impl sctk::registry::RegistryHandler<Shell> for Door {
    fn remove_global(
        shell: &mut Shell,
        _: &Connection,
        _: &QueueHandle<Shell>,
        name: u32,
        interface: &str,
    ) {
        if let Some(door) = &mut shell.door {
            if interface == XdgActivationV1::interface().name {
                for request in door.shared.activations.drain(..) {
                    request.finish(Err(ActivationError::Missing));
                }
            }
            door.extensions
                .notify(&mut door.shared, "global_removed", |ext, cx| {
                    let mut bound = cx.bound.borrow_mut();
                    if let Some(index) = bound.iter().position(|n| *n == name) {
                        bound.swap_remove(index);
                        eprintln!(
                            "Wayland extension {}: compositor withdrew {interface} (global {name})",
                            cx.owner
                        );
                    }
                    drop(bound);
                    ext.global_removed(cx, name, interface);
                });
        }
    }
}
impl Shell {
    // SCTK calls output_destroyed before removing the output from its list.
    pub(super) fn refresh_output_names(&mut self, removed: Option<&WlOutput>) {
        let Some(door) = &mut self.door else { return };
        if let Some(output) = removed {
            let id = output.id();
            for (_, surf) in self.surfs.iter_mut() {
                surf.placement.leave(&id);
            }
        }
        door.names.clear();
        for output in self.outputs.outputs().filter(|o| Some(o) != removed) {
            if let Some(info) = self.outputs.info(&output) {
                let facts = outputs::OutputFacts {
                    name: info.name,
                    ..Default::default()
                };
                door.names
                    .push((output.id(), outputs::name_of(door.names.len(), &facts)));
            }
        }
    }

    pub(super) fn connect_extensions(
        &mut self,
        extensions: Extensions,
        globals: GlobalList,
        event_loop: &calloop::EventLoop<'static, Shell>,
        qh: QueueHandle<Shell>,
    ) {
        let mut extensions = extensions;
        if byard_core::activation::enabled() {
            extensions.push(LaunchTokens);
        }
        if extensions.is_empty() {
            return;
        }
        let mut door = Door {
            names: Vec::new(),
            shared: Shared {
                globals,
                conn: Connection::from_backend(self.conn.backend()),
                handle: event_loop.handle(),
                qh,
                commits: Vec::new(),
                activations: Vec::new(),
                waker: Waker::from(Arc::new(QueueWake(event_loop.get_signal()))),
            },
            extensions,
        };
        door.extensions
            .notify(&mut door.shared, "connected", WaylandExtension::connected);
        self.door = Some(door);
        self.refresh_output_names(None);
    }
    pub(super) fn record_press(&mut self, id: SurfaceId) {
        if let Some(door) = &mut self.door
            && let Some(surf) = self.surfs.get_mut(id)
        {
            surf.press = self
                .seat
                .last_press()
                .map(|(seat, n)| (seat.downgrade(), n));
            door.surface(id, surf, Hook::Input);
        }
    }
    pub(super) fn dispatch_extensions(&mut self) {
        if let Some(door) = &mut self.door {
            door.dispatch();
            for id in door.shared.commits.drain(..) {
                if let Some(surf) = self.surfs.get(id) {
                    surf.role.commit();
                }
            }
        }
    }
}

/// Asks for an activation token at each press, for what a service starts next.
struct LaunchTokens;
impl WaylandExtension for LaunchTokens {
    fn input(&mut self, cx: &mut WaylandContext<'_>, surface: &SurfaceHandle<'_>) {
        let reply = cx.activation_token(surface);
        byard_core::activation::press(move || {
            // On a worker of the pool that may block, as `take` asks.
            let pool = tokio::runtime::Handle::try_current().ok()?;
            let soon = async { tokio::time::timeout(Duration::from_millis(200), reply).await };
            pool.block_on(soon).ok()?.ok()
        });
    }
}

#[cfg(test)]
mod tests;
