//! Where a running app says it can be inspected (RFC-0077 §1, "Discovery").
//!
//! Beside each endpoint the server writes `<app>-<pid>.json`, a
//! [`Discovery`], into [`discovery_dir`]. A client lists that directory with
//! [`list`] to find the apps it can attach to.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::version::Version;

/// What a discovery file says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    /// The protocol version the app speaks.
    pub protocol: Version,
    /// The version of Byard the app runs on.
    pub byard: String,
    /// The app's name.
    pub app: String,
    /// The app's process id.
    pub pid: u32,
    /// The project's directory.
    pub project: String,
    /// The entry file, relative to the project.
    pub entry: String,
    /// Where to connect: a Unix socket's path, or a named pipe's name.
    pub endpoint: String,
}

impl Discovery {
    /// Whether the app's process is still running, or `None` where this
    /// platform cannot tell.
    #[must_use]
    pub fn is_alive(&self) -> Option<bool> {
        crate::sys::is_alive(self.pid)
    }

    /// Writes this file into `dir` as `<stem>.json`, through a temporary
    /// name renamed into place, so a reader never sees half of it. Returns
    /// its path.
    ///
    /// # Errors
    ///
    /// The I/O error of writing or renaming it.
    pub fn publish(&self, dir: &Path, stem: &str) -> io::Result<PathBuf> {
        let path = dir.join(format!("{stem}.json"));
        // Not `.json`, so `list` never reads a file being written.
        let partial = dir.join(format!(".{stem}.json.partial"));
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        let written = std::fs::File::create(&partial).and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&partial, &path)) {
            // Nothing else could use what is left of it.
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
        Ok(path)
    }
}

/// Whether process `pid` is still running, or `None` where this platform
/// cannot tell: what [`Discovery::is_alive`] asks, for another kind of file
/// kept in the same directory (the language server's, RFC-0077 §8).
#[must_use]
pub fn is_alive(pid: u32) -> Option<bool> {
    crate::sys::is_alive(pid)
}

/// The directory discovery files (and, on Unix, the sockets) live in, which
/// only the user can open:
///
/// - Linux and the BSDs: `$XDG_RUNTIME_DIR/byard/`, or `/tmp/byard-<uid>/`
///   when `XDG_RUNTIME_DIR` is unset or not an absolute path.
/// - macOS: `byard/` in the user's own temporary directory (`$TMPDIR`, which
///   the system makes per user).
/// - Windows: `%LOCALAPPDATA%\byard\run\`.
///
/// `None` only on Windows without `LOCALAPPDATA`, and on a platform with
/// neither. The server checks the directory before it uses it; a client may
/// trust what it finds there only as far as that check goes.
#[must_use]
pub fn discovery_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    let dir = Some(unix_dir());
    #[cfg(windows)]
    let dir = windows_dir();
    #[cfg(not(any(unix, windows)))]
    let dir = None;
    dir
}

#[cfg(target_vendor = "apple")]
fn unix_dir() -> PathBuf {
    std::env::temp_dir().join("byard")
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn unix_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map_or_else(
            || PathBuf::from(format!("/tmp/byard-{}", rustix::process::getuid().as_raw())),
            |dir| dir.join("byard"),
        )
}

#[cfg(windows)]
fn windows_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join("byard").join("run"))
}

/// The longest app name a file name keeps, so a socket's path stays under
/// the 104 bytes some systems allow.
const MAX_NAME: usize = 32;

/// `<app>-<pid>`, the stem of an app's discovery file and socket. The app's
/// name keeps its ASCII letters, digits, `-`, `_` and `.`; anything else
/// becomes `_`, and it is cut to 32 bytes.
#[must_use]
pub fn file_stem(app: &str, pid: u32) -> String {
    let mut name: String = app
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(MAX_NAME)
        .collect();
    if name.is_empty() || name.starts_with('.') {
        name.insert(0, '_');
    }
    format!("{name}-{pid}")
}

/// A discovery file that could not be read.
#[derive(Debug)]
pub enum ReadError {
    /// It could not be opened or read.
    Io(io::Error),
    /// It is not a discovery file.
    Json(serde_json::Error),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "the discovery file could not be read: {e}"),
            Self::Json(e) => write!(f, "the file is not a discovery file: {e}"),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json(e) => Some(e),
        }
    }
}

