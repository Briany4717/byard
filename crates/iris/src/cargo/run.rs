//! One command of `cargo`'s: its process, and what is read from what it writes.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use serde_json::Value;

use super::output::plain;
use super::{Cargo, TestRow, Then, tests_of::Results, workspace_of};
use crate::problems::Problem;
use crate::words::{self, Arg, Language};

/// How long what is written is gathered before it is shown: a program that
/// writes a thousand lines at once is shown once.
const GATHER: Duration = Duration::from_millis(30);
/// How long a child that was ended may take to be gone.
const LOOK: Duration = Duration::from_millis(10);

/// A command that is going.
pub(super) struct Running {
    child: Arc<Mutex<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    stopped: Arc<AtomicBool>,
}

impl Running {
    /// Ends it and what it runs.
    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        crate::programs::end(&mut self.child.lock().unwrap_or_else(PoisonError::into_inner));
    }

    /// Gives it `text` as a line.
    pub(super) fn say(&self, lang: Language, text: &str) -> Result<(), String> {
        let mut stdin = self.stdin.lock().unwrap_or_else(PoisonError::into_inner);
        let to = stdin
            .as_mut()
            .ok_or_else(|| words::tr(lang, "the program reads nothing"))?;
        writeln!(to, "{text}")
            .and_then(|()| to.flush())
            .map_err(|_| words::tr(lang, "the program reads no more").to_owned())
    }
}

/// Which stream something was written to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum From {
    Out,
    Err,
}

/// Starts `program` with `argv` in `root`, the command `turn` of `cargo`.
pub(super) fn start(
    cargo: &Arc<Cargo>,
    turn: i64,
    program: &Path,
    argv: &[String],
    root: &Path,
    (began, mut then): (Instant, Option<Then>),
) -> std::io::Result<Running> {
    let mut command = Command::new(program);
    crate::programs::with_its_own(&mut command);
    let mut child = command
        .args(argv)
        .current_dir(root)
        // Its text is coloured as code is, and not as a terminal.
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TERM_PROGRESS_WHEN", "never")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (tx, rx) = unbounded();
    let stdin = child.stdin.take();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let child = Arc::new(Mutex::new(child));
    let stopped = Arc::new(AtomicBool::new(false));
    let thread = |of: &str| std::thread::Builder::new().name(format!("cargo {of}"));
    if let Some(from) = stdout {
        let tx = Sender::clone(&tx);
        thread("out").spawn(move || read(from, From::Out, &tx))?;
    }
    if let Some(from) = stderr {
        thread("errors").spawn(move || read(from, From::Err, &tx))?;
    }
    let mut reading = Reading {
        cargo: Arc::downgrade(cargo),
        turn,
        is_test: argv.first().is_some_and(|c| c == "test"),
        runs: then.is_none() && argv.first().is_some_and(|c| c == "run" || c == "test"),
        programs: Vec::new(),
        stage: Stage::Building,
        root: root.to_path_buf(),
        workspace: workspace_of(root).unwrap_or_else(|| root.to_path_buf()),
        out: Vec::new(),
        err: Vec::new(),
        text: String::new(),
        news: News::default(),
        results: Results::default(),
    };
    let (its, was_stopped) = (Arc::clone(&child), Arc::clone(&stopped));
    thread("reader").spawn(move || {
        reading.all(&rx);
        // Not held while it is waited for: somebody may want to stop it.
        let status = loop {
            let ended = its
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .try_wait();
            match ended {
                Ok(None) => std::thread::sleep(LOOK),
                Ok(Some(status)) => break Some(status),
                Err(_) => break None,
            }
        };
        let stopped = was_stopped.load(Ordering::Acquire);
        reading.end(status, stopped, began.elapsed());
        if let Some(then) = then.take() {
            then(reading.built(status.is_some_and(|s| s.success()), stopped));
        }
    })?;
    Ok(Running {
        child,
        stdin: Mutex::new(stdin),
        stopped,
    })
}

/// Sends what `from` gives as it comes, since a program that asks for
/// something does not end its line.
fn read(mut from: impl Read, which: From, to: &Sender<(From, Vec<u8>)>) {
    let mut some = [0; 8192];
    while let Ok(n @ 1..) = from.read(&mut some) {
        if to.send((which, some[..n].to_vec())).is_err() {
            return;
        }
    }
}

/// What the views have not been told yet.
#[derive(Default)]
struct News {
    state: Option<&'static str>,
    says: Option<String>,
    problems: Vec<Problem>,
    tests: bool,
}

