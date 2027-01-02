//! A session inside another: the programs the app starts belong to the one it
//! serves, and its own window to the one it runs in.
//!
//! Both are told by the same variable, `WAYLAND_DISPLAY`, and a program may not
//! change its environment once it has threads. So it does before it has any: it
//! connects to the session it runs in, and becomes itself again with that
//! connection in `WAYLAND_SOCKET`, which is read once, and the name of its own
//! session in `WAYLAND_DISPLAY`, which whatever it starts inherits.

use std::ffi::{OsStr, OsString};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use rustix::io::{FdFlags, fcntl_setfd};
use smithay::reexports::wayland_server::{BindError, ListeningSocket};

use crate::{StartError, xdoor};

/// The connection to the session this one runs in, which is taken out of the
/// environment when it is used: a program started later does not see it.
const CONNECTION: &str = "WAYLAND_SOCKET";

/// What tells the second start which name the first one chose.
const CHOSEN: &str = "BYARD_COMPOSITOR_SOCKET";

/// And which display X11 programs look for it at.
const DISPLAY: &str = "BYARD_COMPOSITOR_DISPLAY";

/// The end of the app's own connection that the console serves, when there is no other
/// session to run in.
const CONSOLE: &str = "BYARD_COMPOSITOR_CONSOLE";

/// What a program would find another session by.
const OF_ANOTHER: [&str; 4] = [
    "DISPLAY",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "SWAYSOCK",
    "NIRI_SOCKET",
];

/// What programs find this session by.
#[derive(Debug, Default)]
pub(crate) struct Names {
    /// The name of its socket.
    pub(crate) socket: OsString,
    /// Its display for X11 programs, when there is a server for them.
    pub(crate) display: Option<u32>,
    /// The app at the other end of it, when this is the whole session.
    #[cfg_attr(not(feature = "console"), allow(dead_code))]
    pub(crate) console: Option<OwnedFd>,
}

/// What programs are to find this session by: what was chosen before the process
/// became itself again. Does not return the first time it is called.
pub(crate) fn enter() -> Result<Names, StartError> {
    if let Some(socket) = std::env::var_os(CHOSEN)
        && std::env::var_os(CONNECTION).is_some()
    {
        let display = std::env::var(DISPLAY).ok();
        return Ok(Names {
            socket,
            display: display.and_then(|number| number.parse().ok()),
            console: handed_over()?,
        });
    }
    let failed = |what: &str, why: &dyn std::fmt::Display| StartError::new(what, why);
    let run = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| failed("a place for its socket", &"XDG_RUNTIME_DIR is not set"))?;
    let (connection, console) = match std::env::var_os("WAYLAND_DISPLAY") {
        Some(name) if !name.is_empty() => {
            let host = socket(&run, &name);
            let connection = UnixStream::connect(&host)
                .map_err(|why| failed(&host.display().to_string(), &why))?;
            (connection, None)
        }
        _ if cfg!(feature = "console") && std::env::var_os("DISPLAY").is_none() => {
            let (app, console) = UnixStream::pair().map_err(|why| failed("the console", &why))?;
            (app, Some(console))
        }
        _ => {
            let why = if cfg!(feature = "console") {
                "WAYLAND_DISPLAY is not set"
            } else {
                "WAYLAND_DISPLAY is not set, and it was built without the feature `console`"
            };
            return Err(failed("the session it runs in", &why));
        }
    };
    for end in std::iter::once(&connection).chain(&console) {
        fcntl_setfd(end, FdFlags::empty()).map_err(|why| failed("the session it runs in", &why))?;
    }
    let name = free().map_err(|why| failed("its socket", &why))?;

    let mut args = std::env::args_os();
    let program = std::env::current_exe().map_err(|why| failed("its own program", &why))?;
    let mut again = Command::new(program);
    if let Some(first) = args.next() {
        again.arg0(first);
    }
    for of_another in OF_ANOTHER {
        again.env_remove(of_another);
    }
    again.env_remove(CONSOLE);
    if let Some(console) = &console {
        again
            .env(CONSOLE, console.as_raw_fd().to_string())
            .env("XDG_CURRENT_DESKTOP", "byard");
    }
    // The lock on it names this process, which is the same one after it is itself
    // again.
    if let Some(number) = Some(())
        .filter(|()| xdoor::has_server())
        .and_then(|()| xdoor::take())
    {
        again
            .env("DISPLAY", format!(":{number}"))
            .env(DISPLAY, number.to_string());
    }
    let why = again
        .args(args)
        .env(CONNECTION, connection.as_raw_fd().to_string())
        .env("WAYLAND_DISPLAY", &name)
        .env("XDG_SESSION_TYPE", "wayland")
        .env(CHOSEN, name)
        .exec();
    Err(failed("its own program", &why))
}

/// The end that the console serves, as the process left it to itself.
fn handed_over() -> Result<Option<OwnedFd>, StartError> {
    let Ok(number) = std::env::var(CONSOLE) else {
        return Ok(None);
    };
    let failed = |why: &dyn std::fmt::Display| StartError::new("the console", why);
    let number: RawFd = number.parse().map_err(|why| failed(&why))?;
    // SAFETY: the variable is only set a moment before the process becomes itself
    // again, with the number of a descriptor that is left open for this, and it is read
    // once.
    #[allow(unsafe_code)]
    let end = unsafe { OwnedFd::from_raw_fd(number) };
    // The programs that are started do not get it.
    fcntl_setfd(&end, FdFlags::CLOEXEC).map_err(|why| failed(&why))?;
    Ok(Some(end))
}

/// Where the socket `name` is: a name in `run`, or a path.
fn socket(run: &Path, name: &OsStr) -> PathBuf {
    run.join(name)
}

/// A name no session has: one is opened under it, and closed at once.
fn free() -> Result<OsString, BindError> {
    let opened = ListeningSocket::bind_auto("wayland", 1..33)?;
    opened
        .socket_name()
        .map(OsStr::to_os_string)
        .ok_or(BindError::AlreadyInUse)
}

#[cfg(test)]
mod tests {
    use super::socket;
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn a_session_is_named_in_its_directory_or_by_its_path() {
        let run = Path::new("/run/user/1000");
        for (name, path) in [
            ("wayland-1", "/run/user/1000/wayland-1"),
            ("/tmp/other", "/tmp/other"),
        ] {
            assert_eq!(socket(run, OsStr::new(name)), Path::new(path));
        }
    }
}