/// Reads one discovery file.
///
/// # Errors
///
/// [`ReadError`] when it cannot be read or is not a discovery file.
pub fn read(path: &Path) -> Result<Discovery, ReadError> {
    let bytes = std::fs::read(path).map_err(ReadError::Io)?;
    serde_json::from_slice(&bytes).map_err(ReadError::Json)
}

/// A discovery file found by [`list`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Where it is.
    pub path: PathBuf,
    /// What it says.
    pub discovery: Discovery,
}

/// The apps in `dir` that can be attached to, in no particular order.
///
/// A directory that is not there lists nothing. A file being written and a
/// file that does not read are skipped. A file whose process is no longer
/// running is removed (an app that did not exit cleanly leaves its file
/// behind), and so is the socket beside it.
#[must_use]
pub fn list(dir: &Path) -> Vec<Found> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for path in entries.filter_map(Result::ok).map(|e| e.path()) {
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Ok(discovery) = read(&path) else {
            continue;
        };
        if discovery.is_alive() == Some(false) {
            let _ = std::fs::remove_file(&path);
            let endpoint = Path::new(&discovery.endpoint);
            if endpoint.parent() == Some(dir) {
                let _ = std::fs::remove_file(endpoint);
            }
            continue;
        }
        found.push(Found { path, discovery });
    }
    found
}

/// The app with process id `pid` in `dir`, if it lists itself there: what
/// `glowjar --attach <pid>` looks for.
#[must_use]
pub fn find(dir: &Path, pid: u32) -> Option<Found> {
    list(dir).into_iter().find(|f| f.discovery.pid == pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discovery(pid: u32, endpoint: &str) -> Discovery {
        Discovery {
            protocol: Version::new(1, 0),
            byard: "0.2.0".into(),
            app: "stockroom".into(),
            pid,
            project: "/home/ana/stockroom".into(),
            entry: "src/main.byd".into(),
            endpoint: endpoint.into(),
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "byard-inspect-protocol-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_name_keeps_only_what_is_safe() {
        assert_eq!(file_stem("stockroom", 42), "stockroom-42");
        assert_eq!(file_stem("my app/../x", 7), "my_app_.._x-7");
        assert_eq!(file_stem("", 1), "_-1");
        assert_eq!(file_stem(".hidden", 1), "_.hidden-1");
        assert_eq!(file_stem(&"a".repeat(100), 1).len(), MAX_NAME + 2);
    }

    #[test]
    fn a_discovery_file_reads_back() {
        let d = discovery(48211, "/run/user/1000/byard/stockroom-48211.sock");
        let json = serde_json::to_string(&d).unwrap();
        assert!(
            json.starts_with(r#"{"protocol":[1,0],"byard":"0.2.0""#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Discovery>(&json).unwrap(), d);
    }

    #[test]
    fn the_directory_is_absolute() {
        if let Some(dir) = discovery_dir() {
            assert!(dir.is_absolute(), "{}", dir.display());
        }
    }

    #[test]
    fn a_published_file_is_listed_and_leaves_nothing_else() {
        let dir = temp_dir("publish");
        let d = discovery(std::process::id(), "/nowhere.sock");
        let path = d.publish(&dir, "stockroom-1").unwrap();
        assert_eq!(path, dir.join("stockroom-1.json"));
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["stockroom-1.json"]);
        let found = Found { path, discovery: d };
        assert_eq!(list(&dir), std::slice::from_ref(&found));
        assert_eq!(find(&dir, std::process::id()), Some(found));
        assert_eq!(find(&dir, std::process::id().wrapping_add(1)), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_whose_app_is_gone_is_removed_with_its_socket() {
        let dir = temp_dir("stale");
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        let socket = dir.join(format!("gone-{pid}.sock"));
        std::fs::write(&socket, b"").unwrap();
        discovery(pid, &socket.to_string_lossy())
            .publish(&dir, &format!("gone-{pid}"))
            .unwrap();
        std::fs::write(dir.join("not-discovery.json"), b"{}").unwrap();
        assert_eq!(list(&dir), []);
        assert!(!dir.join(format!("gone-{pid}.json")).exists());
        assert!(!socket.exists());
        assert!(
            dir.join("not-discovery.json").exists(),
            "a file that does not read is left alone"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_directory_lists_nothing() {
        assert_eq!(list(Path::new("/no/such/byard/dir")), []);
    }
}
