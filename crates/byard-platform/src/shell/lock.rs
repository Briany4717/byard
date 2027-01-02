//! Locking the session (`ext-session-lock-v1`).
//!
//! A `Panel` in the `lock` layer is a lock surface, and the session is locked
//! for as long as the program has one. From the moment it is asked, the
//! compositor shows nothing else, and that outlives this program: if it ends
//! with the session locked, by itself or not, the session stays locked. So the
//! only way out is that the program drops its last lock panel, and a panel that
//! went with its screen does not count as dropped.

use byard_core::{SurfaceId, SurfaceSpec};
use smithay_client_toolkit::delegate_session_lock;
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::wl_output::WlOutput;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
    SessionLockSurfaceConfigure,
};

use byard_core::surface::placement::Layer;

use super::{Role, Shell, Surf, Waiting, advertised};

const INTERFACE: &str = "ext_session_lock_manager_v1";

/// The lock of the session, as far as this program has it.
pub(super) struct Lock {
    /// What a lock is asked of; nothing where the compositor has none.
    manager: Option<SessionLockState>,
    /// The lock that was asked for, until it is given back or refused.
    held: Option<SessionLock>,
    /// Whether the program dropped a lock panel of a screen that is there.
    dropped: bool,
}

/// Whether `spec` is a panel that locks the session.
pub(super) fn locks(spec: &SurfaceSpec) -> bool {
    spec.layer.as_ref().is_some_and(|l| l.layer == Layer::Lock)
}

impl Lock {
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Self {
        Self {
            manager: advertised(globals, INTERFACE).map(|_| SessionLockState::new(globals, qh)),
            held: None,
            dropped: false,
        }
    }
}

impl Shell {
    /// Locks the session, unless it is, and covers the screen of `spec`.
    pub(super) fn make_lock(&mut self, id: SurfaceId, spec: &SurfaceSpec) {
        if self.lock.held.is_none() {
            let manager = self.lock.manager.as_ref();
            self.lock.held = manager.and_then(|m| m.lock(&self.qh).ok());
        }
        self.lock.dropped = false;
        let Some(held) = &self.lock.held else {
            let why = "this compositor does not offer ext_session_lock_v1";
            self.refuse_lock(id, spec.handles_close, why);
            return;
        };
        let screen = spec.layer.as_ref().and_then(|l| l.screen.as_deref());
        let output = match screen {
            Some(name) => self.output_named(name),
            None => self.outputs.outputs().next(),
        };
        // A screen takes one lock surface, and a second one would end the
        // connection: it waits for the first to go, as it does for its screen.
        let free = |output: &WlOutput| {
            !self
                .surfs
                .iter()
                .any(|(_, s)| matches!(&s.role, Role::Lock(l) if l.output == *output))
        };
        let Some(output) = output.filter(free) else {
            self.waiting.push(Waiting {
                id,
                spec: SurfaceSpec::clone(spec),
            });
            return;
        };
        let (wl, viewport, fractional) = self.new_wl_surface(id);
        let scale = self.first_scale(spec);
        let surface = held.create_lock_surface(WlSurface::clone(&wl), &output, &self.qh);
        #[cfg(feature = "a11y")]
        self.a11y.attach(id, &self.a11y_tx);
        let role = Role::Lock(LockSurface { surface, output });
        self.surfs.insert(
            id,
            Surf::new(
                SurfaceSpec::clone(spec),
                None,
                role,
                wl,
                viewport,
                fractional,
                scale,
            ),
        );
        self.initial_commit(id);
        self.attach_views(id);
    }

    /// Tells the program that its panel does not lock the session.
    fn refuse_lock(&mut self, id: SurfaceId, handles_close: bool, why: &str) {
        eprintln!("  the session is not locked: {why}");
        if handles_close {
            self.host.on_surface_close(id);
        }
    }

    /// A lock panel went. It is the program that dropped it unless its screen
    /// went first, which the program answers by dropping it too.
    pub(super) fn lock_dropped(&mut self, spec: &SurfaceSpec) {
        let screen = spec.layer.as_ref().and_then(|l| l.screen.as_deref());
        self.lock.dropped |= screen.is_none_or(|name| self.output_named(name).is_some());
    }

    /// Unlocks the session once the program has dropped its last lock panel and
    /// the compositor has locked it: a lock cannot be given back before.
    pub(super) fn settle_lock(&mut self) {
        let some = self.surfs.iter().any(|(_, s)| locks(&s.spec))
            || self.waiting.iter().any(|w| locks(&w.spec));
        if some || !self.lock.dropped {
            return;
        }
        if let Some(held) = self.lock.held.take_if(|held| held.is_locked()) {
            held.unlock();
            self.lock.dropped = false;
        }
    }
}

/// A lock surface and the screen it covers.
pub(super) struct LockSurface {
    surface: SessionLockSurface,
    output: WlOutput,
}

delegate_session_lock!(Shell);

impl LockSurface {
    /// The role object, for the extensions of a program.
    #[cfg(feature = "wayland")]
    pub(super) fn role(&self) -> &SessionLockSurface {
        &self.surface
    }
}

impl SessionLockHandler for Shell {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.settle_lock();
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        // Another program has the session locked, or the compositor unlocked it.
        self.lock.held = None;
        self.lock.dropped = false;
        let open = self.surfs.iter().map(|(id, s)| (id, &s.spec));
        let waiting = self.waiting.iter().map(|w| (w.id, &w.spec));
        let gone: Vec<(SurfaceId, bool)> = open
            .chain(waiting)
            .filter(|(_, spec)| locks(spec))
            .map(|(id, spec)| (id, spec.handles_close))
            .collect();
        for (id, handles_close) in gone {
            self.refuse_lock(id, handles_close, "the compositor ended the lock");
            self.with_windows(|w, b| w.platform_closed(id, b));
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let wl = surface.wl_surface();
        let found = self
            .surfs
            .iter()
            .find(|(_, s)| matches!(&s.role, Role::Lock(l) if l.surface.wl_surface() == wl));
        if let Some(id) = found.map(|(id, _)| id) {
            self.configured(id, configure.new_size);
        }
    }
}
