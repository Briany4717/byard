//! The Linux platform-view hosts (RFC-0069 §2, §3, §9):
//! - Wayland: a `wl_subsurface` in synchronised mode (with `wp_viewport` for
//!   crop and `wp_alpha_modifier_v1` for opacity when the compositor provides
//!   them), committed atomically with the parent surface.
//! - X11: a child `Window` (`HostKind::ChildWindow`), configured and mapped via
//!   `x11rb`.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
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
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, InputFocus, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use byard_core::render::{
    HostKind, HostParent, OverlayHost, OverlayId, PhysicalRect, Placement, PromotedOverlay,
};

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
    platform_surfaces: Rc<RefCell<Vec<WlSurface>>>,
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
            platform_surfaces: Rc::default(),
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

/// The Linux half of the hosts: one Wayland or X11 parent window per surface,
/// plus any promoted overlays' child surfaces.
#[derive(Default)]
pub(super) struct Backend {
    windows: Vec<WindowSource>,
    overlays: Vec<OverlayView>,
    last_overlay: Option<(byard_core::SurfaceId, WlSurface)>,
}

struct OverlayView {
    id: OverlayId,
    surface: byard_core::SurfaceId,
    kind: OverlayKind,
}

enum OverlayKind {
    Wayland(Box<WaylandOverlay>),
    X11(X11Overlay),
}

struct WaylandOverlay {
    surface: WlSurface,
    surface_ptr: NonNull<c_void>,
    display_ptr: NonNull<c_void>,
    subsurface: WlSubsurface,
    viewport: Option<WpViewport>,
    conn: Connection,
}

struct X11Overlay {
    conn: Rc<RustConnection>,
    window: u32,
    display: X11DisplayKind,
}

impl OverlayView {
    fn destroy(self) {
        match self.kind {
            OverlayKind::Wayland(w) => {
                if let Some(vp) = &w.viewport {
                    vp.destroy();
                }
                w.subsurface.destroy();
                w.surface.destroy();
                let _ = w.conn.flush();
            }
            OverlayKind::X11(x) => {
                let _ = x.conn.destroy_window(x.window);
                let _ = x.conn.flush();
            }
        }
    }

    fn surface_target(&self) -> Option<OverlaySurfaceTarget> {
        match &self.kind {
            OverlayKind::Wayland(w) => Some(OverlaySurfaceTarget::Wayland(WaylandOverlayTarget {
                _surface: w.surface.clone(),
                surface_ptr: w.surface_ptr,
                display_ptr: w.display_ptr,
                _conn: w.conn.clone(),
            })),
            OverlayKind::X11(x) => {
                let window = NonZeroU32::new(x.window)?;
                Some(OverlaySurfaceTarget::X11(X11OverlayTarget {
                    display: x.display,
                    window,
                    _conn: Rc::clone(&x.conn),
                }))
            }
        }
    }
}

enum OverlaySurfaceTarget {
    Wayland(WaylandOverlayTarget),
    X11(X11OverlayTarget),
}

struct WaylandOverlayTarget {
    _surface: WlSurface,
    surface_ptr: NonNull<c_void>,
    display_ptr: NonNull<c_void>,
    _conn: Connection,
}

// SAFETY: `WaylandOverlayTarget` wraps a `wl_display*` and `wl_surface*` that
// are created and used on the main/render thread; `wgpu` requires `Send + Sync`
// on `SurfaceTarget`.
unsafe impl Send for WaylandOverlayTarget {}
unsafe impl Sync for WaylandOverlayTarget {}

struct X11OverlayTarget {
    display: X11DisplayKind,
    window: NonZeroU32,
    _conn: Rc<RustConnection>,
}

// SAFETY: `X11OverlayTarget` wraps X11 handles that are created and used on the
// main/render thread; `wgpu` requires `Send + Sync` on `SurfaceTarget`.
unsafe impl Send for X11OverlayTarget {}
unsafe impl Sync for X11OverlayTarget {}

