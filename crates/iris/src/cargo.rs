//! What `cargo` does for the project that is open: it checks it, builds it,
//! runs it and tests it, and Iris shows what it says as it says it.
//!
//! One command runs at a time, in a process of its own with a group of its own,
//! so stopping it stops the program it runs. Its output is a document, which
//! the panel shows as it shows code; what the compiler says of a place and what
//! became of each test are read from it for the lists.

pub mod metadata;
pub mod output;
mod run;
pub mod tests_of;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use byard_compiler::code::Documents;
use tokio::sync::watch;

use crate::problems::Problem;
use crate::words::{self, Arg, Language};
use metadata::{Targets, Workspace};
use output::Output;

/// The file that makes a folder one of `cargo`'s.
pub const FILE: &str = "Cargo.toml";

/// The folder of the workspace the project in `root` is of, as `cargo` finds
/// it: that of the nearest `Cargo.toml` with a `[workspace]`, or of the nearest
/// one. `None` for a project with no Rust in it.
#[must_use]
pub fn workspace_of(root: &Path) -> Option<PathBuf> {
    let mut own = None;
    for folder in root.ancestors() {
        let Ok(text) = std::fs::read_to_string(folder.join(FILE)) else {
            continue;
        };
        if text
            .lines()
            .any(|l| l.trim_start().starts_with("[workspace"))
        {
            return Some(folder.to_path_buf());
        }
        own.get_or_insert(folder);
    }
    own.map(Path::to_path_buf)
}

/// The name of the package in `root`, when there is one.
#[must_use]
pub fn name_of(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(FILE)).ok()?;
    let table: toml::Table = text.parse().ok()?;
    Some(table.get("package")?.get("name")?.as_str()?.to_owned())
}

/// What `cargo` is asked to do.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue, byard::FromHostValue)]
pub struct CargoAsk {
    /// The command: `check`, `clippy`, `build`, `run`, `test`, `fmt`, `doc`,
    /// `clean` or `update`.
    pub command: String,
    /// The package, or the empty text for the whole workspace.
    pub package: String,
    /// `bin`, `example`, `test`, `bench`, `lib`, or the empty text for all.
    pub kind: String,
    /// The target of that kind.
    pub target: String,
    /// For `test`, the part of a test's name, or the empty text for all.
    pub filter: String,
    /// Whether that is the whole of its name.
    pub exact: bool,
    /// Whether it is built as it is given to people.
    pub release: bool,
    /// What the program is given, for `run`.
    pub words: Vec<String>,
    /// Whether it is only built, for the debugger to run it.
    pub debug: bool,
}

impl CargoAsk {
    /// The words `cargo` is given.
    #[must_use]
    pub fn argv(&self) -> Vec<String> {
        let command = match &*self.command {
            "run" if self.debug => "build",
            command => command,
        };
        let mut argv = vec![command.to_owned()];
        let mut add = |words: &[&str]| argv.extend(words.iter().map(|w| (*w).to_owned()));
        let compiles = matches!(
            &*self.command,
            "check" | "clippy" | "build" | "run" | "test"
        );
        match (&*self.command, &*self.package) {
            ("clean" | "update", _) => {}
            ("fmt", "") => add(&["--all"]),
            (_, "") if self.command != "run" => add(&["--workspace"]),
            (_, "") => {}
            (_, package) => add(&["--package", package]),
        }
        match (&*self.kind, &*self.target) {
            _ if !compiles => {}
            ("lib", _) => add(&["--lib"]),
            ("", _) if matches!(&*self.command, "check" | "clippy") => add(&["--all-targets"]),
            ("", _) => {}
            (kind, target) => add(&[&format!("--{kind}"), target]),
        }
        if self.release && compiles {
            add(&["--release"]);
        }
        if compiles {
            add(&["--message-format", "json"]);
        }
        match &*self.command {
            "test" if self.debug => add(&["--no-run"]),
            "run" if self.debug => {}
            "test" => {
                // What fails first does not hide what else does.
                add(&["--no-fail-fast"]);
                if !self.filter.is_empty() {
                    add(&["--", &self.filter]);
                }
                if self.exact {
                    add(&["--exact"]);
                }
            }
            "run" if !self.words.is_empty() => {
                add(&["--"]);
                argv.extend(self.words.iter().map(|w| w.as_str().to_owned()));
            }
            "doc" => add(&["--no-deps"]),
            _ => {}
        }
        argv
    }

