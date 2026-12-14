//! Surface visibility state machine (RFC-0072 §3), separate from `winit` and
//! Wayland so every platform's transitions can be tested without opening a
//! window.
//!
//! Each platform reports hidden windows differently:
//!
//! - **macOS:** `WindowEvent::Occluded(true)` fires when a window is fully
//!   covered, on another Space, minimised, or when the app is hidden
//!   (`NSApplication` hide / Cmd+H). `window.is_minimized()` distinguishes
//!   minimised (`SurfaceVisibility::Minimised`) from occluded
//!   (`SurfaceVisibility::Hidden`), so an occluded window keeps its swapchain
//!   for Mission Control while a minimised one shrinks it after [`HIDDEN_GRACE`].
//! - **Windows:** `WindowEvent::Occluded(true)` fires when covered; minimising
//!   reports `Resized(0, 0)` and `window.is_minimized() == Some(true)`.
//! - **X11:** `WindowEvent::Occluded(true)` fires where the window manager
//!   reports `VisibilityNotify`; minimising sets `_NET_WM_STATE_HIDDEN`
//!   (`window.is_minimized() == Some(true)`).
//! - **Wayland:** a surface whose `wl_surface.frame` callback has not arrived
//!   for [`HIDDEN_GRACE`] is treated as hidden until the callback arrives; a
//!   compositor that reports `Occluded` or minimised/suspended state is also
//!   honoured. On Hyprland 0.57 both signals exist: switching to another
//!   workspace sends `xdg_toplevel` state `suspended` (xdg-shell v6) and stops
//!   frame callbacks, and a fully covered window gets no `suspended` configure
//!   but its frame callbacks stop too. winit's Wayland backend surfaces neither
//!   (it never emits `Occluded` and does not expose the `suspended` bit), so a
//!   winit window is detected through the callback stall alone: the host calls
//!   `Window::pre_present_notify()` before each present, winit requests one
//!   frame callback and withholds `RedrawRequested` until it returns, and the
//!   stall is measured between presents. The Shell host, which owns its
//!   Wayland queue, reads `suspended` directly as well.

use std::time::Instant;

use byard_core::{HIDDEN_GRACE, PerSurface, SurfaceId, SurfaceVisibility};

/// Per-surface visibility inputs tracked by a host.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent platform signals combined into one SurfaceVisibility"
)]
#[derive(Debug, Default)]
struct SurfaceState {
    /// Reported by `WindowEvent::Occluded(true)` (macOS, Windows, X11, Wayland).
    occluded: bool,
    /// Reported by `window.is_minimized() == Some(true)` or `Resized(0, 0)`.
    minimised: bool,
    /// Wayland `wl_surface.frame` callback pending since this instant.
    wayland_callback_since: Option<Instant>,
    /// True once `wayland_callback_since` has elapsed [`HIDDEN_GRACE`].
    frame_stalled: bool,
    /// The visibility last emitted to the [`byard_core::PlatformHost`].
    last_reported: SurfaceVisibility,
}

impl SurfaceState {
    fn effective(&self, app_hidden: bool) -> SurfaceVisibility {
        if self.minimised {
            SurfaceVisibility::Minimised
        } else if self.occluded || app_hidden || self.frame_stalled {
            SurfaceVisibility::Hidden
        } else {
            SurfaceVisibility::Visible
        }
    }

    fn sync(&mut self, app_hidden: bool) -> Option<SurfaceVisibility> {
        let now = self.effective(app_hidden);
        if now == self.last_reported {
            None
        } else {
            self.last_reported = now;
            Some(now)
        }
    }
}

/// Platform-independent visibility state machine used by [`crate::WinitHost`]
/// and [`crate::ShellHost`], and exposed as the host test seam for RFC-0072 §3.
#[derive(Debug, Default)]
pub struct VisibilityTracker {
    surfaces: PerSurface<SurfaceState>,
    app_hidden: bool,
}

impl VisibilityTracker {
    /// Creates an empty tracker with no registered surfaces.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a newly created surface (starts visible, unless the app
    /// itself is hidden).
    pub fn register(&mut self, id: SurfaceId) -> Option<SurfaceVisibility> {
        let mut state = SurfaceState::default();
        let initial = state.sync(self.app_hidden);
        self.surfaces.insert(id, state);
        initial
    }

    /// Removes a destroyed surface.
    pub fn unregister(&mut self, id: SurfaceId) {
        self.surfaces.remove(id);
    }