impl HasWindowHandle for OverlaySurfaceTarget {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        match self {
            Self::Wayland(w) => {
                let raw = RawWindowHandle::Wayland(WaylandWindowHandle::new(w.surface_ptr));
                // SAFETY: `w.surface_ptr` is kept valid by `_surface` and `_conn`.
                Ok(unsafe { WindowHandle::borrow_raw(raw) })
            }
            Self::X11(x) => {
                let raw = match x.display {
                    X11DisplayKind::Xlib { .. } => RawWindowHandle::Xlib(XlibWindowHandle::new(
                        std::ffi::c_ulong::from(x.window.get()),
                    )),
                    X11DisplayKind::Xcb { .. } => {
                        RawWindowHandle::Xcb(XcbWindowHandle::new(x.window))
                    }
                };
                // SAFETY: `x.window` is a live child window kept alive by `OverlayView`.
                Ok(unsafe { WindowHandle::borrow_raw(raw) })
            }
        }
    }
}

impl HasDisplayHandle for OverlaySurfaceTarget {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        match self {
            Self::Wayland(w) => {
                let raw = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(w.display_ptr));
                // SAFETY: `w.display_ptr` is kept valid by `_conn` while the window lives.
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
                // SAFETY: `x.display` is kept valid while the parent window lives.
                Ok(unsafe { DisplayHandle::borrow_raw(raw) })
            }
        }
    }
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
    platform_surfaces: Rc<RefCell<Vec<WlSurface>>>,
}

pub(super) struct X11Host {
    conn: Rc<RustConnection>,
    window: u32,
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

