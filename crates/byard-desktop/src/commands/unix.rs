//! The one instance of an app and its socket, on Linux and macOS.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use byard_shared::paths::runtime_dir;
use byard_shared::peer_cred::verify_peer_uid;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::fs::{FlockOperation, Mode, OFlags, fcntl_lock};
use rustix::io::Errno;
use rustix::process::{Flock, FlockType, Pid, Signal, fcntl_getlk, kill_process};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::net::{UnixListener, UnixStream};

/// The file `app` has in the directory only this user can enter.
fn file(app: &str, kind: &str) -> io::Result<PathBuf> {
    let plain = !app.is_empty()
        && !app.starts_with('.')
        && !app.contains(|c: char| c == '/' || c.is_control());
    if !plain {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("`{app}` is no name for a file"),
        ));
    }
    Ok(runtime_dir()?.join(format!("{app}.{kind}")))
}

/// What the instances of this process hold. The locks of a file belong to the
/// process, which could take one twice and would lose it with either.
static HELD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn held() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// That this process is the only instance of an app. The kernel lets go of it
/// when the process ends, however it ends.
#[derive(Debug)]
pub struct Instance {
    path: PathBuf,
    lock: Option<OwnedFd>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let mut held = held();
        self.lock = None;
        held.remove(&self.path);
    }
}

pub(crate) enum Claim {
    Ours(Instance),
    /// The process that is it already.
    Theirs(u32),
}

impl Instance {
    /// Makes this process the only instance of `app`, or gives the number of
    /// the process that is.
    ///
    /// # Errors
    ///
    /// When there is no directory for this user alone, or no file can be made in
    /// it.
    pub fn claim(app: &str) -> io::Result<Result<Self, u32>> {
        Ok(match claim(app)? {
            Claim::Ours(instance) => Ok(instance),
            Claim::Theirs(pid) => Err(pid),
        })
    }

    /// Asks the instance of `app` that is running to end, waits for it, and
    /// takes its place.
    ///
    /// # Errors
    ///
    /// When it does not end in `patience`, or it cannot be asked.
    pub fn replace(app: &str, patience: Duration) -> io::Result<Self> {
        let until = Instant::now() + patience;
        let mut asked = None;
        loop {
            let pid = match claim(app)? {
                Claim::Ours(instance) => return Ok(instance),
                Claim::Theirs(pid) => pid,
            };
            let Some(process) = process(pid).filter(|_| pid != std::process::id()) else {
                return Err(io::Error::other("this process is that instance"));
            };
            let ended = match crate::ending::of(process) {
                Ok(ended) => ended,
                Err(e) if is_gone(&e) => continue,
                Err(e) => return Err(e),
            };
            // The lock is still that process's, so the number was too when the
            // descriptor was made.
            if !matches!(claim(app)?, Claim::Theirs(still) if still == pid) {
                continue;
            }
            if asked != Some(pid) {
                kill_process(process, Signal::TERM)?;
                asked = Some(pid);
            }
            if !readable(&ended, until)? {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("process {pid} was asked to end and has not"),
                ));
            }
        }
    }
}

pub(crate) fn claim(app: &str) -> io::Result<Claim> {
    let path = file(app, "lock")?;
    let mut held = held();
    if held.contains(&path) {
        return Ok(Claim::Theirs(std::process::id()));
    }
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let lock = rustix::fs::open(&path, flags, Mode::RUSR | Mode::WUSR)?;
    loop {
        match fcntl_lock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(Errno::ACCESS | Errno::AGAIN) => {}
            Err(e) => return Err(e.into()),
        }
        let theirs = fcntl_getlk(&lock, &Flock::from(FlockType::WriteLock))?;
        if let Some(pid) = theirs.and_then(|theirs| theirs.pid) {
            return Ok(Claim::Theirs(pid.as_raw_nonzero().get().unsigned_abs()));
        }
        // It ended between the two questions.
    }
    held.insert(PathBuf::from(path.as_path()));
    Ok(Claim::Ours(Instance {
        path,
        lock: Some(lock),
    }))
}

fn process(pid: u32) -> Option<Pid> {
    i32::try_from(pid).ok().and_then(Pid::from_raw)
}

fn is_gone(error: &io::Error) -> bool {
    error.raw_os_error() == Some(Errno::SRCH.raw_os_error())
}

/// Whether `fd` can be read before `until`.
fn readable(fd: &OwnedFd, until: Instant) -> io::Result<bool> {
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).map_err(io::Error::other)?;
        match poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&left)) {
            Ok(ready) => return Ok(ready > 0),
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Waits until the process `pid`, the instance of `app`, has ended.
pub(super) async fn ended(app: &str, pid: u32) -> io::Result<()> {
    if pid == std::process::id() {
        // Another part of this process has it, and keeps it.
        std::future::pending::<()>().await;
    }
    let Some(process) = process(pid) else {
        return Ok(());
    };
    let ended = match crate::ending::of(process) {
        Ok(ended) => AsyncFd::with_interest(ended, Interest::READABLE)?,
        Err(e) if is_gone(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    if matches!(claim(app)?, Claim::Theirs(still) if still == pid) {
        let _ = ended.readable().await?;
    }
    Ok(())
}

/// The socket callers come in by, there for as long as this is.
pub(super) struct Door {
    path: PathBuf,
    socket: UnixListener,
}

impl Door {
    /// For the one instance of `app` only: one that is there already is of a
    /// process that has ended.
    pub fn open(app: &str) -> io::Result<Self> {
        let path = file(app, "sock")?;
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let socket = UnixListener::bind(&path)?;
        Ok(Self { path, socket })
    }

    /// The next caller, once it is known to be this user.
    pub async fn next(&mut self) -> io::Result<UnixStream> {
        let (caller, _) = self.socket.accept().await?;
        let caller = caller.into_std()?;
        verify_peer_uid(&caller)?;
        UnixStream::from_std(caller)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Lets a caller that was answered go.
pub(super) async fn let_go<T: tokio::io::AsyncWrite + Unpin>(mut caller: T) -> io::Result<()> {
    tokio::io::AsyncWriteExt::shutdown(&mut caller).await
}

/// Nothing to do: see [`Line::wait_until`].
pub(super) const fn limit(_app: &str) {}

/// A caller's line to the program.
pub(super) struct Line(std::os::unix::net::UnixStream);

impl Line {
    pub fn open(app: &str) -> io::Result<Self> {
        let program = std::os::unix::net::UnixStream::connect(file(app, "sock")?)?;
        verify_peer_uid(&program)?;
        program.set_write_timeout(Some(super::wire::WAIT))?;
        Ok(Self(program))
    }

    /// Has the next read end at `until`.
    pub fn wait_until(&self, until: Instant) -> io::Result<()> {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.set_read_timeout(Some(left))
    }
}

impl Read for Line {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
