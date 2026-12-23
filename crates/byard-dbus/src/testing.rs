//! What tests need (feature `testing`): a bus of their own, and a way into the
//! reader that a socket does not give.

use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{env, fs, process};

use crate::incoming::{Incoming, Taken};
use crate::message::{Limits, Message};

/// A `dbus-daemon` nobody else is on.
///
/// It knows no program it could start, so a test never wakes the portal or the
/// notifications of whoever runs it.
#[derive(Debug)]
pub struct PrivateBus {
    daemon: Child,
    dir: PathBuf,
}

impl PrivateBus {
    /// Starts one, and returns once it listens. Says `None`, and why, where
    /// there is no `dbus-daemon`.
    ///
    /// # Panics
    ///
    /// When there is none in CI, where a test that is skipped is a test that
    /// is lost, or it does not start.
    #[must_use]
    pub fn start() -> Option<Self> {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let nth = LAST.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("byard-dbus-{}-{nth}", process::id()));
        fs::create_dir_all(&dir).unwrap();
        let config = format!(
            "<busconfig><type>session</type><listen>unix:path={}</listen>\
             <policy context=\"default\"><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            dir.join("bus").display()
        );
        fs::write(dir.join("bus.conf"), config).unwrap();
        match launch(&dir) {
            Ok(daemon) => Some(Self { daemon, dir }),
            Err(why) => {
                let _ = fs::remove_dir_all(&dir);
                assert!(
                    env::var_os("CI").is_none(),
                    "dbus-daemon has to be installed in CI: {why}"
                );
                eprintln!("skipped: dbus-daemon cannot be started: {why}");
                None
            }
        }
    }

    /// Where it listens, as a bus address.
    #[must_use]
    pub fn address(&self) -> String {
        format!("unix:path={}", self.dir.join("bus").display())
    }

    /// Ends it at once, as a crash would.
    pub fn stop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = fs::remove_file(self.dir.join("bus"));
    }

    /// Ends it, and starts another at the same address.
    ///
    /// # Panics
    ///
    /// When it does not start.
    pub fn restart(&mut self) {
        self.stop();
        self.daemon = launch(&self.dir).unwrap();
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        self.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Starts the daemon that `bus.conf` in `dir` describes, and waits until it
/// listens.
fn launch(dir: &Path) -> io::Result<Child> {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--nofork", "--nopidfile", "--nosyslog", "--print-address"])
        .arg("--config-file")
        .arg(dir.join("bus.conf"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    // It prints its address once it listens there.
    let mut line = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut line)?;
    assert!(line.starts_with("unix:"), "dbus-daemon did not start");
    Ok(daemon)
}

/// What a connection makes of `bytes` when they come `step` at a time and it
/// wants every message: the ones it keeps, and whether it goes on after them.
#[must_use]
pub fn framed(bytes: &[u8], step: usize) -> (Vec<Message>, bool) {
    let mut incoming = Incoming::new(Limits::CONNECTION);
    let mut messages = Vec::new();
    for mut rest in bytes.chunks(step.max(1)) {
        while !rest.is_empty() {
            let room = incoming.room();
            let count = room.len().min(rest.len());
            room[..count].copy_from_slice(&rest[..count]);
            rest = &rest[count..];
            incoming.filled(count);
            loop {
                match incoming.take(|_| true) {
                    Ok(Some(Taken::Whole(message))) => messages.push(message),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => return (messages, false),
                }
            }
        }
    }
    (messages, true)
}