/// How far a command is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Building,
    /// What it built is there, and nothing of it runs.
    Built,
    /// A program of the project's runs.
    Running,
}

/// What is made of what a command writes.
struct Reading {
    cargo: Weak<Cargo>,
    turn: i64,
    is_test: bool,
    /// Whether a program of the project's runs once it is built.
    runs: bool,
    stage: Stage,
    /// The programs that were built.
    programs: Vec<PathBuf>,
    root: PathBuf,
    workspace: PathBuf,
    /// The line that has not ended yet, in each stream.
    out: Vec<u8>,
    err: Vec<u8>,
    /// What goes to the document.
    text: String,
    news: News,
    results: Results,
}

impl Reading {
    fn all(&mut self, from: &Receiver<(From, Vec<u8>)>) {
        while let Ok(first) = from.recv() {
            let until = Instant::now() + GATHER;
            let mut next = Ok(first);
            loop {
                match next {
                    Ok((which, some)) => self.take(which, &some),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => {
                        self.show();
                        return;
                    }
                }
                next = from.recv_deadline(until);
            }
            self.show();
        }
    }

    fn take(&mut self, which: From, some: &[u8]) {
        let mut left = std::mem::take(match which {
            From::Out => &mut self.out,
            From::Err => &mut self.err,
        });
        left.extend_from_slice(some);
        let mut at = 0;
        while let Some(n) = left[at..].iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&left[at..at + n]);
            self.line(which, &line);
            at += n + 1;
        }
        left.drain(..at);
        *match which {
            From::Out => &mut self.out,
            From::Err => &mut self.err,
        } = left;
    }

    fn line(&mut self, which: From, line: &str) {
        let building = self.stage == Stage::Building;
        if which == From::Out && building && line.starts_with("{\"reason\":") {
            if let Ok(message) = serde_json::from_str(line) {
                self.message(message);
                return;
            }
        }
        let line = plain(line);
        self.text.push_str(&line);
        self.text.push('\n');
        match which {
            From::Err if building || self.is_test => self.says(&line),
            From::Out if self.is_test => self.news.tests |= self.results.line(&line),
            _ => {}
        }
    }

    /// What `cargo` says it is at, a word at the right of twelve letters.
    fn says(&mut self, line: &str) {
        let what = line.trim_start();
        let word = what.split(' ').next().unwrap_or_default();
        if line.len() - what.len() + word.len() != 12 {
            return;
        }
        if self.is_test && matches!(word, "Running" | "Doc-tests") {
            self.results.program(what);
        }
        // The folder it is in is not for a line of this size.
        let short = what.split(" (").next().unwrap_or(what);
        self.news.says = Some(short.to_owned());
    }

    fn message(&mut self, mut message: Value) {
        match message["reason"].as_str() {
            Some("compiler-message") => {
                let message = message["message"].take();
                if let Some(text) = message["rendered"].as_str() {
                    self.text.push_str(text);
                    if !text.ends_with('\n') {
                        self.text.push('\n');
                    }
                }
                self.news.problems.extend(self.problem(&message));
            }
            Some("compiler-artifact") => {
                // What the tests of a package run is built with them, and is
                // not one of them.
                let wanted = !self.is_test || message["profile"]["test"] == true;
                let program = message["executable"].as_str().filter(|_| wanted);
                self.programs.extend(program.map(PathBuf::from));
            }
            Some("build-finished") => {
                self.stage = Stage::Built;
                if self.runs && message["success"] == true {
                    self.stage = Stage::Running;
                    self.news.state = Some("running");
                    self.news.says = Some(String::new());
                }
            }
            _ => {}
        }
    }

    /// What the compiler says of a place, as the list of problems shows it.
    fn problem(&self, message: &Value) -> Option<Problem> {
        let severity = match message["level"].as_str()? {
            "warning" => "warning",
            level if level.starts_with("error") => "error",
            _ => return None,
        };
        let spans = message["spans"].as_array()?;
        let at = spans.iter().find(|s| s["is_primary"] == true)?;
        let (file, in_project) = self.id_of(at["file_name"].as_str()?);
        Some(Problem {
            severity: severity.to_owned(),
            kind: message["code"]["code"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            message: message["message"].as_str()?.lines().next()?.to_owned(),
            file,
            in_project,
            line: at["line_start"].as_i64().unwrap_or(1),
            column: at["column_start"].as_i64().unwrap_or(1),
        })
    }

    /// The file the compiler calls `name`, from the folder of the workspace, as
    /// the project does, and whether it is in the project.
    fn id_of(&self, name: &str) -> (String, bool) {
        let path = self.workspace.join(name);
        match path.strip_prefix(&self.root) {
            Ok(inside) => (crate::tree::slashed(inside), true),
            Err(_) => (crate::tree::home_relative(&path), false),
        }
    }

    /// Shows what came since the last time.
    fn show(&mut self) {
        // What a program asks for is a line that waits for its end.
        if self.stage != Stage::Building {
            for which in [&mut self.out, &mut self.err] {
                if !which.is_empty() {
                    self.text.push_str(&plain(&String::from_utf8_lossy(which)));
                    which.clear();
                }
            }
        }
        let Some(cargo) = self.cargo.upgrade() else {
            return;
        };
        if cargo.now().turn != self.turn {
            return;
        }
        if !self.text.is_empty() {
            cargo.output.add(&self.text);
            self.text.clear();
        }
        let news = std::mem::take(&mut self.news);
        if news.state.is_none() && news.says.is_none() && news.problems.is_empty() && !news.tests {
            return;
        }
        let tests = news.tests.then(|| self.tests());
        cargo.change(self.turn, |now, problems| {
            if let Some(state) = news.state {
                state.clone_into(&mut now.state);
            }
            if let Some(says) = news.says {
                now.says = says;
            }
            for problem in news.problems {
                // A crate that is built twice, for its tests too, says it twice.
                if !problems.contains(&problem) {
                    problems.push(problem);
                }
            }
            crate::problems::order(problems);
            if let Some((rows, [passed, failed, ignored])) = tests {
                now.tests = rows;
                (now.passed, now.failed, now.ignored) = (passed, failed, ignored);
            }
        });
    }

    /// The tests that ended, those that failed first, with how many passed,
    /// failed and were not run.
    fn tests(&self) -> (Vec<TestRow>, [i64; 3]) {
        let mut rows = self.results.rows();
        for row in &mut rows {
            if !row.file.is_empty() {
                let (id, inside) = self.id_of(&row.file);
                row.file = if inside { id } else { String::new() };
            }
        }
        let many = |state: &str| {
            let of = rows.iter().filter(|r| r.state == state).count();
            i64::try_from(of).unwrap_or(i64::MAX)
        };
        let many = ["ok", "failed", "ignored"].map(many);
        (rows, many)
    }

    /// The program that was built, to be debugged.
    fn built(&mut self, done: bool, stopped: bool) -> Result<PathBuf, String> {
        let lang = self.cargo.upgrade().map_or(Language::En, |c| c.language());
        if stopped {
            return Err(words::tr(lang, "Stopped").to_owned());
        }
        if !done {
            return Err(words::tr(lang, "It could not be built").to_owned());
        }
        let program = self
            .programs
            .pop()
            .ok_or_else(|| words::tr(lang, "There is no program in it"))?;
        if self.programs.is_empty() {
            return Ok(program);
        }
        let many = self.programs.len() + 1;
        Err(words::say(
            lang,
            "It is {count} programs: choose one of them to debug",
            &[("count", Arg::from(many))],
        ))
    }

    fn end(&mut self, status: Option<std::process::ExitStatus>, stopped: bool, took: Duration) {
        let lang = self.cargo.upgrade().map_or(Language::En, |c| c.language());
        let ran = self.stage == Stage::Running && !self.is_test;
        self.stage = Stage::Built;
        let done = status.is_some_and(|s| s.success());
        let state = match (stopped, done) {
            (true, _) => "stopped",
            (_, true) => "done",
            (_, false) => "failed",
        };
        let code = status.and_then(|s| s.code());
        let said = match (state, code) {
            ("stopped", _) => words::tr(lang, "\nStopped.\n").to_owned(),
            ("failed", Some(code)) if ran => words::say(
                lang,
                "\nEnded with code {code}.\n",
                &[("code", Arg::from(code))],
            ),
            ("failed", None) => words::tr(lang, "\nEnded by a signal.\n").to_owned(),
            _ => String::new(),
        };
        self.text.push_str(&said);
        self.news.state = Some(state);
        self.news.says = Some(String::new());
        self.show();
        if let Some(cargo) = self.cargo.upgrade() {
            cargo.change(self.turn, |now, _| {
                now.took = i64::try_from(took.as_millis()).unwrap_or(i64::MAX);
            });
            let mut held = cargo.held();
            if held.now.turn == self.turn {
                held.running = None;
            }
        }
    }
}
