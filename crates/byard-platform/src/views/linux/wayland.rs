//! The Wayland platform-view host (RFC-0069 §3, §9).
//!
//! Each host is a `wl_subsurface` of the window's `wl_surface`, made on the
//! same connection: the window is reached through its raw handle, as the
//! panel backend already reaches its own surface, so this works for a winit
//! window and for a layer-shell panel alike.
//!
//! # Synchronised while it moves
//!
//! A subsurface's position is double-buffered state of the **parent**, so a
//! move only reaches the screen with the commit that presents Byard's frame.
//! While a host moves it is put in synchronised mode, so its viewport and
//! buffer state apply with that same commit; once the frame is presented it
//! goes back to desynchronised, so the embedded engine can present on its
//! own while the element is still (RFC-0069 §3).
//!
//! # Fractional scale
//!
//! `wp_viewport` maps the buffer (whole pixels, the element's size times the
//! scale) onto the logical size, so a fractional scale, which
//! `wp_fractional_scale_v1` reports to the window, is exact. The scale itself
//! is the window's, carried by [`WindowContext`](byard_core::WindowContext)
//! and kept current by attaching again when it changes.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use byard_core::render::{HostKind, HostParent, Placement};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry,
    wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::alpha_modifier::v1::client::{
    wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, wp_alpha_modifier_v1::WpAlphaModifierV1,
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

#[cfg(feature = "platform-textures")]
mod dmabuf;
use super::Fallback;
use super::plan;

/// A window's surface and display, as the raw handles a view takes.
pub(super) struct Surface {
    pub(super) display: NonNull<c_void>,
    pub(super) surface: WlSurface,
}

impl HasWindowHandle for Surface {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = NonNull::new(self.surface.id().as_ptr().cast::<c_void>())
            .ok_or(HandleError::Unavailable)?;
        // SAFETY: the proxy is held by `self`, which outlives the borrowed
        // handle the caller uses inside one call.
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::Wayland(WaylandWindowHandle::new(ptr)))
        })
    }
}

impl HasDisplayHandle for Surface {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: the display is libwayland's and outlives the call; the
        // context that handed it over is only used while it lives.
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
                self.display,
            )))
        })
    }
}

/// The dispatch state of the connection this host made.
pub(super) struct State;

macro_rules! no_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for State {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {}
        }
    )*};
}

no_events!(
    WlCompositor,
    WlSubcompositor,
    WlSurface,
    WlSubsurface,
    WlRegion,
    WpViewporter,
    WpViewport,
    WpAlphaModifierV1,
    WpAlphaModifierSurfaceV1,
);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: <wl_registry::WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The Wayland connection a window's hosts are made on, and the globals they
/// need, bound once per display.
pub(super) struct Wayland {
    conn: Connection,
    queue: QueueHandle<State>,
    /// Held for its lifetime: the queue handle refers to it.
    #[allow(dead_code, reason = "held for its lifetime, not read")]
    events: EventQueue<State>,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: Option<WpViewporter>,
    alpha_modifier: Option<WpAlphaModifierV1>,
    display: NonNull<c_void>,
}

