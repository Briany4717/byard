//! What stands in for the Wayland shell backend where there is none: a
//! platform other than Linux, where the backend is not built at all (on Linux
//! it always is, and is chosen at run time from `WAYLAND_DISPLAY`)
//! (RFC-0068 §3).
//!
//! A program with a `Panel` stops at startup, with `PanelsUnsupported` and the
//! name of what is missing. Panels never fall back to windows: a bar that
//! opens as an ordinary window is broken in a confusing way.

use byard_core::{ByardError, PlatformHost};

/// The same type as the real shell host, which cannot run here.
pub struct ShellHost {
    _private: (),
}

impl ShellHost {
    /// A host that cannot be run: see [`run`](Self::run).
    pub fn new(_title: impl Into<String>, _app_id: impl Into<String>) -> Self {
        Self { _private: () }
    }

    /// The size the first window opens at, as on Linux; nothing here.
    #[must_use]
    pub fn with_size(self, _width: u32, _height: u32) -> Self {
        self
    }

    /// Marks the program as one of windows only, as on Linux; nothing here.
    #[must_use]
    pub fn windows_only(self) -> Self {
        self
    }

    /// Uses an already-open Wayland connection, as on Linux; nothing here.
    #[must_use]
    #[allow(
        clippy::needless_pass_by_value,
        reason = "matches the Linux ShellHost builder"
    )]
    pub fn with_connection(self, _connection: crate::WaylandConnection) -> Self {
        self
    }

    /// Tells a view about every surface, as on Linux; nothing here.
    #[must_use]
    pub fn with_window_view(self, _view: impl byard_core::window::WindowView + 'static) -> Self {
        self
    }

    /// Gives the host the views it tells about its surfaces, as on Linux;
    /// nothing here.
    #[must_use]
    #[allow(
        clippy::needless_pass_by_value,
        reason = "matches the Linux ShellHost builder"
    )]
    pub fn with_window_views(self, _views: byard_core::window::WindowViews) -> Self {
        self
    }

    /// Listens for arguments forwarded from a second launch of this app.
    #[cfg(feature = "system")]
    #[must_use]
    pub fn with_single_instance(self, _lock: crate::single_instance::InstanceLock) -> Self {
        self
    }

    /// Gives the program a `System` bridge: nothing here can run it.
    #[cfg(feature = "system")]
    #[must_use]
    pub fn with_system_bridge(self) -> Self {
        self
    }

    /// Always fails: this build has no Wayland shell backend.
    ///
    /// # Errors
    ///
    /// [`ByardError::Platform`] saying `PanelsUnsupported` and what is
    /// missing.
    pub fn run(self, _host: impl PlatformHost + 'static) -> Result<(), ByardError> {
        Err(ByardError::Platform(message()))
    }
}

/// The message, naming the platform.
fn message() -> String {
    crate::unsupported::not_built(std::env::consts::OS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_names_the_error_the_platform_and_the_feature() {
        let m = message();
        assert!(m.starts_with("PanelsUnsupported:"), "{m}");
        assert!(
            m.contains("wayland-shell") || m.contains(std::env::consts::OS),
            "{m}"
        );
    }
}
