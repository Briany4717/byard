//! The place where X11 programs knock.
//!
//! The server they need takes more memory than most programs, so it is started when
//! the first one comes and ends a little after the last one goes. Until then only
//! its sockets are open, under a display number that is ours from before the process
//! had threads, when it could still put it in its environment.

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};

use rustix::process::{Pid, getpid, test_kill_process};

/// The name of the server.
const SERVER: &str = "Xwayland";

/// Where its sockets are.
const SOCKETS: &str = "/tmp/.X11-unix";

/// The most displays looked at for a free one.
const MOST: u32 = 33;

/// Whether there is a server to start.
pub(crate) fn has_server() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(SERVER).is_file()))
}

fn lock_of(number: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/.X{number}-lock"))
}

/// Takes the first display that nobody has, for as long as this process runs.
pub(crate) fn take() -> Option<u32> {
    (0..MOST).find(|number| lock(&lock_of(*number)))
}

/// Writes who has a display, unless somebody that runs has it.
fn lock(path: &Path) -> bool {
    let new = || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o444)
            .open(path)
    };
    let mine = getpid().as_raw_nonzero().get();
    let file = match new() {
        Ok(file) => Some(file),
        Err(_) => match holder(path) {
            Some(pid) if pid == mine => return true,
            // One that is not there any more left it.
            Some(pid) if !runs(pid) => {
                let _ = std::fs::remove_file(path);
                new().ok()
            }
            _ => None,
        },
    };
    file.is_some_and(|mut file| writeln!(file, "{mine:>10}").is_ok())
}

fn holder(path: &Path) -> Option<i32> {
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .read_to_string(&mut text)
        .ok()?;
    text.trim().parse().ok()
}

fn runs(pid: i32) -> bool {
    // Somebody else's process is one that runs too, and says that it is not ours.
    Pid::from_raw(pid).is_none_or(|pid| test_kill_process(pid) != Err(rustix::io::Errno::SRCH))
}

/// The open sockets of a display.
pub(crate) struct Door {
    number: u32,
    /// In the file system and by name alone, which are the two ways programs look.
    pub(crate) sockets: Vec<UnixListener>,
    /// Where the server is called by what starts it with these sockets.
    starter: Option<PathBuf>,
}

impl Door {
    /// Opens the sockets of a display that [`take`] gave.
    pub(crate) fn open(number: u32) -> std::io::Result<Self> {
        let all = Path::new(SOCKETS);
        if !all.is_dir() {
            std::fs::DirBuilder::new().mode(0o1777).create(all)?;
        }
        let path = all.join(format!("X{number}"));
        // What is there is of one that is gone: the lock is ours.
        let _ = std::fs::remove_file(&path);
        let named = SocketAddr::from_abstract_name(path.as_os_str().as_encoded_bytes())?;
        Ok(Self {
            number,
            sockets: vec![UnixListener::bind(&path)?, UnixListener::bind_addr(&named)?],
            starter: None,
        })
    }

    /// The directory to look for the server in, so that it is started with the
    /// sockets `fds` too.
    ///
    /// Smithay starts it by its name, with sockets that it opens then. The program
    /// that knocked already waits at ours.
    pub(crate) fn starter(&mut self, fds: &[i32]) -> std::io::Result<OsString> {
        let run = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set")
        })?;
        let dir = Path::new(&run).join(format!("byard-x11-{}", self.number));
        if !dir.is_dir() {
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        let more = fds.iter().fold(String::new(), |all, fd| {
            all + " -listenfd " + &fd.to_string()
        });
        let script = format!(
            "#!/bin/sh\nPATH=\"$BYARD_PATH\"\nunset BYARD_PATH\nexec {SERVER} \"$@\"{more} -terminate 10\n"
        );
        let file = dir.join(SERVER);
        let _ = std::fs::remove_file(&file);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&file)?
            .write_all(script.as_bytes())?;
        let found = dir.as_os_str().to_os_string();
        self.starter = Some(dir);
        Ok(found)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(format!("{SOCKETS}/X{}", self.number));
        let _ = std::fs::remove_file(lock_of(self.number));
        if let Some(dir) = &self.starter {
            let _ = std::fs::remove_file(dir.join(SERVER));
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{holder, lock, runs};
    use std::io::Write as _;

    #[test]
    fn a_display_is_taken_when_nobody_that_runs_has_it() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("lock");
        let mine = i32::try_from(std::process::id()).expect("a number");
        assert!(lock(&path));
        assert_eq!(holder(&path), Some(mine));
        assert!(lock(&path), "it is ours already");

        let write = |text: &str| {
            let _ = std::fs::remove_file(&path);
            let mut file = std::fs::File::create(&path).expect("a file");
            file.write_all(text.as_bytes()).expect("room");
        };
        write("         1\n");
        assert!(!lock(&path), "the first process always runs");
        let mut gone = std::process::Command::new("true").spawn().expect("it runs");
        gone.wait().expect("it ends");
        let gone = i32::try_from(gone.id()).expect("a number");
        assert!(!runs(gone));
        write(&format!("{gone:>10}\n"));
        assert!(lock(&path), "it was left there");
        assert_eq!(holder(&path), Some(mine));
        write("who knows\n");
        assert!(!lock(&path));
    }
}