impl Wayland {
    /// The connection of `display`, with its compositor and subcompositor
    /// bound, or the reason it cannot host a view (which is the fallback,
    /// RFC-0069 §9).
    pub(super) fn new(display: NonNull<c_void>) -> Result<Self, Fallback> {
        // SAFETY: the display is libwayland's, owned by the window that made
        // the handle and alive for as long as that window is; the backend
        // does not close a foreign display.
        let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, events) =
            registry_queue_init::<State>(&conn).map_err(|_| Fallback::NoWaylandConnection)?;
        let queue = events.handle();
        let compositor = globals
            .bind(&queue, 1..=6, ())
            .map_err(|_| Fallback::NoWaylandSubcompositor)?;
        let subcompositor = globals
            .bind(&queue, 1..=1, ())
            .map_err(|_| Fallback::NoWaylandSubcompositor)?;
        let viewporter = globals.bind(&queue, 1..=1, ()).ok();
        let alpha_modifier = globals.bind(&queue, 1..=1, ()).ok();
        Ok(Self {
            conn,
            queue,
            events,
            compositor,
            subcompositor,
            viewporter,
            alpha_modifier,
            display,
        })
    }

    /// Whether this is the connection of `display`, so a second window of the
    /// same app reuses it instead of making another.
    pub(super) fn is_display(&self, display: NonNull<c_void>) -> bool {
        self.display == display
    }

    /// The `wl_surface` a raw handle names.
    pub(super) fn surface(&self, ptr: NonNull<c_void>) -> Option<WlSurface> {
        // SAFETY: the pointer is a live wl_surface of this display for the
        // call that handed it over (RFC-0069 §1), and the interface check is
        // the backend's.
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), ptr.as_ptr().cast()) }.ok()?;
        WlSurface::from_id(&self.conn, id).ok()
    }

    /// Flushes queued requests to the Wayland display.
    pub(super) fn flush(&self) {
        let _ = self.conn.flush();
    }

    /// Makes a subsurface of `parent` for a new platform view.
    pub(super) fn make_host(&self, parent: &WlSurface, scale: Rc<Cell<f64>>) -> HostView {
        let surface = self.compositor.create_surface(&self.queue, ());
        let subsurface = self
            .subcompositor
            .get_subsurface(&surface, parent, &self.queue, ());
        let viewport = self
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, &self.queue, ()));
        let alpha = self
            .alpha_modifier
            .as_ref()
            .map(|alpha_modifier| alpha_modifier.get_surface(&surface, &self.queue, ()));
        HostView {
            conn: self.conn.clone(),
            queue: self.queue.clone(),
            compositor: self.compositor.clone(),
            surface,
            subsurface,
            viewport,
            alpha,
            scale,
            last: RefCell::new(None),
            #[cfg(feature = "platform-textures")]
            presenter: None,
            synchronized: Cell::new(false),
        }
    }
}

/// The subsurface of one platform view.
pub(in crate::views) struct HostView {
    conn: Connection,
    queue: QueueHandle<State>,
    compositor: WlCompositor,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: Option<WpViewport>,
    alpha: Option<WpAlphaModifierSurfaceV1>,
    /// The window's scale, updated when the window is attached again.
    scale: Rc<Cell<f64>>,
    /// The placement last applied, to send only what changed.
    last: RefCell<Option<plan::Subsurface>>,
    /// Whether a move is waiting for the parent's commit.
    synchronized: Cell<bool>,
    #[cfg(feature = "platform-textures")]
    presenter: Option<std::sync::Arc<dmabuf::Presenter>>,
}

impl HostView {
    #[cfg(feature = "platform-textures")]
    pub(in crate::views) fn init_presenter(
        &mut self,
        texture: &byard_core::render::PlatformTexture,
    ) -> Option<byard_core::render::PlatformSubsurface> {
        self.viewport.as_ref()?;
        let presenter =
            dmabuf::Presenter::new(&self.conn, &self.surface, texture, self.alpha.is_some())?;
        self.presenter = Some(presenter.clone());
        Some(byard_core::render::PlatformSubsurface::new(presenter))
    }

    /// Puts the host where `placement` says, in synchronised mode so the move
    /// lands with the frame that presents Byard's content.
    pub(super) fn place(&self, placement: &Placement) {
        let plan = plan::subsurface(placement, self.scale.get());
        #[cfg(feature = "platform-textures")]
        let switching = self.presenter.as_ref().is_some_and(|p| {
            use byard_core::render::SubsurfaceBackend as _;
            p.is_active()
                != (placement.presentation == byard_core::render::PlatformPresentation::Subsurface)
        });
        #[cfg(not(feature = "platform-textures"))]
        let switching = false;
        if !switching && self.last.borrow().as_ref() == Some(&plan) {
            return;
        }
        // The position is parent state anyway; sync also holds the viewport
        // and buffer changes until that same commit.
        self.subsurface.set_sync();
        self.synchronized.set(true);
        self.subsurface
            .set_position(plan.position.0, plan.position.1);
        if let Some(viewport) = &self.viewport {
            match plan.source {
                Some((x, y, width, height)) => viewport.set_source(
                    f64::from(x),
                    f64::from(y),
                    f64::from(width),
                    f64::from(height),
                ),
                // The protocol's "unset": all four -1.
                None => viewport.set_source(-1.0, -1.0, -1.0, -1.0),
            }
            viewport.set_destination(plan.destination.0, plan.destination.1);
        }
        #[cfg(feature = "platform-textures")]
        let accept_input = plan.shown && self.presenter.is_none();
        #[cfg(not(feature = "platform-textures"))]
        let accept_input = plan.shown;
        if accept_input {
            self.surface.set_input_region(None);
        } else {
            let region = self.compositor.create_region(&self.queue, ());
            self.surface.set_input_region(Some(&region));
            region.destroy();
        }
        if let Some(alpha) = &self.alpha {
            alpha.set_multiplier(plan.alpha_multiplier);
        }
        if self.surface.version() >= 3 {
            #[cfg(feature = "platform-textures")]
            let buffer_scale = if self.presenter.is_some() {
                // With wp_viewport active, keep buffer_scale at 1 so physical
                // wp_viewport source rects do not have to divide evenly by an
                // integer buffer scale.
                1
            } else {
                plan.buffer_scale
            };
            #[cfg(not(feature = "platform-textures"))]
            let buffer_scale = plan.buffer_scale;
            self.surface.set_buffer_scale(buffer_scale);
        }
        #[cfg(feature = "platform-textures")]
        if let Some(presenter) = &self.presenter {
            presenter.switch(placement.presentation);
        }
        self.surface.commit();
        *self.last.borrow_mut() = Some(plan);
    }

