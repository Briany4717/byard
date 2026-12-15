//! The system's light or dark setting, for `scheme = "system"` (RFC-0071 §5).
//!
//! winit reads no appearance on Wayland: `Window::theme` is only what the
//! program set, so the winit host never reports one there. What winit's own
//! client-side decorations do read is the XDG settings portal, by shelling
//! out to `dbus-send` (sctk-adwaita's `prefer_dark`), so the shell backend
//! reads the same key the same way, once at start and again whenever the
//! portal's `SettingChanged` says it moved, watched with a `dbus-monitor`
//! child whose output pings the event loop.
//!
//! The reply's parsing is pure, so it is unit-tested here without D-Bus.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use super::Shell;

/// Reads `org.freedesktop.appearance color-scheme` from the XDG settings
/// portal: `Some(true)` for dark, `Some(false)` for light, `None` when the
/// portal did not answer (no `dbus-send`, or no portal behind it).
fn read_scheme() -> Option<bool> {
    // The same call sctk-adwaita's `prefer_dark` makes, which winit's CSD
    // uses: the reply is like `   variant       uint32 1`.
    let out = Command::new("dbus-send")
        .arg("--reply-timeout=100")
        .arg("--print-reply=literal")
        .arg("--dest=org.freedesktop.portal.Desktop")
        .arg("/org/freedesktop/portal/desktop")
        .arg("org.freedesktop.portal.Settings.Read")
        .arg("string:org.freedesktop.appearance")
        .arg("string:color-scheme")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_scheme(&String::from_utf8(out.stdout).ok()?)
}

/// The scheme in a portal reply: `uint32 1` at the end is dark, `uint32 0`
/// light, anything else (an empty reply on the 100 ms timeout, an error) is
/// no answer.
fn parse_scheme(reply: &str) -> Option<bool> {
    let trimmed = reply.trim();
    if trimmed.ends_with("uint32 1") {
        Some(true)
    } else if trimmed.ends_with("uint32 0") {
        Some(false)
    } else {
        None
    }
}

/// Watches the portal's `SettingChanged` and sends the scheme read again each
/// time it fires, on a thread of its own so the event loop never blocks on
/// D-Bus. The child is returned to be kept alive (and killed at the end).
pub(crate) fn watch_scheme(tx: Sender<Option<bool>>) -> Option<Child> {
    let mut child = Command::new("dbus-monitor")
        .arg("type='signal',interface='org.freedesktop.portal.Settings',member='SettingChanged'")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    std::thread::spawn(move || {
        // Every signal block starts with a header naming the member; the
        // match rule above already picked SettingChanged, so each one means
        // some setting moved, and the scheme is read again in case it was
        // this one.
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("member=SettingChanged") {
                if let Some(scheme) = read_scheme() {
                    let _ = tx.send(Some(scheme));
                }
            }
        }
    });
    Some(child)
}

impl Shell {
    /// Tells the program the system's appearance, when it is known: at start
    /// and whenever the portal says it changed.
    pub(crate) fn tell_scheme(&mut self) {
        if let Some(dark) = read_scheme() {
            self.scheme_changed(Some(dark));
        }
    }

    /// A new reading of the scheme arrived: the program is told when it
    /// differs from the last one it was told.
    pub(crate) fn scheme_changed(&mut self, scheme: Option<bool>) {
        if scheme.is_some() && scheme != self.scheme {
            self.scheme = scheme;
            if let Some(dark) = scheme {
                self.host.on_system_scheme(dark);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_portal_reply_ends_in_the_scheme() {
        assert_eq!(parse_scheme("   variant       uint32 1"), Some(true));
        assert_eq!(parse_scheme("   variant       uint32 0"), Some(false));
        assert_eq!(parse_scheme("variant uint32 1\n"), Some(true));
        // An empty reply (the 100 ms timeout) and an error are no answer.
        assert_eq!(parse_scheme(""), None);
        assert_eq!(
            parse_scheme("Error org.freedesktop.DBus.Error.ServiceUnknown"),
            None
        );
    }
}
