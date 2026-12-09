//! The Linux platform-view hosts (RFC-0069 §2, §3, §9):
//! - Wayland: a `wl_subsurface` in synchronised mode (with `wp_viewport` for
//!   crop and `wp_alpha_modifier_v1` for opacity when the compositor provides
//!   them), committed atomically with the parent surface.
//! - X11: a child `Window` (`HostKind::ChildWindow`), configured and mapped via
//!   `x11rb`.

#![allow(unsafe_code)]

use std::cell::Cell;
use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::NonNull;
use std::rc::Rc;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle, XcbDisplayHandle,
    XcbWindowHandle, XlibDisplayHandle, XlibWindowHandle,
};
use wayland_backend::client::ObjectId;
use wayland_client::protocol::{
    wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry,
    wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::alpha_modifier::v1::client::{
    wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, wp_alpha_modifier_v1::WpAlphaModifierV1,
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::xproto::{
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, InputFocus, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use byard_core::render::{HostKind, HostParent, PhysicalRect, Placement};

/// Wayland registry state collected during `attach`.
#[derive(Default)]
struct WaylandState {
    compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    viewporter: Option<WpViewporter>,
    alpha_modifier: Option<WpAlphaModifierV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" if state.compositor.is_none() => {
                state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
            }
            "wl_subcompositor" if state.subcompositor.is_none() => {
                state.subcompositor = Some(registry.bind(name, 1, qh, ()));
            }
            "wp_viewporter" if state.viewporter.is_none() => {
                state.viewporter = Some(registry.bind(name, 1, qh, ()));
            }
            "wp_alpha_modifier_v1" if state.alpha_modifier.is_none() => {
                state.alpha_modifier = Some(registry.bind(name, 1, qh, ()));
            }
            _ => {}
        }
    }
}

delegate_noop!(WaylandState: ignore WlCompositor);
delegate_noop!(WaylandState: ignore WlSubcompositor);
delegate_noop!(WaylandState: ignore WlSurface);
delegate_noop!(WaylandState: ignore WlSubsurface);
delegate_noop!(WaylandState: ignore WlRegion);
delegate_noop!(WaylandState: ignore WpViewporter);
delegate_noop!(WaylandState: ignore WpViewport);
delegate_noop!(WaylandState: ignore WpAlphaModifierV1);
delegate_noop!(WaylandState: ignore WpAlphaModifierSurfaceV1);

/// A Wayland parent window and its bound compositor globals.
struct WaylandWindow {
    display_ptr: NonNull<c_void>,
    surface_ptr: NonNull<c_void>,
    conn: Connection,
    qh: QueueHandle<WaylandState>,
    parent: WlSurface,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: Option<WpViewporter>,
    alpha_modifier: Option<WpAlphaModifierV1>,
}

impl WaylandWindow {
    fn attach(window: &byard_core::WindowContext<'_>) -> Option<Self> {
        let raw_display = window.display_handle().ok()?.as_raw();
        let raw_window = window.window_handle().ok()?.as_raw();
        let (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) = (raw_display, raw_window)
        else {
            return None;
        };
        // SAFETY: `d.display` is a live `wl_display*` borrowed for the
        // duration of `WindowContext` and kept alive until `window_destroyed`.
        // `from_foreign_display` does not take ownership or disconnect it.
        let backend = unsafe {
            wayland_backend::sys::client::Backend::from_foreign_display(d.display.as_ptr().cast())
        };
        let conn = Connection::from_backend(backend);
        // SAFETY: `w.surface` is a live `wl_surface*` on `d.display`.
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast()) }
            .ok()?;
        let parent = WlSurface::from_id(&conn, id).ok()?;
        let mut queue = conn.new_event_queue::<WaylandState>();
        let qh = queue.handle();
        let mut state = WaylandState::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut state).ok()?;
        let compositor = state.compositor?;
        let subcompositor = state.subcompositor?;
        Some(Self {
            display_ptr: d.display,
            surface_ptr: w.surface,
            conn,
            qh,
            parent,
            compositor,
            subcompositor,
            viewporter: state.viewporter,
            alpha_modifier: state.alpha_modifier,
        })
    }
}

/// Raw display kind for X11 (`Xlib` or `Xcb`).
#[derive(Clone, Copy)]
enum X11DisplayKind {
    Xlib {
        display: Option<NonNull<c_void>>,
        screen: i32,
    },
    Xcb {
        connection: Option<NonNull<c_void>>,
        screen: i32,
    },
}