    /// Handles `WindowEvent::Occluded(occluded)` together with the window's
    /// current `is_minimized()` query (macOS, Windows, X11, Wayland).
    pub fn on_occluded(
        &mut self,
        id: SurfaceId,
        occluded: bool,
        is_minimised: Option<bool>,
    ) -> Option<SurfaceVisibility> {
        let state = self.surfaces.get_mut(id)?;
        state.occluded = occluded;
        if let Some(m) = is_minimised {
            state.minimised = m;
        } else if !occluded {
            state.minimised = false;
        }
        state.sync(self.app_hidden)
    }

    /// Handles `WindowEvent::Resized(width, height)` together with
    /// `window.is_minimized()`. A zero dimension (Windows minimise) marks the
    /// surface minimised; a positive dimension clears minimised unless
    /// `is_minimised == Some(true)`.
    pub fn on_resized(
        &mut self,
        id: SurfaceId,
        width: u32,
        height: u32,
        is_minimised: Option<bool>,
    ) -> Option<SurfaceVisibility> {
        let state = self.surfaces.get_mut(id)?;
        if width == 0 || height == 0 {
            state.minimised = true;
        } else {
            state.minimised = is_minimised.unwrap_or(false);
        }
        state.sync(self.app_hidden)
    }

    /// Explicitly updates the minimised flag for `id`.
    pub fn on_minimised(&mut self, id: SurfaceId, minimised: bool) -> Option<SurfaceVisibility> {
        let state = self.surfaces.get_mut(id)?;
        state.minimised = minimised;
        state.sync(self.app_hidden)
    }

    /// Updates the app-wide hidden state (`NSApplication` hide on macOS,
    /// `ApplicationHandler::suspended` / `resumed`), returning every surface
    /// whose effective visibility changed.
    pub fn on_app_hidden(&mut self, hidden: bool) -> Vec<(SurfaceId, SurfaceVisibility)> {
        if self.app_hidden == hidden {
            return Vec::new();
        }
        self.app_hidden = hidden;
        let mut changed = Vec::new();
        for (id, state) in self.surfaces.iter_mut() {
            if let Some(vis) = state.sync(self.app_hidden) {
                changed.push((id, vis));
            }
        }
        changed
    }

    /// Records that Wayland surface `id` committed a frame and is awaiting its
    /// `wl_surface.frame` callback since `now`.
    pub fn on_wayland_frame_pending(&mut self, id: SurfaceId, now: Instant) {
        if let Some(state) = self.surfaces.get_mut(id) {
            state.wayland_callback_since.get_or_insert(now);
        }
    }

    /// Forgets surface `id`'s pending Wayland frame clock without clearing a
    /// stall: used when no frame is expected any more (the program settled),
    /// so a visible but still window is not hidden for keeping no callback in
    /// flight, while a surface already marked stalled stays hidden until a
    /// callback really returns.
    pub fn forget_wayland_pending(&mut self, id: SurfaceId) {
        if let Some(state) = self.surfaces.get_mut(id) {
            state.wayland_callback_since = None;
        }
    }

    /// Forgets every surface's pending Wayland frame clock (see
    /// [`Self::forget_wayland_pending`]).
    pub fn forget_all_wayland_pending(&mut self) {
        for (_, state) in self.surfaces.iter_mut() {
            state.wayland_callback_since = None;
        }
    }

    /// Whether surface `id` is hidden because its Wayland frame callback
    /// stalled past [`HIDDEN_GRACE`].
    #[must_use]
    pub fn is_frame_stalled(&self, id: SurfaceId) -> bool {
        self.surfaces.get(id).is_some_and(|s| s.frame_stalled)
    }

    /// Whether any surface is currently frame-stalled.
    #[must_use]
    pub fn any_frame_stalled(&self) -> bool {
        self.surfaces.iter().any(|(_, state)| state.frame_stalled)
    }

    /// Records that Wayland surface `id` received its `wl_surface.frame`
    /// callback, clearing any stalled-frame hidden state.
    pub fn on_wayland_frame_done(&mut self, id: SurfaceId) -> Option<SurfaceVisibility> {
        let state = self.surfaces.get_mut(id)?;
        state.wayland_callback_since = None;
        state.frame_stalled = false;
        state.sync(self.app_hidden)
    }

