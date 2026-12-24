//! The OS view hosts of platform views (RFC-0069 §2, §3).
//!
//! The logic thread decides *where* a platform view goes; this side owns the
//! OS views and puts them there. An app keeps a [`PlatformViewsShared`] handle,
//! the engine's presenter applies a frame's placements through it, and a
//! [`PlatformViews`] window view is what learns the native window when it is
//! made (RFC-0069 §1) and lets every OS view go before it is destroyed.
//!
//! # One transaction
//!
//! The presenter wraps the whole of a changed frame in the platform's
//! transaction ([`present`](PlatformViewsShared::present)): on macOS a
//! `CATransaction` whose commit also presents the Byard frame, on Wayland a
//! synchronised subsurface commit that the parent's present applies, so the OS
//! views and the content around them land together and never one frame apart.
//! X11 has no such transaction, and says so.
//!
//! # Cost when unused
//!
//! An app with no platform view never makes a shared handle or a window view,
//! the engine has no presenter, and the present path is the one that was
//! always there.

use std::cell::RefCell;
use std::rc::Rc;

use byard_core::render::{
    FocusDirection, FocusFrom, Host, PhysicalSize, Placement, PlatformEmitter, PlatformPresenter,
    PlatformView, PlatformViewChange, PlatformViewId,
};
use byard_core::window::{WindowContext, WindowView};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as backend;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(all(target_os = "linux", test))]
pub(crate) use linux::test_guard;
#[cfg(target_os = "linux")]
pub(crate) use linux::{is_live_overlay, overlay_route};
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod other;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
use other as backend;

#[cfg(target_os = "macos")]
pub(crate) use macos::take_first_responder;

/// Whether this system has a host for platform views (RFC-0069 §3). Without one
/// an app draws the placeholder of each, and what is above it, in its window.
pub const HOSTS_PLATFORM_VIEWS: bool = cfg!(any(target_os = "macos", target_os = "linux"));

/// The handle an app keeps to its platform-view hosts, shared by the window
/// view that learns the window and the presenter that moves the OS views.
#[derive(Clone, Default)]
pub struct PlatformViewsShared(Rc<RefCell<Hosts>>);

impl PlatformViewsShared {
    /// A handle with no window yet, which is every app until it runs.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// The window view that tells the hosts about the window they live in
/// (RFC-0069 §1). Added to an app's window views when it registers a platform
/// view.
pub struct PlatformViews {
    shared: PlatformViewsShared,
}

impl PlatformViews {
    /// A window view feeding `shared`.
    #[must_use]
    pub fn new(shared: PlatformViewsShared) -> Self {
        Self { shared }
    }
}

impl WindowView for PlatformViews {
    fn window_attached(&mut self, window: &WindowContext<'_>) {
        self.shared.0.borrow_mut().attach(window);
    }

    fn window_destroyed(&mut self, window: &WindowContext<'_>) {
        self.shared.0.borrow_mut().detach(window);
    }

    fn window_occluded(&mut self, surface: byard_core::SurfaceId, occluded: bool) {
        self.shared.0.borrow_mut().occluded(surface, occluded);
    }
}

impl PlatformPresenter for PlatformViewsShared {
    fn present(
        &mut self,
        surface: byard_core::SurfaceId,
        changes: &[PlatformViewChange],
        placements: &[Placement],
        overlays: &[byard_core::render::PromotedOverlay],
        host: Option<&mut byard_core::render::OverlayHost<'_>>,
        present: &mut dyn FnMut(),
    ) {
        self.0
            .borrow_mut()
            .present(surface, changes, placements, overlays, host, present);
    }

    fn on_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
        self.0.borrow_mut().on_memory_pressure(level);
    }
}

#[cfg(all(target_os = "linux", test))]
impl PlatformViewsShared {
    pub(crate) fn place_test_overlays(
        &self,
        surface: byard_core::SurfaceId,
        changes: &[PlatformViewChange],
        placements: &[Placement],
        overlays: &[byard_core::render::PromotedOverlay],
    ) {
        let mut hosts = self.0.borrow_mut();
        hosts.backend.begin();
        for change in changes {
            hosts.apply(change);
        }
        for placement in placements {
            hosts.place(placement);
        }
        let mut seen = Vec::with_capacity(overlays.len());
        for overlay in overlays {
            seen.push(overlay.id);
            let _ = hosts.backend.place_overlay(surface, overlay);
        }
        hosts.backend.retain_overlays(surface, &seen);
        for placement in placements {
            if let Some(entry) = hosts.live.iter().find(|l| l.id == placement.view) {
                entry.host.after_present();
            }
        }
        hosts.backend.commit();
    }