/// Raw window kind for X11 (`Xlib` or `Xcb`).
#[derive(Clone, Copy)]
enum X11WindowKind {
    Xlib {
        window: std::ffi::c_ulong,
        visual_id: u64,
    },
    Xcb {
        window: NonZeroU32,
        visual_id: Option<NonZeroU32>,
    },
}

/// An X11 parent window and our `x11rb` connection to the same display.
struct X11Window {
    display: X11DisplayKind,
    window: X11WindowKind,
    parent_xid: u32,
    conn: Rc<RustConnection>,
    screen_num: usize,
}

impl X11Window {
    fn attach(window: &byard_core::WindowContext<'_>) -> Option<Self> {
        let raw_display = window.display_handle().ok()?.as_raw();
        let raw_window = window.window_handle().ok()?.as_raw();
        let display = match raw_display {
            RawDisplayHandle::Xlib(d) => X11DisplayKind::Xlib {
                display: d.display,
                screen: d.screen,
            },
            RawDisplayHandle::Xcb(d) => X11DisplayKind::Xcb {
                connection: d.connection,
                screen: d.screen,
            },
            _ => return None,
        };
        let (window_kind, parent_xid) = match raw_window {
            RawWindowHandle::Xlib(w) => {
                let xid = u32::try_from(w.window).ok()?;
                (
                    X11WindowKind::Xlib {
                        window: w.window,
                        visual_id: w.visual_id,
                    },
                    xid,
                )
            }
            RawWindowHandle::Xcb(w) => (
                X11WindowKind::Xcb {
                    window: w.window,
                    visual_id: w.visual_id,
                },
                w.window.get(),
            ),
            _ => return None,
        };
        let (conn, screen_num) = RustConnection::connect(None).ok()?;
        Some(Self {
            display,
            window: window_kind,
            parent_xid,
            conn: Rc::new(conn),
            screen_num,
        })
    }
}

enum WindowKind {
    Wayland(Box<WaylandWindow>),
    X11(X11Window),
}

impl HasWindowHandle for WindowKind {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        match self {
            Self::Wayland(w) => {
                let raw = RawWindowHandle::Wayland(WaylandWindowHandle::new(w.surface_ptr));
                // SAFETY: `w.surface_ptr` is kept valid by `WindowSource`
                // until `window_destroyed`.
                Ok(unsafe { WindowHandle::borrow_raw(raw) })
            }
            Self::X11(x) => {
                let raw = match x.window {
                    X11WindowKind::Xlib { window, visual_id } => {
                        let mut handle = XlibWindowHandle::new(window);
                        handle.visual_id = visual_id;
                        RawWindowHandle::Xlib(handle)
                    }
                    X11WindowKind::Xcb { window, visual_id } => {
                        let mut handle = XcbWindowHandle::new(window);
                        handle.visual_id = visual_id;
                        RawWindowHandle::Xcb(handle)
                    }
                };
                // SAFETY: `x` outlives the borrowed handle during one call.
                Ok(unsafe { WindowHandle::borrow_raw(raw) })
            }
        }
    }
}

impl HasDisplayHandle for WindowKind {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        match self {
            Self::Wayland(w) => {
                let raw = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(w.display_ptr));
                // SAFETY: `w.display_ptr` is kept valid until `window_destroyed`.
                Ok(unsafe { DisplayHandle::borrow_raw(raw) })
            }
            Self::X11(x) => {
                let raw = match x.display {
                    X11DisplayKind::Xlib { display, screen } => {
                        RawDisplayHandle::Xlib(XlibDisplayHandle::new(display, screen))
                    }
                    X11DisplayKind::Xcb { connection, screen } => {
                        RawDisplayHandle::Xcb(XcbDisplayHandle::new(connection, screen))
                    }
                };
                // SAFETY: `x` outlives the borrowed handle during one call.
                Ok(unsafe { DisplayHandle::borrow_raw(raw) })
            }
        }
    }
}

struct WindowSource {
    surface: byard_core::SurfaceId,
    source: WindowKind,
    scale: f64,
}

/// The Linux half of the hosts: one Wayland or X11 parent window per surface.
#[derive(Default)]
pub(super) struct Backend {
    windows: Vec<WindowSource>,
}

