//! A Unix socket, mode `0600`, in a directory of mode `0700` that the user
//! owns, with the uid of every peer checked.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::failed;

/// A connection the server accepted.
pub type ServerStream = tokio::net::UnixStream;
/// A connection Glowjar opened.
pub type ClientStream = tokio::net::UnixStream;

/// The listening socket. Removed when dropped.
#[derive(Debug)]
pub struct Listener {
    inner: tokio::net::UnixListener,
    path: PathBuf,
    uid: u32,
}

/// Listens on `<dir>/<stem>.sock`; `dir` must have passed
/// `byard_inspect_protocol::discovery::prepare_dir`. Needs the runtime it
/// will be polled on. Returns the listener and its endpoint, the socket's
/// path.
///
/// # Errors
///
/// When a socket of that name still answers (another server is running
/// there), or the socket cannot be made.
pub fn bind(dir: &Path, stem: &str) -> io::Result<(Listener, String)> {
    let path = dir.join(format!("{stem}.sock"));
    let place = path.to_string_lossy().into_owned();
    if path.exists() {
        // A socket that still answers belongs to a server that is running.
        if std::os::unix::net::UnixStream::connect(&path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("another server listens on {place}"),
            ));
        }
        fs::remove_file(&path).map_err(|e| failed("remove a stale socket", &place, &e))?;
    }
    let listener =
        std::os::unix::net::UnixListener::bind(&path).map_err(|e| failed("listen", &place, &e))?;
    // The directory already keeps other users out; the socket's own mode is
    // the second lock.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .map_err(|e| failed("set the socket's mode", &place, &e))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| failed("listen", &place, &e))?;
    let inner =
        tokio::net::UnixListener::from_std(listener).map_err(|e| failed("listen", &place, &e))?;
    Ok((
        Listener {
            inner,
            path,
            uid: rustix::process::getuid().as_raw(),
        },
        place,
    ))
}

impl Listener {
    /// The next connection from a process of this user. A peer of another
    /// user is closed before a byte is read from it.
    ///
    /// # Errors
    ///
    /// The listener's own error.
    pub async fn accept(&mut self) -> io::Result<ServerStream> {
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

/// Connects to the socket at `endpoint`, which server `pid` listens on.
/// The directory's check already says whose socket it is.
///
/// # Errors
///
/// When nothing listens there.
pub async fn connect(endpoint: &str, _pid: u32) -> io::Result<ClientStream> {
    tokio::net::UnixStream::connect(endpoint)
        .await
        .map_err(|e| failed("connect", endpoint, &e))
}
