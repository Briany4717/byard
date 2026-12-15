//! Which backend a program runs on, chosen once at startup (RFC-0068 §8,
//! RFC-0071 §3/§4): on Linux with a Wayland session every program runs on
//! Byard's own Wayland backend, so a `Window`'s menus can be `xdg_popup`s of
//! that window; without a Wayland session (X11) it runs on winit, as on macOS
//! and Windows. If `WAYLAND_DISPLAY` is set on Linux but the Wayland shell
//! cannot connect and `DISPLAY` is set, a window-only program falls back to
//! winit on X11 (`XWayland`), while a program with a `Panel` still stops with
//! `PanelsUnsupported`. One backend per display server, no setting to choose
//! between them.
//!
//! The decision is a pure function of whether there is a Wayland session,
//! whether the shell can connect, whether X11 (`DISPLAY`) is set, and the
//! program's shape, so it is unit-tested without a display.

/// An open connection to a Wayland compositor, carried from [`choose_backend`]
/// into [`ShellHost`](crate::ShellHost) so startup connects at most once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaylandConnection {
    #[cfg(target_os = "linux")]
    pub(crate) inner: smithay_client_toolkit::reexports::client::Connection,
    #[cfg(not(target_os = "linux"))]
    #[allow(dead_code, reason = "only Linux opens a Wayland connection")]
    inner: (),
}

/// The backend a program runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    /// Byard's own Wayland backend: every surface of the program on one
    /// Wayland connection, windows as `xdg_toplevel` and popups as
    /// `xdg_popup`. `windows_only` when the program writes no `Panel`: it
    /// then ends with its last window (RFC-0068 §2), as on every other
    /// backend, instead of running until it is stopped.
    Shell {
        /// Whether the program writes no `Panel`.
        windows_only: bool,
        /// The Wayland connection opened while probing for X11 fallback, if
        /// any, so [`ShellHost`](crate::ShellHost) does not open a second one.
        /// `None` when no probe was needed (for example when no X11 fallback
        /// is possible), so `ShellHost` connects once itself and reports any
        /// connection error in full.
        connection: Option<WaylandConnection>,
    },
    /// winit: X11 only on Linux, and every program on macOS and Windows.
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

/// Whether there is an X11 display to fall back to on Linux: `DISPLAY` set
/// and non-empty.
#[cfg(target_os = "linux")]
fn x11_session() -> bool {
    session_from_display(std::env::var_os("DISPLAY").as_deref())
}

/// Connects to the Wayland compositor named by the environment, keeping the
/// live connection so [`ShellHost`](crate::ShellHost) does not connect again.
#[cfg(target_os = "linux")]
fn connect_wayland() -> Option<WaylandConnection> {
    smithay_client_toolkit::reexports::client::Connection::connect_to_env()
        .ok()
        .map(|inner| WaylandConnection { inner })
}

/// Whether an environment display value (`WAYLAND_DISPLAY` or `DISPLAY`) names
/// a session: set and non-empty.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "only Linux asks, but it is unit-tested on every OS"
    )
)]
fn session_from_display(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

/// Whether a Wayland session is present and reachable.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "only Linux has a Wayland session; the decision is still tested everywhere"
    )
)]
enum WaylandSession {
    /// `WAYLAND_DISPLAY` is unset or empty.
    Absent,
    /// `WAYLAND_DISPLAY` is set and the shell backend can connect, carrying
    /// the probed connection when one was opened (or `None` when no probe
    /// was needed because no X11 fallback is possible).
    Reachable(Option<WaylandConnection>),
    /// `WAYLAND_DISPLAY` is set, but connecting to the Wayland compositor failed.
    Unreachable,
}

/// The backend for a program of this shape on this machine: the shell when
/// there is a working Wayland session, whatever the program writes (and a
/// `Panel` makes it keep running past its last window, a program without one
/// ends with it); winit on X11 when there is no Wayland session or when
/// `WAYLAND_DISPLAY` cannot connect and `DISPLAY` is set for a window-only
/// program; and a `Panel` with no usable Wayland session cannot run at all.
#[must_use]
pub fn choose_backend(has_panel: bool) -> Backend {
    #[cfg(target_os = "linux")]
    {
        let x11 = x11_session();
        let wayland = if !wayland_session() {
            WaylandSession::Absent
        } else if !has_panel && x11 {
            // Probe the Wayland socket only when an X11 fallback is possible
            // (`!has_panel && x11`): otherwise `ShellHost::run` connects once
            // and reports any connection error in full. Keep the live
            // connection so `ShellHost` does not open a second one.
            match connect_wayland() {
                Some(conn) => WaylandSession::Reachable(Some(conn)),
                None => WaylandSession::Unreachable,
            }
        } else {
            WaylandSession::Reachable(None)
        };
        choose_backend_on(wayland, x11, has_panel)
    }
    #[cfg(not(target_os = "linux"))]
    {
        choose_backend_on(WaylandSession::Absent, false, has_panel)
    }
}