/// One platform view's OS host on Linux.
pub(super) enum HostView {
    Wayland(Box<WaylandHost>),
    X11(X11Host),
}

pub(super) struct WaylandHost {
    surface: WlSurface,
    surface_ptr: NonNull<c_void>,
    subsurface: WlSubsurface,
    compositor: WlCompositor,
    viewport: Option<WpViewport>,
    alpha: Option<WpAlphaModifierSurfaceV1>,
    conn: Connection,
    qh: QueueHandle<WaylandState>,
}

pub(super) struct X11Host {
    conn: Rc<RustConnection>,
    window: u32,
    parent_xid: u32,
    mapped: Cell<bool>,
}

impl HostView {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "Wayland surface positions and X11 geometries are integer coordinates"
    )]
    pub(super) fn place(&self, placement: &Placement, scale: f64) {
        let shown = placement.is_shown();
        match self {
            Self::Wayland(w) => {
                let visible = if shown {
                    placement.visible_rect()
                } else {
                    placement.rect
                };
                w.subsurface.set_sync();
                w.subsurface
                    .set_position(visible.x.round() as i32, visible.y.round() as i32);
                if shown {
                    w.surface.set_input_region(None);
                    if let Some(vp) = &w.viewport {
                        let src_x = f64::from((visible.x - placement.rect.x).max(0.0));
                        let src_y = f64::from((visible.y - placement.rect.y).max(0.0));
                        let src_w = f64::from(visible.width.max(1.0));
                        let src_h = f64::from(visible.height.max(1.0));
                        vp.set_source(src_x, src_y, src_w, src_h);
                        vp.set_destination(
                            (visible.width.round() as i32).max(1),
                            (visible.height.round() as i32).max(1),
                        );
                    }
                    if let Some(alpha) = &w.alpha {
                        let mult = (f64::from(placement.opacity.clamp(0.0, 1.0))
                            * f64::from(u32::MAX))
                        .round() as u32;
                        alpha.set_multiplier(mult);
                    }
                } else {
                    let region = w.compositor.create_region(&w.qh, ());
                    w.surface.set_input_region(Some(&region));
                    region.destroy();
                    if let Some(alpha) = &w.alpha {
                        alpha.set_multiplier(0);
                    } else {
                        w.surface.attach(None, 0, 0);
                    }
                }
                w.surface.commit();
            }
            Self::X11(x) => {
                let rect = PhysicalRect::from_logical(
                    if shown {
                        placement.visible_rect()
                    } else {
                        placement.rect
                    },
                    scale,
                );
                let px = rect.x.round() as i32;
                let py = rect.y.round() as i32;
                let pw = (rect.width.round() as u32).max(1);
                let ph = (rect.height.round() as u32).max(1);
                let _ = x.conn.configure_window(
                    x.window,
                    &ConfigureWindowAux::new().x(px).y(py).width(pw).height(ph),
                );
                if shown && !x.mapped.get() {
                    let _ = x.conn.map_window(x.window);
                    x.mapped.set(true);
                } else if !shown && x.mapped.get() {
                    let _ = x.conn.unmap_window(x.window);
                    x.mapped.set(false);
                }
            }
        }
    }

    pub(super) fn parent(&self) -> HostParent {
        match self {
            Self::Wayland(w) => HostParent::new(w.surface_ptr, HostKind::Subsurface),
            Self::X11(x) => {
                let ptr = NonNull::new(x.window as usize as *mut c_void)
                    .unwrap_or_else(NonNull::dangling);
                HostParent::new(ptr, HostKind::ChildWindow)
            }
        }
    }

    /// Takes keyboard focus back to the parent window on X11, letting the OS
    /// view go (RFC-0069 §7). Wayland subsurfaces have no protocol to transfer
    /// `wl_keyboard` focus back to the parent surface.
    pub(super) fn blur(&self) {
        match self {
            Self::Wayland(_) => {}
            Self::X11(x) => {
                let _ =
                    x.conn
                        .set_input_focus(InputFocus::PARENT, x.parent_xid, x11rb::CURRENT_TIME);
                let _ = x.conn.flush();
            }
        }
    }

    pub(super) fn remove(&self) {
        match self {
            Self::Wayland(w) => {
                if let Some(alpha) = &w.alpha {
                    alpha.destroy();
                }
                if let Some(vp) = &w.viewport {
                    vp.destroy();
                }
                w.subsurface.destroy();
                w.surface.destroy();
                let _ = w.conn.flush();
            }
            Self::X11(x) => {
                let _ = x.conn.destroy_window(x.window);
                let _ = x.conn.flush();
            }
        }
    }
}

