//! The Linux platform-view host (RFC-0069 §3, §9).
//!
//! Wayland hosts a view as a `wl_subsurface` of the window's surface, made on
//! the window's own connection; X11 hosts it as a pair of child windows. The
//! window is reached through its raw handle, so a winit window and a
//! layer-shell panel are hosted the same way. When neither host is available
//! the surface falls back to the external-texture path, said once on standard
//! error (and forced with `BYARD_PLATFORM_VIEW=texture`, which is how it is
//! tested).
//!
//! # Cost when unused
//!
//! Nothing here runs until a window that has a platform view is attached, and
//! a program that registers none never makes the shared handle at all.

use std::cell::Cell;
use std::rc::Rc;

use byard_core::SurfaceId;
use byard_core::render::{HostParent, OverlayHost, OverlayId, Placement, PromotedOverlay};
use byard_core::window::WindowContext;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use wayland_client::Proxy;
use wayland_client::protocol::wl_surface::WlSurface;

mod plan;
mod wayland;
mod x11;

pub(crate) use wayland::{is_live_overlay, overlay_route};

#[cfg(test)]
pub(crate) fn test_guard() -> std::sync::MutexGuard<'static, ()> {
    tests::test_guard()
}

/// Why a surface falls back to the external-texture path (RFC-0069 §9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fallback {
    /// `BYARD_PLATFORM_VIEW=texture` asked for it.
    Forced,
    /// The compositor offers no `wl_subcompositor`, so no subsurface can be
    /// made.
    NoWaylandSubcompositor,
    /// The Wayland display behind the window could not be reached.
    NoWaylandConnection,
    /// Xlib could not be loaded.
    NoX11,
    /// The window's handle is of a kind with no host here (an XCB window, a
    /// platform with no host yet).
    UnsupportedPlatform,
}

impl Fallback {
    /// The reason as the one line a user reads.
    fn why(self) -> &'static str {
        match self {
            Self::Forced => "BYARD_PLATFORM_VIEW=texture",
            Self::NoWaylandSubcompositor => "the compositor has no wl_subcompositor",
            Self::NoWaylandConnection => "the Wayland display could not be reached",
            Self::NoX11 => "libX11 could not be loaded",
            Self::UnsupportedPlatform => "this window has no host for an OS view",
        }
    }
}

/// The one fallback line a backend prints, and never a second.
#[derive(Default)]
struct Said(Cell<bool>);

impl Said {
    /// The line to print, or `None` once it was printed.
    fn line(&self, reason: Fallback) -> Option<String> {
        if self.0.replace(true) {
            return None;
        }
        Some(format!(
            "byard: platform views fall back to external textures: {}",
            reason.why()
        ))
    }
}

/// What `BYARD_PLATFORM_VIEW` asks for: only the texture path can be forced,
/// because a host that exists is chosen by the window.
fn forced(value: Option<&str>) -> Option<Fallback> {
    match value {
        Some("texture") => Some(Fallback::Forced),
        _ => None,
    }
}

/// The handle a host's window gives, as `raw-window-handle` types.
enum Handle {
    Wayland(wayland::Surface),
    X11(x11::Window),
    Unknown,
}

impl HasWindowHandle for Handle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        match self {
            Self::Wayland(surface) => surface.window_handle(),
            Self::X11(window) => window.window_handle(),
            Self::Unknown => Err(HandleError::Unavailable),
        }
    }
}

impl HasDisplayHandle for Handle {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        match self {
            Self::Wayland(surface) => surface.display_handle(),
            Self::X11(window) => window.display_handle(),
            Self::Unknown => Err(HandleError::Unavailable),
        }
    }
}

/// What a window's platform views are hosted in.
enum Hosting {
    Wayland,
    X11,
    None(Fallback),
}

/// One window the hosts know, and how its views are hosted.
struct WindowSource {
    surface: SurfaceId,
    /// The scale, shared with every host of the window and updated when the
    /// window is attached again after a scale change.
    scale: Rc<Cell<f64>>,
    handle: Handle,
    hosting: Hosting,
    /// The surfaces of the window's Wayland hosts, oldest first, so a
    /// promoted overlay is stacked above the newest one still alive.
    hosts: Vec<WlSurface>,
}

/// What wgpu makes a promoted overlay's surface for: the overlay's own child
/// surface or window, as raw handles.
struct OverlayTarget(Handle);

// SAFETY: wgpu asks a surface target to be `Send + Sync`, but this one is
// only made and used on the main thread, where the overlay's surface is made
// and presented, and the handles it gives are borrowed for that one call.
#[allow(unsafe_code, reason = "wgpu's surface target bound, see SAFETY")]
unsafe impl Send for OverlayTarget {}
// SAFETY: as for `Send`.
#[allow(unsafe_code, reason = "wgpu's surface target bound, see SAFETY")]
unsafe impl Sync for OverlayTarget {}

impl HasWindowHandle for OverlayTarget {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.0.window_handle()
    }
}

impl HasDisplayHandle for OverlayTarget {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        self.0.display_handle()
    }
}

/// One promoted overlay's child surface, above the platform views of the
/// window it is drawn in (RFC-0069 §6).
struct OverlayView {
    id: OverlayId,
    surface: SurfaceId,
    kind: OverlayKind,
}

enum OverlayKind {
    Wayland(Box<wayland::Overlay>),
    X11(x11::Overlay),
}

impl OverlayView {
    fn remove(&self) {
        match &self.kind {
            OverlayKind::Wayland(overlay) => overlay.remove(),
            OverlayKind::X11(overlay) => overlay.remove(),
        }
    }

    fn target(&self) -> OverlayTarget {
        OverlayTarget(match &self.kind {
            OverlayKind::Wayland(overlay) => Handle::Wayland(overlay.target()),
            OverlayKind::X11(overlay) => Handle::X11(overlay.window()),
        })
    }
}

/// The Linux half of the hosts.
#[derive(Default)]
pub(super) struct Backend {
    windows: Vec<WindowSource>,
    wayland: Option<wayland::Wayland>,
    x11: Option<Rc<x11::Library>>,
    said: Said,
    overlays: Vec<OverlayView>,
    /// The Wayland overlay placed last this frame, which the next one of the
    /// same window is stacked above.
    above: Option<(SurfaceId, WlSurface)>,
}

impl Backend {
    fn source(&self, surface: SurfaceId) -> Option<&WindowSource> {
        self.windows.iter().find(|w| w.surface == surface)
    }