    /// Checks all Wayland surfaces with pending frame callbacks against
    /// [`HIDDEN_GRACE`] at `now`, returning any that transitioned to hidden.
    pub fn check_wayland_stalls(&mut self, now: Instant) -> Vec<(SurfaceId, SurfaceVisibility)> {
        let mut changed = Vec::new();
        for (id, state) in self.surfaces.iter_mut() {
            let Some(since) = state.wayland_callback_since else {
                continue;
            };
            if !state.frame_stalled && now.saturating_duration_since(since) >= HIDDEN_GRACE {
                state.frame_stalled = true;
                if let Some(vis) = state.sync(self.app_hidden) {
                    changed.push((id, vis));
                }
            }
        }
        changed
    }

    /// Earliest instant at which a pending Wayland frame callback will reach
    /// [`HIDDEN_GRACE`], or `None` if no callback is pending.
    #[must_use]
    pub fn next_stall_deadline(&self) -> Option<Instant> {
        self.surfaces
            .iter()
            .filter_map(|(_, state)| {
                (!state.frame_stalled)
                    .then_some(state.wayland_callback_since)
                    .flatten()
                    .map(|since| since + HIDDEN_GRACE)
            })
            .min()
    }

    /// Current effective visibility of `id`.
    #[must_use]
    pub fn visibility(&self, id: SurfaceId) -> SurfaceVisibility {
        self.surfaces
            .get(id)
            .map_or(SurfaceVisibility::Visible, |s| s.last_reported)
    }

    /// Whether `id` is currently hidden or minimised.
    #[must_use]
    pub fn is_hidden(&self, id: SurfaceId) -> bool {
        self.visibility(id).is_hidden()
    }

