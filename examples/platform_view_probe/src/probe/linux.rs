//! The Linux painters of the probe (RFC-0069 §9).
//!
//! The host Byard made says which kind it is: a `wl_subsurface` is filled with
//! a `wl_shm` buffer, an X11 child window has its background pixel set and a
//! one pixel ring drawn with core X requests. Nothing else is involved, which
//! is the point of a probe.

use byard::render::{Host, HostKind, PhysicalSize, PlatformViewError};

pub(super) mod wayland;
pub(super) mod x11;

/// The painter for the host Byard made.
pub(super) enum Paint {
    /// A `wl_surface` on a Wayland subsurface.
    Wayland(Box<wayland::Paint>),
    /// An X11 child window.
    X11(Box<x11::Paint>),
}

impl Paint {
    /// Makes the painter that fits `host`'s kind, or says why none does.
    pub(super) fn new(host: &Host<'_>) -> Result<Self, PlatformViewError> {
        let kind = host.parent().kind();
        if kind == HostKind::Subsurface {
            return wayland::Paint::new(host).map(|paint| Self::Wayland(Box::new(paint)));
        }
        if kind == HostKind::ChildWindow {
            return x11::Paint::new(host).map(|paint| Self::X11(Box::new(paint)));
        }
        Err(PlatformViewError::Unsupported(
            "Linux hosts a platform view in a wl_subsurface or an X11 child window".into(),
        ))
    }

    /// Fills the host with `color` and rings it with `border`.
    pub(super) fn repaint(
        &mut self,
        size: PhysicalSize,
        color: u32,
        border: u32,
    ) -> Result<(), String> {
        match self {
            Self::Wayland(paint) => paint.repaint(size, color, border),
            Self::X11(paint) => paint.repaint(size, color, border),
        }
    }

    /// Releases what the painter made. The host window is Byard's, not ours.
    pub(super) fn release(self) {
        match self {
            Self::Wayland(paint) => paint.release(),
            Self::X11(paint) => paint.release(),
        }
    }
}
