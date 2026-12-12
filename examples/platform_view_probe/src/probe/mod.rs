//! The `Probe` platform view.

use byard::render::{Host, PhysicalSize, PlatformView, PlatformViewError};

#[cfg(target_os = "linux")]
mod linux;

/// Paints the OS surface Byard gives it: a solid fill, a one physical pixel
/// inner border, and no content of its own.
///
/// It is deliberately the smallest a platform view can be, so that what the
/// picture shows is Byard's placement and the host's buffers, not this code.
/// On macOS and Windows the view compiles and does nothing: the host there is
/// a layer or a child window the app would attach a real engine to.
#[byard::platform_view(name = "Probe")]
#[derive(Default)]
pub(crate) struct Probe {
    /// The fill of the whole OS surface.
    #[prop]
    color: u32,
    /// The colour of its one pixel inner ring.
    #[prop]
    border: u32,
    /// The Wayland or X11 painter, made once per host.
    #[cfg(target_os = "linux")]
    paint: Option<linux::Paint>,
}

impl Probe {
    /// Redraws at the host's current physical size, if there is one.
    fn repaint(&mut self, host: &Host<'_>) {
        #[cfg(target_os = "linux")]
        {
            let size = host.size();
            if size.width == 0 || size.height == 0 {
                return;
            }
            let Some(paint) = self.paint.as_mut() else {
                return;
            };
            if let Err(message) = paint.repaint(size, self.color, self.border) {
                eprintln!("platform-view-probe: {message}");
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            // The documented no-op: a real app attaches its engine here.
            let _ = (host, self.color, self.border);
        }
    }
}

impl PlatformView for Probe {
    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        #[cfg(target_os = "linux")]
        {
            self.paint = Some(linux::Paint::new(host)?);
        }
        self.repaint(host);
        Ok(())
    }

    fn resized(&mut self, _size: PhysicalSize, host: &mut Host<'_>) {
        self.repaint(host);
    }

    fn prop_changed(&mut self, _name: &str, host: &mut Host<'_>) {
        self.repaint(host);
    }

    fn destroy(&mut self, _host: &mut Host<'_>) {
        #[cfg(target_os = "linux")]
        if let Some(paint) = self.paint.take() {
            paint.release();
        }
    }
}