    /// Whether at least one surface is registered and all of them are hidden.
    #[must_use]
    pub fn all_hidden(&self) -> bool {
        !self.surfaces.is_empty()
            && self
                .surfaces
                .iter()
                .all(|(_, s)| s.last_reported.is_hidden())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn macos_occluded_vs_minimised_and_app_hide() {
        let mut tracker = VisibilityTracker::new();
        assert_eq!(tracker.register(SurfaceId::MAIN), None);
        assert_eq!(
            tracker.visibility(SurfaceId::MAIN),
            SurfaceVisibility::Visible
        );

        // Fully covered (e.g. another window or macOS Space): Hidden, not Minimised.
        assert_eq!(
            tracker.on_occluded(SurfaceId::MAIN, true, Some(false)),
            Some(SurfaceVisibility::Hidden)
        );
        assert!(tracker.is_hidden(SurfaceId::MAIN));
        assert!(tracker.all_hidden());

        // Minimised while occluded upgrades to Minimised (allows 1x1 swapchain).
        assert_eq!(
            tracker.on_occluded(SurfaceId::MAIN, true, Some(true)),
            Some(SurfaceVisibility::Minimised)
        );

        // Unminimised & revealed returns to Visible.
        assert_eq!(
            tracker.on_occluded(SurfaceId::MAIN, false, Some(false)),
            Some(SurfaceVisibility::Visible)
        );
        assert!(!tracker.is_hidden(SurfaceId::MAIN));

        // App-hide (NSApplication hide / Cmd+H) hides every window as Hidden.
        let second = SurfaceId::new(1);
        tracker.register(second);
        let hidden = tracker.on_app_hidden(true);
        assert_eq!(
            hidden,
            vec![
                (SurfaceId::MAIN, SurfaceVisibility::Hidden),
                (second, SurfaceVisibility::Hidden),
            ]
        );
        assert!(tracker.all_hidden());

        // App-unhide restores both to Visible.
        let shown = tracker.on_app_hidden(false);
        assert_eq!(
            shown,
            vec![
                (SurfaceId::MAIN, SurfaceVisibility::Visible),
                (second, SurfaceVisibility::Visible),
            ]
        );
    }

    #[test]
    fn windows_zero_resize_minimises_and_nonzero_restores() {
        let mut tracker = VisibilityTracker::new();
        tracker.register(SurfaceId::MAIN);

        // Windows sends Resized(0, 0) on minimise.
        assert_eq!(
            tracker.on_resized(SurfaceId::MAIN, 0, 0, Some(true)),
            Some(SurfaceVisibility::Minimised)
        );
        // Restoring sends a positive size.
        assert_eq!(
            tracker.on_resized(SurfaceId::MAIN, 800, 600, Some(false)),
            Some(SurfaceVisibility::Visible)
        );
        // Covering without minimising reports Occluded(true) with is_minimized = false.
        assert_eq!(
            tracker.on_occluded(SurfaceId::MAIN, true, Some(false)),
            Some(SurfaceVisibility::Hidden)
        );
        assert_eq!(
            tracker.on_occluded(SurfaceId::MAIN, false, Some(false)),
            Some(SurfaceVisibility::Visible)
        );
    }

    #[test]
    fn x11_occluded_and_minimised_transitions() {
        let mut tracker = VisibilityTracker::new();
        tracker.register(SurfaceId::MAIN);

        // X11 VisibilityNotify (VisibilityFullyObscured) with is_minimized = None or false.
        assert_eq!(
            tracker.on_occluded(SurfaceId::MAIN, true, None),
            Some(SurfaceVisibility::Hidden)
        );
        assert_eq!(
            tracker.on_occluded(SurfaceId::MAIN, false, None),
            Some(SurfaceVisibility::Visible)
        );
        // X11 _NET_WM_STATE_HIDDEN via minimised flag.
        assert_eq!(
            tracker.on_minimised(SurfaceId::MAIN, true),
            Some(SurfaceVisibility::Minimised)
        );
        assert_eq!(
            tracker.on_minimised(SurfaceId::MAIN, false),
            Some(SurfaceVisibility::Visible)
        );
    }

    #[test]
    fn wayland_frame_callback_stall_hides_after_grace_and_callback_reveals() {
        let mut tracker = VisibilityTracker::new();
        let panel = SurfaceId::new(1);
        tracker.register(panel);

        let t0 = Instant::now();
        tracker.on_wayland_frame_pending(panel, t0);
        assert_eq!(tracker.next_stall_deadline(), Some(t0 + HIDDEN_GRACE));

        // Before the grace period, still visible.
        assert_eq!(
            tracker.check_wayland_stalls(t0 + Duration::from_secs(1)),
            Vec::new()
        );
        assert!(!tracker.is_hidden(panel));

        // At the grace period, transitions to Hidden and clears the stall deadline.
        assert_eq!(
            tracker.check_wayland_stalls(t0 + HIDDEN_GRACE),
            vec![(panel, SurfaceVisibility::Hidden)]
        );
        assert!(tracker.is_hidden(panel));
        assert_eq!(tracker.next_stall_deadline(), None);

        // Frame callback arriving reveals the surface immediately.
        assert_eq!(
            tracker.on_wayland_frame_done(panel),
            Some(SurfaceVisibility::Visible)
        );
        assert!(!tracker.is_hidden(panel));

        // Wayland xdg_toplevel::State::Suspended hides immediately and stays
        // hidden across frame_done until the compositor clears Suspended.
        assert_eq!(
            tracker.on_occluded(panel, true, None),
            Some(SurfaceVisibility::Hidden)
        );
        assert_eq!(tracker.on_wayland_frame_done(panel), None);
        assert!(tracker.is_hidden(panel));
        assert_eq!(
            tracker.on_occluded(panel, false, None),
            Some(SurfaceVisibility::Visible)
        );
    }

    #[test]
    fn settled_window_forgets_its_frame_clock_but_a_stalled_one_stays_hidden() {
        let mut tracker = VisibilityTracker::new();
        let panel = SurfaceId::new(1);
        tracker.register(panel);
        let t0 = Instant::now();

        // A settled program presents once and then has no frame work: the
        // pending clock is forgotten, so no stall can ever be declared for a
        // window that is simply still.
        tracker.on_wayland_frame_pending(panel, t0);
        tracker.forget_wayland_pending(panel);
        assert_eq!(tracker.next_stall_deadline(), None);
        assert_eq!(
            tracker.check_wayland_stalls(t0 + HIDDEN_GRACE + Duration::from_secs(60)),
            Vec::new()
        );
        assert!(!tracker.is_hidden(panel));

        // Once stalled, forgetting the clock (the program stops wanting
        // frames because the surface is hidden) must not reveal it: only a
        // returned callback does.
        tracker.on_wayland_frame_pending(panel, t0);
        assert_eq!(
            tracker.check_wayland_stalls(t0 + HIDDEN_GRACE),
            vec![(panel, SurfaceVisibility::Hidden)]
        );
        assert!(tracker.is_frame_stalled(panel));
        assert!(tracker.any_frame_stalled());
        tracker.forget_all_wayland_pending();
        assert!(tracker.is_hidden(panel));
        assert!(tracker.is_frame_stalled(panel));

        // The returned callback reveals it.
        assert_eq!(
            tracker.on_wayland_frame_done(panel),
            Some(SurfaceVisibility::Visible)
        );
        assert!(!tracker.is_frame_stalled(panel));
    }
}
