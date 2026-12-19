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

/// Why the discovery directory cannot be used.
#[derive(Debug)]
pub enum DirError {
    /// It could not be made or read.
    Io {
        /// What was being done.
        what: &'static str,
        /// The error.
        source: io::Error,
    },
    /// Someone other than the user could open it, so a file or a socket in it
    /// could be someone else's.
    Unsafe(&'static str),
}

impl std::fmt::Display for DirError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { what, source } => write!(f, "could not {what}: {source}"),
            Self::Unsafe(why) => write!(f, "it is not safe to use: {why}"),
        }
    }
}

impl std::error::Error for DirError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Unsafe(_) => None,
        }
    }
}

/// Makes the discovery directory `dir` if it is not there and checks it: on
/// Unix it is made mode `0700`, and one that exists must be a directory (not
/// a link to one), owned by this user, granting nothing to the group or to
/// others. A directory in `/tmp` someone else made first is how a socket gets
/// hijacked, so the server listens, and a client reads, only in one that
/// passes. On Windows `%LOCALAPPDATA%` is the user's own and the pipes are
/// checked by their server's process instead.
///
/// # Errors
///
/// [`DirError`] for a directory that cannot be made, read or trusted.
pub fn prepare_dir(dir: &Path) -> Result<(), DirError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        match std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
        {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(source) => {
                return Err(DirError::Io {
                    what: "create the inspect directory",
                    source,
                });
            }
        }
        let meta = std::fs::symlink_metadata(dir).map_err(|source| DirError::Io {
            what: "read the inspect directory",
            source,
        })?;
        if !meta.file_type().is_dir() {
            return Err(DirError::Unsafe("it is not a directory"));
        }
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(DirError::Unsafe("another user owns it"));
        }
        if meta.mode() & 0o077 != 0 {
            return Err(DirError::Unsafe(
                "other users may open it (its mode is not 0700)",
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir).map_err(|source| DirError::Io {
        what: "create the inspect directory",
        source,
    })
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

/// The largest discovery file read. One is a short line of JSON; anything
/// larger is not one, and is not read into memory.
pub const MAX_FILE: u64 = 64 * 1024;

/// A discovery file that could not be read.
#[derive(Debug)]
pub enum ReadError {
    /// It could not be opened or read.
    Io(io::Error),
    /// It is not a discovery file.
    Json(serde_json::Error),
    /// It is a directory, a link or a device, not a file.
    NotAFile,
    /// It is larger than any discovery file ([`MAX_FILE`]).
    TooLarge(u64),
    /// Its name is not the one the app it describes writes (`<app>-<pid>`).
    WrongName {
        /// The stem its app would have written.
        expected: String,
    },
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "the discovery file could not be read: {e}"),
            Self::Json(e) => write!(f, "the file is not a discovery file: {e}"),
            Self::NotAFile => f.write_str("it is not a regular file"),
            Self::TooLarge(len) => write!(f, "{len} bytes, larger than any discovery file"),
            Self::WrongName { expected } => {
                write!(f, "what it says would be written as `{expected}.json`")
            }
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json(e) => Some(e),
            _ => None,
        }
    }
}

/// Reads one discovery file. A link, a directory and a file larger than
/// [`MAX_FILE`] are refused before anything is read.
///
/// # Errors
///
/// [`ReadError`] when it cannot be read or is not a discovery file.
pub fn read(path: &Path) -> Result<Discovery, ReadError> {
    let meta = std::fs::symlink_metadata(path).map_err(ReadError::Io)?;
    if !meta.is_file() {
        return Err(ReadError::NotAFile);
    }
    if meta.len() > MAX_FILE {
        return Err(ReadError::TooLarge(meta.len()));
    }
    let bytes = std::fs::read(path).map_err(ReadError::Io)?;
    serde_json::from_slice(&bytes).map_err(ReadError::Json)
}

/// A file of the discovery directory that is not a discovery file.
#[derive(Debug)]
pub struct Problem {
    /// Its name.
    pub file: String,
    /// What is wrong with it.
    pub error: ReadError,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.error {
            ReadError::Io(e) => write!(f, "{} could not be read: {e}", self.file),
            other => {
                let why = match other {
                    ReadError::Json(e) => e.to_string(),
                    _ => other.to_string(),
                };
                write!(f, "{} is not a discovery file: {why}", self.file)
            }
        }
    }
}

/// What [`scan`] found in a discovery directory.
#[derive(Debug, Default)]
pub struct Scan {
    /// The apps that can be attached to, by name and then pid.
    pub found: Vec<Found>,
    /// The files that are not discovery files, by name. They are left
    /// alone: something other than an app may have put them there.
    pub problems: Vec<Problem>,
}

/// A discovery file found by [`list`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Where it is.
    pub path: PathBuf,
    /// What it says.
    pub discovery: Discovery,
}

