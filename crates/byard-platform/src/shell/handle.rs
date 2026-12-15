//! A `wl_surface` as the raw handles wgpu makes a surface from (RFC-0068 §8).
//!
//! wgpu takes anything that has a window handle and a display handle. winit's
//! window has them; a Wayland surface made with smithay-client-toolkit does
//! not, so this is the one type that says what they are: the `wl_display` of
//! the connection and the `wl_surface` proxy, both as the C pointers
//! libwayland-client holds, which is what Mesa's Wayland support takes.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::NonNull;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, Proxy};

/// What wgpu needs to draw into a `wl_surface`.
pub(crate) struct WaylandTarget {
    display: NonNull<c_void>,
    surface: NonNull<c_void>,
    // Holding the proxy and the connection keeps both pointers valid for as
    // long as this value lives, which is as long as the wgpu surface does.
    _surface: WlSurface,
    _connection: Connection,
}

impl WaylandTarget {
    /// The target for `surface` on `connection`; `None` if either has no
    /// libwayland object (a connection that is not libwayland's, or a proxy
    /// that is already dead).
    pub(crate) fn new(connection: &Connection, surface: &WlSurface) -> Option<Self> {
        let display = NonNull::new(connection.backend().display_ptr().cast::<c_void>())?;
        let proxy = NonNull::new(surface.id().as_ptr().cast::<c_void>())?;
        Some(Self {
            display,
            surface: proxy,
            _surface: surface.clone(),
            _connection: connection.clone(),
        })
    }
}

// SAFETY: the pointers name libwayland objects, which the connection keeps
// alive and whose use is serialised by libwayland's own display lock; the
// proxy and connection that own them are `Send` and `Sync`.
unsafe impl Send for WaylandTarget {}
// SAFETY: as above.
unsafe impl Sync for WaylandTarget {}

impl HasDisplayHandle for WaylandTarget {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(self.display));
        // SAFETY: the display outlives `self`, which holds the connection.
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

impl HasWindowHandle for WaylandTarget {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Wayland(WaylandWindowHandle::new(self.surface));
        // SAFETY: the surface proxy outlives `self`, which holds it.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

#[cfg(test)]
pub(crate) fn foreign_wl_surface(conn: &Connection, foreign: &WlSurface) -> Option<WlSurface> {
    let ptr = NonNull::new(foreign.id().as_ptr().cast::<c_void>())?;
    // SAFETY: `foreign` is a live `wl_surface` on the same C `wl_display`.
    let id = unsafe {
        smithay_client_toolkit::reexports::client::backend::ObjectId::from_ptr(
            WlSurface::interface(),
            ptr.as_ptr().cast(),
        )
    }
    .ok()?;
    WlSurface::from_id(conn, id).ok()
}

#[cfg(test)]
mod tests {
    use byard_core::SurfaceId;
    use byard_core::window::{WindowContext, WindowEntry, WindowView, WindowViews, Windows};
    use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
    use smithay_client_toolkit::reexports::client::globals::{
        GlobalListContents, registry_queue_init,
    };
    use smithay_client_toolkit::reexports::client::protocol::{
        wl_compositor, wl_registry, wl_surface,
    };
    use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle};

    use super::WaylandTarget;

    struct State;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _state: &mut Self,
            _proxy: &wl_registry::WlRegistry,
            _event: wl_registry::Event,
            _data: &GlobalListContents,
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<wl_compositor::WlCompositor, ()> for State {
        fn event(
            _state: &mut Self,
            _proxy: &wl_compositor::WlCompositor,
            _event: wl_compositor::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<wl_surface::WlSurface, ()> for State {
        fn event(
            _state: &mut Self,
            _proxy: &wl_surface::WlSurface,
            _event: wl_surface::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    struct RecordingView {
        attached: bool,
        destroyed: bool,
        expected_surface: NonNull<std::ffi::c_void>,
        expected_display: NonNull<std::ffi::c_void>,
    }

    impl WindowView for RecordingView {
        fn window_attached(&mut self, window: &WindowContext<'_>) {
            assert!(matches!(
                window.window_handle().map(|h| h.as_raw()),
                Ok(RawWindowHandle::Wayland(h)) if h.surface == self.expected_surface
            ));
            assert!(matches!(
                window.display_handle().map(|h| h.as_raw()),
                Ok(RawDisplayHandle::Wayland(h)) if h.display == self.expected_display
            ));
            self.attached = true;
        }

        fn window_destroyed(&mut self, window: &WindowContext<'_>) {
            assert!(matches!(
                window.window_handle().map(|h| h.as_raw()),
                Ok(RawWindowHandle::Wayland(h)) if h.surface == self.expected_surface
            ));
            self.destroyed = true;
        }
    }

    use std::ptr::NonNull;

    #[test]
    fn real_wayland_surface_exposes_handles_through_window_context_and_views() {
        let Ok(conn) = Connection::connect_to_env() else {
            return;
        };
        let Ok((globals, queue)) = registry_queue_init::<State>(&conn) else {
            return;
        };
        let qh = queue.handle();
        let Ok(compositor) = globals.bind::<wl_compositor::WlCompositor, _, _>(&qh, 1..=6, ())
        else {
            return;
        };
        // A bare wl_surface with no role and no buffer is never mapped on screen.
        let surface = compositor.create_surface(&qh, ());
        let target = WaylandTarget::new(&conn, &surface).expect("libwayland pointers");

        let expected_surface = NonNull::new(surface.id().as_ptr().cast()).unwrap();
        let expected_display = NonNull::new(conn.backend().display_ptr().cast()).unwrap();

        let windows = Windows::new(vec![WindowEntry::new(
            "panel",
            SurfaceId::new(1),
            1.5,
            &target,
        )]);
        let ctx = windows.get("panel").expect("panel entry");
        assert_eq!(ctx.surface(), SurfaceId::new(1));
        assert!((ctx.scale_factor() - 1.5).abs() < f64::EPSILON);
        assert!(matches!(
            ctx.window_handle().map(|h| h.as_raw()),
            Ok(RawWindowHandle::Wayland(h)) if h.surface == expected_surface
        ));
        assert!(matches!(
            ctx.display_handle().map(|h| h.as_raw()),
            Ok(RawDisplayHandle::Wayland(h)) if h.display == expected_display
        ));

        let mut views = WindowViews::new();
        views.add(RecordingView {
            attached: false,
            destroyed: false,
            expected_surface,
            expected_display,
        });
        views.attached(&ctx);
        views.destroyed(&ctx);

        surface.destroy();
    }
}
