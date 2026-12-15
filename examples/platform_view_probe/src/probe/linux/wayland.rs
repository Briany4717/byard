//! The Wayland painter: a `wl_shm` buffer on the host's `wl_surface`.
//!
//! The host made the surface as a `wl_subsurface` and keeps its position,
//! crop, scale and opacity; this side only fills it. A buffer of the host's
//! physical size is mapped to the element's logical rectangle by the host's
//! `wp_viewport`, so a fractional scale needs nothing from here.

use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::ptr::NonNull;

use byard::raw_window_handle::RawDisplayHandle;
use byard::render::{Host, PhysicalSize, PlatformViewError};
use rustix::fs::{MemfdFlags, memfd_create};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// The dispatch state of the connection this painter made.
struct State;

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
    wl_buffer::WlBuffer,
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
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

/// One Wayland surface the probe fills.
pub(in crate::probe) struct Paint {
    conn: Connection,
    /// Held for its lifetime: the queue handle refers to it.
    #[allow(dead_code, reason = "held for its lifetime, not read")]
    events: EventQueue<State>,
    queue: QueueHandle<State>,
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
    buffer: Option<wl_buffer::WlBuffer>,
}

impl Paint {
    /// Connects to the window's display and takes the host's surface.
    pub(super) fn new(host: &Host<'_>) -> Result<Self, PlatformViewError> {
        let display = match host.window().display_handle() {
            Ok(handle) => match handle.as_raw() {
                RawDisplayHandle::Wayland(display) => display.display,
                _ => {
                    return Err(PlatformViewError::Unsupported(
                        "the window is not a Wayland surface".into(),
                    ));
                }
            },
            Err(_) => {
                return Err(PlatformViewError::Unsupported(
                    "the window has no Wayland display".into(),
                ));
            }
        };
        Self::connect(display, host.parent().as_ptr())
    }

    fn connect(
        display: NonNull<c_void>,
        surface: NonNull<c_void>,
    ) -> Result<Self, PlatformViewError> {
        // SAFETY: the display is libwayland's, owned by the window that made
        // the handle and alive for as long as that window is; the backend does
        // not close a foreign display.
        let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, events) = registry_queue_init::<State>(&conn).map_err(|e| {
            PlatformViewError::Failed(format!("the Wayland registry could not be read: {e}"))
        })?;
        let queue = events.handle();
        let shm = globals.bind(&queue, 1..=1, ()).map_err(|e| {
            PlatformViewError::Failed(format!("the compositor has no `wl_shm`: {e}"))
        })?;
        // SAFETY: the pointer is the `wl_surface` the host handed over for this
        // call, on the display this connection is open on.
        let id = unsafe {
            ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.as_ptr().cast())
        }
        .map_err(|_| {
            PlatformViewError::Failed("the host surface is not a live wl_surface".into())
        })?;
        let surface = wl_surface::WlSurface::from_id(&conn, id).map_err(|_| {
            PlatformViewError::Failed("the host surface is not a live wl_surface".into())
        })?;
        Ok(Self {
            conn,
            events,
            queue,
            shm,
            surface,
            buffer: None,
        })
    }

    /// Fills the surface with a new buffer of `size`, snapped to whole pixels.
    pub(super) fn repaint(
        &mut self,
        size: PhysicalSize,
        color: u32,
        border: u32,
    ) -> Result<(), String> {
        let width = i32::try_from(size.width).map_err(|_| "the view is too wide")?;
        let height = i32::try_from(size.height).map_err(|_| "the view is too tall")?;
        let stride = width.checked_mul(4).ok_or("the view is too wide")?;
        let len = stride
            .checked_mul(height)
            .ok_or("the view is too large for a shared-memory pool")?;
        let pixels = pixels(size, color, border);
        let mut file = File::from(
            memfd_create("byard-platform-view-probe", MemfdFlags::CLOEXEC)
                .map_err(|e| format!("no anonymous shared memory: {e}"))?,
        );
        file.write_all(&pixels)
            .map_err(|e| format!("the buffer could not be written: {e}"))?;
        let pool = self.shm.create_pool(file.as_fd(), len, &self.queue, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Xrgb8888,
            &self.queue,
            (),
        );
        // The pool's file is mapped by the compositor when the pool is made, so
        // neither the pool nor our copy of the file is needed past this point.
        pool.destroy();
        if let Some(old) = self.buffer.replace(buffer) {
            old.destroy();
        }
        let buffer = self.buffer.as_ref().ok_or("the buffer was not made")?;
        self.surface.attach(Some(buffer), 0, 0);
        self.surface.damage(0, 0, width, height);
        self.surface.commit();
        self.conn.flush().map_err(|e| e.to_string())
    }

    /// Destroys the buffer. The host owns the surface and destroys it itself.
    pub(super) fn release(mut self) {
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        let _ = self.conn.flush();
    }
}

