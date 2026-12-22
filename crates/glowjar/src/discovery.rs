//! The discovery files of running apps (RFC-0077 §1): where they are, what
//! one says, and which of them name an app that is still running.
//!
//! An app with inspect on writes `<app>-<pid>.json` beside its endpoint, in a
//! directory only its user can open. This module reads that directory; it
//! never connects to an endpoint, which is the inspect client's work.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The protocol version this Glowjar speaks, `[major, minor]`. An app whose
/// major differs cannot be inspected by it (RFC-0077 §1, handshake).
pub const PROTOCOL: (u64, u64) = (1, 0);

/// The longest discovery file read. One is a short line of JSON; anything
/// larger is not one, and is not read into memory.
const MAX_FILE: u64 = 64 * 1024;

/// A running app, as its discovery file describes it.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct RunningApp {
    /// The file's name without `.json`, `stockroom-48211`: unique among
    /// the apps running now.
    pub key: String,
    /// The app's name.
    pub app: String,
    /// Its process id.
    pub pid: i64,
    /// The Byard version it was built with.
    pub byard: String,
    /// The protocol it speaks, `1.0`.
    pub protocol: String,
    /// Whether this Glowjar speaks it: the majors are equal.
    pub compatible: bool,
    /// The folder of its project.
    pub project: String,
    /// Its entry file, relative to the project folder.
    pub entry: String,
    /// The endpoint an inspect client connects to.
    pub endpoint: String,
}

/// What a look at the discovery directory found.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Listing {
    /// The apps running now, by name and then pid.
    pub apps: Vec<RunningApp>,
    /// One line for each file that could not be read, or the reason the
    /// directory itself could not be.
    pub problems: Vec<String>,
}

/// Why a discovery file, or the directory, could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    /// No directory can be named on this system: none of the variables it
    /// is built from is set.
    NoDirectory,
    /// The directory is not safe to trust: another user owns it, or it lets
    /// others in.
    Unsafe {
        /// The directory.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// A file or the directory could not be read.
    Io {
        /// What could not be read.
        path: PathBuf,
        /// What the system said.
        reason: String,
    },
    /// A file is not a discovery file.
    Malformed {
        /// The file's name.
        file: String,
        /// What is wrong with it.
        reason: String,
    },
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDirectory => f.write_str("no directory for running apps on this system"),
            Self::Unsafe { path, reason } => {
                write!(f, "{} is not trusted: {reason}", path.display())
            }
            Self::Io { path, reason } => write!(f, "cannot read {}: {reason}", path.display()),
            Self::Malformed { file, reason } => {
                write!(f, "{file} is not a discovery file: {reason}")
            }
        }
    }
}

impl std::error::Error for DiscoveryError {}

/// The discovery directory of this user, as RFC-0077 §1 places it, from the
/// process's environment.
///
/// # Errors
///
/// [`DiscoveryError::NoDirectory`] when the variables it is built from are
/// not set.
pub fn directory() -> Result<PathBuf, DiscoveryError> {
    directory_in(&|name| std::env::var_os(name), user_id())
}

/// The discovery directory for the environment `var` reads and the user
/// `uid`, for the platform this is built for.
///
/// # Errors
///
/// [`DiscoveryError::NoDirectory`] when the variables it is built from are
/// not set.
pub fn directory_in(
    var: &dyn Fn(&str) -> Option<OsString>,
    uid: u32,
) -> Result<PathBuf, DiscoveryError> {
    let set = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        return set("LOCALAPPDATA")
            .map(|d| d.join("byard").join("run"))
            .ok_or(DiscoveryError::NoDirectory);
    }
    if cfg!(target_os = "macos") {
        // `$TMPDIR` is the per-user directory `confstr(_CS_DARWIN_USER_TEMP_DIR)`
        // names; launchd sets it for every process of a session.
        return Ok(set("TMPDIR")
            .unwrap_or_else(std::env::temp_dir)
            .join("byard"));
    }
    Ok(set("XDG_RUNTIME_DIR").map_or_else(
        || PathBuf::from(format!("/tmp/byard-{uid}")),
        |d| d.join("byard"),
    ))
}

