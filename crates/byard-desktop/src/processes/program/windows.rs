//! Programs on Windows: a job each, which the system ends with the shell.

#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle, RawHandle};
use std::process::Stdio;

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

use super::{Program, Start};

/// Its standard output or its error, which are two types here.
pub(in crate::processes) enum Read {
    Out(ChildStdout),
    Err(ChildStderr),
}
pub(in crate::processes) type Write = ChildStdin;

impl tokio::io::AsyncRead for Read {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Out(out) => std::pin::Pin::new(out).poll_read(cx, buf),
            Self::Err(err) => std::pin::Pin::new(err).poll_read(cx, buf),
        }
    }
}

/// Starts programs that end with the shell, however the shell ends.
#[derive(Default)]
pub(in crate::processes) struct Supervisor {}

impl Supervisor {
    // The system does here what a guard does on Unix, and that one has a place.
    #[allow(clippy::unused_self)]
    pub fn start(&self, start: Start<'_>) -> io::Result<Program> {
        let job = Job::new()?;
        let mut child = command(&start)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()?;
        // What the program starts before this line is not in the job. It has
        // hardly been loaded by now.
        if let Some(process) = child.raw_handle() {
            job.take(process)?;
        }
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(io::Error::other("the program has no output"));
        };
        let stdin = child.stdin.take().zip(start.stdin);
        Ok(Program::new(
            Read::Out(stdout),
            Read::Err(stderr),
            stdin,
            Running { child, job },
        ))
    }
}

fn command(start: &Start<'_>) -> Command {
    let mut command = Command::new(start.file);
    command
        .args(start.args)
        .envs(&start.env)
        .stdin(if start.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    if let Some(cwd) = &start.cwd {
        command.current_dir(cwd);
    }
    command
}

/// Starts a program that nothing here ends.
pub(in crate::processes) fn launch(start: Start<'_>) -> io::Result<()> {
    use tokio::io::AsyncWriteExt as _;

    let mut child = command(&start)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NEW_PROCESS_GROUP.0)
        .spawn()?;
    if let Some((mut to, text)) = child.stdin.take().zip(start.stdin) {
        tokio::spawn(async move {
            let _ = to.write_all(text.as_bytes()).await;
        });
    }
    Ok(())
}

/// A program and everything it started.
pub(super) struct Running {
    child: Child,
    job: Job,
}

impl Running {
    pub async fn wait(&mut self) -> io::Result<i64> {
        Ok(i64::from(self.child.wait().await?.code().unwrap_or(-1)))
    }

    /// There is no asking here: a program without a window has nothing to be
    /// asked through.
    pub fn end_the_rest(&mut self) {
        self.job.end();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.job.end();
    }
}

/// Processes that end together, and at the latest when the job is closed, which
/// the system does for a program that ends in any way.
struct Job(OwnedHandle);

impl Job {
    fn new() -> io::Result<Self> {
        // SAFETY: plain call, with no attributes and no name.
        let job = unsafe { CreateJobObjectW(None, None) }.map_err(io::Error::other)?;
        // SAFETY: the handle was just made and nothing else owns it.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(job.0) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = u32::try_from(size_of_val(&limits)).unwrap_or(0);
        // SAFETY: `limits` is what this class of information is, with its size,
        // and lives for the call.
        unsafe {
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size,
            )
        }
        .map_err(io::Error::other)?;
        Ok(job)
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    fn take(&self, process: RawHandle) -> io::Result<()> {
        // SAFETY: both handles are open for the call.
        unsafe { AssignProcessToJobObject(self.handle(), HANDLE(process)) }
            .map_err(io::Error::other)
    }

    fn end(&self) {
        // An error is a job with nothing in it.
        // SAFETY: the handle is open for the call.
        let _ = unsafe { TerminateJobObject(self.handle(), 1) };
    }
}