    /// The parent frame is presented: the move is on screen, so the embedded
    /// engine may present on its own again.
    pub(super) fn after_present(&self) {
        if self.synchronized.replace(false) {
            self.subsurface.set_desync();
            let _ = self.conn.flush();
        }
    }

    pub(super) fn parent(&self) -> HostParent {
        let ptr = self.surface.id().as_ptr().cast::<c_void>();
        HostParent::new(
            NonNull::new(ptr).unwrap_or(NonNull::dangling()),
            HostKind::Subsurface,
        )
    }

    pub(super) fn remove(&self) {
        #[cfg(feature = "platform-textures")]
        if let Some(presenter) = &self.presenter {
            presenter.stop();
        }
        if let Some(alpha) = &self.alpha {
            alpha.destroy();
        }
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.subsurface.destroy();
        self.surface.destroy();
        let _ = self.conn.flush();
    }
}

impl HostView {
    /// The host's surface, which a promoted overlay is stacked above.
    pub(super) fn surface(&self) -> &WlSurface {
        &self.surface
    }
}

/// The window surface and logical origin of a live Wayland promoted overlay
/// subsurface, so the Wayland shell backend routes input over it back to its
/// window in window coordinates (RFC-0069 §6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayRoute {
    pub(crate) surface: byard_core::SurfaceId,
    pub(crate) origin: (f32, f32),
}

struct RegisteredOverlay {
    wl: ObjectId,
    route: OverlayRoute,
}

thread_local! {
    static OVERLAY_ROUTES: RefCell<Vec<RegisteredOverlay>> = const { RefCell::new(Vec::new()) };
}

fn register_overlay(wl: ObjectId, route: OverlayRoute) {
    OVERLAY_ROUTES.with(|routes| {
        let mut routes = routes.borrow_mut();
        if let Some(entry) = routes.iter_mut().find(|entry| entry.wl == wl) {
            entry.route = route;
        } else {
            routes.push(RegisteredOverlay { wl, route });
        }
    });
}

fn unregister_overlay(wl: &ObjectId) {
    OVERLAY_ROUTES.with(|routes| {
        routes.borrow_mut().retain(|entry| &entry.wl != wl);
    });
}

/// The owning window surface and logical origin of `wl`, if `wl` is a live
/// Wayland promoted overlay subsurface.
pub(crate) fn overlay_route(wl: &WlSurface) -> Option<OverlayRoute> {
    OVERLAY_ROUTES.with(|routes| {
        let routes = routes.borrow();
        if routes.is_empty() {
            return None;
        }
        let id = wl.id();
        routes
            .iter()
            .find(|entry| entry.wl == id)
            .map(|entry| entry.route)
    })
}

/// Whether `wl` is still a live Wayland promoted overlay subsurface.
pub(crate) fn is_live_overlay(wl: &ObjectId) -> bool {
    OVERLAY_ROUTES.with(|routes| {
        let routes = routes.borrow();
        !routes.is_empty() && routes.iter().any(|entry| &entry.wl == wl)
    })
}

impl Wayland {
    /// Makes the child surface of a promoted overlay (RFC-0069 §6): a
    /// subsurface of `parent` in synchronised mode, so its moves land with the
    /// parent's commit that presents the frame under it.
    pub(super) fn make_overlay(&self, parent: &Surface, owner: byard_core::SurfaceId) -> Overlay {
        let surface = self.compositor.create_surface(&self.queue, ());
        let subsurface =
            self.subcompositor
                .get_subsurface(&surface, &parent.surface, &self.queue, ());
        subsurface.set_sync();
        let viewport = self
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, &self.queue, ()));
        surface.set_input_region(None);
        Overlay {
            conn: self.conn.clone(),
            owner,
            target: Surface {
                display: parent.display,
                surface,
            },
            subsurface,
            viewport,
        }
    }
}