/// The id of the user this process runs as.
#[cfg(unix)]
fn user_id() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Windows has no numeric user id; the directory there does not use one.
#[cfg(not(unix))]
fn user_id() -> u32 {
    0
}

/// Makes `dir` if it does not exist, readable by its user only, and checks
/// that it can be trusted: this user owns it and it grants nothing to group
/// or others. A directory in `/tmp` that someone else made first is how an
/// endpoint gets hijacked, so one that fails the check is never read.
///
/// # Errors
///
/// [`DiscoveryError::Unsafe`] for a directory that fails the check,
/// [`DiscoveryError::Io`] for one that cannot be made or read.
pub fn prepare(dir: &Path) -> Result<(), DiscoveryError> {
    let io = |e: std::io::Error| DiscoveryError::Io {
        path: dir.to_path_buf(),
        reason: e.to_string(),
    };
    if !dir.exists() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir).map_err(io)?;
    }
    let meta = std::fs::symlink_metadata(dir).map_err(io)?;
    if !meta.is_dir() {
        return Err(DiscoveryError::Unsafe {
            path: dir.to_path_buf(),
            reason: "it is not a directory".to_string(),
        });
    }
    trusted(dir, &meta)
}

#[cfg(unix)]
fn trusted(dir: &Path, meta: &std::fs::Metadata) -> Result<(), DiscoveryError> {
    use std::os::unix::fs::MetadataExt;
    let unsafe_because = |reason: String| DiscoveryError::Unsafe {
        path: dir.to_path_buf(),
        reason,
    };
    if meta.uid() != user_id() {
        return Err(unsafe_because(format!("it belongs to user {}", meta.uid())));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(unsafe_because(format!(
            "its mode {:o} lets other users in",
            meta.mode() & 0o777
        )));
    }
    Ok(())
}

/// `%LOCALAPPDATA%` is the user's own; the pipes it names are checked against
/// their server's pid by the inspect client before a byte is sent.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the check on Unix, of the same signature, can fail"
)]
fn trusted(_dir: &Path, _meta: &std::fs::Metadata) -> Result<(), DiscoveryError> {
    Ok(())
}

/// Reads one discovery file's text. `file` is its name, `<app>-<pid>.json`,
/// which must agree with what it says.
///
/// A field this version does not know is ignored, as a minor version may add
/// one; a field it needs that is missing or of the wrong type makes the file
/// [`DiscoveryError::Malformed`].
///
/// # Errors
///
/// [`DiscoveryError::Malformed`] naming the first thing wrong with it.
pub fn parse(file: &str, text: &str) -> Result<RunningApp, DiscoveryError> {
    let bad = |reason: &str| DiscoveryError::Malformed {
        file: file.to_string(),
        reason: reason.to_string(),
    };
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| bad(&format!("not JSON ({e})")))?;
    let object = value.as_object().ok_or_else(|| bad("not a JSON object"))?;
    let text_field = |name: &str| -> Result<String, DiscoveryError> {
        object
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| bad(&format!("`{name}` is missing or not text")))
    };
    let protocol = object
        .get("protocol")
        .and_then(serde_json::Value::as_array)
        .and_then(|parts| match parts.as_slice() {
            [major, minor] => Some((major.as_u64()?, minor.as_u64()?)),
            _ => None,
        })
        .ok_or_else(|| bad("`protocol` is not a pair of whole numbers"))?;
    let pid = object
        .get("pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p > 0)
        .ok_or_else(|| bad("`pid` is not a process id"))?;
    let app = text_field("app")?;
    if app.is_empty() {
        return Err(bad("`app` is empty"));
    }
    let key = file.strip_suffix(".json").unwrap_or(file);
    if key != format!("{app}-{pid}") {
        return Err(bad(&format!(
            "its name says `{key}` and it says `{app}-{pid}`"
        )));
    }
    Ok(RunningApp {
        key: key.to_string(),
        app,
        pid: i64::from(pid),
        byard: text_field("byard")?,
        protocol: format!("{}.{}", protocol.0, protocol.1),
        compatible: protocol.0 == PROTOCOL.0,
        project: text_field("project")?,
        entry: text_field("entry")?,
        endpoint: text_field("endpoint")?,
    })
}