    fn remember(&mut self, surface: SurfaceId, scale: f64, handle: Handle, hosting: Hosting) {
        if let Some(slot) = self.windows.iter_mut().find(|w| w.surface == surface) {
            slot.scale.set(scale);
            slot.handle = handle;
            slot.hosting = hosting;
            return;
        }
        self.windows.push(WindowSource {
            surface,
            scale: Rc::new(Cell::new(scale)),
            handle,
            hosting,
            hosts: Vec::new(),
        });
    }

    pub(super) fn attach(&mut self, window: &WindowContext<'_>) {
        let surface = window.surface();
        let scale = window.scale_factor();
        let forced_env = std::env::var("BYARD_PLATFORM_VIEW").ok();
        let (handle, hosting) = self.classify_with(window, forced_env.as_deref());
        self.remember(surface, scale, handle, hosting);
    }

    /// The window's handle and the host that fits it.
    fn classify_with(
        &mut self,
        window: &WindowContext<'_>,
        forced_env: Option<&str>,
    ) -> (Handle, Hosting) {
        if let Some(reason) = forced(forced_env) {
            return (Handle::Unknown, Hosting::None(reason));
        }
        let Ok(window_handle) = window.window_handle() else {
            return (
                Handle::Unknown,
                Hosting::None(Fallback::UnsupportedPlatform),
            );
        };
        let display = window.display_handle().ok().map(|d| d.as_raw());
        match window_handle.as_raw() {
            raw_window_handle::RawWindowHandle::Wayland(w) => {
                let Some(raw_window_handle::RawDisplayHandle::Wayland(d)) = display else {
                    return (
                        Handle::Unknown,
                        Hosting::None(Fallback::NoWaylandConnection),
                    );
                };
                if self
                    .wayland
                    .as_ref()
                    .is_none_or(|wayland| !wayland.is_display(d.display))
                {
                    match wayland::Wayland::new(d.display) {
                        Ok(wayland) => self.wayland = Some(wayland),
                        Err(reason) => return (Handle::Unknown, Hosting::None(reason)),
                    }
                }
                let Some(wayland) = self.wayland.as_ref() else {
                    return (
                        Handle::Unknown,
                        Hosting::None(Fallback::NoWaylandConnection),
                    );
                };
                let Some(surface) = wayland.surface(w.surface) else {
                    return (
                        Handle::Unknown,
                        Hosting::None(Fallback::NoWaylandConnection),
                    );
                };
                (
                    Handle::Wayland(wayland::Surface {
                        display: d.display,
                        surface,
                    }),
                    Hosting::Wayland,
                )
            }
            raw_window_handle::RawWindowHandle::Xlib(x) => {
                let Some(raw_window_handle::RawDisplayHandle::Xlib(d)) = display else {
                    return (Handle::Unknown, Hosting::None(Fallback::NoX11));
                };
                let Some(display) = d.display else {
                    return (Handle::Unknown, Hosting::None(Fallback::NoX11));
                };
                if self.x11.is_none() {
                    match x11::Library::open() {
                        Some(library) => self.x11 = Some(Rc::new(library)),
                        None => return (Handle::Unknown, Hosting::None(Fallback::NoX11)),
                    }
                }
                (
                    Handle::X11(x11::Window {
                        display,
                        id: x.window,
                        screen: d.screen,
                    }),
                    Hosting::X11,
                )
            }
            _ => (
                Handle::Unknown,
                Hosting::None(Fallback::UnsupportedPlatform),
            ),
        }
    }

    pub(super) fn detach(&mut self, window: &WindowContext<'_>) {
        let surface = window.surface();
        self.overlays.retain(|overlay| {
            let keep = overlay.surface != surface;
            if !keep {
                overlay.remove();
            }
            keep
        });
        if self.above.as_ref().is_some_and(|(s, _)| *s == surface) {
            self.above = None;
        }
        self.windows.retain(|w| w.surface != surface);
    }

    pub(super) fn scale(&self, surface: SurfaceId) -> f64 {
        self.source(surface).map_or(1.0, |w| w.scale.get())
    }

