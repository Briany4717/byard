//! Where the files a program names are read from (RFC-0082 §4).
//!
//! On native targets a name is a path and the file is on the disk. In a page
//! there is no disk: the host gives the interpreter the address its assets are
//! served under as its asset root, so the names that reach here are URLs. A
//! small file came with the program and is already here
//! ([`carry`](self::carry)); any other is fetched when something first draws
//! it.

use std::io;
use std::path::{Path, PathBuf};

use bytes::Bytes;

/// Reads `path` without holding the thread: on the runtime's blocking pool,
/// or on this thread when there is no runtime to hand it to.
///
/// # Errors
///
/// Whatever reading it said.
#[cfg(not(target_family = "wasm"))]
pub async fn read(path: PathBuf) -> io::Result<Bytes> {
    let read = move || std::fs::read(path).map(Bytes::from);
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime.spawn_blocking(read).await?,
        Err(_) => read(),
    }
}

/// Reads `path` on this thread, which must not be one that draws.
///
/// # Errors
///
/// Whatever reading it said.
#[cfg(not(target_family = "wasm"))]
pub fn read_here(path: &Path) -> io::Result<Bytes> {
    std::fs::read(path).map(Bytes::from)
}

#[cfg(target_family = "wasm")]
thread_local! {
    /// The files that came with the programs of this page.
    static CARRIED: std::cell::RefCell<std::collections::HashMap<PathBuf, Bytes>> =
        std::cell::RefCell::default();
}

/// Makes `path` readable without asking a server for it.
#[cfg(target_family = "wasm")]
pub fn carry(path: PathBuf, bytes: Bytes) {
    CARRIED.with_borrow_mut(|carried| carried.insert(path, bytes));
}

/// Reads `path`, which has to have come with the program.
///
/// # Errors
///
/// [`io::ErrorKind::NotFound`] when it did not.
#[cfg(target_family = "wasm")]
pub fn read_here(path: &Path) -> io::Result<Bytes> {
    CARRIED
        .with_borrow(|carried| carried.get(path).map(|bytes| bytes.slice(..)))
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// Reads `path`, a URL: from what came with the program, or else from the
/// server.
///
/// # Errors
///
/// [`io::ErrorKind::NotFound`] when the server says it has no such file, and
/// [`io::ErrorKind::Other`] with the browser's words when it cannot be asked.
#[cfg(target_family = "wasm")]
pub async fn read(path: PathBuf) -> io::Result<Bytes> {
    use crate::fetch::{Request, fetch};

    if let Ok(bytes) = read_here(&path) {
        return Ok(bytes);
    }
    let url = path.display().to_string();
    let answer = fetch(Request::get(url)).await.map_err(io::Error::other)?;
    match answer.status {
        200..=299 => Ok(answer.body),
        404 | 410 => Err(io::ErrorKind::NotFound.into()),
        status => Err(io::Error::other(format!("the server answered {status}"))),
    }
}