/// Whether a process is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// It is.
    Alive,
    /// It is not: its discovery file is left from a crash.
    Gone,
}

/// Whether the process `pid` is running. A process this user may not signal
/// still exists, so it counts as alive.
#[cfg(unix)]
#[must_use]
pub fn liveness(pid: u32) -> Liveness {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return Liveness::Gone;
    };
    match rustix::process::test_kill_process(pid) {
        Ok(()) | Err(rustix::io::Errno::PERM) => Liveness::Alive,
        Err(_) => Liveness::Gone,
    }
}

/// Without a cheap way to ask, every process counts as running here; the
/// inspect client finds out when it connects, and the app's own exit removes
/// its file.
#[cfg(not(unix))]
#[must_use]
pub fn liveness(_pid: u32) -> Liveness {
    Liveness::Alive
}

/// The apps whose discovery files are in `dir`, asking `alive` whether each
/// is still running. A file whose app is gone is removed, as RFC-0077 §1
/// asks of a client; a file that cannot be read is listed as a problem and
/// left alone. A name that does not end in `.json`, such as the temporary
/// name a file is written under before it is renamed, is not looked at.
pub fn scan(dir: &Path, alive: &dyn Fn(u32) -> Liveness) -> Listing {
    let mut listing = Listing::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // No directory yet is no app yet.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return listing,
        Err(e) => {
            listing.problems.push(
                DiscoveryError::Io {
                    path: dir.to_path_buf(),
                    reason: e.to_string(),
                }
                .to_string(),
            );
            return listing;
        }
    };
    for entry in entries.filter_map(Result::ok) {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        // Apps write the name in lower case: `.JSON` is not one of theirs.
        let json = Path::new(&name).extension().is_some_and(|e| e == "json");
        if !json || name.starts_with('.') {
            continue;
        }
        match read_one(&entry.path(), &name) {
            Ok(app) => {
                let pid = u32::try_from(app.pid).unwrap_or(0);
                if alive(pid) == Liveness::Gone {
                    // Another client may have removed it first.
                    let _ = std::fs::remove_file(entry.path());
                } else {
                    listing.apps.push(app);
                }
            }
            Err(e) => listing.problems.push(e.to_string()),
        }
    }
    listing
        .apps
        .sort_by(|a, b| a.app.cmp(&b.app).then(a.pid.cmp(&b.pid)));
    listing.problems.sort();
    listing
}

/// Reads and parses one file, refusing one too large to be a discovery file.
fn read_one(path: &Path, name: &str) -> Result<RunningApp, DiscoveryError> {
    let io = |e: std::io::Error| DiscoveryError::Io {
        path: path.to_path_buf(),
        reason: e.to_string(),
    };
    let meta = std::fs::symlink_metadata(path).map_err(io)?;
    if !meta.is_file() {
        return Err(DiscoveryError::Malformed {
            file: name.to_string(),
            reason: "not a regular file".to_string(),
        });
    }
    if meta.len() > MAX_FILE {
        return Err(DiscoveryError::Malformed {
            file: name.to_string(),
            reason: format!("{} bytes, larger than any discovery file", meta.len()),
        });
    }
    let text = std::fs::read_to_string(path).map_err(io)?;
    parse(name, &text)
}

#[cfg(test)]
mod tests;