/// Reads the discovery directory `dir`.
///
/// A directory that is not there holds nothing. Names that do not end in
/// `.json`, and names that start with `.` (a file being written), are not
/// looked at. A file whose process is no longer running is removed (an app
/// that did not exit cleanly leaves its file behind), and so is the socket
/// beside it. A file that does not read, or whose name is not the one its
/// app writes, is a [`Problem`].
///
/// # Errors
///
/// The I/O error of reading the directory itself, other than its absence.
pub fn scan(dir: &Path) -> io::Result<Scan> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Scan::default()),
        Err(e) => return Err(e),
    };
    let mut scan = Scan::default();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let file = name.to_owned();
        let discovery = match read(&path) {
            Ok(discovery) => discovery,
            Err(error) => {
                scan.problems.push(Problem { file, error });
                continue;
            }
        };
        let expected = file_stem(&discovery.app, discovery.pid);
        if path.file_stem().and_then(|s| s.to_str()) != Some(expected.as_str()) {
            scan.problems.push(Problem {
                file,
                error: ReadError::WrongName { expected },
            });
            continue;
        }
        if discovery.is_alive() == Some(false) {
            // Another client may have removed them first.
            let _ = std::fs::remove_file(&path);
            let endpoint = Path::new(&discovery.endpoint);
            if endpoint.parent() == Some(dir) {
                let _ = std::fs::remove_file(endpoint);
            }
            continue;
        }
        scan.found.push(Found { path, discovery });
    }
    scan.found.sort_by(|a, b| {
        (&a.discovery.app, a.discovery.pid).cmp(&(&b.discovery.app, b.discovery.pid))
    });
    scan.problems.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(scan)
}

/// The apps in `dir` that can be attached to, by name and then pid: what
/// [`scan`] finds, without what it could not read.
#[must_use]
pub fn list(dir: &Path) -> Vec<Found> {
    scan(dir).map(|s| s.found).unwrap_or_default()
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
        let stem = file_stem("stockroom", std::process::id());
        let path = d.publish(&dir, &stem).unwrap();
        assert_eq!(path, dir.join(format!("{stem}.json")));
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [format!("{stem}.json")]);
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
        let socket = dir.join(format!("stockroom-{pid}.sock"));
        std::fs::write(&socket, b"").unwrap();
        discovery(pid, &socket.to_string_lossy())
            .publish(&dir, &file_stem("stockroom", pid))
            .unwrap();
        std::fs::write(dir.join("not-discovery.json"), b"{}").unwrap();
        assert_eq!(list(&dir), []);
        assert!(!dir.join(format!("stockroom-{pid}.json")).exists());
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

    #[test]
    fn a_scan_lists_live_apps_by_name_and_reports_what_does_not_read() {
        let dir = temp_dir("scan");
        let me = std::process::id();
        discovery(me, "/a.sock")
            .publish(&dir, &file_stem("stockroom", me))
            .unwrap();
        let mut aura = discovery(me, "/b.sock");
        aura.app = "aura".into();
        aura.publish(&dir, &file_stem("aura", me)).unwrap();
        std::fs::write(dir.join("broken-13.json"), "{").unwrap();
        std::fs::write(dir.join(".plan-14.json.partial"), "{").unwrap();
        // Says it is stockroom, named as another app.
        discovery(me, "/c.sock").publish(&dir, "other-1").unwrap();
        let scan = scan(&dir).unwrap();
        let apps: Vec<&str> = scan
            .found
            .iter()
            .map(|f| f.discovery.app.as_str())
            .collect();
        assert_eq!(apps, ["aura", "stockroom"]);
        let problems: Vec<String> = scan.problems.iter().map(ToString::to_string).collect();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].starts_with("broken-13.json is not a discovery file"));
        assert!(
            problems[1].contains(&format!("`stockroom-{me}.json`")),
            "{problems:?}"
        );
        assert!(dir.join("broken-13.json").exists(), "left alone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_too_large_to_be_a_discovery_file_is_not_read() {
        let dir = temp_dir("large");
        let big = format!("{{\"pad\":\"{}\"}}", "x".repeat(70 * 1024));
        std::fs::write(dir.join("big-1.json"), big).unwrap();
        let scan = scan(&dir).unwrap();
        assert_eq!(scan.found, []);
        assert!(
            scan.problems[0]
                .to_string()
                .contains("larger than any discovery file")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_field_from_a_later_minor_is_ignored() {
        let text = r#"{"protocol":[1,3],"colour":"teal","byard":"0.9.0","app":"s","pid":2,
            "project":"/p","entry":"src/main.byd","endpoint":"/e"}"#;
        let d: Discovery = serde_json::from_str(text).unwrap();
        assert_eq!(d.protocol, Version::new(1, 3));
    }

    #[cfg(unix)]
    #[test]
    fn the_directory_is_made_for_this_user_only_and_a_shared_one_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("mode").join("byard");
        prepare_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        prepare_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = prepare_dir(&dir).unwrap_err();
        assert!(matches!(err, DirError::Unsafe(_)), "{err:?}");
        let link = dir.with_file_name("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(matches!(prepare_dir(&link), Err(DirError::Unsafe(_))));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