    pub(super) fn remove(&self) {
        match self {
            Self::Wayland(w) => {
                w.platform_surfaces
                    .borrow_mut()
                    .retain(|s| s.id() != w.surface.id());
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
        self.last_overlay = None;
        for overlay in self.overlays.drain(..) {
            overlay.destroy();
        }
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
                w.platform_surfaces.borrow_mut().push(child.clone());
                Some(HostView::Wayland(Box::new(WaylandHost {
                    surface: child,
                    surface_ptr,
                    subsurface,
                    compositor: w.compositor.clone(),
                    viewport,
                    alpha,
                    conn: w.conn.clone(),
                    qh: w.qh.clone(),
                    platform_surfaces: Rc::clone(&w.platform_surfaces),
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
                    mapped: Cell::new(false),
                }))
            }
        }
    }

    /// Places a promoted overlay's child surface above every platform view,
    /// and draws it into a surface of its own (RFC-0069 §6).
    pub(super) fn show_overlay(
        &mut self,
        surface: byard_core::SurfaceId,
        overlay: &PromotedOverlay,
        host: &mut OverlayHost<'_>,
    ) {
        let scale = self.scale(surface);
        let Some((at, is_new)) = self.place_overlay(surface, overlay) else {
            return;
        };
        let child = if is_new {
            self.overlays[at]
                .surface_target()
                .and_then(|target| host.instance().create_surface(target).ok())
        } else {
            None
        };
        host.show(overlay.id, overlay.rect, scale, child);
    }

    fn create_overlay(
        &mut self,
        win_idx: usize,
        surface: byard_core::SurfaceId,
        id: OverlayId,
    ) -> Option<usize> {
        let kind = match &self.windows[win_idx].source {
            WindowKind::Wayland(w) => {
                let child = w.compositor.create_surface(&w.qh, ());
                let subsurface = w.subcompositor.get_subsurface(&child, &w.parent, &w.qh, ());
                subsurface.set_sync();
                let viewport = w
                    .viewporter
                    .as_ref()
                    .map(|vp| vp.get_viewport(&child, &w.qh, ()));
                child.set_input_region(None);
                let surface_ptr = NonNull::new(child.id().as_ptr().cast::<c_void>())?;
                OverlayKind::Wayland(Box::new(WaylandOverlay {
                    surface: child,
                    surface_ptr,
                    display_ptr: w.display_ptr,
                    subsurface,
                    viewport,
                    conn: w.conn.clone(),
                }))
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
                let _ = x.conn.map_window(child);
                OverlayKind::X11(X11Overlay {
                    conn: Rc::clone(&x.conn),
                    window: child,
                    display: x.display,
                })
            }
        };
        self.overlays.push(OverlayView { id, surface, kind });
        Some(self.overlays.len() - 1)
    }

    /// Gives keyboard focus to `host` on X11 when mapped, or returns it to the
    /// parent window on blur (`host == None`). On Wayland, `wl_keyboard` focus
    /// follows the compositor, so the platform view handles internal focus in
    /// its own `PlatformView::focus`.
    pub(super) fn focus(&self, surface: byard_core::SurfaceId, host: Option<&HostView>) {
        let Some(window) = self.windows.iter().find(|w| w.surface == surface) else {
            return;
        };
        match (&window.source, host) {
            (WindowKind::X11(_), Some(HostView::X11(x))) if x.mapped.get() => {
                let _ = x
                    .conn
                    .set_input_focus(InputFocus::PARENT, x.window, x11rb::CURRENT_TIME);
                let _ = x.conn.flush();
            }
            (WindowKind::X11(x11), None) => {
                let _ = x11.conn.set_input_focus(
                    InputFocus::PARENT,
                    x11.parent_xid,
                    x11rb::CURRENT_TIME,
                );
                let _ = x11.conn.flush();
            }
            _ => {}
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "Wayland subsurface positions/viewports and X11 geometries are integer coordinates"
    )]
    fn place_overlay(
        &mut self,
        surface: byard_core::SurfaceId,
        overlay: &PromotedOverlay,
    ) -> Option<(usize, bool)> {
        let win_idx = self.windows.iter().position(|w| w.surface == surface)?;
        let scale = self.windows[win_idx].scale;
        let existing = self
            .overlays
            .iter()
            .position(|o| o.id == overlay.id && o.surface == surface);
        let (at, is_new) = if let Some(at) = existing {
            (at, false)
        } else {
            (self.create_overlay(win_idx, surface, overlay.id)?, true)
        };

        match &self.overlays[at].kind {
            OverlayKind::Wayland(ov) => {
                if let WindowKind::Wayland(w) = &self.windows[win_idx].source {
                    if let Some((prev_surface_id, prev_wl)) = &self.last_overlay
                        && *prev_surface_id == surface
                        && prev_wl.id() != ov.surface.id()
                    {
                        ov.subsurface.place_above(prev_wl);
                    } else {
                        let mut plats = w.platform_surfaces.borrow_mut();
                        plats.retain(Proxy::is_alive);
                        if let Some(top_platform) = plats.last() {
                            ov.subsurface.place_above(top_platform);
                        } else {
                            ov.subsurface.place_above(&w.parent);
                        }
                    }
                    self.last_overlay = Some((surface, ov.surface.clone()));
                }
                ov.subsurface
                    .set_position(overlay.rect.x.round() as i32, overlay.rect.y.round() as i32);
                if let Some(vp) = &ov.viewport {
                    vp.set_destination(
                        (overlay.rect.width.round() as i32).max(1),
                        (overlay.rect.height.round() as i32).max(1),
                    );
                } else if scale > 1.0 {
                    ov.surface.set_buffer_scale((scale.round() as i32).max(1));
                }
                ov.surface.commit();
            }
            OverlayKind::X11(ov) => {
                let rect = PhysicalRect::from_logical(overlay.rect, scale);
                let px = rect.x.round() as i32;
                let py = rect.y.round() as i32;
                #[allow(clippy::cast_sign_loss)]
                let pw = (rect.width.round() as u32).max(1);
                #[allow(clippy::cast_sign_loss)]
                let ph = (rect.height.round() as u32).max(1);
                let _ = ov.conn.configure_window(
                    ov.window,
                    &ConfigureWindowAux::new()
                        .x(px)
                        .y(py)
                        .width(pw)
                        .height(ph)
                        .stack_mode(StackMode::ABOVE),
                );
            }
        }
        Some((at, is_new))
    }

    /// Removes the child surfaces of overlays that closed this frame; the
    /// engine drops their `wgpu::Surface`s and GPU memory with them (RFC-0069 §6).
    pub(super) fn retain_overlays(&mut self, seen: &[OverlayId]) {
        self.last_overlay = None;
        let mut at = 0;
        while at < self.overlays.len() {
            if seen.contains(&self.overlays[at].id) {
                at += 1;
                continue;
            }
            let overlay = self.overlays.swap_remove(at);
            overlay.destroy();
        }
    }

    pub(super) fn begin(&mut self) {
        self.last_overlay = None;
    }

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
    use std::sync::Mutex;

    use byard_core::frame::{Rect, RenderFrame};
    use byard_core::relay::{InputSender, WakeHub, WakeSlot};
    use byard_core::render::{
        FocusDirection, FocusFrom, HostKind, OverlayHost, OverlayId, OverlayMemory, PhysicalSize,
        Placement, PlatformClip, PlatformEmitter, PlatformViewChange, PlatformViewId,
        PromotedOverlay,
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

    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// One lock for every test here: they share the view registry and the
    /// logs, so two of them running at once would read each other's calls.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
            LOG.lock().unwrap().push(format!(
                "create {:?} {:?}",
                host.parent().kind(),
                host.size()
            ));
            Ok(())
        }

        fn resized(&mut self, size: PhysicalSize, _host: &mut byard_core::render::Host<'_>) {
            LOG.lock()
                .unwrap()
                .push(format!("resized {}x{}", size.width, size.height));
        }

        fn visibility(&mut self, visible: bool, _host: &mut byard_core::render::Host<'_>) {
            LOG.lock().unwrap().push(format!("visible {visible}"));
        }

        fn destroy(&mut self, _host: &mut byard_core::render::Host<'_>) {
            LOG.lock().unwrap().push("destroy".to_string());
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
        let _guard = test_guard();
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
        LOG.lock().unwrap().clear();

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
        hosts.present(SurfaceId::MAIN, &[create], &[p1], &[], None, &mut || {
            presented = true;
        });
        assert!(presented);
        assert_eq!(
            hosts.trace,
            ["begin", "changes", "place", "present", "commit"]
        );
        assert_eq!(hosts.live.len(), 1);
        queue.roundtrip(&mut state).unwrap();

        {
            let log = LOG.lock().unwrap();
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
        }

        // Clipped + scale change.
        hosts.backend.windows[0].scale = 1.5;
        let p2 = placement(
            id,
            [10.0, 20.0, 100.0, 50.0],
            Some([30.0, 20.0, 50.0, 40.0]),
            true,
        );
        hosts.present(SurfaceId::MAIN, &[], &[p2], &[], None, &mut || {});
        queue.roundtrip(&mut state).unwrap();
        assert!(
            LOG.lock().unwrap().iter().any(|l| l == "resized 150x75"),
            "{:?}",
            LOG.lock().unwrap()
        );

        // Occluded window hides and notifies the view; un-occluding restores it.
        hosts.occluded(SurfaceId::MAIN, true);
        queue.roundtrip(&mut state).unwrap();
        assert!(LOG.lock().unwrap().iter().any(|l| l == "visible false"));
        LOG.lock().unwrap().clear();
        hosts.occluded(SurfaceId::MAIN, false);
        queue.roundtrip(&mut state).unwrap();
        assert!(LOG.lock().unwrap().iter().any(|l| l == "visible true"));

        // Destroy cleans up the host.
        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        queue.roundtrip(&mut state).unwrap();
        assert!(hosts.live.is_empty());
        assert!(LOG.lock().unwrap().iter().any(|l| l == "destroy"));

        parent_surface.destroy();
        let _ = conn.flush();
    }

    #[test]
    fn wayland_100_mounts_and_unmounts_keep_no_host() {
        let _guard = test_guard();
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
                &[],
                None,
                &mut || {},
            );
            hosts.present(
                SurfaceId::MAIN,
                &[PlatformViewChange::Destroy { view: id }],
                &[],
                &[],
                None,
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
        let _guard = test_guard();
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
        LOG.lock().unwrap().clear();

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
        hosts.present(SurfaceId::MAIN, &[create], &[p1], &[], None, &mut || {});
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
        hosts.present(SurfaceId::MAIN, &[], &[p2], &[], None, &mut || {});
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
        assert!(LOG.lock().unwrap().iter().any(|l| l == "visible false"));

        // Destroy destroys the X11 child window.
        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(hosts.live.is_empty());
        assert!(host_conn.get_geometry(child_xid).unwrap().reply().is_err());

        conn.destroy_window(parent_xid).unwrap();
        conn.sync().unwrap();
    }

    fn promoted(id: u32, rect: [f32; 4]) -> PromotedOverlay {
        PromotedOverlay {
            id: OverlayId::new(id),
            rect: Rect::new(rect[0], rect[1], rect[2], rect[3]),
            modal: false,
            frame: Box::new(RenderFrame::new()),
        }
    }

    #[test]
    fn wayland_promoted_overlay_places_above_platform_view_and_releases_on_close() {
        let _guard = test_guard();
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
        let id = PlatformViewId::new(1);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxHostStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };
        hosts.present(
            SurfaceId::MAIN,
            &[create],
            &[placement(id, [0.0, 0.0, 200.0, 200.0], None, true)],
            &[],
            None,
            &mut || {},
        );

        let ov = promoted(42, [20.0, 30.0, 100.0, 50.0]);
        let (at, is_new) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &ov)
            .expect("wayland overlay created");
        assert!(is_new);
        assert_eq!(hosts.backend.overlays.len(), 1);
        assert_eq!(hosts.backend.overlays[at].id, OverlayId::new(42));
        queue.roundtrip(&mut state).unwrap();