    /// What the program is given when the debugger runs it.
    #[must_use]
    pub fn program_words(&self) -> Vec<String> {
        if self.command != "test" {
            return Vec::clone(&self.words);
        }
        let mut words = Vec::new();
        if !self.filter.is_empty() {
            words.push(self.filter.as_str().to_owned());
        }
        if self.exact {
            words.push("--exact".to_owned());
        }
        // One after another, so a step does not jump from one to the next, and
        // what they write is seen as they do.
        words.extend(["--test-threads=1", "--nocapture"].map(ToOwned::to_owned));
        words
    }

    /// What it runs, as a person calls it.
    #[must_use]
    pub fn names(&self) -> String {
        self.names_in(Language::En)
    }

    /// [`names`](Self::names) written in `lang`.
    #[must_use]
    pub fn names_in(&self, lang: Language) -> String {
        let of = [&self.filter, &self.target, &self.package];
        let name = of.into_iter().find(|n| !n.is_empty());
        let name = name.map_or_else(
            || words::tr(lang, "the project"),
            |n| n.trim_end_matches("::"),
        );
        name.to_owned()
    }

    /// The command as a person would write it, which is what is shown of it.
    #[must_use]
    pub fn shown(&self) -> String {
        let argv = self.argv();
        let mut words = argv.iter().map(String::as_str).peekable();
        let mut out = "cargo".to_owned();
        while let Some(word) = words.next() {
            if word == "--message-format" {
                words.next();
                continue;
            }
            out.push(' ');
            out.push_str(match word {
                "--package" => "-p",
                word => word,
            });
        }
        out
    }
}

/// What became of a test.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct TestRow {
    /// Its name with its modules, `buffers::tests::a_test`.
    pub name: String,
    /// The program it is in, `lib iris`.
    pub program: String,
    /// `ok`, `failed` or `ignored`.
    pub state: String,
    /// What it said when it failed.
    pub said: String,
    /// Where it failed: the file's id, or the empty text.
    pub file: String,
    /// The line there, from 1, or 0.
    pub line: i64,
}

/// What `cargo` does, or did last.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct CargoNow {
    /// How many commands were begun, so one is told from the one before.
    pub turn: i64,
    /// The command as a person would write it, or the empty text before the
    /// first one.
    pub shown: String,
    /// The word of the command: `check`, `test`.
    pub command: String,
    /// `idle`, `building`, `running`, `done`, `failed` or `stopped`.
    pub state: String,
    /// What it is at: `Compiling wgpu`.
    pub says: String,
    /// How many milliseconds it took, once it ended.
    pub took: i64,
    /// The tests that ended, those that failed first.
    pub tests: Vec<TestRow>,
    /// How many passed.
    pub passed: i64,
    /// How many failed.
    pub failed: i64,
    /// How many were not run.
    pub ignored: i64,
}

impl CargoNow {
    /// Whether a command is going.
    #[must_use]
    pub fn is_going(&self) -> bool {
        matches!(&*self.state, "building" | "running")
    }
}

/// Who is told of the program that was built, or why it was not.
pub(crate) type Then = Box<dyn FnOnce(Result<PathBuf, String>) + Send>;

#[derive(Default)]
struct Held {
    project: Option<PathBuf>,
    /// What there is to build in it, once it was read, and what is shown of
    /// that.
    workspace: Option<Arc<Workspace>>,
    targets: Targets,
    now: Arc<CargoNow>,
    /// What the compiler said of the project's files the last time.
    problems: Vec<Problem>,
    /// What was asked for last, to do it again.
    asked: Option<CargoAsk>,
    running: Option<run::Running>,
}

/// `cargo` for the open project.
pub struct Cargo {
    held: Mutex<Held>,
    told: watch::Sender<u64>,
    output: Output,
    is_spanish: OnceLock<Arc<AtomicBool>>,
}

impl std::fmt::Debug for Cargo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cargo").finish_non_exhaustive()
    }
}

impl Drop for Cargo {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Cargo {
    /// With nothing run yet, whose output will be one of `documents`.
    #[must_use]
    pub fn new(documents: Arc<Documents>) -> Self {
        Self {
            held: Mutex::default(),
            told: watch::Sender::new(0),
            output: Output::new(documents),
            is_spanish: OnceLock::new(),
        }
    }

