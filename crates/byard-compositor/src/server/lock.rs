//! A screen that is locked: a program covers it, and nothing else is seen or has
//! the keys until that program says that it is who it is.

use std::time::{Duration, Instant};

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};

use super::State;
use crate::arrange::ScreenId;
use crate::scene::SurfaceId;

/// How long the cover of a program that locks is waited for. The app covers the
/// screen by itself in the meantime.
const COVERED: Duration = Duration::from_millis(600);

/// The program that locked the session.
pub(super) struct Lock {
    by: ExtSessionLockV1,
    /// Who waits to hear that it is locked.
    told: Option<SessionLocker>,
    /// What covers each screen.
    covers: Vec<(ScreenId, SurfaceId, LockSurface)>,
}

impl State {
    /// Whether nothing but what covers the screens is to be seen or used.
    pub(super) fn is_locked(&self) -> bool {
        self.lock.is_some()
    }

    /// What covers the screens, and which each.
    pub(super) fn covers(&self) -> impl Iterator<Item = (ScreenId, SurfaceId, &WlSurface)> {
        self.lock.iter().flat_map(|lock| {
            let shown = lock.covers.iter().filter(|(.., cover)| cover.alive());
            shown.map(|(screen, id, cover)| (*screen, *id, cover.wl_surface()))
        })
    }

    /// Whether a surface is what covers a screen.
    pub(super) fn is_cover(&self, id: SurfaceId) -> bool {
        self.covers().any(|(_, cover, _)| cover == id)
    }

    /// What covers the screen in use, which has the keys.
    pub(super) fn front_cover(&self) -> Option<WlSurface> {
        let front = self.front_monitor().map(|monitor| monitor.id);
        self.covers()
            .find(|(screen, ..)| Some(*screen) == front)
            .or_else(|| self.covers().next())
            .map(|(.., cover)| WlSurface::clone(cover))
    }

    /// Something that covers a screen was drawn. When all are covered the program
    /// hears that it is locked.
    pub(super) fn cover_drawn(&mut self, id: SurfaceId) {
        if self.is_cover(id) && self.covers().count() >= self.monitors.len() {
            self.tell_locked();
        }
    }

    fn tell_locked(&mut self) {
        if let Some(told) = self.lock.as_mut().and_then(|lock| lock.told.take()) {
            told.lock();
        }
    }

    /// Takes in what was committed of a cover.
    pub(super) fn cover_committed(&mut self, id: SurfaceId, root: &WlSurface) {
        let screen = self.covers().find(|(_, cover, _)| *cover == id);
        let Some(size) = screen.and_then(|(screen, ..)| Some(self.monitor(screen)?.size)) else {
            return;
        };
        let tree = self.tree(root, (0, 0).into(), size);
        if tree.layers.is_empty() {
            return;
        }
        if self.roots.insert(id, WlSurface::clone(root)).is_none() {
            self.tell_scale(id, root);
            self.give_keyboard();
        }
        self.scene.show(id, tree);
        self.mind_unseen(id);
        self.changed = true;
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.also.lock
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // One whose program ended without opening it stays locked, and another can
        // take its place. One that is there is not to be taken from.
        if self.lock.as_ref().is_some_and(|lock| lock.by.is_alive()) {
            return;
        }
        self.lock = Some(Lock {
            by: ExtSessionLockV1::clone(confirmation.ext_session_lock()),
            told: Some(confirmation),
            covers: Vec::new(),
        });
        self.scene.set_locked(true);
        self.panel = None;
        self.release();
        let later = Timer::from_duration(COVERED);
        let set = self.handle.insert_source(later, |_: Instant, (), state| {
            state.tell_locked();
            TimeoutAction::Drop
        });
        if set.is_err() {
            self.tell_locked();
        }
        self.rearranged();
    }

    fn unlock(&mut self) {
        if let Some(lock) = self.lock.take() {
            for (_, id, _) in lock.covers {
                self.forget_tree(id);
            }
        }
        self.scene.set_locked(false);
        self.rearranged();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let id = self.number(surface.wl_surface());
        let Some(monitor) = self.asked_monitor(Some(&output)) else {
            return;
        };
        let (screen, (w, h)) = (monitor.id, monitor.size);
        surface.with_pending_state(|state| {
            let side = |pixels: i32| pixels.max(0).unsigned_abs();
            state.size = Some((side(w), side(h)).into());
        });
        surface.send_configure();
        if let Some(lock) = &mut self.lock {
            lock.covers.push((screen, id, surface));
        }
    }
}

smithay::delegate_session_lock!(State);