/// [`choose_backend`], with the display questions answered by the caller, so
/// the decision itself is testable without a display.
fn choose_backend_on(wayland: WaylandSession, x11: bool, has_panel: bool) -> Backend {
    match wayland {
        WaylandSession::Reachable(connection) => Backend::Shell {
            windows_only: !has_panel,
            connection,
        },
        WaylandSession::Unreachable if has_panel => Backend::PanelWithoutWayland,
        WaylandSession::Unreachable if !x11 => {
            // `WAYLAND_DISPLAY` is set with no `DISPLAY` to fall back to: keep
            // the shell path so startup fails with the Wayland connection
            // error rather than trying X11 without a display.
            Backend::Shell {
                windows_only: true,
                connection: None,
            }
        }
        WaylandSession::Unreachable | WaylandSession::Absent if has_panel => {
            Backend::PanelWithoutWayland
        }
        WaylandSession::Unreachable | WaylandSession::Absent => Backend::Winit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wayland_session_runs_every_program_on_the_shell() {
        // Any program without a `Panel` on Wayland, a single-window one
        // included: the shell, ending with its last window, one path per
        // platform.
        assert_eq!(
            choose_backend_on(WaylandSession::Reachable(None), false, false),
            Backend::Shell {
                windows_only: true,
                connection: None,
            }
        );
        assert_eq!(
            choose_backend_on(WaylandSession::Reachable(None), true, false),
            Backend::Shell {
                windows_only: true,
                connection: None,
            }
        );
        // A program with a `Panel` on Wayland: the shell, running until it is
        // stopped, since a shell has no last window (RFC-0068 §2, Q11).
        assert_eq!(
            choose_backend_on(WaylandSession::Reachable(None), true, true),
            Backend::Shell {
                windows_only: false,
                connection: None,
            }
        );
    }

    #[test]
    fn unreachable_wayland_falls_back_to_x11_when_display_is_set() {
        // `WAYLAND_DISPLAY` is set, the shell cannot connect, and `DISPLAY`
        // is set: a window-only program falls back to winit on X11 (XWayland).
        assert_eq!(
            choose_backend_on(WaylandSession::Unreachable, true, false),
            Backend::Winit
        );
        // Without `DISPLAY`, a window-only program still goes to the shell so
        // it fails with the Wayland connection error rather than trying X11.
        assert_eq!(
            choose_backend_on(WaylandSession::Unreachable, false, false),
            Backend::Shell {
                windows_only: true,
                connection: None,
            }
        );
        // A `Panel` never falls back to X11/winit even when `DISPLAY` is set.
        assert_eq!(
            choose_backend_on(WaylandSession::Unreachable, true, true),
            Backend::PanelWithoutWayland
        );
    }

    #[test]
    fn without_wayland_windows_run_on_winit_and_a_panel_cannot_run() {
        assert_eq!(
            choose_backend_on(WaylandSession::Absent, true, false),
            Backend::Winit
        );
        assert_eq!(
            choose_backend_on(WaylandSession::Absent, false, false),
            Backend::Winit
        );
        assert_eq!(
            choose_backend_on(WaylandSession::Absent, true, true),
            Backend::PanelWithoutWayland
        );
    }

    #[test]
    fn wayland_display_set_and_non_empty_is_a_session_and_nothing_else_is() {
        use std::ffi::OsStr;
        assert!(session_from_display(Some(OsStr::new("wayland-1"))));
        assert!(session_from_display(Some(OsStr::new(":0"))));
        assert!(!session_from_display(Some(OsStr::new(""))));
        assert!(!session_from_display(None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_probed_wayland_connection_is_carried_into_the_shell_backend() {
        use smithay_client_toolkit::reexports::client::Connection;
        let (client, _server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let conn = WaylandConnection {
            inner: Connection::from_socket(client).expect("connection from socket"),
        };
        assert_eq!(
            choose_backend_on(WaylandSession::Reachable(Some(conn.clone())), true, false),
            Backend::Shell {
                windows_only: true,
                connection: Some(conn),
            }
        );
    }
}
