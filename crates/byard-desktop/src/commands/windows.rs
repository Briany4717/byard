//! The one instance of an app and its pipe, on Windows.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::PathBuf;
use std::time::Instant;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_SHARING_VIOLATION};
use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, SECURITY_IDENTIFICATION};

/// `app`, when it can be part of a file's name and of a pipe's.
fn plain(app: &str) -> io::Result<&str> {
    let is_plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ');
    if app.is_empty() || app.starts_with('.') || !app.chars().all(is_plain) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("`{app}` is no name for a file"),
        ));
    }
    Ok(app)
}

/// In the directory for passing files, which is each user's own.
fn file(app: &str) -> io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("byard-runtime");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{}.lock", plain(app)?)))
}

fn pipe(app: &str) -> io::Result<String> {
    Ok(format!(r"\\.\pipe\byard-commands-{}", plain(app)?))
}

/// That this process is the only instance of an app: a file that nobody else
/// can open to write. The system closes it when the process ends, however it
/// ends.
#[derive(Debug)]
pub struct Instance {
    _lock: File,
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
    /// When no file can be made in the user's directory for them.
    pub fn claim(app: &str) -> io::Result<Result<Self, u32>> {
        Ok(match claim(app)? {
            Claim::Ours(instance) => Ok(instance),
            Claim::Theirs(pid) => Err(pid),
        })
    }

    /// Takes the place of the instance that is running, which nothing here can
    /// ask to end: a program without a window has no way to be told.
    ///
    /// # Errors
    ///
    /// When there is one.
    pub fn replace(app: &str, _patience: std::time::Duration) -> io::Result<Self> {
        match claim(app)? {
            Claim::Ours(instance) => Ok(instance),
            Claim::Theirs(pid) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("on Windows it has to be ended first: it is process {pid}"),
            )),
        }
    }
}

pub(crate) fn claim(app: &str) -> io::Result<Claim> {
    let path = file(app)?;
    let ours = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(&path);
    match ours {
        Ok(mut lock) => {
            write!(lock, "{}", std::process::id())?;
            Ok(Claim::Ours(Instance { _lock: lock }))
        }
        Err(e) if e.raw_os_error() == i32::try_from(ERROR_SHARING_VIOLATION.0).ok() => {
            let pid = std::fs::read_to_string(&path).unwrap_or_default();
            // Not written yet, when it has only just begun.
            Ok(Claim::Theirs(pid.trim().parse().unwrap_or(0)))
        }
        Err(e) => Err(e),
    }
}

/// Waits until the process `pid` has ended, which here nobody tells: the place
/// is taken by the next instance that starts.
pub(super) async fn ended(_app: &str, _pid: u32) -> io::Result<()> {
    std::future::pending().await
}

/// The pipe callers come in by.
pub(super) struct Door {
    name: String,
    /// The end the next caller takes.
    next: NamedPipeServer,
}

impl Door {
    /// Fails when another program has the name already.
    pub fn open(app: &str) -> io::Result<Self> {
        let name = pipe(app)?;
        let next = options().first_pipe_instance(true).create(&name)?;
        Ok(Self { name, next })
    }

    /// The next caller. The pipe has the security a pipe has by itself: this
    /// user, the administrators and the system can write to it, and so call.
    pub async fn next(&mut self) -> io::Result<NamedPipeServer> {
        self.next.connect().await?;
        let after = options().create(&self.name)?;
        Ok(std::mem::replace(&mut self.next, after))
    }
}

fn options() -> ServerOptions {
    let mut options = ServerOptions::new();
    options.reject_remote_clients(true);
    options
}

/// Lets a caller that was answered go, once it has read the answer: it closes
/// its end then, and what is not read goes with the pipe.
pub(super) async fn let_go<T: tokio::io::AsyncRead + Unpin>(mut caller: T) -> io::Result<()> {
    let mut nothing = [0; 1];
    let read = tokio::io::AsyncReadExt::read(&mut caller, &mut nothing);
    let _ = tokio::time::timeout(super::wire::WAIT, read).await;
    Ok(())
}

/// Ends this process, which is there for one call, when that takes too long: a
/// read of a pipe has no end of its own.
pub(super) fn limit(app: &str) {
    let late = super::caller::late(app);
    std::thread::spawn(move || {
        std::thread::sleep(super::wire::WAIT);
        eprintln!("error: {late}");
        std::process::exit(i32::from(super::caller::LATE));
    });
}

/// A caller's line to the program.
pub(super) struct Line(File);

impl Line {
    pub fn open(app: &str) -> io::Result<Self> {
        let name = pipe(app)?;
        let until = Instant::now() + super::wire::WAIT;
        loop {
            // Whoever is at the other end learns who calls and cannot act for
            // them.
            let open = OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_IDENTIFICATION.0)
                .open(&name);
            match open {
                // Between one caller and the next there is no end to take.
                Err(e)
                    if e.raw_os_error() == i32::try_from(ERROR_PIPE_BUSY.0).ok()
                        && Instant::now() < until =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                open => return open.map(Self),
            }
        }
    }

    /// Nothing to do: see [`limit`].
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    pub fn wait_until(&self, _until: Instant) -> io::Result<()> {
        Ok(())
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