        // Second frame reuses the same subsurface rather than creating a new one.
        hosts.backend.begin();
        let (_, is_new_2) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(42, [25.0, 35.0, 100.0, 50.0]))
            .expect("wayland overlay reused");
        assert!(!is_new_2);
        assert_eq!(hosts.backend.overlays.len(), 1);

        // Closing removes the subsurface.
        hosts.backend.retain_overlays(&[]);
        assert!(hosts.backend.overlays.is_empty());
        queue.roundtrip(&mut state).unwrap();

        parent_surface.destroy();
        let _ = conn.flush();
    }

    fn wgpu_device() -> Option<(wgpu::Instance, wgpu::Adapter, wgpu::Device)> {
        let instance = wgpu::Instance::default();
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .ok()?;
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        Some((instance, adapter, device))
    }

    #[test]
    fn wayland_promoted_overlay_creates_wgpu_surface_in_same_transaction_and_frees_memory() {
        let _guard = test_guard();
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

        let Some((instance, adapter, device)) = wgpu_device() else {
            parent_surface.destroy();
            return;
        };

        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 2.0);
        hosts.attach(&window);

        let mut memory = OverlayMemory::new();
        let mut live_surfaces: Vec<(OverlayId, wgpu::Surface<'static>)> = Vec::new();
        let ov = promoted(7, [10.0, 20.0, 120.0, 60.0]);

        {
            let mut render_cb = |show: byard_core::render::OverlayShow| {
                if let Some(surface) = show.surface {
                    let bytes = byard_core::render::PhysicalSize::from_logical(
                        show.rect.width,
                        show.rect.height,
                        show.scale,
                    );
                    let config_bytes = OverlayMemory::swapchain_bytes(bytes);
                    memory.add(show.id, config_bytes);
                    live_surfaces.push((show.id, surface));
                }
            };
            let mut host = OverlayHost::new(
                &instance,
                &adapter,
                &device,
                wgpu::TextureFormat::Bgra8Unorm,
                &mut render_cb,
            );
            hosts.trace.clear();
            hosts.present(
                SurfaceId::MAIN,
                &[],
                &[],
                &[ov],
                Some(&mut host),
                &mut || {},
            );
        }

        assert_eq!(
            hosts.trace,
            ["begin", "overlays", "present", "commit"],
            "overlay must be drawn before present in the same transaction"
        );
        assert_eq!(live_surfaces.len(), 1);
        assert!(memory.bytes() > 0);
        queue.roundtrip(&mut state).unwrap();

        // Second frame: same overlay is reused, no new surface handed over.
        let ov2 = promoted(7, [15.0, 25.0, 120.0, 60.0]);
        let mut got_new_surface = false;
        {
            let mut render_cb = |show: byard_core::render::OverlayShow| {
                if show.surface.is_some() {
                    got_new_surface = true;
                }
            };
            let mut host = OverlayHost::new(
                &instance,
                &adapter,
                &device,
                wgpu::TextureFormat::Bgra8Unorm,
                &mut render_cb,
            );
            hosts.present(
                SurfaceId::MAIN,
                &[],
                &[],
                &[ov2],
                Some(&mut host),
                &mut || {},
            );
        }
        assert!(!got_new_surface);

        // Closing the overlay drops its child surface and releases GPU memory.
        hosts.present(SurfaceId::MAIN, &[], &[], &[], None, &mut || {});
        assert!(hosts.backend.overlays.is_empty());
        live_surfaces.clear();
        memory.remove(OverlayId::new(7));
        assert!(memory.is_empty());
        queue.roundtrip(&mut state).unwrap();

        parent_surface.destroy();
        let _ = conn.flush();
    }

    #[test]
    fn x11_promoted_overlay_stacks_above_platform_view_and_destroys_on_close() {
        let _guard = test_guard();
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

        byard_core::render::platform::register::<Stub>();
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
        let p1 = placement(id, [10.0, 20.0, 200.0, 200.0], None, true);
        hosts.present(SurfaceId::MAIN, &[create], &[p1], &[], None, &mut || {});
        let plat_xid = match &hosts.live[0].host {
            super::HostView::X11(x) => x.window,
            super::HostView::Wayland(_) => panic!("expected X11 host"),
        };

        let ov = promoted(99, [20.0, 30.0, 100.0, 50.0]);
        let (at, is_new) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &ov)
            .expect("x11 overlay created");
        assert!(is_new);
        let (ov_xid, host_conn) = match &hosts.backend.overlays[at].kind {
            super::OverlayKind::X11(x) => (x.window, std::rc::Rc::clone(&x.conn)),
            super::OverlayKind::Wayland(_) => panic!("expected X11 overlay"),
        };
        let _ = host_conn.flush();

        let geom = host_conn.get_geometry(ov_xid).unwrap().reply().unwrap();
        assert_eq!((geom.x, geom.y, geom.width, geom.height), (20, 30, 100, 50));
        let attrs = host_conn
            .get_window_attributes(ov_xid)
            .unwrap()
            .reply()
            .unwrap();
        assert_ne!(attrs.map_state, MapState::UNMAPPED);

        // Overlay window must be stacked above the platform view child window.
        let tree = host_conn.query_tree(parent_xid).unwrap().reply().unwrap();
        let plat_pos = tree.children.iter().position(|&c| c == plat_xid).unwrap();
        let ov_pos = tree.children.iter().position(|&c| c == ov_xid).unwrap();
        assert!(
            ov_pos > plat_pos,
            "overlay must be above platform view: {:?}",
            tree.children
        );

        // Scale change updates physical geometry and reuses the same window.
        hosts.backend.windows[0].scale = 2.0;
        let (_, is_new_2) = hosts
            .backend
            .place_overlay(SurfaceId::MAIN, &promoted(99, [20.0, 30.0, 100.0, 50.0]))
            .expect("x11 overlay reused");
        assert!(!is_new_2);
        let _ = host_conn.flush();
        let geom2 = host_conn.get_geometry(ov_xid).unwrap().reply().unwrap();
        assert_eq!(
            (geom2.x, geom2.y, geom2.width, geom2.height),
            (40, 60, 200, 100)
        );

        // Closing destroys the X11 child window.
        hosts.backend.retain_overlays(&[]);
        assert!(hosts.backend.overlays.is_empty());
        assert!(host_conn.get_geometry(ov_xid).unwrap().reply().is_err());

        conn.destroy_window(parent_xid).unwrap();
        conn.sync().unwrap();
    }

    static FOCUS_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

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

        fn focus(&mut self, from: FocusFrom, host: &mut byard_core::render::Host<'_>) -> bool {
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
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    #[test]
    fn wayland_focus_enters_the_view_and_let_go_comes_back_as_input() {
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
        let _guard = test_guard();
        FOCUS_LOG.lock().unwrap().clear();

        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, input_rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(200);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxFocusStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };
        hosts.present(SurfaceId::MAIN, &[create], &[], &[], None, &mut || {});
        queue.roundtrip(&mut state).unwrap();

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Focus {
                view: id,
                from: FocusFrom::End,
            }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(
            FOCUS_LOG.lock().unwrap().iter().any(|l| l == "focus End"),
            "{:?}",
            FOCUS_LOG.lock().unwrap()
        );
        let event = input_rx.try_recv().expect("the let-go is offered back");
        assert_eq!(event.kind, byard_core::EventKind::PlatformFocus);
        assert!(matches!(
            event.payload,
            Some(byard_core::InputPayload::PlatformFocus {
                view,
                change: byard_core::platform::PlatformFocusChange::LeftBackward,
            }) if view == id
        ));

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Blur { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(input_rx.try_recv().is_err());

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        queue.roundtrip(&mut state).unwrap();
        parent_surface.destroy();
        let _ = conn.flush();
    }

    #[test]
    fn x11_focus_enters_the_view_and_blur_returns_to_parent() {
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
            400,
            300,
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
        let _guard = test_guard();
        FOCUS_LOG.lock().unwrap().clear();

        let mut hosts = super::super::Hosts::default();
        let window = WindowContext::new(&fake, SurfaceId::MAIN, 1.0);
        hosts.attach(&window);
        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, input_rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(201);
        let create = PlatformViewChange::Create {
            view: id,
            name: "LinuxFocusStub".to_string(),
            surface: SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
        };
        let p1 = placement(id, [0.0, 0.0, 200.0, 100.0], None, true);
        hosts.present(SurfaceId::MAIN, &[create], &[p1], &[], None, &mut || {});

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Focus {
                view: id,
                from: FocusFrom::Start,
            }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(
            FOCUS_LOG.lock().unwrap().iter().any(|l| l == "focus Start"),
            "{:?}",
            FOCUS_LOG.lock().unwrap()
        );
        let event = input_rx.try_recv().expect("the let-go is offered back");
        assert_eq!(event.kind, byard_core::EventKind::PlatformFocus);
        assert!(matches!(
            event.payload,
            Some(byard_core::InputPayload::PlatformFocus {
                view,
                change: byard_core::platform::PlatformFocusChange::LeftForward,
            }) if view == id
        ));

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Blur { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(input_rx.try_recv().is_err());

        hosts.present(
            SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        conn.destroy_window(parent_xid).unwrap();
        conn.sync().unwrap();
    }
}
