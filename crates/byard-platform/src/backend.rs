//! Which backend a program runs on, chosen once at startup (RFC-0068 §8,
//! RFC-0071 §3/§4): on Linux with a Wayland session every program with a
//! surface of its own runs on Byard's own Wayland backend, so a `Window`'s
//! menus can be `xdg_popup`s of that window; without a Wayland session (X11)
//! it runs on winit, as on macOS and Windows. One backend per display server,
//! no setting to choose between them.
//!
//! The decision is a pure function of whether there is a Wayland session and
//! the program's shape, so it is unit-tested without a display.

/// The backend a program runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Byard's own Wayland backend: every surface of the program on one
    /// Wayland connection, windows as `xdg_toplevel` and popups as
    /// `xdg_popup`. `windows_only` when the program writes no `Panel`: it
    /// then ends with its last window (RFC-0068 §2), as on every other
    /// backend, instead of running until it is stopped.
    Shell {
        /// Whether the program writes no `Panel`.
        windows_only: bool,
    },
    /// winit: X11 on Linux, and every program on macOS and Windows.
    Winit,
    /// A program with a `Panel` where there is no Wayland session to connect
    /// to: it cannot run, and stops at startup with `PanelsUnsupported`.
    PanelWithoutWayland,
}

/// Whether there is a Wayland session to connect to: `WAYLAND_DISPLAY` set
/// and non-empty. Always `false` on a platform with no Wayland.
#[must_use]
pub fn wayland_session() -> bool {
    #[cfg(target_os = "linux")]
    {
        session_from_display(std::env::var_os("WAYLAND_DISPLAY").as_deref())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Whether the `WAYLAND_DISPLAY` value names a session: set and non-empty.
fn session_from_display(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

/// The backend for a program of this shape on this machine: the shell when
/// there is a Wayland session and the program has a surface of its own (a
/// `Window` or a `Panel`, so its menus can be popups of that window), winit
/// otherwise, and a `Panel` with no Wayland session cannot run at all.
#[must_use]
pub fn choose_backend(is_multi: bool, has_panel: bool) -> Backend {
    choose_backend_on(
        cfg!(target_os = "linux") && wayland_session(),
        is_multi,
        has_panel,
    )
}

/// [`choose_backend`], with the Wayland question answered by the caller, so
/// the decision itself is testable without a display.
fn choose_backend_on(wayland: bool, is_multi: bool, has_panel: bool) -> Backend {
    if wayland && is_multi {
        Backend::Shell {
            windows_only: !has_panel,
        }
    } else if has_panel {
        Backend::PanelWithoutWayland
    } else {
        Backend::Winit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wayland_session_runs_a_multi_surface_program_on_the_shell() {
        // A program with a `Window` on Wayland: the shell, ending with its
        // last window.
        assert_eq!(
            choose_backend_on(true, true, false),
            Backend::Shell { windows_only: true }
        );
        // A program with a `Panel` on Wayland: the shell, running until it is
        // stopped, since a shell has no last window (RFC-0068 §2, Q11).
        assert_eq!(
            choose_backend_on(true, true, true),
            Backend::Shell {
                windows_only: false
            }
        );
        // A single-window program on Wayland still runs on winit for now.
        assert_eq!(choose_backend_on(true, false, false), Backend::Winit);
    }

    #[test]
    fn without_wayland_windows_run_on_winit_and_a_panel_cannot_run() {
        assert_eq!(choose_backend_on(false, true, false), Backend::Winit);
        assert_eq!(choose_backend_on(false, false, false), Backend::Winit);
        assert_eq!(
            choose_backend_on(false, true, true),
            Backend::PanelWithoutWayland
        );
    }

    #[test]
    fn wayland_display_set_and_non_empty_is_a_session_and_nothing_else_is() {
        use std::ffi::OsStr;
        assert!(session_from_display(Some(OsStr::new("wayland-1"))));
        assert!(!session_from_display(Some(OsStr::new(""))));
        assert!(!session_from_display(None));
    }
}
