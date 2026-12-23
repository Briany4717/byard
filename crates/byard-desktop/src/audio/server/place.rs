//! Where the audio server of this session listens.

use std::ffi::OsString;
use std::path::PathBuf;

/// The server's socket, or why there is none to look for.
pub(in crate::audio) enum Place {
    Socket(PathBuf),
    Unknown(&'static str),
}

impl Place {
    /// As the library of `PulseAudio` looks for it: where `PULSE_SERVER` says, and
    /// else in the directory of the session.
    pub fn of_session() -> Self {
        Self::from(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
    }

    fn from(variable: impl Fn(&str) -> Option<OsString>) -> Self {
        if let Some(servers) = variable("PULSE_SERVER") {
            let servers = servers.to_string_lossy();
            return servers.split_whitespace().find_map(socket).map_or(
                Self::Unknown(
                    "`PULSE_SERVER` names a server on the network, and only one on this computer \
                     is reached",
                ),
                Self::Socket,
            );
        }
        let runtime = variable("PULSE_RUNTIME_PATH")
            .map(PathBuf::from)
            .or_else(|| variable("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("pulse")));
        runtime.map_or(
            Self::Unknown("`XDG_RUNTIME_DIR` is not set, and the audio server listens in it"),
            |dir| Self::Socket(dir.join("native")),
        )
    }
}

/// The socket one server of `PULSE_SERVER` names, when it is one of this
/// computer: `unix:/path` or `/path`, after the `{…}` that may say which
/// computer it is for.
fn socket(server: &str) -> Option<PathBuf> {
    let address = match server.strip_prefix('{') {
        Some(rest) => rest.split_once('}')?.1,
        None => server,
    };
    let path = address.strip_prefix("unix:").unwrap_or(address);
    path.starts_with('/').then(|| path.into())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn found(variables: &[(&str, &str)]) -> Option<PathBuf> {
        let place = Place::from(|name| {
            let (_, value) = variables.iter().find(|(set, _)| *set == name)?;
            Some(OsString::from(value))
        });
        match place {
            Place::Socket(path) => Some(path),
            Place::Unknown(_) => None,
        }
    }

    #[test]
    fn the_server_is_where_the_session_says() {
        let runtime = ("XDG_RUNTIME_DIR", "/run/user/7");
        let is = |variables: &[(&str, &str)], path: &str| {
            assert_eq!(found(variables).as_deref(), Some(Path::new(path)));
        };
        is(&[runtime], "/run/user/7/pulse/native");
        is(&[runtime, ("PULSE_RUNTIME_PATH", "/p")], "/p/native");
        is(&[runtime, ("PULSE_SERVER", "unix:/a/b")], "/a/b");
        is(&[runtime, ("PULSE_SERVER", "/a/b")], "/a/b");
        is(&[("PULSE_SERVER", "tcp:far {0a1b}unix:/a/b")], "/a/b");
        assert_eq!(found(&[runtime, ("PULSE_SERVER", "tcp:far:4713")]), None);
        assert_eq!(found(&[]), None);
    }
}