    pub(crate) fn wayland_overlay_surface(
        &self,
        surface: byard_core::SurfaceId,
        id: byard_core::render::OverlayId,
    ) -> Option<wayland_client::protocol::wl_surface::WlSurface> {
        self.0.borrow().backend.wayland_overlay_surface(surface, id)
    }

    pub(crate) fn wayland_host_surface(
        &self,
        surface: byard_core::SurfaceId,
    ) -> Option<wayland_client::protocol::wl_surface::WlSurface> {
        self.0.borrow().backend.wayland_host_surface(surface)
    }
}

/// One mounted platform view on this side: its OS host, the Rust half, and
/// what was last applied to it.
struct Live {
    id: PlatformViewId,
    surface: byard_core::SurfaceId,
    host: backend::HostView,
    view: Box<dyn PlatformView>,
    emitter: PlatformEmitter,
    wake: byard_core::Wake,
    /// The placement last applied, to send only what changed.
    shown: Option<Placement>,
    /// The size last told to the view, physical pixels.
    size: PhysicalSize,
}

/// A [`Host`] for `live`, borrowing the window from `backend` for the call.
fn host_for<'a>(backend: &'a backend::Backend, live: &Live) -> Option<Host<'a>> {
    let window = backend.context(live.surface)?;
    Some(Host::new(
        live.host.parent(),
        window,
        live.size,
        live.emitter.clone(),
        live.wake.clone(),
    ))
}

/// The host state: the platform window and every OS view in it. Main thread
/// only, which is why it is an `Rc<RefCell<_>>` and not a lock.
#[derive(Default)]
struct Hosts {
    backend: backend::Backend,
    live: Vec<Live>,
    /// Surfaces currently occluded by the windowing system.
    occluded: Vec<byard_core::SurfaceId>,
    #[cfg(all(feature = "platform-textures", target_os = "linux"))]
    texture_errors: std::collections::HashSet<String>,
    /// The order of a present's steps, so a test can pin that the OS views are
    /// placed inside the transaction and before the frame is presented.
    #[cfg(test)]
    trace: Vec<&'static str>,
}

impl Hosts {
    fn attach(&mut self, window: &WindowContext<'_>) {
        #[cfg(all(feature = "platform-textures", target_os = "linux"))]
        let old_scale = self.backend.scale(window.surface());
        self.backend.attach(window);
        #[cfg(all(feature = "platform-textures", target_os = "linux"))]
        if (old_scale - window.scale_factor()).abs() > f64::EPSILON {
            for live in &mut self.live {
                if live.surface != window.surface() || live.emitter.texture().is_none() {
                    continue;
                }
                if let Some(placement) = &live.shown {
                    live.size = PhysicalSize::from_logical(
                        placement.rect.width,
                        placement.rect.height,
                        window.scale_factor(),
                    );
                    if let Some(mut cx) = host_for(&self.backend, live) {
                        live.view.resized(live.size, &mut cx);
                    }
                }
            }
        }
    }

    fn make_view_host(
        &mut self,
        surface: byard_core::SurfaceId,
        emitter: &PlatformEmitter,
    ) -> Option<backend::HostView> {
        #[cfg(all(feature = "platform-textures", target_os = "linux"))]
        if emitter.texture().is_some() && !self.backend.wayland_host(surface) {
            return Some(backend::HostView::Texture);
        }
        #[cfg(not(all(feature = "platform-textures", target_os = "linux")))]
        let _ = emitter;
        self.backend.make_host(surface)
    }

    /// Lets go of one window: its OS views and overlays go with it, and the
    /// views of the program's other windows stay.
    fn detach(&mut self, window: &WindowContext<'_>) {
        let surface = window.surface();
        let mut at = 0;
        while at < self.live.len() {
            if self.live[at].surface != surface {
                at += 1;
                continue;
            }
            let mut entry = self.live.remove(at);
            if let Some(mut cx) = host_for(&self.backend, &entry) {
                entry.view.destroy(&mut cx);
            }
            entry.host.remove();
        }
        self.occluded.retain(|&s| s != surface);
        self.backend.detach(window);
    }

