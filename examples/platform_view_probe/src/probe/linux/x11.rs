//! The X11 painter: the background pixel of the host's child window, and a one
//! pixel ring drawn with core X requests (RFC-0069 §9).
//!
//! The host made an outer clipping window and an inner window the whole size of
//! the element; `parent()` is the inner one. Its background is a pixel this side
//! allocates, and the ring is one `XDrawRectangle` just inside the edge.

use std::ffi::c_void;
use std::ptr::NonNull;

use byard::raw_window_handle::RawDisplayHandle;
use byard::render::{Host, PhysicalSize, PlatformViewError};
use x11_dl::xlib::{
    CapButt, Display, DoBlue, DoGreen, DoRed, GC, JoinMiter, LineSolid, Window, XColor, Xlib,
};

/// One X11 child window the probe fills.
pub(in crate::probe) struct Paint {
    xlib: Xlib,
    display: *mut Display,
    window: Window,
    gc: GC,
    colormap: x11_dl::xlib::Colormap,
}

impl Paint {
    /// Loads Xlib and takes the host's window and the window's display.
    pub(super) fn new(host: &Host<'_>) -> Result<Self, PlatformViewError> {
        let (display, screen) = match host.window().display_handle() {
            Ok(handle) => match handle.as_raw() {
                RawDisplayHandle::Xlib(handle) => match handle.display {
                    Some(display) => (display, handle.screen),
                    None => {
                        return Err(PlatformViewError::Unsupported(
                            "the window has no Xlib display".into(),
                        ));
                    }
                },
                _ => {
                    return Err(PlatformViewError::Unsupported(
                        "the window is not an X11 window".into(),
                    ));
                }
            },
            Err(_) => {
                return Err(PlatformViewError::Unsupported(
                    "the window has no X11 display".into(),
                ));
            }
        };
        let window = Window::try_from(host.parent().as_ptr().as_ptr().addr())
            .map_err(|_| PlatformViewError::Failed("the host window is not an X11 id".into()))?;
        let xlib = Xlib::open()
            .map_err(|e| PlatformViewError::Unsupported(format!("Xlib is not available: {e}")))?;
        Self::connect(xlib, display, screen, window)
    }

    fn connect(
        xlib: Xlib,
        display: NonNull<c_void>,
        screen: i32,
        window: Window,
    ) -> Result<Self, PlatformViewError> {
        let display = display.as_ptr().cast::<Display>();
        // SAFETY: the display belongs to the window this host came from, and is
        // alive for as long as that window is; the colormap and graphics
        // context are ordinary server objects made on it.
        let (colormap, gc) = unsafe {
            let colormap = (xlib.XDefaultColormap)(display, screen);
            let gc = (xlib.XCreateGC)(display, window, 0, std::ptr::null_mut());
            (colormap, gc)
        };
        if gc.is_null() {
            return Err(PlatformViewError::Failed(
                "Xlib could not make a graphics context".into(),
            ));
        }
        Ok(Self {
            xlib,
            display,
            window,
            gc,
            colormap,
        })
    }

    /// Sets the window's background and draws the ring at `size`.
    pub(super) fn repaint(
        &self,
        size: PhysicalSize,
        color: u32,
        border: u32,
    ) -> Result<(), String> {
        let (width, height) = (size.width, size.height);
        if width == 0 || height == 0 {
            return Ok(());
        }
        let background = self.pixel(color)?;
        let foreground = self.pixel(border)?;
        // SAFETY: the display is alive for the painter's life, the window and
        // graphics context were made on it, and these are the ordinary drawing
        // requests for them.
        unsafe {
            let xlib = &self.xlib;
            let display = self.display;
            (xlib.XSetWindowBackground)(display, self.window, background);
            (xlib.XClearWindow)(display, self.window);
            (xlib.XSetForeground)(display, self.gc, foreground);
            (xlib.XSetLineAttributes)(display, self.gc, 1, LineSolid, CapButt, JoinMiter);
            (xlib.XDrawRectangle)(
                display,
                self.window,
                self.gc,
                0,
                0,
                width.saturating_sub(1),
                height.saturating_sub(1),
            );
            (xlib.XFlush)(display);
        }
        Ok(())
    }

    /// The server's pixel for `hex` on the window's colormap.
    fn pixel(&self, hex: u32) -> Result<u64, String> {
        let mut color = XColor {
            pixel: 0,
            red: channel(hex, 16),
            green: channel(hex, 8),
            blue: channel(hex, 0),
            flags: DoRed | DoGreen | DoBlue,
            pad: 0,
        };
        // SAFETY: the display and its default colormap are alive, and X fills
        // the colour's pixel field when it succeeds.
        let ok = unsafe { (self.xlib.XAllocColor)(self.display, self.colormap, &raw mut color) };
        if ok == 0 {
            return Err(format!("the server has no colour for 0x{hex:06X}"));
        }
        Ok(color.pixel)
    }

    /// Frees the graphics context. The host owns and destroys the window.
    pub(super) fn release(self) {
        // SAFETY: the graphics context was made on this display and is freed
        // once; the display outlives the painter.
        unsafe {
            (self.xlib.XFreeGC)(self.display, self.gc);
            (self.xlib.XFlush)(self.display);
        }
    }
}

/// One eight-bit channel as Xlib's sixteen-bit colour component.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the channel is masked to eight bits before the cast"
)]
fn channel(hex: u32, shift: u32) -> u16 {
    ((hex >> shift) & 0xFF) as u16 * 0x0101
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real thing, when the test has an X server: a window of its own,
    /// unmapped, takes the background and the ring without an error. The
    /// colour allocation is checked as well, since that is what makes the
    /// background a server pixel rather than a guessed value.
    #[test]
    fn a_real_server_takes_the_colours_on_an_unmapped_window() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let Ok(xlib) = Xlib::open() else {
            return;
        };
        // SAFETY: the display is opened and closed by this test, and the window
        // is made, drawn on and destroyed on that one display. It is never
        // mapped, so nothing appears on the screen.
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                return;
            }
            let screen = (xlib.XDefaultScreen)(display);
            let root = (xlib.XDefaultRootWindow)(display);
            let window = (xlib.XCreateSimpleWindow)(display, root, 0, 0, 64, 40, 0, 0, 0);
            if window == 0 {
                (xlib.XCloseDisplay)(display);
                return;
            }
            let Some(display_ptr) = NonNull::new(display.cast::<c_void>()) else {
                (xlib.XCloseDisplay)(display);
                return;
            };
            let Ok(paint) = Paint::connect(
                Xlib::open().expect("the cached Xlib"),
                display_ptr,
                screen,
                window,
            ) else {
                (xlib.XDestroyWindow)(display, window);
                (xlib.XCloseDisplay)(display);
                return;
            };
            paint
                .repaint(PhysicalSize::new(64, 40), 0x0010_4080, 0x00F0_D060)
                .expect("the server takes the drawing requests");
            let background = paint.pixel(0x0010_4080).expect("a background pixel");
            assert_eq!(
                background,
                paint.pixel(0x0010_4080).expect("the same pixel again")
            );
            assert_ne!(
                background,
                paint.pixel(0x00F0_D060).expect("the border pixel")
            );
            // A round trip so a request the server refused would have happened.
            (xlib.XSync)(display, 0);
            paint.release();
            (xlib.XDestroyWindow)(display, window);
            (xlib.XCloseDisplay)(display);
        }
    }
}
