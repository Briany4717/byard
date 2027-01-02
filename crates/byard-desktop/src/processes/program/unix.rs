//! Programs on Linux and macOS: a process group each, and the kernel to tell
//! when one ends.

use std::io;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;

use rustix::fd::OwnedFd;
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncWriteExt as _, Interest};
use tokio::net::unix::pipe;
use tokio::runtime::Handle;

use super::guard::Guard;
use super::{GRACE, Program, Start};
use crate::shared::spawn;

pub(in crate::processes) type Read = pipe::Receiver;
pub(in crate::processes) type Write = pipe::Sender;

/// Starts programs that end with the shell, however the shell ends.
#[derive(Default)]
pub(in crate::processes) struct Supervisor {
    guard: Arc<Guard>,
}

impl Supervisor {
    /// Called on the pool, which the program's pipes are read on.
    pub fn start(&self, start: Start<'_>) -> io::Result<Program> {
        let child = command(&start)
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // From here on whatever fails ends the program too.
        let mut running = Running::new(child, &self.guard)?;
        let Some(child) = running.leader.as_mut().map(|leader| &mut leader.child) else {
            return Err(io::Error::other("the program was let go"));
        };
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(io::Error::other("the program has no output"));
        };
        let stdin = told(child, start.stdin)?;
        Ok(Program::new(
            pipe::Receiver::from_owned_fd(stdout.into())?,
            pipe::Receiver::from_owned_fd(stderr.into())?,
            stdin,
            running,
        ))
    }
}

/// The command both a program that is attended and one that is launched begin
/// from.
fn command(start: &Start<'_>) -> Command {
    let mut command = Command::new(start.file);
    command
        .arg0(start.name)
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

fn told(child: &mut Child, text: Option<String>) -> io::Result<Option<(Write, String)>> {
    let Some((stdin, text)) = child.stdin.take().zip(text) else {
        return Ok(None);
    };
    Ok(Some((pipe::Sender::from_owned_fd(stdin.into())?, text)))
}

/// Starts a program in a session of its own, which nothing here ends.
#[allow(unsafe_code)]
pub(in crate::processes) fn launch(start: Start<'_>) -> io::Result<()> {
    let mut command = command(&start);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: `setsid` is one system call, with no memory and no lock, which is
    // what may be done between a fork and an exec.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let stdin = told(&mut child, start.stdin)?;
    let mut leader = Leader::new(child)?;
    // Somebody has to take note of its end for as long as the shell runs. After
    // that the system does.
    spawn(async move {
        if let Some((mut to, text)) = stdin {
            let _ = to.write_all(text.as_bytes()).await;
        }
        let _ = leader.wait().await;
    });
    Ok(())
}

/// The process that was started, and what tells of its end.
pub(crate) struct Leader {
    child: Child,
    ended: AsyncFd<OwnedFd>,
}

impl Leader {
    /// Called on the pool.
    pub fn new(mut child: Child) -> io::Result<Self> {
        match ended(&child) {
            Ok(ended) => Ok(Self { child, ended }),
            Err(e) => {
                // Nobody could say when it ends, so it is not started at all.
                let _ = kill_process_group(pid(&child)?, Signal::KILL);
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    }

    /// Its group, which has its number when it leads one.
    #[cfg(any(feature = "terminal", feature = "guest"))]
    pub fn group(&self) -> io::Result<Pid> {
        pid(&self.child)
    }

    /// Waits until it ends. Waiting again after that gives the same.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            let mut ready = self.ended.readable().await?;
            if cfg!(not(target_os = "linux")) {
                // Told a moment before it can be asked.
                return self.child.wait();
            }
            ready.clear_ready();
        }
    }
}

/// The exit code of a program: for one that a signal ended, 128 and the signal,
/// as a shell has it.
pub(crate) fn code(status: ExitStatus) -> i64 {
    let signal = || status.signal().map_or(-1, |signal| 128 + signal);
    i64::from(status.code().unwrap_or_else(signal))
}

/// What can be read once `child` has ended, which nobody has taken note of yet.
pub(super) fn ended(child: &Child) -> io::Result<AsyncFd<OwnedFd>> {
    AsyncFd::with_interest(crate::ending::of(pid(child)?)?, Interest::READABLE)
}

fn pid(child: &Child) -> io::Result<Pid> {
    i32::try_from(child.id())
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::other("the process has no number"))
}

/// A program and everything in its group.
pub(super) struct Running {
    /// The first of the group, until somebody else sees to its end.
    leader: Option<Leader>,
    /// The group, which has its leader's number.
    group: Pid,
    guard: Arc<Guard>,
    pool: Handle,
}

impl Running {
    fn new(child: Child, guard: &Arc<Guard>) -> io::Result<Self> {
        let group = pid(&child)?;
        let leader = Leader::new(child)?;
        guard.watch(group);
        Ok(Self {
            leader: Some(leader),
            group,
            guard: Arc::clone(guard),
            pool: Handle::current(),
        })
    }

    /// Waits until the program ends and gives its exit code.
    pub async fn wait(&mut self) -> io::Result<i64> {
        let Some(leader) = &mut self.leader else {
            return Err(io::Error::other("the program was let go"));
        };
        leader.wait().await.map(code)
    }

    /// Ends what is left of the group. For once the program itself has ended.
    pub fn end_the_rest(&mut self) {
        let Some(leader) = self.leader.take() else {
            return;
        };
        // Nothing, nearly always. The number cannot be another group's yet: the
        // kernel goes through all of them before it gives one again.
        if test_kill_process_group(self.group).is_err() {
            self.guard.release(self.group);
            return;
        }
        let _ = kill_process_group(self.group, Signal::TERM);
        // With the pool gone the guard does what is left.
        self.pool
            .spawn(make_end(leader, self.group, Arc::clone(&self.guard)));
    }
}

/// Dropped with the view that asked for it, with the call, or with the shell.
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(leader) = self.leader.take() {
            let _ = kill_process_group(self.group, Signal::TERM);
            self.pool
                .spawn(make_end(leader, self.group, Arc::clone(&self.guard)));
        }
    }
}

/// Waits for a group that was asked to end, and ends it when it does not.
async fn make_end(mut leader: Leader, group: Pid, guard: Arc<Guard>) {
    let end = tokio::time::Instant::now() + GRACE;
    let _ = tokio::time::timeout_at(end, leader.wait()).await;
    if test_kill_process_group(group).is_ok() {
        tokio::time::sleep_until(end).await;
        let _ = kill_process_group(group, Signal::KILL);
        let _ = leader.wait().await;
    }
    guard.release(group);
}