/// The subsurface of one promoted overlay, which the engine draws the
/// overlay into through a wgpu surface of its own (RFC-0069 §6).
pub(super) struct Overlay {
    conn: Connection,
    owner: byard_core::SurfaceId,
    target: Surface,
    subsurface: WlSubsurface,
    viewport: Option<WpViewport>,
}

impl Overlay {
    /// Puts the overlay on its rect, above `below`: the overlay placed before
    /// it this frame, the top platform view, or the window itself.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "a logical position and size are far inside i32 and exact in f32"
    )]
    pub(super) fn place(&self, rect: byard_core::frame::Rect, scale: f64, below: &WlSurface) {
        let (x, y) = (rect.x.round() as i32, rect.y.round() as i32);
        self.subsurface.place_above(below);
        self.subsurface.set_position(x, y);
        register_overlay(
            self.target.surface.id(),
            OverlayRoute {
                surface: self.owner,
                origin: (x as f32, y as f32),
            },
        );
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(
                (rect.width.round() as i32).max(1),
                (rect.height.round() as i32).max(1),
            );
        } else if scale > 1.0 && self.target.surface.version() >= 3 {
            self.target
                .surface
                .set_buffer_scale((scale.round() as i32).max(1));
        }
        self.target.surface.commit();
    }

    /// The overlay's surface.
    pub(super) fn surface(&self) -> &WlSurface {
        &self.target.surface
    }

    /// The surface wgpu makes the overlay's swapchain for.
    pub(super) fn target(&self) -> Surface {
        Surface {
            display: self.target.display,
            surface: self.target.surface.clone(),
        }
    }

    pub(super) fn remove(&self) {
        unregister_overlay(&self.target.surface.id());
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.subsurface.destroy();
        self.target.surface.destroy();
        let _ = self.conn.flush();
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unregister_overlay(&self.target.surface.id());
    }
}

#[cfg(test)]
impl Wayland {
    /// A parent surface to hang test hosts off.
    pub(super) fn test_surface(&self) -> WlSurface {
        self.compositor.create_surface(&self.queue, ())
    }

    /// Sends everything and dispatches what came back, so a protocol error the
    /// compositor raised would fail the test.
    pub(super) fn roundtrip(&mut self) {
        let mut state = State;
        self.events
            .roundtrip(&mut state)
            .expect("the compositor accepts the requests");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::frame::Rect;
    use byard_core::render::PlatformViewId;

    /// The real thing: a headless compositor (run the tests under
    /// `WAYLAND_DISPLAY=...` for this to do anything) has the globals, and the
    /// surface, subsurface, viewport, placement and destruction are all
    /// accepted by it. Without a display it does nothing, since no test can
    /// invent a Wayland server.
    #[test]
    fn a_subsurface_host_is_made_placed_and_removed_on_a_real_compositor() {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        let conn = Connection::connect_to_env().expect("a Wayland connection");
        let display = NonNull::new(conn.backend().display_ptr().cast::<c_void>())
            .expect("libwayland's display");
        let mut wayland = Wayland::new(display).expect("a compositor with a subcompositor");
        let parent = wayland.test_surface();
        let host = wayland.make_host(&parent, Rc::new(Cell::new(2.0)));
        assert_eq!(host.parent().kind(), HostKind::Subsurface);
        let mut placement =
            Placement::new(PlatformViewId::new(1), Rect::new(10.0, 20.0, 100.0, 50.0));
        host.place(&placement);
        host.after_present();
        wayland.roundtrip();
        // A move and a resize, then a clip: each is a synchronised move whose
        // viewport state is applied with the parent's commit.
        placement.rect = Rect::new(40.0, 100.0, 250.0, 80.0);
        host.place(&placement);
        host.after_present();
        wayland.roundtrip();
        placement.clip = Some(byard_core::render::PlatformClip::rectangular(Rect::new(
            0.0, 110.0, 100.0, 20.0,
        )));
        host.place(&placement);
        host.after_present();
        wayland.roundtrip();
        // A still placement sends nothing.
        host.place(&placement);
        host.after_present();
        wayland.roundtrip();
        // Opacity and hiding update the alpha multiplier and input region.
        placement.opacity = 0.5;
        host.place(&placement);
        host.after_present();
        wayland.roundtrip();
        placement.visible = false;
        host.place(&placement);
        host.after_present();
        wayland.roundtrip();
        host.remove();
        wayland.roundtrip();
    }
}