    /// Reads the UI language from `is_spanish`.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.is_spanish.set(is_spanish);
    }

    pub(super) fn language(&self) -> Language {
        if self
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each time what it does is another.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.told.subscribe()
    }

    /// What it does, or did last.
    #[must_use]
    pub fn now(&self) -> Arc<CargoNow> {
        Arc::clone(&self.held().now)
    }

    /// What the compiler said of the project's files the last time it read
    /// them, but for the files saved since a language server reads them.
    #[must_use]
    pub fn problems(&self) -> Vec<Problem> {
        Vec::clone(&self.held().problems)
    }

    /// What there is to run in the project.
    #[must_use]
    pub fn targets(&self) -> Targets {
        Targets::clone(&self.held().targets)
    }

    fn changed(&self) {
        self.told.send_modify(|times| *times += 1);
    }

    /// Changes what the views are told, with what the compiler said. Nothing is
    /// told of a command that is no longer the last one.
    fn change(&self, turn: i64, change: impl FnOnce(&mut CargoNow, &mut Vec<Problem>)) {
        {
            let mut held = self.held();
            if held.now.turn != turn {
                return;
            }
            let Held { now, problems, .. } = &mut *held;
            change(Arc::make_mut(now), problems);
        }
        self.changed();
    }

    /// Has it be that of the project in `root`: what is going in another one
    /// ends.
    pub fn open_project(&self, root: Option<&Path>) {
        self.stop();
        {
            let mut held = self.held();
            // What the last command still says is of no one.
            let turn = held.now.turn + 1;
            *held = Held {
                project: root.map(Path::to_path_buf),
                now: Arc::new(CargoNow {
                    turn,
                    state: "idle".to_owned(),
                    ..CargoNow::default()
                }),
                ..Held::default()
            };
        }
        self.output.clear();
        self.changed();
    }

    /// Reads what there is to build in the project, on a thread of its own.
    /// That runs what the project says is its compiler, so it is for one that
    /// is trusted.
    pub fn look(self: &Arc<Self>) {
        let cargo = Arc::downgrade(self);
        let look = move || {
            if let Some(cargo) = cargo.upgrade() {
                let _ = cargo.read();
            }
        };
        let _ = std::thread::Builder::new()
            .name("cargo metadata".to_owned())
            .spawn(look);
    }

    fn read(&self) -> Result<Arc<Workspace>, String> {
        let lang = self.language();
        let project = self.held().project.as_deref().map(Path::to_path_buf);
        let project = project.ok_or_else(|| words::tr(lang, "no project is open"))?;
        let read = Workspace::read_in(lang, &project).map(Arc::new);
        {
            let mut held = self.held();
            if held.project.as_ref() == Some(&project) {
                match &read {
                    Ok(workspace) => {
                        held.targets = workspace.targets(&project);
                        held.workspace = Some(Arc::clone(workspace));
                    }
                    // What it had before is still the best there is.
                    Err(why) => why.clone_into(&mut held.targets.problem),
                }
            }
        }
        self.changed();
        read
    }

    /// What runs the mark `name` of the file at `path`: a `test`, the `tests`
    /// of a module or the `main` program.
    ///
    /// # Errors
    ///
    /// What is wrong with the project's `Cargo.toml`.
    pub fn ask_of(&self, path: &Path, kind: &str, name: &str) -> Result<CargoAsk, String> {
        let known = self.held().workspace.as_ref().map(Arc::clone);
        let workspace = known.map_or_else(|| self.read(), Ok)?;
        let ask = workspace.ask_for(path, if kind == "main" { "run" } else { "test" });
        Ok(match kind {
            "main" => ask,
            "tests" => CargoAsk {
                filter: format!("{name}::"),
                ..ask
            },
            _ => CargoAsk {
                filter: name.to_owned(),
                exact: true,
                ..ask
            },
        })
    }

    /// Does what was asked for last again.
    ///
    /// # Errors
    ///
    /// As [`start`](Self::start).
    pub fn again(self: &Arc<Self>) -> Result<(), String> {
        let ask = self.held().asked.take();
        self.start(ask.ok_or_else(|| words::tr(self.language(), "nothing was run yet"))?)
    }

