//! The pair of descriptors between a terminal and its program, on Linux and
//! macOS.

use std::collections::VecDeque;
use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use alacritty_terminal::vte::ansi::Processor;
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use rustix::io::{Errno, FdFlags, fcntl_setfd, ioctl_fionbio};
use rustix::process::{Signal, kill_process_group};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{
    InputModes, OptionalActions, Winsize, tcgetattr, tcgetpgrp, tcsetattr, tcsetwinsize,
};
use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc::UnboundedReceiver;

use super::session::{Attended, Begin, Order};
use super::{Allowed, Size};
use crate::ServiceError;
use crate::processes::program::{GRACE, Leader, code};

/// As much as a terminal gives in one read on Linux.
const CHUNK: usize = 4096;
/// How many of them are taken before others on the pool have their turn.
const TURNS: usize = 16;

/// A program that runs in a terminal.
pub(super) struct Running {
    pty: AsyncFd<OwnedFd>,
    program: Leader,
    /// What was typed and the program has not taken yet.
    typed: VecDeque<u8>,
    /// Whether somebody has the other end.
    reading: bool,
}

/// What became of reading what the program wrote.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Read {
    More,
    Nothing,
    Over,
}

/// Starts what `begin` says, with a terminal of its own to lead. Called on the
/// pool.
pub(super) fn run(begin: &Begin, allowed: &Allowed) -> Result<Running, ServiceError> {
    let shell;
    let (name, args) = if let Some((name, args)) = begin.program.command.split_first() {
        (name, args)
    } else {
        let own = std::env::var("SHELL").ok().filter(|own| !own.is_empty());
        shell = own.unwrap_or_else(|| String::from("/bin/sh"));
        (&shell, &[] as &[String])
    };
    let file = allowed.programs.check(name)?;
    let cwd = if begin.program.cwd.is_empty() {
        home()
    } else {
        Some(crate::paths::expand(&begin.program.cwd, &allowed.project)?)
    };
    let started = || -> io::Result<Running> {
        let (ours, theirs) = pair(begin.size)?;
        let mut command = Command::new(file);
        command
            .arg0(name)
            .args(args)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(rustix::io::fcntl_dupfd_cloexec(&theirs, 3)?))
            .stdout(Stdio::from(rustix::io::fcntl_dupfd_cloexec(&theirs, 3)?))
            .stderr(Stdio::from(theirs));
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        lead(&mut command);
        let child = command.spawn()?;
        // It has our copies of the other end, and nobody would be told when the
        // program lets go of its own.
        drop(command);
        Ok(Running {
            program: Leader::new(child)?,
            pty: AsyncFd::new(ours)?,
            typed: VecDeque::new(),
            reading: true,
        })
    };
    started().map_err(|e| ServiceError::refused(format!("`{name}` was not started: {e}")))
}

/// Where a terminal opens with nothing said, which is where a person's things
/// are and not where the shell happened to start.
fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| home.is_dir())
}

/// What a terminal sends to its programs. One that whoever started the app had it
/// ignore, as a script does of what it leaves running, would be ignored by them too,
/// and Ctrl+C would do nothing.
const SIGNALS: [libc::c_int; 7] = [
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTERM,
    libc::SIGTSTP,
    libc::SIGTTIN,
    libc::SIGTTOU,
];

/// Has the program lead a session whose terminal is its standard input.
#[allow(unsafe_code)]
fn lead(command: &mut Command) {
    // SAFETY: each is one system call, with no memory and no lock, which is what
    // may be done between a fork and an exec.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
            for signal in SIGNALS {
                libc::signal(signal, libc::SIG_DFL);
            }
            Ok(())
        });
    }
}

/// The two ends of a terminal of `size`: ours, and the program's.
fn pair(size: Size) -> io::Result<(OwnedFd, OwnedFd)> {
    let ours = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    fcntl_setfd(&ours, FdFlags::CLOEXEC)?;
    ioctl_fionbio(&ours, true)?;
    grantpt(&ours)?;
    unlockpt(&ours)?;
    let name = ptsname(&ours, Vec::new())?;
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let theirs = rustix::fs::open(name.as_c_str(), flags, Mode::empty())?;
    let mut modes = tcgetattr(&theirs)?;
    // So that erasing a letter with an accent erases one.
    modes.input_modes |= InputModes::IUTF8;
    tcsetattr(&theirs, OptionalActions::Now, &modes)?;
    tcsetwinsize(&theirs, Winsize::from(size))?;
    Ok((ours, theirs))
}

