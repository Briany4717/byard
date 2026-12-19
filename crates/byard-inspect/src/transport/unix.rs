//! A Unix socket, mode `0600`, in a directory of mode `0700` that the user
//! owns, with the uid of every peer checked.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::StartError;

/// Makes `dir` if it is not there, mode `0700`, and checks one that is: a
/// directory (not a link to one), owned by this user, that grants nothing to
/// the group or to others. A directory in `/tmp` someone else made first is
/// how a socket gets hijacked.
pub(crate) fn prepare_dir(dir: &Path) -> Result<(), StartError> {
    match DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(source) => {
            return Err(StartError::Io {
                what: "create the inspect directory",
                path: dir.to_path_buf(),
                source,
            });
        }
    }
    let meta = fs::symlink_metadata(dir).map_err(|source| StartError::Io {
        what: "read the inspect directory",
        path: dir.to_path_buf(),
        source,
    })?;
    let unsafe_dir = |why| StartError::UnsafeDirectory {
        path: dir.to_path_buf(),
        why,
    };
    if !meta.file_type().is_dir() {
        return Err(unsafe_dir("it is not a directory"));
    }
    if meta.uid() != rustix::process::getuid().as_raw() {
        return Err(unsafe_dir("another user owns it"));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(unsafe_dir("other users may open it (its mode is not 0700)"));
    }
    Ok(())
}

/// The listening socket. Removed when dropped.
pub(crate) struct Listener {
    inner: tokio::net::UnixListener,
    path: PathBuf,
    uid: u32,
}

/// Listens on `<dir>/<stem>.sock`. Needs the runtime it will be polled on.
/// Returns the listener and its endpoint, the socket's path.
pub(crate) fn bind(dir: &Path, stem: &str) -> Result<(Listener, String), StartError> {
    let path = dir.join(format!("{stem}.sock"));
    let io_error = |what, source| StartError::Io {
        what,
        path: path.clone(),
        source,
    };
    if path.exists() {
        // A socket that still answers belongs to a server that is running.
        if std::os::unix::net::UnixStream::connect(&path).is_ok() {
            return Err(StartError::InUse { path });
        }
        fs::remove_file(&path).map_err(|e| io_error("remove a stale socket", e))?;
    }
    let std_listener =
        std::os::unix::net::UnixListener::bind(&path).map_err(|e| io_error("listen", e))?;
    // The directory already keeps other users out; the socket's own mode is
    // the second lock.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .map_err(|e| io_error("set the socket's mode", e))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|e| io_error("listen", e))?;
    let inner =
        tokio::net::UnixListener::from_std(std_listener).map_err(|e| io_error("listen", e))?;
    let endpoint = path.to_string_lossy().into_owned();
    Ok((
        Listener {
            inner,
            path,
            uid: rustix::process::getuid().as_raw(),
        },
        endpoint,
    ))
}

impl Listener {
    /// The next connection from a process of this user. A peer of another
    /// user is closed before a byte is read from it.
    pub(crate) async fn accept(&mut self) -> io::Result<tokio::net::UnixStream> {
        loop {
            let (stream, _) = self.inner.accept().await?;
            match stream.peer_cred() {
                Ok(cred) if cred.uid() == self.uid => return Ok(stream),
                _ => drop(stream),
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