/// The little-endian `Xrgb8888` bytes of a solid fill with a one pixel ring.
///
/// The ring is inside the rectangle, so the buffer's first and last rows and
/// columns are `border`; every other byte is `color`.
fn pixels(size: PhysicalSize, color: u32, border: u32) -> Vec<u8> {
    let width = size.width as usize;
    let height = size.height as usize;
    let mut out = Vec::with_capacity(width.saturating_mul(height).saturating_mul(4));
    for y in 0..height {
        for x in 0..width {
            let hex = if x == 0 || y == 0 || x + 1 == width || y + 1 == height {
                border
            } else {
                color
            };
            out.extend_from_slice(&xrgb(hex));
        }
    }
    out
}

/// One colour as the four bytes `Xrgb8888` writes on little-endian Wayland.
#[allow(
    clippy::cast_possible_truncation,
    reason = "each channel is masked to eight bits before the cast"
)]
fn xrgb(hex: u32) -> [u8; 4] {
    [
        (hex & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        ((hex >> 16) & 0xFF) as u8,
        0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(bytes: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let at = (y * width + x) * 4;
        bytes[at..at + 4].try_into().expect("four bytes a pixel")
    }

    #[test]
    fn the_ring_is_one_pixel_wide_and_the_rest_is_the_fill() {
        let bytes = pixels(PhysicalSize::new(5, 4), 0x002F_6BFF, 0x00FF_D166);
        assert_eq!(bytes.len(), 5 * 4 * 4);
        assert_eq!(pixel(&bytes, 5, 0, 0), xrgb(0x00FF_D166));
        assert_eq!(pixel(&bytes, 5, 4, 0), xrgb(0x00FF_D166));
        assert_eq!(pixel(&bytes, 5, 0, 3), xrgb(0x00FF_D166));
        assert_eq!(pixel(&bytes, 5, 4, 3), xrgb(0x00FF_D166));
        assert_eq!(pixel(&bytes, 5, 2, 0), xrgb(0x00FF_D166));
        assert_eq!(pixel(&bytes, 5, 2, 1), xrgb(0x002F_6BFF));
        assert_eq!(pixel(&bytes, 5, 2, 2), xrgb(0x002F_6BFF));
        assert_eq!(pixel(&bytes, 5, 1, 3), xrgb(0x00FF_D166));
    }

    /// The real thing, when the test has a compositor: the buffer, pool and
    /// attach are accepted. It creates an unmapped surface, so nothing appears.
    #[test]
    fn a_real_compositor_accepts_the_buffer() {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        let conn = match Connection::connect_to_env() {
            Ok(conn) => conn,
            Err(e) => panic!("a Wayland connection: {e}"),
        };
        let display = NonNull::new(conn.backend().display_ptr().cast::<c_void>())
            .expect("libwayland's display");
        let (globals, mut events) = registry_queue_init::<State>(&conn).expect("a registry");
        let queue = events.handle();
        let compositor: wl_compositor::WlCompositor =
            globals.bind(&queue, 1..=6, ()).expect("the compositor");
        let surface = compositor.create_surface(&queue, ());
        let ptr = NonNull::new(surface.id().as_ptr().cast::<c_void>()).expect("a surface pointer");
        let mut paint = Paint::connect(display, ptr).expect("a wl_shm painter");
        paint
            .repaint(PhysicalSize::new(64, 40), 0x002F_6BFF, 0x00FF_D166)
            .expect("the compositor takes the buffer");
        let mut state = State;
        events
            .roundtrip(&mut state)
            .expect("the compositor accepts the requests");
        paint.release();
    }
}