    pub(super) fn context(&self, surface: SurfaceId) -> Option<WindowContext<'_>> {
        let source = self.source(surface)?;
        Some(WindowContext::new(
            &source.handle,
            surface,
            source.scale.get(),
        ))
    }

    #[cfg(feature = "platform-textures")]
    pub(super) fn wayland_host(&self, surface: SurfaceId) -> bool {
        self.source(surface)
            .is_some_and(|s| matches!(s.hosting, Hosting::Wayland))
    }

    pub(super) fn make_host(&mut self, surface: SurfaceId) -> Option<HostView> {
        let at = self.windows.iter().position(|w| w.surface == surface)?;
        let scale = Rc::clone(&self.windows[at].scale);
        match (&self.windows[at].hosting, &self.windows[at].handle) {
            (Hosting::Wayland, Handle::Wayland(s)) => {
                let wayland = self.wayland.as_ref()?;
                let host = wayland.make_host(&s.surface, scale);
                let window = &mut self.windows[at];
                window.hosts.retain(Proxy::is_alive);
                window.hosts.push(host.surface().clone());
                Some(HostView::Wayland(Box::new(host)))
            }
            (Hosting::X11, Handle::X11(window)) => {
                let library = self.x11.as_ref()?;
                if let Some(host) = x11::make_host(library, window, scale) {
                    Some(HostView::X11(host))
                } else {
                    self.report(Fallback::UnsupportedPlatform);
                    None
                }
            }
            (Hosting::None(reason), _) => {
                self.report(*reason);
                None
            }
            _ => None,
        }
    }

    fn report(&self, reason: Fallback) {
        if let Some(line) = self.said.line(reason) {
            eprintln!("{line}");
        }
    }

    /// Starts a frame: its first overlay is stacked above the platform views
    /// again, not above last frame's overlays.
    pub(super) fn begin(&mut self) {
        self.above = None;
    }

    /// Places a promoted overlay's child surface above every platform view of
    /// its window, and draws it into a wgpu surface of its own (RFC-0069 §6).
    /// The surface is made on the overlay's first frame; the engine keeps it
    /// while the overlay stays open.
    pub(super) fn show_overlay(
        &mut self,
        surface: SurfaceId,
        overlay: &PromotedOverlay,
        host: &mut OverlayHost<'_>,
    ) {
        let scale = self.scale(surface);
        let Some((at, is_new)) = self.place_overlay(surface, overlay) else {
            return;
        };
        let child = if is_new {
            let target = self.overlays[at].target();
            match host.instance().create_surface(target) {
                Ok(child) => Some(child),
                Err(e) => {
                    eprintln!("byard: an overlay's surface could not be made: {e}");
                    None
                }
            }
        } else {
            None
        };
        host.show(overlay.id, overlay.rect, scale, child);
    }

    /// Finds or makes the overlay's child surface and puts it on its rect, on
    /// top: the index of the overlay, and whether it is new this frame.
    pub(super) fn place_overlay(
        &mut self,
        surface: SurfaceId,
        overlay: &PromotedOverlay,
    ) -> Option<(usize, bool)> {
        let window = self.windows.iter().position(|w| w.surface == surface)?;
        let existing = self
            .overlays
            .iter()
            .position(|o| o.id == overlay.id && o.surface == surface);
        let (at, is_new) = if let Some(at) = existing {
            (at, false)
        } else {
            let kind = match &self.windows[window].handle {
                Handle::Wayland(parent) => OverlayKind::Wayland(Box::new(
                    self.wayland.as_ref()?.make_overlay(parent, surface),
                )),
                Handle::X11(parent) => {
                    OverlayKind::X11(x11::make_overlay(self.x11.as_ref()?, parent)?)
                }
                Handle::Unknown => return None,
            };
            self.overlays.push(OverlayView {
                id: overlay.id,
                surface,
                kind,
            });
            (self.overlays.len() - 1, true)
        };
        let scale = self.windows[window].scale.get();
        match &self.overlays[at].kind {
            OverlayKind::Wayland(child) => {
                let source = &mut self.windows[window];
                let below = match &self.above {
                    Some((s, previous)) if *s == surface && previous.is_alive() => previous.clone(),
                    _ => {
                        source.hosts.retain(Proxy::is_alive);
                        match (source.hosts.last(), &source.handle) {
                            (Some(top), _) => top.clone(),
                            (None, Handle::Wayland(parent)) => parent.surface.clone(),
                            (None, _) => return None,
                        }
                    }
                };
                child.place(overlay.rect, scale, &below);
                self.above = Some((surface, child.surface().clone()));
            }
            OverlayKind::X11(child) => child.place(overlay.rect, scale),
        }
        Some((at, is_new))
    }

    /// Removes the child surfaces of `surface`'s overlays that closed this
    /// frame; the engine drops their wgpu surfaces and memory with them
    /// (RFC-0069 §6). Another window's overlays are its own frame's to keep.
    pub(super) fn retain_overlays(&mut self, surface: SurfaceId, seen: &[OverlayId]) {
        self.above = None;
        self.overlays.retain(|overlay| {
            let keep = overlay.surface != surface || seen.contains(&overlay.id);
            if !keep {
                overlay.remove();
            }
            keep
        });
    }

    /// Gives keyboard focus to `host`'s window on X11, or back to Byard's
    /// window on a blur (`host` is `None`) (RFC-0069 §7). On Wayland the
    /// compositor gives keyboard focus by surface and a client cannot move it,
    /// so the platform view moves focus inside itself in its own `focus`.
    pub(super) fn focus(&self, surface: SurfaceId, host: Option<&HostView>) {
        let Some(source) = self.source(surface) else {
            return;
        };
        let Handle::X11(window) = &source.handle else {
            return;
        };
        match host {
            Some(HostView::X11(host)) => host.focus(),
            Some(HostView::Wayland(_)) => {}
            #[cfg(feature = "platform-textures")]
            Some(HostView::Texture) => {}
            None => {
                if let Some(library) = &self.x11 {
                    x11::focus_window(library, window);
                }
            }
        }
    }

    #[allow(
        clippy::unused_self,
        reason = "as begin: the present is the parent commit, which the engine already made"
    )]
    pub(super) fn commit(&self) {}

    /// Commits a Wayland parent surface outside a frame present (e.g. when
    /// hiding views on window occlusion) and flushes the connection.
    pub(super) fn commit_surface(&self, surface: SurfaceId) {
        let Some(source) = self.source(surface) else {
            return;
        };
        if let Handle::Wayland(w) = &source.handle {
            w.surface.commit();
            if let Some(wayland) = &self.wayland {
                wayland.flush();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn wayland_overlay_surface(
        &self,
        surface: SurfaceId,
        id: OverlayId,
    ) -> Option<WlSurface> {
        self.overlays.iter().find_map(|overlay| {
            if overlay.surface == surface && overlay.id == id {
                let OverlayKind::Wayland(w) = &overlay.kind else {
                    return None;
                };
                Some(w.surface().clone())
            } else {
                None
            }
        })
    }

    #[cfg(test)]
    pub(super) fn wayland_host_surface(&self, surface: SurfaceId) -> Option<WlSurface> {
        self.source(surface)
            .and_then(|source| source.hosts.last().cloned())
    }
}

/// The OS view of one platform view, as this platform hosts it.
pub(super) enum HostView {
    Wayland(Box<wayland::HostView>),
    X11(x11::HostView),
    #[cfg(feature = "platform-textures")]
    Texture,
}

impl HostView {
    pub(super) fn place(&self, placement: &Placement, _scale: f64) {
        match self {
            Self::Wayland(host) => host.place(placement),
            Self::X11(host) => host.place(placement),
            #[cfg(feature = "platform-textures")]
            Self::Texture => {}
        }
    }

    pub(super) fn after_present(&self) {
        match self {
            Self::Wayland(host) => host.after_present(),
            Self::X11(host) => host.after_present(),
            #[cfg(feature = "platform-textures")]
            Self::Texture => {}
        }
    }

    pub(super) fn parent(&self) -> HostParent {
        match self {
            Self::Wayland(host) => host.parent(),
            Self::X11(host) => host.parent(),
            #[cfg(feature = "platform-textures")]
            Self::Texture => HostParent::new(
                std::ptr::NonNull::dangling(),
                byard_core::render::HostKind::ExternalTexture,
            ),
        }
    }

    pub(super) fn remove(&self) {
        match self {
            Self::Wayland(host) => host.remove(),
            Self::X11(host) => host.remove(),
            #[cfg(feature = "platform-textures")]
            Self::Texture => {}
        }
    }

    /// The X11 host, in a test; `None` when the host is another kind.
    #[cfg(test)]
    pub(super) fn as_x11(&self) -> Option<&x11::HostView> {
        match self {
            Self::X11(host) => Some(host),
            Self::Wayland(_) => None,
            #[cfg(feature = "platform-textures")]
            Self::Texture => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One lock for every test of the Linux hosts: they share the view
    /// registry, the logs and the display, so two at once would read each
    /// other's calls.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn the_texture_path_is_the_only_forced_one() {
        assert_eq!(forced(Some("texture")), Some(Fallback::Forced));
        assert_eq!(forced(Some("window")), None);
        assert_eq!(forced(Some("wayland")), None);
        assert_eq!(forced(None), None);
    }

    #[test]
    fn a_fallback_is_said_once() {
        let said = Said::default();
        let first = said.line(Fallback::NoWaylandSubcompositor);
        assert!(first.is_some());
        assert!(
            first
                .as_deref()
                .is_some_and(|l| l.contains("external textures"))
        );
        assert_eq!(said.line(Fallback::Forced), None, "only the first is said");
    }

    #[test]
    fn a_backend_says_it_once_across_surfaces() {
        let mut backend = Backend::default();
        backend.remember(
            SurfaceId::MAIN,
            1.0,
            Handle::Unknown,
            Hosting::None(Fallback::Forced),
        );
        assert!(backend.make_host(SurfaceId::MAIN).is_none());
        // A second request for the same surface says nothing new; the test is
        // that the flag is spent, since the line itself goes to stderr.
        assert!(backend.said.0.get());
        backend.remember(
            SurfaceId::new(2),
            1.0,
            Handle::Unknown,
            Hosting::None(Fallback::Forced),
        );
        assert!(backend.make_host(SurfaceId::new(2)).is_none());
        assert_eq!(backend.said.line(Fallback::Forced), None);
    }

    #[test]
    fn the_scale_is_the_windows_and_follows_a_reattach() {
        let mut backend = Backend::default();
        backend.remember(
            SurfaceId::MAIN,
            1.5,
            Handle::Unknown,
            Hosting::None(Fallback::Forced),
        );
        assert!((backend.scale(SurfaceId::MAIN) - 1.5).abs() < f64::EPSILON);
        backend.remember(
            SurfaceId::MAIN,
            2.0,
            Handle::Unknown,
            Hosting::None(Fallback::Forced),
        );
        assert!((backend.scale(SurfaceId::MAIN) - 2.0).abs() < f64::EPSILON);
        assert_eq!(backend.scale(SurfaceId::new(9)), 1.0);
    }

    static LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    #[derive(Default)]
    struct HostStub;

    impl byard_core::render::NativeProps for HostStub {}

    impl byard_core::render::PlatformView for HostStub {
        fn create(
            &mut self,
            host: &mut byard_core::render::Host<'_>,
        ) -> Result<(), byard_core::render::PlatformViewError> {
            LOG.lock().unwrap().push(format!(
                "create {:?} {}",
                host.parent().kind(),
                host.size().width
            ));
            Ok(())
        }

        fn resized(
            &mut self,
            size: byard_core::render::PhysicalSize,
            _: &mut byard_core::render::Host<'_>,
        ) {
            LOG.lock()
                .unwrap()
                .push(format!("resized {}x{}", size.width, size.height));
        }

        fn visibility(&mut self, visible: bool, _: &mut byard_core::render::Host<'_>) {
            LOG.lock().unwrap().push(format!("visible {visible}"));
        }

        fn destroy(&mut self, _: &mut byard_core::render::Host<'_>) {
            LOG.lock().unwrap().push("destroy".to_string());
        }

        fn on_memory_pressure(
            &mut self,
            level: byard_core::MemoryPressure,
            _: &mut byard_core::render::Host<'_>,
        ) {
            LOG.lock().unwrap().push(format!("pressure {level:?}"));
        }
    }

    impl byard_core::render::PlatformViewMeta for HostStub {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "LinuxHostStub",
            props: &[],
            events: &[],
            commands: &[],
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    /// The whole Linux host path on a real compositor: a window context made
    /// from a real `wl_surface`, a queued `Create`, a placement and a present,
    /// with the OS view made, sized, shown and destroyed. Without a display it
    /// does nothing, since no test can invent a Wayland server.
    #[test]
    fn a_create_and_a_placement_reach_a_real_subsurface_in_one_present() {
        use byard_core::frame::Rect;
        use byard_core::relay::{InputSender, WakeHub, WakeSlot};
        use byard_core::render::{HostKind, PlatformEmitter, PlatformViewChange, PlatformViewId};
        use wayland_client::Connection;

        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        let conn = Connection::connect_to_env().expect("a Wayland connection");
        let display =
            std::ptr::NonNull::new(conn.backend().display_ptr().cast::<std::ffi::c_void>())
                .expect("libwayland's display");
        let wayland = super::wayland::Wayland::new(display).expect("a subcompositor");
        let surface = wayland.test_surface();
        let source = super::wayland::Surface {
            display,
            surface: surface.clone(),
        };
        let window = WindowContext::new(&source, SurfaceId::MAIN, 2.0);
        let _guard = test_guard();
        byard_core::render::platform::register::<HostStub>();
        LOG.lock().unwrap().clear();

        let mut hosts = crate::views::Hosts::default();
        hosts.attach(&window);
        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, _input_rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(1);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxHostStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };
        let mut placement =
            byard_core::render::Placement::new(id, Rect::new(10.0, 20.0, 100.0, 50.0));
        let mut presented = false;
        let main = surface.clone();
        hosts.present(
            SurfaceId::MAIN,
            &[create],
            &[placement.clone()],
            &[],
            None,
            &mut || {
                // The parent's commit is the present, and applies the
                // subsurface's synchronised state.
                main.commit();
                presented = true;
            },
        );
        assert!(presented, "the frame was presented");
        assert_eq!(
            hosts.trace,
            ["begin", "changes", "place", "present", "commit"],
            "the subsurface is placed before the parent presents"
        );
        assert_eq!(hosts.live.len(), 1);
        assert_eq!(hosts.live[0].host.parent().kind(), HostKind::Subsurface);
        {
            let log = LOG.lock().unwrap();
            assert!(log.iter().any(|l| l == "create Subsurface 0"), "{log:?}");
            assert!(log.iter().any(|l| l == "resized 200x100"), "{log:?}");
            assert!(log.iter().any(|l| l == "visible true"), "{log:?}");
        }

        // A move and a resize: the view is told the new physical size, at the
        // window's scale.
        placement.rect = Rect::new(40.0, 100.0, 250.0, 80.0);
        hosts.present(SurfaceId::MAIN, &[], &[placement], &[], None, &mut || {
            main.commit();
        });
        assert!(
            LOG.lock().unwrap().iter().any(|l| l == "resized 500x160"),
            "{:?}",
            LOG.lock().unwrap()
        );

        // Occluding and un-occluding the window hides and restores the view
        // without waiting for a frame present.
        LOG.lock().unwrap().clear();
        hosts.occluded(SurfaceId::MAIN, true);
        hosts.occluded(SurfaceId::MAIN, false);
        {
            let log = LOG.lock().unwrap();
            assert_eq!(log.as_slice(), ["visible false", "visible true"]);
        }

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(hosts.live.is_empty());
        assert!(LOG.lock().unwrap().iter().any(|l| l == "destroy"));
        hosts.detach(&window);
    }

    #[test]
    fn forced_texture_fallback_overrides_a_real_wayland_window() {
        use wayland_client::Connection;

        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        let conn = Connection::connect_to_env().expect("a Wayland connection");
        let display =
            std::ptr::NonNull::new(conn.backend().display_ptr().cast::<std::ffi::c_void>())
                .expect("libwayland's display");
        let wayland = super::wayland::Wayland::new(display).expect("a subcompositor");
        let surface = wayland.test_surface();
        let source = super::wayland::Surface { display, surface };
        let window = WindowContext::new(&source, SurfaceId::MAIN, 1.0);

        let mut backend = Backend::default();
        let (handle, hosting) = backend.classify_with(&window, Some("texture"));
        backend.remember(window.surface(), window.scale_factor(), handle, hosting);
        assert!(backend.make_host(SurfaceId::MAIN).is_none());
        assert!(backend.said.0.get());
        assert!(backend.make_host(SurfaceId::MAIN).is_none());
        assert_eq!(backend.said.line(Fallback::Forced), None);
    }

    #[test]
    fn detach_forgets_only_that_window() {
        let mut backend = Backend::default();
        for surface in [SurfaceId::MAIN, SurfaceId::new(2)] {
            backend.remember(
                surface,
                1.0,
                Handle::Unknown,
                Hosting::None(Fallback::Forced),
            );
        }
        // The context of a window with no handle is still a context: the
        // handle is what cannot give a pointer, not the window.
        assert!(backend.context(SurfaceId::MAIN).is_some());
        backend.windows.retain(|w| w.surface != SurfaceId::MAIN);
        assert!(backend.context(SurfaceId::MAIN).is_none());
        assert!(backend.context(SurfaceId::new(2)).is_some());
    }

    /// A window on the session's compositor, for the tests that need a real
    /// `wl_surface` to host in.
    struct WaylandWindow {
        wayland: super::wayland::Wayland,
        source: super::wayland::Surface,
        // Last, so it is dropped last: it owns the display the proxies above
        // were made on, and closing it first leaves them dangling.
        _conn: wayland_client::Connection,
    }

    impl WaylandWindow {
        /// `None` without a Wayland session, which the test takes as a skip.
        fn open() -> Option<Self> {
            std::env::var_os("WAYLAND_DISPLAY")?;
            let conn = wayland_client::Connection::connect_to_env().ok()?;
            let display =
                std::ptr::NonNull::new(conn.backend().display_ptr().cast::<std::ffi::c_void>())?;
            let wayland = super::wayland::Wayland::new(display).ok()?;
            let surface = wayland.test_surface();
            Some(Self {
                wayland,
                source: super::wayland::Surface { display, surface },
                _conn: conn,
            })
        }

        /// Another top-level surface on the same connection.
        fn another(&self) -> super::wayland::Surface {
            super::wayland::Surface {
                display: self.source.display,
                surface: self.wayland.test_surface(),
            }
        }
    }

    /// A `Create` for `name` on `surface`, and the queue its events reach.
    fn create(
        id: byard_core::render::PlatformViewId,
        name: &str,
        surface: SurfaceId,
    ) -> (
        byard_core::render::PlatformViewChange,
        crossbeam_channel::Receiver<byard_core::InputEvent>,
    ) {
        use byard_core::relay::{InputSender, WakeHub, WakeSlot};
        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, input_rx) = crossbeam_channel::unbounded();
        let change = byard_core::render::PlatformViewChange::Create {
            view: id,
            name: name.to_string(),
            surface,
            wake: hub.wake_for(&slot),
            emitter: byard_core::render::PlatformEmitter::new(id, surface, InputSender::new(input)),
        };
        (change, input_rx)
    }

    #[cfg(feature = "platform-textures")]
    #[test]
    fn web_shell_texture_view_gets_a_wayland_child() {
        let _guard = test_guard();
        let Some(w) = WaylandWindow::open() else {
            return;
        };
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&w.source, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let (change, _rx) = create(
            byard_core::render::PlatformViewId::new(1),
            "WebView",
            SurfaceId::MAIN,
        );
        let byard_core::render::PlatformViewChange::Create { emitter, .. } = change else {
            unreachable!()
        };
        let emitter = emitter.with_texture(Some(byard_core::render::PlatformTexture::default()));
        let child = hosts.make_view_host(SurfaceId::MAIN, &emitter).unwrap();
        assert!(matches!(child, HostView::Wayland(_)));
        child.remove();
        hosts.detach(&window);
    }

    #[cfg(feature = "platform-textures")]
    #[test]
    fn wayland_subsurface_presenter_initializes_from_compositor_feedback_and_switches() {
        use byard_core::frame::{Rect, RenderFrame};
        use byard_core::render::{
            ExternalSupport, PlatformPresentation, PlatformTexture, PlatformViewId,
        };
        use std::sync::Arc;

        let _guard = test_guard();
        let Some(mut w) = WaylandWindow::open() else {
            return;
        };
        let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(byard_core::engine::request_device_with_external_textures(
                adapter,
                &wgpu::DeviceDescriptor {
                    required_limits: byard_core::engine::device_limits(adapter),
                    ..Default::default()
                },
            ))
        else {
            return;
        };
        let support = Arc::new(ExternalSupport::from_adapter_and_device(adapter, &device));
        let Some(gpu) = support.dma_buf_support.as_ref() else {
            return;
        };
        let texture = PlatformTexture::default();
        let mut frame = RenderFrame::new();
        frame.set_external_support(Some(Arc::clone(&support)));
        frame.sync_platform_texture_support(&texture);

        let scale = Rc::new(Cell::new(2.0));
        let mut host = w.wayland.make_host(&w.source.surface, scale);
        let Some(subsurface) = host.init_presenter(&texture) else {
            host.remove();
            w.wayland.roundtrip();
            return;
        };
        assert_ne!(subsurface.feedback().formats, []);
        assert!(
            subsurface
                .feedback()
                .formats
                .iter()
                .all(|pair| gpu.formats.contains(pair))
        );

        let mut placement =
            Placement::new(PlatformViewId::new(1), Rect::new(10.0, 20.0, 120.0, 80.0));
        placement.presentation = PlatformPresentation::Subsurface;
        host.place(&placement);
        w.source.surface.commit();
        host.after_present();
        w.wayland.roundtrip();

        placement.presentation = PlatformPresentation::ExternalTexture;
        host.place(&placement);
        w.source.surface.commit();
        host.after_present();
        w.wayland.roundtrip();

        placement.presentation = PlatformPresentation::Subsurface;
        host.place(&placement);
        w.source.surface.commit();
        host.after_present();
        w.wayland.roundtrip();

        host.remove();
        w.wayland.roundtrip();
    }

    #[cfg(feature = "platform-textures")]
    #[test]
    fn x11_texture_view_uses_external_texture_host() {
        let _guard = test_guard();
        let Some(x) = x11::TestWindow::open(400, 300) else {
            return;
        };
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&x.window, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let (change, _rx) = create(
            byard_core::render::PlatformViewId::new(2),
            "WebView",
            SurfaceId::MAIN,
        );
        let byard_core::render::PlatformViewChange::Create { emitter, .. } = change else {
            unreachable!()
        };
        let emitter = emitter.with_texture(Some(byard_core::render::PlatformTexture::default()));
        let child = hosts.make_view_host(SurfaceId::MAIN, &emitter).unwrap();
        assert!(matches!(child, HostView::Texture));
        child.remove();
        hosts.detach(&window);
    }

    fn promoted(id: u32, rect: [f32; 4]) -> PromotedOverlay {
        PromotedOverlay {
            id: OverlayId::new(id),
            rect: byard_core::frame::Rect::new(rect[0], rect[1], rect[2], rect[3]),
            modal: false,
            frame: Box::new(byard_core::frame::RenderFrame::new()),
        }
    }

    fn shown(id: byard_core::render::PlatformViewId, rect: [f32; 4]) -> Placement {
        Placement::new(
            id,
            byard_core::frame::Rect::new(rect[0], rect[1], rect[2], rect[3]),
        )
    }

    /// A promoted overlay on a real compositor: a subsurface stacked above the
    /// platform view, the next overlay above it, reused on the next frame and
    /// destroyed when it closes. The roundtrips are the check that every
    /// request was accepted, since stacking a surface above one that is not
    /// its sibling is a protocol error.
    #[test]
    fn a_wayland_overlay_stacks_above_the_platform_views_and_goes_when_it_closes() {
        let _guard = test_guard();
        let Some(mut w) = WaylandWindow::open() else {
            return;
        };
        byard_core::render::platform::register::<HostStub>();
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&w.source, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let id = byard_core::render::PlatformViewId::new(1);
        let (change, _rx) = create(id, "LinuxHostStub", SurfaceId::MAIN);
        let parent = w.source.surface.clone();
        hosts.present(
            SurfaceId::MAIN,
            &[change],
            &[shown(id, [0.0, 0.0, 200.0, 200.0])],
            &[],
            None,
            &mut || parent.commit(),
        );
        let HostView::Wayland(view) = &hosts.live[0].host else {
            panic!("a Wayland host");
        };
        let view_surface = view.surface().id();

        let (at, is_new) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(42, [20.0, 30.0, 100.0, 50.0]))
            .expect("a Wayland overlay");
        assert!(is_new);
        assert_eq!(hosts.backend.overlays[at].id, OverlayId::new(42));
        assert_eq!(
            hosts.backend.windows[0].hosts.last().map(Proxy::id),
            Some(view_surface),
            "the overlay was stacked above the platform view"
        );
        let OverlayKind::Wayland(first) = &hosts.backend.overlays[at].kind else {
            panic!("a Wayland overlay");
        };
        let first = first.surface().id();
        let (_, second_is_new) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(43, [40.0, 50.0, 80.0, 40.0]))
            .expect("a second overlay");
        assert!(second_is_new);
        assert_ne!(
            hosts.backend.above.as_ref().map(|(_, s)| s.id()),
            Some(first),
            "the second overlay is now the top one"
        );
        parent.commit();
        w.wayland.roundtrip();

        // The next frame reuses both subsurfaces.
        hosts.backend.begin();
        let (_, again) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(42, [25.0, 35.0, 100.0, 50.0]))
            .expect("the overlay again");
        assert!(!again);
        assert_eq!(hosts.backend.overlays.len(), 2);

        // Another window's frame closes none of them; this window's does.
        hosts.backend.retain_overlays(SurfaceId::new(2), &[]);
        assert_eq!(hosts.backend.overlays.len(), 2);
        hosts
            .backend
            .retain_overlays(SurfaceId::MAIN, &[OverlayId::new(43)]);
        assert_eq!(hosts.backend.overlays.len(), 1);
        assert_eq!(hosts.backend.overlays[0].id, OverlayId::new(43));
        hosts.backend.retain_overlays(SurfaceId::MAIN, &[]);
        assert!(hosts.backend.overlays.is_empty());
        parent.commit();
        w.wayland.roundtrip();
        hosts.detach(&window);
        w.wayland.roundtrip();
    }

    #[test]
    fn a_wayland_overlay_registers_its_route_updates_on_move_and_clears_on_close() {
        let _guard = test_guard();
        let Some(mut w) = WaylandWindow::open() else {
            return;
        };
        byard_core::render::platform::register::<HostStub>();
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&w.source, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let id = byard_core::render::PlatformViewId::new(1);
        let (change, _rx) = create(id, "LinuxHostStub", SurfaceId::MAIN);
        let parent = w.source.surface.clone();
        hosts.present(
            SurfaceId::MAIN,
            &[change],
            &[shown(id, [0.0, 0.0, 200.0, 200.0])],
            &[],
            None,
            &mut || parent.commit(),
        );

        let (at, _) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(42, [20.0, 30.0, 100.0, 50.0]))
            .expect("a Wayland overlay");
        let OverlayKind::Wayland(overlay) = &hosts.backend.overlays[at].kind else {
            panic!("a Wayland overlay");
        };
        let overlay_wl = overlay.surface().clone();
        assert_eq!(
            overlay_route(&overlay_wl),
            Some(wayland::OverlayRoute {
                surface: SurfaceId::MAIN,
                origin: (20.0, 30.0),
            })
        );
        assert!(is_live_overlay(&overlay_wl.id()));

        hosts.backend.begin();
        hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(42, [55.4, 70.6, 100.0, 50.0]))
            .expect("moved overlay");
        assert_eq!(
            overlay_route(&overlay_wl),
            Some(wayland::OverlayRoute {
                surface: SurfaceId::MAIN,
                origin: (55.0, 71.0),
            })
        );

        hosts.backend.retain_overlays(SurfaceId::MAIN, &[]);
        assert_eq!(overlay_route(&overlay_wl), None);
        assert!(!is_live_overlay(&overlay_wl.id()));

        hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(43, [10.0, 15.0, 80.0, 40.0]))
            .expect("second overlay");
        let second_wl = hosts
            .backend
            .wayland_overlay_surface(SurfaceId::MAIN, OverlayId::new(43))
            .expect("second overlay surface");
        assert!(is_live_overlay(&second_wl.id()));
        hosts.detach(&window);
        assert_eq!(overlay_route(&second_wl), None);
        assert!(!is_live_overlay(&second_wl.id()));
        w.wayland.roundtrip();
    }

    /// The overlay's wgpu surface is made inside the present that shows it,
    /// once, and the overlay's surface goes with the frame that closes it.
    #[test]
    fn a_wayland_overlay_gets_its_surface_in_the_same_present_once() {
        let _guard = test_guard();
        let Some(mut w) = WaylandWindow::open() else {
            return;
        };
        let _turn = byard_test_gpu::turn();
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&w.source, SurfaceId::MAIN, 2.0);
        hosts.attach(&window);

        let mut made = Vec::new();
        let mut present = |hosts: &mut crate::views::Hosts, overlays: &[PromotedOverlay]| {
            let mut shows = Vec::new();
            let mut render = |show: byard_core::render::OverlayShow| {
                shows.push((show.id, show.scale, show.surface.is_some()));
            };
            let mut host = OverlayHost::new(
                &instance,
                &adapter,
                &device,
                wgpu::TextureFormat::Bgra8Unorm,
                &mut render,
            );
            hosts.trace.clear();
            hosts.present(
                SurfaceId::MAIN,
                &[],
                &[],
                overlays,
                Some(&mut host),
                &mut || {},
            );
            made.push(shows);
        };
        present(&mut hosts, &[promoted(7, [10.0, 20.0, 120.0, 60.0])]);
        assert_eq!(
            hosts.trace,
            ["begin", "overlays", "present", "commit"],
            "the overlay is drawn before the present, in the same transaction"
        );
        present(&mut hosts, &[promoted(7, [15.0, 25.0, 120.0, 60.0])]);
        present(&mut hosts, &[]);
        assert_eq!(
            made,
            [
                vec![(OverlayId::new(7), 2.0, true)],
                vec![(OverlayId::new(7), 2.0, false)],
                vec![],
            ],
            "a surface on the first frame only, at the window's scale"
        );
        assert!(hosts.backend.overlays.is_empty());
        w.wayland.roundtrip();
        hosts.detach(&window);
    }

    /// The X11 overlay on a real server: a child window on the overlay's rect
    /// in physical pixels, stacked above the platform views' windows (also one
    /// made after it), and destroyed when the overlay closes.
    #[test]
    fn an_x11_overlay_stacks_above_the_platform_views_and_goes_when_it_closes() {
        let _guard = test_guard();
        let Some(x) = x11::TestWindow::open(800, 600) else {
            return;
        };
        byard_core::render::platform::register::<HostStub>();
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&x.window, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let id = byard_core::render::PlatformViewId::new(1);
        let (change, _rx) = create(id, "LinuxHostStub", SurfaceId::MAIN);
        hosts.present(
            SurfaceId::MAIN,
            &[change],
            &[shown(id, [10.0, 20.0, 200.0, 200.0])],
            &[],
            None,
            &mut || {},
        );
        let view = hosts.live[0].host.as_x11().expect("an X11 host").outer();

        let (at, is_new) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(99, [20.0, 30.0, 100.0, 50.0]))
            .expect("an X11 overlay");
        assert!(is_new);
        let OverlayKind::X11(overlay) = &hosts.backend.overlays[at].kind else {
            panic!("an X11 overlay");
        };
        let overlay = overlay.window().id;
        assert_eq!(
            x.geometry(overlay),
            plan::Whole {
                x: 20,
                y: 30,
                width: 100,
                height: 50
            }
        );
        let above = |below: x11_dl::xlib::Window| {
            let children = x.children();
            let at = |w| children.iter().position(|&c| c == w);
            at(overlay) > at(below) && at(below).is_some()
        };
        assert!(above(view), "{:?}", x.children());

        // A scale change moves it in physical pixels, on the same window.
        hosts.attach(&WindowContext::new(&x.window, SurfaceId::MAIN, 2.0));
        let (_, again) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(99, [20.0, 30.0, 100.0, 50.0]))
            .expect("the overlay again");
        assert!(!again);
        assert_eq!(
            x.geometry(overlay),
            plan::Whole {
                x: 40,
                y: 60,
                width: 200,
                height: 100
            }
        );

        // A platform view made while the overlay is open is still under it
        // once the next frame places the overlay.
        let later = byard_core::render::PlatformViewId::new(2);
        let (change, _rx2) = create(later, "LinuxHostStub", SurfaceId::MAIN);
        // The overlay is still open in that frame: a frame without it would
        // close it.
        hosts.present(
            SurfaceId::MAIN,
            &[change],
            &[shown(later, [0.0, 0.0, 300.0, 300.0])],
            &[promoted(99, [20.0, 30.0, 100.0, 50.0])],
            None,
            &mut || {},
        );
        assert!(x.children().contains(&overlay), "the overlay stayed open");
        let later_view = hosts.live[1].host.as_x11().expect("an X11 host").outer();
        hosts.backend.begin();
        hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(99, [20.0, 30.0, 100.0, 50.0]))
            .expect("the overlay again");
        assert!(above(later_view), "{:?}", x.children());

        hosts.backend.retain_overlays(SurfaceId::MAIN, &[]);
        assert!(hosts.backend.overlays.is_empty());
        assert!(!x.children().contains(&overlay), "the window was destroyed");
        hosts.detach(&window);
    }

    static FOCUS_LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// A view that lets focus go past the end it came in from.
    struct FocusStub;

    impl byard_core::render::NativeProps for FocusStub {}

    impl byard_core::render::PlatformView for FocusStub {
        fn create(
            &mut self,
            _: &mut byard_core::render::Host<'_>,
        ) -> Result<(), byard_core::render::PlatformViewError> {
            Ok(())
        }

        fn focus(
            &mut self,
            from: byard_core::render::FocusFrom,
            host: &mut byard_core::render::Host<'_>,
        ) -> bool {
            use byard_core::render::{FocusDirection, FocusFrom};
            FOCUS_LOG.lock().unwrap().push(format!("focus {from:?}"));
            host.focus_left(match from {
                FocusFrom::Start => FocusDirection::Forward,
                FocusFrom::End => FocusDirection::Backward,
            });
            false
        }
    }

    impl byard_core::render::PlatformViewMeta for FocusStub {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "LinuxFocusStub",
            props: &[],
            events: &[],
            commands: &[],
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    /// The let-go a view says comes back to Byard as a `PlatformFocus` event.
    fn assert_let_go(
        input: &crossbeam_channel::Receiver<byard_core::InputEvent>,
        id: byard_core::render::PlatformViewId,
        change: byard_core::platform::PlatformFocusChange,
    ) {
        let event = input.try_recv().expect("the let-go is offered back");
        assert_eq!(event.kind, byard_core::EventKind::PlatformFocus);
        assert!(
            matches!(
                event.payload,
                Some(byard_core::InputPayload::PlatformFocus { view, change: c })
                    if view == id && c == change
            ),
            "{:?}",
            event.payload
        );
    }

    #[test]
    fn wayland_focus_enters_the_view_and_its_let_go_comes_back_as_input() {
        use byard_core::render::{FocusFrom, PlatformViewChange, PlatformViewId};
        let _guard = test_guard();
        let Some(mut w) = WaylandWindow::open() else {
            return;
        };
        byard_core::render::platform::register::<FocusStub>();
        FOCUS_LOG.lock().unwrap().clear();
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&w.source, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let id = PlatformViewId::new(200);
        let (change, input) = create(id, "LinuxFocusStub", SurfaceId::MAIN);
        hosts.present(SurfaceId::MAIN, &[change], &[], &[], None, &mut || {});
        let focus = PlatformViewChange::Focus {
            view: id,
            from: FocusFrom::End,
        };
        hosts.present(SurfaceId::MAIN, &[focus], &[], &[], None, &mut || {});
        assert_eq!(FOCUS_LOG.lock().unwrap().as_slice(), ["focus End"]);
        assert_let_go(
            &input,
            id,
            byard_core::platform::PlatformFocusChange::LeftBackward,
        );
        let blur = PlatformViewChange::Blur { view: id };
        hosts.present(SurfaceId::MAIN, &[blur], &[], &[], None, &mut || {});
        assert!(input.try_recv().is_err(), "a blur says nothing back");
        hosts.detach(&window);
        w.wayland.roundtrip();
    }

    /// On X11 the view's window takes the server's keyboard focus, and a blur
    /// gives it back to Byard's window.
    #[test]
    fn x11_focus_enters_the_views_window_and_a_blur_gives_it_back() {
        use byard_core::render::{FocusFrom, PlatformViewChange, PlatformViewId};
        let _guard = test_guard();
        let Some(x) = x11::TestWindow::open(400, 300) else {
            return;
        };
        byard_core::render::platform::register::<FocusStub>();
        FOCUS_LOG.lock().unwrap().clear();
        let mut hosts = crate::views::Hosts::default();
        let window = WindowContext::new(&x.window, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let id = PlatformViewId::new(201);
        let (change, input) = create(id, "LinuxFocusStub", SurfaceId::MAIN);
        hosts.present(
            SurfaceId::MAIN,
            &[change],
            &[shown(id, [0.0, 0.0, 200.0, 100.0])],
            &[],
            None,
            &mut || {},
        );
        let inner = hosts.live[0].host.as_x11().expect("an X11 host").inner();
        let focus = PlatformViewChange::Focus {
            view: id,
            from: FocusFrom::Start,
        };
        hosts.present(SurfaceId::MAIN, &[focus], &[], &[], None, &mut || {});
        assert_eq!(FOCUS_LOG.lock().unwrap().as_slice(), ["focus Start"]);
        assert_eq!(x.focused(), inner, "the view's window has the focus");
        assert_let_go(
            &input,
            id,
            byard_core::platform::PlatformFocusChange::LeftForward,
        );
        let blur = PlatformViewChange::Blur { view: id };
        hosts.present(SurfaceId::MAIN, &[blur], &[], &[], None, &mut || {});
        assert_eq!(x.focused(), x.window.id, "Byard's window has it back");
        assert!(input.try_recv().is_err(), "a blur says nothing back");
        hosts.detach(&window);
    }

    /// Closing one window lets go of its own views and leaves the views of
    /// the program's other windows alone.
    #[test]
    fn detaching_a_window_destroys_only_its_own_views() {
        let _guard = test_guard();
        let Some(mut w) = WaylandWindow::open() else {
            return;
        };
        byard_core::render::platform::register::<HostStub>();
        let second = w.another();
        let main = WindowContext::new(&w.source, SurfaceId::MAIN, 1.0);
        let other = WindowContext::new(&second, SurfaceId::new(2), 1.0);
        let mut hosts = crate::views::Hosts::default();
        hosts.attach(&main);
        hosts.attach(&other);
        let (a, _ra) = create(
            byard_core::render::PlatformViewId::new(1),
            "LinuxHostStub",
            SurfaceId::MAIN,
        );
        let (b, _rb) = create(
            byard_core::render::PlatformViewId::new(2),
            "LinuxHostStub",
            SurfaceId::new(2),
        );
        hosts.present(SurfaceId::MAIN, &[a], &[], &[], None, &mut || {});
        hosts.present(SurfaceId::new(2), &[b], &[], &[], None, &mut || {});
        assert_eq!(hosts.live.len(), 2);
        LOG.lock().unwrap().clear();
        hosts.detach(&other);
        assert_eq!(LOG.lock().unwrap().as_slice(), ["destroy"]);
        assert_eq!(hosts.live.len(), 1);
        assert_eq!(hosts.live[0].surface, SurfaceId::MAIN);
        assert!(hosts.backend.context(SurfaceId::MAIN).is_some());
        w.wayland.roundtrip();
        hosts.detach(&main);
    }

    #[test]
    fn memory_pressure_reaches_live_platform_views() {
        use byard_core::WindowView as _;
        use byard_core::render::PlatformPresenter as _;
        let _guard = test_guard();
        let Some(mut w) = WaylandWindow::open() else {
            return;
        };
        byard_core::render::platform::register::<HostStub>();
        let main = WindowContext::new(&w.source, SurfaceId::MAIN, 1.0);
        let shared = crate::views::PlatformViewsShared::new();
        let mut views = crate::views::PlatformViews::new(shared.clone());
        views.window_attached(&main);
        let (a, _ra) = create(
            byard_core::render::PlatformViewId::new(10),
            "LinuxHostStub",
            SurfaceId::MAIN,
        );
        let mut shared_presenter = shared.clone();
        shared_presenter.present(SurfaceId::MAIN, &[a], &[], &[], None, &mut || {});
        LOG.lock().unwrap().clear();
        shared_presenter.on_memory_pressure(byard_core::MemoryPressure::Moderate);
        shared_presenter.on_memory_pressure(byard_core::MemoryPressure::Critical);
        assert_eq!(
            LOG.lock().unwrap().as_slice(),
            ["pressure Moderate", "pressure Critical"]
        );
        views.window_destroyed(&main);
        w.wayland.roundtrip();
    }
}