impl Backend {
    pub(super) fn attach(&mut self, window: &byard_core::WindowContext<'_>) {
        let kind = if let Some(wl) = WaylandWindow::attach(window) {
            WindowKind::Wayland(Box::new(wl))
        } else if let Some(x11) = X11Window::attach(window) {
            WindowKind::X11(x11)
        } else {
            return;
        };
        let surface = window.surface();
        let source = WindowSource {
            surface,
            source: kind,
            scale: window.scale_factor(),
        };
        match self.windows.iter_mut().find(|w| w.surface == surface) {
            Some(slot) => *slot = source,
            None => self.windows.push(source),
        }
    }

    pub(super) fn detach(&mut self) {
        self.windows.clear();
    }

    pub(super) fn scale(&self, surface: byard_core::SurfaceId) -> f64 {
        self.windows
            .iter()
            .find(|w| w.surface == surface)
            .map_or(1.0, |w| w.scale)
    }

    pub(super) fn context(
        &self,
        surface: byard_core::SurfaceId,
    ) -> Option<byard_core::WindowContext<'_>> {
        let window = self.windows.iter().find(|w| w.surface == surface)?;
        Some(byard_core::WindowContext::new(
            &window.source,
            surface,
            window.scale,
        ))
    }

    pub(super) fn make_host(&mut self, surface: byard_core::SurfaceId) -> Option<HostView> {
        let window = self.windows.iter().find(|w| w.surface == surface)?;
        match &window.source {
            WindowKind::Wayland(w) => {
                let child = w.compositor.create_surface(&w.qh, ());
                let subsurface = w.subcompositor.get_subsurface(&child, &w.parent, &w.qh, ());
                subsurface.set_sync();
                let viewport = w
                    .viewporter
                    .as_ref()
                    .map(|vp| vp.get_viewport(&child, &w.qh, ()));
                let alpha = w
                    .alpha_modifier
                    .as_ref()
                    .map(|am| am.get_surface(&child, &w.qh, ()));
                let surface_ptr = NonNull::new(child.id().as_ptr().cast::<c_void>())?;
                Some(HostView::Wayland(Box::new(WaylandHost {
                    surface: child,
                    surface_ptr,
                    subsurface,
                    compositor: w.compositor.clone(),
                    viewport,
                    alpha,
                    conn: w.conn.clone(),
                    qh: w.qh.clone(),
                })))
            }
            WindowKind::X11(x) => {
                let child = x.conn.generate_id().ok()?;
                let screen = x.conn.setup().roots.get(x.screen_num)?;
                x.conn
                    .create_window(
                        x11rb::COPY_DEPTH_FROM_PARENT,
                        child,
                        x.parent_xid,
                        0,
                        0,
                        1,
                        1,
                        0,
                        WindowClass::INPUT_OUTPUT,
                        screen.root_visual,
                        &CreateWindowAux::new(),
                    )
                    .ok()?;
                Some(HostView::X11(X11Host {
                    conn: Rc::clone(&x.conn),
                    window: child,
                    parent_xid: x.parent_xid,
                    mapped: Cell::new(false),
                }))
            }
        }
    }

    #[allow(
        clippy::unused_self,
        reason = "the shared host code calls begin/commit on the backend"
    )]
    pub(super) fn begin(&self) {}

    pub(super) fn commit(&self) {
        for window in &self.windows {
            match &window.source {
                WindowKind::Wayland(w) => {
                    w.parent.commit();
                    let _ = w.conn.flush();
                }
                WindowKind::X11(x) => {
                    let _ = x.conn.flush();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::num::NonZeroU32;
    use std::ptr::NonNull;

    use byard_core::frame::Rect;
    use byard_core::relay::{InputSender, WakeHub, WakeSlot};
    use byard_core::render::{
        HostKind, PhysicalSize, Placement, PlatformClip, PlatformEmitter, PlatformViewChange,
        PlatformViewId,
    };
    use byard_core::{SurfaceId, WindowContext};
    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
        RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle, XcbDisplayHandle,
        XcbWindowHandle,
    };
    use wayland_client::protocol::wl_compositor::WlCompositor;
    use wayland_client::protocol::wl_registry;
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use x11rb::connection::Connection as X11Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, MapState, WindowClass};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    thread_local! {
        static LOG: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    struct Stub;

    impl byard_core::render::NativeProps for Stub {
        fn set_prop(&mut self, _name: &str, _value: &byard_core::bridge::HostValue) {}
    }

    impl byard_core::render::PlatformView for Stub {
        fn create(
            &mut self,
            host: &mut byard_core::render::Host<'_>,
        ) -> Result<(), byard_core::render::PlatformViewError> {
            LOG.with(|log| {
                log.borrow_mut().push(format!(
                    "create {:?} {:?}",
                    host.parent().kind(),
                    host.size()
                ));
            });
            Ok(())
        }

        fn resized(&mut self, size: PhysicalSize, _host: &mut byard_core::render::Host<'_>) {
            LOG.with(|log| {
                log.borrow_mut()
                    .push(format!("resized {}x{}", size.width, size.height));
            });
        }

        fn visibility(&mut self, visible: bool, _host: &mut byard_core::render::Host<'_>) {
            LOG.with(|log| log.borrow_mut().push(format!("visible {visible}")));
        }

        fn destroy(&mut self, _host: &mut byard_core::render::Host<'_>) {
            LOG.with(|log| log.borrow_mut().push("destroy".to_string()));
        }
    }

    impl byard_core::render::PlatformViewMeta for Stub {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "LinuxHostStub",
            props: &[],
            events: &[],
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    #[derive(Default)]
    struct TestWlState {
        compositor: Option<WlCompositor>,
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for TestWlState {
        fn event(
            state: &mut Self,
            registry: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _data: &(),
            _conn: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                if interface == "wl_compositor" && state.compositor.is_none() {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
            }
        }
    }

    delegate_noop!(TestWlState: ignore WlCompositor);
    delegate_noop!(TestWlState: ignore WlSurface);

    struct WlFakeWindow {
        conn: Connection,
        surface: WlSurface,
    }

    impl HasDisplayHandle for WlFakeWindow {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            let ptr = NonNull::new(self.conn.backend().display_ptr().cast::<c_void>())
                .ok_or(HandleError::Unavailable)?;
            let raw = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(ptr));
            Ok(unsafe { DisplayHandle::borrow_raw(raw) })
        }
    }

    impl HasWindowHandle for WlFakeWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let ptr = NonNull::new(self.surface.id().as_ptr().cast::<c_void>())
                .ok_or(HandleError::Unavailable)?;
            let raw = RawWindowHandle::Wayland(WaylandWindowHandle::new(ptr));
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    struct X11FakeWindow {
        window: NonZeroU32,
        screen: i32,
    }

    impl HasDisplayHandle for X11FakeWindow {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            let raw = RawDisplayHandle::Xcb(XcbDisplayHandle::new(None, self.screen));
            Ok(unsafe { DisplayHandle::borrow_raw(raw) })
        }
    }

    impl HasWindowHandle for X11FakeWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let raw = RawWindowHandle::Xcb(XcbWindowHandle::new(self.window));
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    fn placement(
        id: PlatformViewId,
        rect: [f32; 4],
        clip: Option<[f32; 4]>,
        visible: bool,
    ) -> Placement {
        Placement {
            view: id,
            rect: Rect::new(rect[0], rect[1], rect[2], rect[3]),
            clip: clip.map(|c| PlatformClip {
                rect: Rect::new(c[0], c[1], c[2], c[3]),
                radii: [0.0; 4],
            }),
            opacity: 1.0,
            visible,
        }
    }

    #[test]
    fn wayland_host_follows_layout_scale_clip_occlusion_and_destroys() {
        let Ok(conn) = Connection::connect_to_env() else {
            return;
        };
        let mut queue = conn.new_event_queue::<TestWlState>();
        let qh = queue.handle();
        let mut state = TestWlState::default();
        let _reg = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut state).unwrap();
        let Some(compositor) = state.compositor.take() else {
            return;
        };
        // Unmapped surface: never appears on screen.
        let parent_surface = compositor.create_surface(&qh, ());
        let fake = WlFakeWindow {
            conn: conn.clone(),
            surface: parent_surface.clone(),
        };

        byard_core::render::platform::register::<Stub>();
        LOG.with(|log| log.borrow_mut().clear());

        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 2.0);
        hosts.attach(&window);
        assert_eq!(hosts.backend.windows.len(), 1);

        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, _rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(1);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxHostStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };

        let p1 = placement(id, [10.0, 20.0, 100.0, 50.0], None, true);
        let mut presented = false;
        hosts.present(SurfaceId::MAIN, &[create], &[p1], &mut || presented = true);
        assert!(presented);
        assert_eq!(
            hosts.trace,
            ["begin", "changes", "place", "present", "commit"]
        );
        assert_eq!(hosts.live.len(), 1);
        queue.roundtrip(&mut state).unwrap();

        LOG.with(|log| {
            let log = log.borrow();
            assert!(
                log.iter().any(|l| l
                    == &format!(
                        "create {:?} PhysicalSize {{ width: 0, height: 0 }}",
                        HostKind::Subsurface
                    )),
                "{log:?}"
            );
            assert!(log.iter().any(|l| l == "resized 200x100"), "{log:?}");
            assert!(log.iter().any(|l| l == "visible true"), "{log:?}");
        });

        // Clipped + scale change.
        hosts.backend.windows[0].scale = 1.5;
        let p2 = placement(
            id,
            [10.0, 20.0, 100.0, 50.0],
            Some([30.0, 20.0, 50.0, 40.0]),
            true,
        );
        hosts.present(SurfaceId::MAIN, &[], &[p2], &mut || {});
        queue.roundtrip(&mut state).unwrap();
        assert!(
            LOG.with(|log| log.borrow().iter().any(|l| l == "resized 150x75")),
            "{:?}",
            LOG.with(|log| log.borrow().clone())
        );

        // Occluded window hides and notifies the view; un-occluding restores it.
        hosts.occluded(SurfaceId::MAIN, true);
        queue.roundtrip(&mut state).unwrap();
        assert!(LOG.with(|log| log.borrow().iter().any(|l| l == "visible false")));
        LOG.with(|log| log.borrow_mut().clear());
        hosts.occluded(SurfaceId::MAIN, false);
        queue.roundtrip(&mut state).unwrap();
        assert!(LOG.with(|log| log.borrow().iter().any(|l| l == "visible true")));

        // Destroy cleans up the host.
        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &mut || {},
        );
        queue.roundtrip(&mut state).unwrap();
        assert!(hosts.live.is_empty());
        assert!(LOG.with(|log| log.borrow().iter().any(|l| l == "destroy")));

        parent_surface.destroy();
        let _ = conn.flush();
    }

    #[test]
    fn wayland_100_mounts_and_unmounts_keep_no_host() {
        let Ok(conn) = Connection::connect_to_env() else {
            return;
        };
        let mut queue = conn.new_event_queue::<TestWlState>();
        let qh = queue.handle();
        let mut state = TestWlState::default();
        let _reg = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut state).unwrap();
        let Some(compositor) = state.compositor.take() else {
            return;
        };
        let parent_surface = compositor.create_surface(&qh, ());
        let fake = WlFakeWindow {
            conn: conn.clone(),
            surface: parent_surface.clone(),
        };

        byard_core::render::platform::register::<Stub>();
        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, _rx) = crossbeam_channel::unbounded();

        for i in 0..100_u32 {
            let id = PlatformViewId::new(i + 1000);
            let create = PlatformViewChange::Create {
                view: id,
                name: "LinuxHostStub".to_string(),
                surface: SurfaceId::MAIN,
                wake: hub.wake_for(&slot),
                emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input.clone())),
            };
            hosts.present(
                SurfaceId::MAIN,
                &[create],
                &[placement(id, [0.0, 0.0, 100.0, 100.0], None, true)],
                &mut || {},
            );
            hosts.present(
                SurfaceId::MAIN,
                &[PlatformViewChange::Destroy { view: id }],
                &[],
                &mut || {},
            );
            if i % 10 == 9 {
                queue.roundtrip(&mut state).unwrap();
            }
        }
        queue.roundtrip(&mut state).unwrap();
        assert!(hosts.live.is_empty());

        parent_surface.destroy();
        let _ = conn.flush();
    }

    #[test]
    fn x11_host_follows_layout_scale_clip_occlusion_and_destroys() {
        let Ok((conn, screen_num)) = RustConnection::connect(None) else {
            return;
        };
        let parent_xid = conn.generate_id().unwrap();
        let screen = &conn.setup().roots[screen_num];
        // Unmapped parent window: never appears on screen.
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            parent_xid,
            screen.root,
            0,
            0,
            800,
            600,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new(),
        )
        .unwrap();
        conn.sync().unwrap();

        let fake = X11FakeWindow {
            window: NonZeroU32::new(parent_xid).unwrap(),
            screen: i32::try_from(screen_num).unwrap(),
        };

        byard_core::render::platform::register::<Stub>();
        LOG.with(|log| log.borrow_mut().clear());

        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);

        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, _rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(1);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxHostStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };

        let p1 = placement(id, [10.0, 20.0, 120.0, 60.0], None, true);
        hosts.present(SurfaceId::MAIN, &[create], &[p1], &mut || {});
        let (child_xid, host_conn) = match &hosts.live[0].host {
            super::HostView::X11(x) => (x.window, std::rc::Rc::clone(&x.conn)),
            super::HostView::Wayland(_) => panic!("expected X11 host"),
        };
        let geom = host_conn.get_geometry(child_xid).unwrap().reply().unwrap();
        assert!((f64::from(geom.x) - 10.0).abs() <= 0.5, "{geom:?}");
        assert!((f64::from(geom.y) - 20.0).abs() <= 0.5, "{geom:?}");
        assert!((f64::from(geom.width) - 120.0).abs() <= 0.5, "{geom:?}");
        assert!((f64::from(geom.height) - 60.0).abs() <= 0.5, "{geom:?}");
        let attrs = host_conn
            .get_window_attributes(child_xid)
            .unwrap()
            .reply()
            .unwrap();
        assert_ne!(attrs.map_state, MapState::UNMAPPED);

        // Scale factor 2.0 + clip: child window geometry moves/resizes in physical pixels.
        hosts.backend.windows[0].scale = 2.0;
        let p2 = placement(
            id,
            [15.0, 25.0, 100.0, 50.0],
            Some([20.0, 25.0, 80.0, 40.0]),
            true,
        );
        hosts.present(SurfaceId::MAIN, &[], &[p2], &mut || {});
        let geom2 = host_conn.get_geometry(child_xid).unwrap().reply().unwrap();
        assert!((f64::from(geom2.x) - 40.0).abs() <= 0.5, "{geom2:?}");
        assert!((f64::from(geom2.y) - 50.0).abs() <= 0.5, "{geom2:?}");
        assert!((f64::from(geom2.width) - 160.0).abs() <= 0.5, "{geom2:?}");
        assert!((f64::from(geom2.height) - 80.0).abs() <= 0.5, "{geom2:?}");

        // Occlusion unmaps the child window and notifies the view.
        hosts.occluded(SurfaceId::MAIN, true);
        let attrs_occ = host_conn
            .get_window_attributes(child_xid)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(attrs_occ.map_state, MapState::UNMAPPED);
        assert!(LOG.with(|log| log.borrow().iter().any(|l| l == "visible false")));

        // Destroy destroys the X11 child window.
        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &mut || {},
        );
        assert!(hosts.live.is_empty());
        assert!(host_conn.get_geometry(child_xid).unwrap().reply().is_err());

        conn.destroy_window(parent_xid).unwrap();
        conn.sync().unwrap();
    }

    thread_local! {
        static FOCUS_LOG: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    struct FocusStub;

    impl byard_core::render::NativeProps for FocusStub {
        fn set_prop(&mut self, _name: &str, _value: &byard_core::bridge::HostValue) {}
    }

    impl byard_core::render::PlatformView for FocusStub {
        fn create(
            &mut self,
            _host: &mut byard_core::render::Host<'_>,
        ) -> Result<(), byard_core::render::PlatformViewError> {
            Ok(())
        }

        fn resized(&mut self, _size: PhysicalSize, _host: &mut byard_core::render::Host<'_>) {}

        fn visibility(&mut self, _visible: bool, _host: &mut byard_core::render::Host<'_>) {}

        fn focus(
            &mut self,
            from: byard_core::render::FocusFrom,
            host: &mut byard_core::render::Host<'_>,
        ) -> bool {
            FOCUS_LOG.with(|log| log.borrow_mut().push(format!("focus {from:?}")));
            if from == byard_core::render::FocusFrom::End {
                host.focus_left(from);
            }
            true
        }

        fn destroy(&mut self, _host: &mut byard_core::render::Host<'_>) {
            FOCUS_LOG.with(|log| log.borrow_mut().push("destroy".to_string()));
        }
    }

    impl byard_core::render::PlatformViewMeta for FocusStub {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "LinuxFocusStub",
            props: &[],
            events: &[],
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    #[test]
    fn wayland_host_focus_and_blur_round_trip() {
        let Ok(conn) = Connection::connect_to_env() else {
            return;
        };
        let mut queue = conn.new_event_queue::<TestWlState>();
        let qh = queue.handle();
        let mut state = TestWlState::default();
        let _reg = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut state).unwrap();
        let Some(compositor) = state.compositor.take() else {
            return;
        };
        let parent_surface = compositor.create_surface(&qh, ());
        let fake = WlFakeWindow {
            conn: conn.clone(),
            surface: parent_surface.clone(),
        };

        byard_core::render::platform::register::<FocusStub>();
        FOCUS_LOG.with(|log| log.borrow_mut().clear());

        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);

        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, input_rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(11);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxFocusStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };

        hosts.present(
            SurfaceId::MAIN,
            &[
                create,
                PlatformViewChange::Focus {
                    view: id,
                    from: byard_core::render::FocusFrom::End,
                },
            ],
            &[placement(id, [0.0, 0.0, 100.0, 50.0], None, true)],
            &mut || {},
        );
        queue.roundtrip(&mut state).unwrap();

        assert!(FOCUS_LOG.with(|log| log.borrow().iter().any(|l| l == "focus End")));
        let left = input_rx.try_recv().expect("focus was reported back");
        assert_eq!(left.kind, byard_core::EventKind::PlatformFocusLeft);
        assert_eq!(
            left.payload,
            Some(byard_core::InputPayload::FocusLeft {
                view: id,
                forward: false,
            })
        );

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Blur { view: id }],
            &[],
            &mut || {},
        );
        queue.roundtrip(&mut state).unwrap();
        assert_eq!(hosts.live.len(), 1);

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &mut || {},
        );
        queue.roundtrip(&mut state).unwrap();
        assert!(hosts.live.is_empty());
        assert!(FOCUS_LOG.with(|log| log.borrow().iter().any(|l| l == "destroy")));

        parent_surface.destroy();
        let _ = conn.flush();
    }

    #[test]
    fn x11_host_focus_and_blur_round_trip() {
        let Ok((conn, screen_num)) = RustConnection::connect(None) else {
            return;
        };
        let parent_xid = conn.generate_id().unwrap();
        let screen = &conn.setup().roots[screen_num];
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            parent_xid,
            screen.root,
            0,
            0,
            800,
            600,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new(),
        )
        .unwrap();
        conn.sync().unwrap();

        let fake = X11FakeWindow {
            window: NonZeroU32::new(parent_xid).unwrap(),
            screen: i32::try_from(screen_num).unwrap(),
        };

        byard_core::render::platform::register::<FocusStub>();
        FOCUS_LOG.with(|log| log.borrow_mut().clear());

        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);

        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, input_rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(12);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxFocusStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };

        hosts.present(
            SurfaceId::MAIN,
            &[
                create,
                PlatformViewChange::Focus {
                    view: id,
                    from: byard_core::render::FocusFrom::End,
                },
            ],
            &[placement(id, [0.0, 0.0, 100.0, 50.0], None, true)],
            &mut || {},
        );

        assert!(FOCUS_LOG.with(|log| log.borrow().iter().any(|l| l == "focus End")));
        let left = input_rx.try_recv().expect("focus was reported back");
        assert_eq!(left.kind, byard_core::EventKind::PlatformFocusLeft);
        assert_eq!(
            left.payload,
            Some(byard_core::InputPayload::FocusLeft {
                view: id,
                forward: false,
            })
        );

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Blur { view: id }],
            &[],
            &mut || {},
        );
        let host_conn = match &hosts.live[0].host {
            super::HostView::X11(x) => std::rc::Rc::clone(&x.conn),
            super::HostView::Wayland(_) => panic!("expected X11 host"),
        };
        host_conn.sync().unwrap();
        assert_eq!(hosts.live.len(), 1);

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &mut || {},
        );
        assert!(hosts.live.is_empty());
        assert!(FOCUS_LOG.with(|log| log.borrow().iter().any(|l| l == "destroy")));

        conn.destroy_window(parent_xid).unwrap();
        conn.sync().unwrap();
    }
}