    fn occluded(&mut self, surface: byard_core::SurfaceId, occluded: bool) {
        let was_occluded = self.occluded.contains(&surface);
        if was_occluded == occluded {
            return;
        }
        if occluded {
            self.occluded.push(surface);
        } else {
            self.occluded.retain(|&s| s != surface);
        }
        let scale = self.backend.scale(surface);
        for entry in &mut self.live {
            if entry.surface != surface {
                continue;
            }
            let Some(placement) = entry.shown.as_ref() else {
                continue;
            };
            if !placement.is_shown() {
                continue;
            }
            if occluded {
                let mut hidden = placement.clone();
                hidden.visible = false;
                entry.host.place(&hidden, scale);
                if let Some(mut cx) = host_for(&self.backend, entry) {
                    entry.view.visibility(false, &mut cx);
                }
            } else {
                entry.host.place(placement, scale);
                if let Some(mut cx) = host_for(&self.backend, entry) {
                    entry.view.visibility(true, &mut cx);
                }
            }
        }
        self.backend.commit_surface(surface);
        for entry in &self.live {
            if entry.surface == surface {
                entry.host.after_present();
            }
        }
        self.backend.commit();
    }

    fn on_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
        for entry in &mut self.live {
            if let Some(mut cx) = host_for(&self.backend, entry) {
                entry.view.on_memory_pressure(level, &mut cx);
            }
        }
    }

    fn present(
        &mut self,
        surface: byard_core::SurfaceId,
        changes: &[PlatformViewChange],
        placements: &[Placement],
        overlays: &[byard_core::render::PromotedOverlay],
        mut host: Option<&mut byard_core::render::OverlayHost<'_>>,
        present: &mut dyn FnMut(),
    ) {
        self.backend.begin();
        #[cfg(test)]
        self.trace.push("begin");
        for change in changes {
            self.apply(change);
        }
        #[cfg(test)]
        if !changes.is_empty() {
            self.trace.push("changes");
        }
        for placement in placements {
            self.place(placement);
        }
        #[cfg(test)]
        if !placements.is_empty() {
            self.trace.push("place");
        }
        // The child surfaces are placed above the platform views they cover,
        // and drawn inside the same transaction that presents the window
        // (RFC-0069 §6).
        let mut seen = Vec::with_capacity(overlays.len());
        for overlay in overlays {
            seen.push(overlay.id);
            if let Some(host) = host.as_deref_mut() {
                self.backend.show_overlay(surface, overlay, host);
            }
        }
        self.backend.retain_overlays(surface, &seen);
        #[cfg(test)]
        if !overlays.is_empty() {
            self.trace.push("overlays");
        }
        present();
        #[cfg(test)]
        self.trace.push("present");
        // A host whose placement was applied in synchronised mode lets its
        // embedded engine present on its own again, now that the parent
        // commit that carried the move is done (RFC-0069 §3).
        for placement in placements {
            if let Some(entry) = self.live.iter().find(|l| l.id == placement.view) {
                entry.host.after_present();
            }
        }
        self.backend.commit();
        #[cfg(test)]
        self.trace.push("commit");
    }

    fn create_view(
        &mut self,
        view: PlatformViewId,
        name: &str,
        surface: byard_core::SurfaceId,
        wake: &byard_core::Wake,
        emitter: &PlatformEmitter,
    ) {
        let Some(mut instance) = byard_core::render::platform::create(name) else {
            return;
        };
        let Some(host) = self.make_view_host(surface, emitter) else {
            return;
        };
        let Some(window) = self.backend.context(surface) else {
            host.remove();
            return;
        };
        let mut cx = Host::new(
            host.parent(),
            window,
            PhysicalSize::default(),
            emitter.clone(),
            wake.clone(),
        );
        #[cfg(all(feature = "platform-textures", target_os = "linux"))]
        let mut host = host;
        #[cfg(all(feature = "platform-textures", target_os = "linux"))]
        if let backend::HostView::Wayland(child) = &mut host
            && let Some(texture) = emitter.texture()
        {
            cx = cx.with_subsurface(child.init_presenter(texture));
        }
        if let Err(e) = instance.create(&mut cx) {
            host.remove();
            #[cfg(all(feature = "platform-textures", target_os = "linux"))]
            if emitter.texture().is_some() && !self.texture_errors.insert(e.to_string()) {
                return;
            }
            eprintln!("byard: {e}");
            return;
        }
        // Hidden until a placement shows it: a view mounted inside a
        // screen that never paints must not flash at the origin.
        host.place(
            &Placement {
                clip: None,
                opacity: 0.0,
                visible: false,
                ..Placement::new(view, byard_core::frame::Rect::default())
            },
            self.backend.scale(surface),
        );
        self.live.push(Live {
            id: view,
            surface,
            host,
            view: instance,
            emitter: emitter.clone(),
            wake: wake.clone(),
            shown: None,
            size: PhysicalSize::default(),
        });
    }

    fn apply(&mut self, change: &PlatformViewChange) {
        match change {
            PlatformViewChange::Create {
                view,
                name,
                surface,
                wake,
                emitter,
            } => self.create_view(*view, name, *surface, wake, emitter),
            PlatformViewChange::Props { view, name, value } => {
                let Some(at) = self.live.iter().position(|l| l.id == *view) else {
                    return;
                };
                let entry = &mut self.live[at];
                entry.view.set_prop(name, value);
                if let Some(mut cx) = host_for(&self.backend, entry) {
                    entry.view.prop_changed(name, &mut cx);
                }
            }
            // RFC-0069 §7: Byard's focus entered the OS view. It gets first
            // responder, and the view moves focus to the control that end
            // names. A view that cannot take it, or lets Tab go past an end,
            // says so and Byard moves on.
            PlatformViewChange::Focus { view, from } => self.apply_focus(*view, *from),
            // RFC-0069 §7: Byard's focus left. Taking first responder back is
            // also what makes the OS view commit or cancel a composition, as
            // the platform does when a view loses focus.
            PlatformViewChange::Blur { view } => self.apply_blur(*view),
            PlatformViewChange::Command { view, name, args } => {
                let Some(at) = self.live.iter().position(|l| l.id == *view) else {
                    return;
                };
                let entry = &mut self.live[at];
                if let Some(mut cx) = host_for(&self.backend, entry) {
                    entry.view.command(name, args, &mut cx);
                }
            }
            PlatformViewChange::Input { view, event } => {
                let Some(at) = self.live.iter().position(|l| l.id == *view) else {
                    return;
                };
                let entry = &mut self.live[at];
                if let Some(mut cx) = host_for(&self.backend, entry) {
                    entry.view.input(event, &mut cx);
                }
            }
            PlatformViewChange::Destroy { view } => {
                let Some(at) = self.live.iter().position(|l| l.id == *view) else {
                    return;
                };
                let mut entry = self.live.remove(at);
                if let Some(mut cx) = host_for(&self.backend, &entry) {
                    entry.view.destroy(&mut cx);
                }
                entry.host.remove();
            }
        }
    }

    /// Gives a platform view focus, and lets it say whether it took it
    /// (RFC-0069 §7).
    fn apply_focus(&mut self, view: PlatformViewId, from: FocusFrom) {
        let Some(at) = self.live.iter().position(|l| l.id == view) else {
            return;
        };
        let entry = &mut self.live[at];
        self.backend.focus(entry.surface, Some(&entry.host));
        if let Some(mut cx) = host_for(&self.backend, entry) {
            let took = entry.view.focus(from, &mut cx);
            let left = cx.take_focus_left();
            if !took && left.is_none() {
                entry.emitter.focus_left(match from {
                    FocusFrom::Start => FocusDirection::Forward,
                    FocusFrom::End => FocusDirection::Backward,
                });
            }
            if let Some(direction) = left {
                entry.emitter.focus_left(direction);
            }
        }
    }

    /// Gives first responder back to Byard's content (RFC-0069 §7).
    fn apply_blur(&mut self, view: PlatformViewId) {
        let Some(at) = self.live.iter().position(|l| l.id == view) else {
            return;
        };
        let surface = self.live[at].surface;
        self.backend.focus(surface, None);
        let entry = &mut self.live[at];
        if let Some(mut cx) = host_for(&self.backend, entry) {
            entry.view.blur(&mut cx);
        }
    }

    fn place(&mut self, placement: &Placement) {
        let Some(at) = self.live.iter().position(|l| l.id == placement.view) else {
            return;
        };
        let surface = self.live[at].surface;
        let is_occluded = self.occluded.contains(&surface);
        let shown = placement.is_shown() && !is_occluded;
        let was = self.live[at]
            .shown
            .as_ref()
            .is_some_and(Placement::is_shown)
            && !is_occluded;
        let scale = self.backend.scale(surface);
        if is_occluded {
            let mut hidden = placement.clone();
            hidden.visible = false;
            self.live[at].host.place(&hidden, scale);
        } else {
            self.live[at].host.place(placement, scale);
        }
        let size = PhysicalSize::from_logical(placement.rect.width, placement.rect.height, scale);
        let entry = &mut self.live[at];
        if entry.size != size {
            entry.size = size;
            if let Some(mut cx) = host_for(&self.backend, entry) {
                entry.view.resized(size, &mut cx);
            }
        }
        if was != shown {
            if let Some(mut cx) = host_for(&self.backend, entry) {
                entry.view.visibility(shown, &mut cx);
            }
        }
        entry.shown = Some(placement.clone());
    }
}
