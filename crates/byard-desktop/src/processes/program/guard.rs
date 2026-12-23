//! What ends the programs of a shell that did not get to do it.
//!
//! A shell that is killed, or falls over in a driver, runs nothing on its way
//! out. So while programs run there is a process beside them that waits for the
//! end of a pipe only the shell holds: when that comes, however it came, it
//! ends the groups it was told of. The kernel has no such thing for a group,
//! and what it has for one process is tied to the thread that started it.

use std::io::{self, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustix::process::Pid;

use super::GRACE;
use crate::shared::{LINGER, spawn};

/// Reads `+group` and `-group`, and at the end of its input asks the groups it
/// has to end, waits, and makes them. A shell script, because every system has
/// `/bin/sh` and this crate has no program of its own to start.
const SCRIPT: &str = r#"
trap '' HUP INT TERM
groups=
while read -r line; do
  group=${line#?}
  case $line in
    +*) groups="$groups $group" ;;
    -*)
      rest=
      for g in $groups; do [ "$g" = "$group" ] || rest="$rest $g"; done
      groups=$rest
      ;;
  esac
done
[ -n "$groups" ] || exit 0
for g in $groups; do kill -s TERM -- "-$g"; done 2>/dev/null
tries=0
while [ $tries -lt "$1" ]; do
  left=
  for g in $groups; do kill -s 0 -- "-$g" && left=1; done 2>/dev/null
  [ -n "$left" ] || exit 0
  sleep 1
  tries=$((tries + 1))
done
for g in $groups; do kill -s KILL -- "-$g"; done 2>/dev/null
"#;

/// The guard of the programs of one shell. Its process runs while there are
/// programs, and a while longer.
#[derive(Default)]
pub(super) struct Guard(Mutex<State>);

#[derive(Default)]
struct State {
    post: Option<Child>,
    groups: Vec<Pid>,
    /// Counts the programs there have been, to know whether another came.
    turn: u64,
}

impl Guard {
    /// Has `group` ended if the shell ends before it.
    pub fn watch(self: &Arc<Self>, group: Pid) {
        let mut state = self.lock();
        state.turn += 1;
        state.groups.push(group);
        let told = state.tell('+', group);
        if told.is_err() {
            // There is none, or somebody ended it.
            state.stand();
        }
    }

    /// Forgets `group`, which has ended: its number may be another's now.
    pub fn release(self: &Arc<Self>, group: Pid) {
        let mut state = self.lock();
        state.groups.retain(|g| *g != group);
        let _ = state.tell('-', group);
        if !state.groups.is_empty() {
            return;
        }
        // The next one comes soon when a view asks for it on a timer.
        let turn = state.turn;
        let guard = Arc::clone(self);
        spawn(async move {
            tokio::time::sleep(LINGER).await;
            let post = {
                let mut state = guard.lock();
                if state.turn != turn {
                    return;
                }
                state.post.take()
            };
            if let Some(post) = post {
                dismiss(post).await;
            }
        });
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn tell(&mut self, what: char, group: Pid) -> io::Result<()> {
        match self.post.as_mut().and_then(|post| post.stdin.as_mut()) {
            // A few bytes into a pipe that is read as soon as it has any.
            Some(post) => writeln!(post, "{what}{}", group.as_raw_nonzero()),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }

    /// Starts the process and tells it of every group. Without it the programs
    /// still end with a shell that ends in its own time.
    fn stand(&mut self) {
        let tries = GRACE.as_secs().to_string();
        let post = Command::new("/bin/sh")
            .args(["-c", SCRIPT, "byard-guard", &tries])
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // What a terminal sends to the shell's group is not for it.
            .process_group(0)
            .spawn();
        if let Some(mut old) = self.post.take() {
            let _ = old.try_wait();
        }
        match post {
            Ok(post) => self.post = Some(post),
            Err(e) => {
                eprintln!("byard: Processes: programs may outlive a shell that is killed: {e}");
                return;
            }
        }
        for at in 0..self.groups.len() {
            let _ = self.tell('+', self.groups[at]);
        }
    }
}

/// Ends the process, which has no group left to see to.
async fn dismiss(mut post: Child) {
    let ended = super::unix::ended(&post);
    drop(post.stdin.take());
    if let Ok(ended) = ended {
        let _ = ended.readable().await;
    }
    // It has ended, or does at once: its input has.
    let _ = post.wait();
}
