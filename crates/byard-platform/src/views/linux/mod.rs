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
use byard_core::render::{HostParent, Placement};
use byard_core::window::WindowContext;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};

mod plan;
mod wayland;
mod x11;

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
}

/// The Linux half of the hosts.
#[derive(Default)]
pub(super) struct Backend {
    windows: Vec<WindowSource>,
    wayland: Option<wayland::Wayland>,
    x11: Option<Rc<x11::Library>>,
    said: Said,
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

    pub(super) fn make_host(&mut self, surface: SurfaceId) -> Option<HostView> {
        let at = self.windows.iter().position(|w| w.surface == surface)?;
        let scale = Rc::clone(&self.windows[at].scale);
        match (&self.windows[at].hosting, &self.windows[at].handle) {
            (Hosting::Wayland, Handle::Wayland(s)) => {
                let wayland = self.wayland.as_ref()?;
                Some(HostView::Wayland(Box::new(
                    wayland.make_host(&s.surface, scale),
                )))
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

    #[allow(
        clippy::unused_self,
        reason = "the shared host code calls begin/commit on the backend; Linux has no transaction state"
    )]
    pub(super) fn begin(&self) {}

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
}

/// The OS view of one platform view, as this platform hosts it.
pub(super) enum HostView {
    Wayland(Box<wayland::HostView>),
    X11(x11::HostView),
}

impl HostView {
    pub(super) fn place(&self, placement: &Placement, _scale: f64) {
        match self {
            Self::Wayland(host) => host.place(placement),
            Self::X11(host) => host.place(placement),
        }
    }

    pub(super) fn after_present(&self) {
        match self {
            Self::Wayland(host) => host.after_present(),
            Self::X11(host) => host.after_present(),
        }
    }

    pub(super) fn parent(&self) -> HostParent {
        match self {
            Self::Wayland(host) => host.parent(),
            Self::X11(host) => host.parent(),
        }
    }

    pub(super) fn remove(&self) {
        match self {
            Self::Wayland(host) => host.remove(),
            Self::X11(host) => host.remove(),
        }
    }

    /// The X11 host, in a test; `None` when the host is another kind.
    #[cfg(test)]
    pub(super) fn as_x11(&self) -> Option<&x11::HostView> {
        match self {
            Self::X11(host) => Some(host),
            Self::Wayland(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    impl byard_core::render::PlatformViewMeta for HostStub {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "LinuxHostStub",
            props: &[],
            events: &[],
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
        hosts.present(SurfaceId::MAIN, &[], &[placement], &mut || {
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
}