    /// Forgets what the compiler said of the file at `path`: a server says it
    /// again, of what the file says now.
    pub fn outdated(&self, path: &Path) {
        {
            let mut held = self.held();
            let Some(inside) = held
                .project
                .as_ref()
                .and_then(|p| path.strip_prefix(p).ok())
            else {
                return;
            };
            let id = crate::tree::slashed(inside);
            let before = held.problems.len();
            held.problems.retain(|p| p.file != id);
            if held.problems.len() == before {
                return;
            }
        }
        self.changed();
    }

    /// The place that line `line` (from 1) of the output names, as the compiler
    /// writes it: its file, its line and its column.
    #[must_use]
    pub fn place(&self, line: i64) -> Option<(PathBuf, i64, i64)> {
        let text = self.output.line(line)?;
        let (file, line, column) = tests_of::place_in(&text)?;
        let project = self.held().project.as_deref().map(Path::to_path_buf)?;
        let from = workspace_of(&project).unwrap_or(project);
        let path = from.join(file).canonicalize().ok()?;
        Some((path, line, column))
    }

    /// Has `cargo` do what `ask` says for the project. The command that was
    /// going is stopped first.
    ///
    /// # Errors
    ///
    /// Why it could not be started.
    pub fn start(self: &Arc<Self>, ask: CargoAsk) -> Result<(), String> {
        self.begin(ask, None)
    }

    /// [`start`](Self::start)s `ask`, and gives `then` the program it built.
    ///
    /// # Errors
    ///
    /// Why it could not be started, which `then` is not told.
    pub(crate) fn start_then(self: &Arc<Self>, ask: CargoAsk, then: Then) -> Result<(), String> {
        self.begin(ask, Some(then))
    }

    /// What was asked for last, when it was to be debugged.
    #[must_use]
    pub fn last_debugged(&self) -> Option<CargoAsk> {
        let held = self.held();
        let asked = held.asked.as_ref().filter(|ask| ask.debug)?;
        Some(CargoAsk::clone(asked))
    }

    /// Adds `text` to the output, which a program the debugger runs wrote.
    pub(crate) fn add_output(&self, text: &str) {
        self.output.add(&output::plain(text));
    }

    fn begin(self: &Arc<Self>, ask: CargoAsk, then: Option<Then>) -> Result<(), String> {
        let lang = self.language();
        let cargo = crate::programs::find("cargo").ok_or_else(|| {
            words::tr(
                lang,
                "`cargo` is not installed: rustup.rs says how to get Rust",
            )
        })?;
        self.stop();
        let (shown, argv) = (ask.shown(), ask.argv());
        // What another command said is not what a program that runs does.
        let compiles = !matches!(&*ask.command, "fmt" | "clean" | "update");
        let (turn, root) = {
            let mut held = self.held();
            let root = held.project.as_deref().map(Path::to_path_buf);
            let root = root.ok_or_else(|| words::tr(lang, "no project is open"))?;
            let turn = held.now.turn + 1;
            held.now = Arc::new(CargoNow {
                turn,
                shown: shown.as_str().to_owned(),
                command: ask.command.as_str().to_owned(),
                state: "building".to_owned(),
                ..CargoNow::default()
            });
            if compiles {
                held.problems.clear();
            }
            held.asked = Some(ask);
            (turn, root)
        };
        self.output.begin(&shown);
        let began = Instant::now();
        let running = run::start(self, turn, &cargo, &argv, &root, (began, then));
        match running {
            Ok(running) => {
                let mut held = self.held();
                if held.now.turn == turn && held.now.is_going() {
                    held.running = Some(running);
                }
            }
            Err(why) => {
                self.change(turn, |now, _| "failed".clone_into(&mut now.state));
                let err = why.to_string();
                return Err(words::say(
                    lang,
                    "cargo cannot be run: {why}",
                    &[("why", Arg::from(err.as_str()))],
                ));
            }
        }
        self.changed();
        Ok(())
    }

    /// Stops the command that is going, and the program it runs.
    pub fn stop(&self) {
        let running = self.held().running.take();
        if let Some(running) = running {
            running.stop();
        }
    }

    /// Gives `text` to the program that runs, as one line typed in a terminal.
    ///
    /// # Errors
    ///
    /// When none does.
    pub fn say(&self, text: &str) -> Result<(), String> {
        let lang = self.language();
        let held = self.held();
        let running = held
            .running
            .as_ref()
            .ok_or_else(|| words::tr(lang, "no program is running"))?;
        running.say(lang, text)?;
        drop(held);
        self.output.add(&format!("{text}\n"));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