impl From<Size> for Winsize {
    fn from(size: Size) -> Self {
        Self {
            ws_row: size.lines,
            ws_col: size.columns,
            ws_xpixel: size.width(),
            ws_ypixel: size.height(),
        }
    }
}

impl Running {
    /// Goes on until the program ends, whose exit code it gives, or until the
    /// view is gone.
    pub async fn follow(
        mut self,
        view: &Attended,
        parser: &mut Processor,
        orders: &mut UnboundedReceiver<Order>,
    ) -> Option<i64> {
        loop {
            // A program may hold what it draws until it has drawn it all.
            let held = parser.sync_timeout().sync_timeout();
            tokio::select! {
                order = orders.recv() => match order {
                    Some(Order::Type(bytes)) => self.typed.extend(bytes),
                    Some(Order::Size(size)) => {
                        let _ = tcsetwinsize(self.pty.get_ref(), Winsize::from(size));
                    }
                    None => {
                        self.end().await;
                        return None;
                    }
                },
                ready = self.pty.writable(), if !self.typed.is_empty() => {
                    let Ok(mut ready) = ready else { continue };
                    match rustix::io::write(self.pty.get_ref(), self.typed.as_slices().0) {
                        Ok(written) => drop(self.typed.drain(..written)),
                        Err(Errno::AGAIN) => ready.clear_ready(),
                        Err(Errno::INTR) => {}
                        Err(_) => self.typed.clear(),
                    }
                }
                ready = self.pty.readable(), if self.reading => {
                    let Ok(mut ready) = ready else { continue };
                    let read = read(&self.pty, &mut self.typed, view, parser);
                    if read == Read::Nothing {
                        ready.clear_ready();
                    }
                    self.reading = read != Read::Over;
                }
                () = until(held), if held.is_some() => {
                    parser.stop_sync(&mut *view.session.screen.lock());
                    view.tell();
                }
                ended = self.program.wait() => {
                    // What it wrote last is there already. What it left running
                    // may go on writing for ever, and is not waited for.
                    while self.reading
                        && read(&self.pty, &mut self.typed, view, parser) == Read::More {}
                    return Some(ended.map_or(-1, code));
                }
            }
        }
    }

    /// Ends the program as closing the window of a terminal does, and makes one
    /// that stays.
    async fn end(mut self) {
        let group = self.program.group().ok();
        // What runs in front may be another group than the shell's.
        let front = tcgetpgrp(self.pty.get_ref()).ok();
        drop(self.pty);
        for group in [group, front].into_iter().flatten() {
            let _ = kill_process_group(group, Signal::HUP);
        }
        if tokio::time::timeout(GRACE, self.program.wait())
            .await
            .is_err()
        {
            if let Some(group) = group {
                let _ = kill_process_group(group, Signal::KILL);
            }
            let _ = self.program.wait().await;
        }
    }
}

/// Puts on the screen what the program wrote, and in `typed` what it is
/// answered.
fn read(
    pty: &AsyncFd<OwnedFd>,
    typed: &mut VecDeque<u8>,
    view: &Attended,
    parser: &mut Processor,
) -> Read {
    let mut bytes = [0; CHUNK];
    let mut became = Read::More;
    let mut shown = false;
    for _ in 0..TURNS {
        match rustix::io::read(pty.get_ref(), &mut bytes) {
            Ok(0) => became = Read::Over,
            Ok(count) => {
                parser.advance(&mut *view.session.screen.lock(), &bytes[..count]);
                shown = true;
                continue;
            }
            Err(Errno::AGAIN) => became = Read::Nothing,
            Err(Errno::INTR) => continue,
            // Linux says so when nobody has the other end.
            Err(_) => became = Read::Over,
        }
        break;
    }
    if shown {
        typed.extend(view.session.told().answers());
        view.tell();
    }
    became
}

async fn until(held: Option<std::time::Instant>) {
    if let Some(held) = held {
        tokio::time::sleep_until(held.into()).await;
    }
}
