//! A program that is running, and everything it starts (RFC-0080 §12).
//!
//! It has a process group of its own, or a job on Windows. When the [`Program`]
//! is dropped the whole group is asked to end, and made to a while later. What
//! it leaves running in its group when it ends by itself ends with it: nothing
//! a program started outlives the shell unless it was launched.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWriteExt as _, ReadBuf};
use tokio::sync::oneshot;

#[cfg(unix)]
mod guard;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

#[cfg(all(unix, feature = "terminal"))]
pub(crate) use system::{Leader, code};
pub(super) use system::{Supervisor, launch};

/// How long a group has between being asked to end and being made to.
pub(crate) const GRACE: Duration = Duration::from_secs(2);

/// A program to start.
pub(super) struct Start<'a> {
    /// The file, with no links.
    pub file: &'a Path,
    /// What it is called: its first argument.
    pub name: &'a str,
    pub args: &'a [String],
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    /// What it reads on its standard input, which is empty without it.
    pub stdin: Option<String>,
}

/// A program that is running.
pub(super) struct Program {
    pub stdout: Pipe<system::Read>,
    pub stderr: Pipe<system::Read>,
    /// What it still has to be told, and where.
    stdin: Option<(system::Write, String)>,
    running: system::Running,
    /// Ends each of the pipes.
    over: [oneshot::Sender<()>; 2],
}

/// What a program writes. It ends when nobody has the other end, and also a
/// while after the program did: something that left its group may keep it open
/// for as long as it lives.
pub(super) struct Pipe<R> {
    from: R,
    over: oneshot::Receiver<()>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Pipe<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        // What is there is read first, whatever happened to the program.
        match Pin::new(&mut self.from).poll_read(cx, buf) {
            Poll::Pending => {}
            Poll::Ready(read) => return Poll::Ready(read),
        }
        if self.over.is_terminated() {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.over).poll(cx).map(|_| Ok(()))
    }
}

/// How a program is attended to: what [`Program::attend`] needs once its pipes
/// are with whoever reads them.
pub(super) struct Attended {
    stdin: Option<(system::Write, String)>,
    running: system::Running,
    over: [oneshot::Sender<()>; 2],
}

impl Program {
    fn new(
        stdout: system::Read,
        stderr: system::Read,
        stdin: Option<(system::Write, String)>,
        running: system::Running,
    ) -> Self {
        let (out_over, out) = oneshot::channel();
        let (err_over, err) = oneshot::channel();
        Self {
            stdout: Pipe {
                from: stdout,
                over: out,
            },
            stderr: Pipe {
                from: stderr,
                over: err,
            },
            stdin,
            running,
            over: [out_over, err_over],
        }
    }

    /// What it writes, on its standard output and error, and the rest of it.
    pub fn apart(self) -> (Pipe<system::Read>, Pipe<system::Read>, Attended) {
        let attended = Attended {
            stdin: self.stdin,
            running: self.running,
            over: self.over,
        };
        (self.stdout, self.stderr, attended)
    }
}

impl Attended {
    /// Tells it what it has to read, waits until it ended and `reading`, which
    /// reads what it writes, is done, and gives its exit code.
    pub async fn attend(mut self, reading: impl Future<Output = ()>) -> io::Result<i64> {
        let mut read = std::pin::pin!(reading);
        let mut is_read = false;
        let code = {
            let stdin = self.stdin.take();
            let mut told = std::pin::pin!(async {
                if let Some((mut to, text)) = stdin {
                    // One that does not read it all is in its right.
                    let _ = to.write_all(text.as_bytes()).await;
                }
            });
            let mut is_told = false;
            loop {
                tokio::select! {
                    () = &mut told, if !is_told => is_told = true,
                    () = &mut read, if !is_read => is_read = true,
                    code = self.running.wait() => break code,
                }
            }
        };
        self.running.end_the_rest();
        if !is_read {
            let over = self.over;
            let late = async {
                tokio::time::sleep(GRACE).await;
                for pipe in over {
                    let _ = pipe.send(());
                }
                std::future::pending::<()>().await;
            };
            tokio::select! {
                () = read => {}
                () = late => {}
            }
        }
        code
    }
}
