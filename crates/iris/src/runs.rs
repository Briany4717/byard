//! The runs Iris started: which are still going, and how each one ended.
//!
//! A run is `byard dev` as a process of its own. It shows up among the
//! running apps once it draws; one that ends before that, because its program
//! does not compile, says why on its standard error, and nothing else would.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

use crate::words::{self, Arg, Language};

/// How many of its last lines are kept of what a run says.
const KEPT_LINES: usize = 6;

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Ended {
    /// Whether it failed: it gave an exit code that is not 0. One that was
    /// asked to stop did not.
    pub failed: bool,
    /// The last lines of what it said, when it failed.
    pub said: String,
}

/// The runs that are going, by process id, each with where its end arrives.
/// The end is taken by whoever waits for it.
#[derive(Debug, Default)]
pub struct Runs {
    going: Mutex<HashMap<u32, Option<oneshot::Receiver<Ended>>>>,
}

impl Runs {
    /// Starts `program` with `args` in `dir`, with no shell, and gives its process id.
    ///
    /// # Errors
    ///
    /// Why it could not be started.
    pub fn start(
        self: &Arc<Self>,
        program: &Path,
        args: &[String],
        dir: &Path,
    ) -> Result<u32, String> {
        self.start_in(Language::En, program, args, dir)
    }

    /// As [`start`](Self::start), with user-facing errors spoken in `lang`.
    ///
    /// # Errors
    ///
    /// Why it could not be started.
    pub fn start_in(
        self: &Arc<Self>,
        lang: Language,
        program: &Path,
        args: &[String],
        dir: &Path,
    ) -> Result<u32, String> {
        let mut child = crate::programs::with_no_console(&mut Command::new(program))
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                let name = program.display().to_string();
                let error = e.to_string();
                words::say(
                    lang,
                    "cannot run {program}: {error}",
                    &[
                        ("program", Arg::from(name.as_str())),
                        ("error", Arg::from(error.as_str())),
                    ],
                )
            })?;
        let pid = child.id();
        let (tell, end) = oneshot::channel();
        self.lock().insert(pid, Some(end));
        let runs = Arc::clone(self);
        std::thread::spawn(move || {
            // Read to its end, so a run that says a lot is never held back.
            let said = child.stderr.take().map(last_lines).unwrap_or_default();
            let failed = child
                .wait()
                .is_ok_and(|status| status.code().is_some_and(|code| code != 0));
            // Nobody may be waiting: the project was closed.
            let _ = tell.send(Ended {
                failed,
                said: if failed { said } else { String::new() },
            });
            runs.forget(pid);
        });
        Ok(pid)
    }

    /// Whether `pid` is a run of Iris's that is going.
    #[must_use]
    pub fn is_going(&self, pid: u32) -> bool {
        self.lock().contains_key(&pid)
    }

    /// Waits for the run `pid` to end. One that is not known, or that is
    /// already waited for, ended with nothing to say.
    pub async fn ended(&self, pid: u32) -> Ended {
        let end = self.lock().get_mut(&pid).and_then(Option::take);
        match end {
            Some(end) => end.await.unwrap_or_default(),
            None => Ended::default(),
        }
    }

    fn forget(&self, pid: u32) {
        let mut going = self.lock();
        // An end nobody has asked for yet waits for them.
        if going.get(&pid).is_some_and(Option::is_none) {
            going.remove(&pid);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Option<oneshot::Receiver<Ended>>>> {
        // Each change is one insertion or removal, so what a panicking
        // holder left is whole.
        self.going.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The last lines `from` gives, without the codes that colour a terminal.
fn last_lines(from: impl Read) -> String {
    let mut kept = std::collections::VecDeque::with_capacity(KEPT_LINES);
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    while from.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
        let text = plain(&String::from_utf8_lossy(&line));
        if !text.is_empty() {
            if kept.len() == KEPT_LINES {
                kept.pop_front();
            }
            kept.push_back(text);
        }
        line.clear();
    }
    kept.make_contiguous().join("\n")
}

/// `text` without its escape sequences and the blanks at its end.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_end().chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // A colour is `ESC [ … m`: everything up to its letter.
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Runs, last_lines, plain};
    use std::path::Path;
    use std::sync::Arc;

    #[test]
    fn the_last_lines_are_kept_without_their_colours() {
        assert_eq!(
            plain("\u{1b}[1;31merror\u{1b}[0m: no view  \n"),
            "error: no view"
        );
        let said = "one\ntwo\n\nthree\nfour\nfive\nsix\nseven\n";
        assert_eq!(
            last_lines(said.as_bytes()),
            "two\nthree\nfour\nfive\nsix\nseven"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_run_that_fails_says_why() {
        let runs = Arc::new(Runs::default());
        let args = ["-c", "echo no view >&2; exit 3"].map(str::to_string);
        let pid = runs
            .start(Path::new("sh"), &args, &std::env::temp_dir())
            .unwrap();
        let end = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(runs.ended(pid));
        assert!(end.failed);
        assert_eq!(end.said, "no view");
    }

    #[cfg(unix)]
    #[test]
    fn a_run_asked_to_stop_did_not_fail() {
        let runs = Arc::new(Runs::default());
        let args = ["-c", "echo bye >&2; kill -TERM $$; sleep 5"].map(str::to_string);
        let pid = runs
            .start(Path::new("sh"), &args, &std::env::temp_dir())
            .unwrap();
        let end = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(runs.ended(pid));
        assert!(!end.failed);
        assert_eq!(end.said, "");
    }

    #[test]
    fn a_command_that_is_not_there_is_told_at_once() {
        let runs = Arc::new(Runs::default());
        let program = Path::new("byard-has-no-such-command");
        let why = runs.start(program, &[], &std::env::temp_dir()).unwrap_err();
        assert!(
            why.starts_with("cannot run byard-has-no-such-command"),
            "{why}"
        );
    }
}
