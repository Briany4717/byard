//! The language servers of what is not byld: rust-analyzer for Rust.
//!
//! One is started when the first file of its language is opened in a project
//! the person trusts, and ends with the project, so a project in byld alone
//! runs none. What it says of the files (their problems, whether it is ready)
//! goes to the [`Buffers`](crate::buffers::Buffers), which give it the texts
//! and ask it, and to the views.

pub mod client;
pub mod colours;
pub mod trust;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Range};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::problems::Problem;
use crate::programs;
use crate::settings::{Prefs, Settings};
use crate::words::{self, Arg, Language};
use client::{Client, Hears, State, Told};
use trust::Trust;

/// What starts a server.
#[derive(Debug)]
struct Kind {
    /// What it is called, which is its program too.
    name: &'static str,
    /// The languages it reads.
    languages: &'static [&'static str],
    /// The file that is in the folder of a project it reads.
    mark: &'static str,
    /// How it is told to be before the person's settings.
    options: fn(&Prefs) -> Value,
    /// What gets it when it is not there.
    install: &'static str,
}

/// The servers Iris knows how to start.
static KNOWN: &[Kind] = &[Kind {
    name: "rust-analyzer",
    languages: &["Rust"],
    mark: "Cargo.toml",
    options: |prefs| {
        let check = prefs.rust_check.as_str();
        json!({
            // In a folder of its own, so that it and `cargo` do not wait for
            // each other nor undo what the other built.
            "cargo": { "targetDir": true },
            "checkOnSave": check != "off",
            "check": { "command": if check == "clippy" { "clippy" } else { "check" } },
        })
    },
    install: "`rustup component add rust-analyzer` gets it",
}];

/// How the server of the open project is, and what it found, for the views.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct ServerNow {
    /// What it is called, or the empty text when no file open is of its.
    pub name: String,
    /// `off`, `asks` (the project is not trusted yet), `starting`, `ready` or
    /// `gone`.
    pub state: String,
    /// What it is doing, or why it is gone.
    pub says: String,
}

/// How a server is started, as the settings say.
#[derive(Debug, PartialEq)]
struct How {
    program: PathBuf,
    words: Vec<String>,
    options: Arc<Value>,
}

#[derive(Default)]
struct Held {
    project: Option<PathBuf>,
    running: BTreeMap<&'static str, Arc<Client>>,
    /// How each of those was started.
    how: BTreeMap<&'static str, How>,
    /// The one a file was opened for last, which is the one that is shown.
    shown: Option<&'static str>,
    /// Whether it waits for the person to trust the project.
    asks: bool,
    found: BTreeMap<PathBuf, Vec<Diagnostic>>,
}

/// The servers of the open project.
pub struct Servers {
    settings: Arc<Settings>,
    trust: Trust,
    hears: OnceLock<Hears>,
    held: Mutex<Held>,
    told: watch::Sender<u64>,
    language: OnceLock<Arc<AtomicBool>>,
}

impl std::fmt::Debug for Servers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Servers").finish_non_exhaustive()
    }
}

impl Drop for Servers {
    fn drop(&mut self) {
        self.open_project(None);
    }
}

impl Servers {
    /// None running, started as `settings` say in the projects that `trust`
    /// has.
    #[must_use]
    pub fn new(settings: Arc<Settings>, trust: Trust) -> Self {
        Self {
            settings,
            trust,
            hears: OnceLock::new(),
            held: Mutex::default(),
            told: watch::Sender::new(0),
            language: OnceLock::new(),
        }
    }

    /// Follows the shared language flag for user-facing server messages.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.language.set(is_spanish);
    }

    fn lang(&self) -> Language {
        match self.language.get() {
            Some(flag) if flag.load(Ordering::Relaxed) => Language::Es,
            _ => Language::En,
        }
    }

    /// Who hears what the servers say, told once.
    pub fn heard_by(&self, hears: Hears) {
        let _ = self.hears.set(hears);
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each time how they are, or what they found, is another.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.told.subscribe()
    }

    /// Says that something of them is another.
    pub fn changed(&self) {
        self.told.send_modify(|times| *times += 1);
    }

    /// Has the servers be those of the project in `root`: the ones of another
    /// end.
    pub fn open_project(&self, root: Option<&Path>) {
        let running = {
            let mut held = self.held();
            if held.project.as_deref() == root {
                return;
            }
            let project = root.map(Path::to_path_buf);
            let was = std::mem::take(&mut *held);
            held.project = project;
            was.running
        };
        for client in running.values() {
            client.end();
        }
        self.changed();
    }

    /// The server that reads `language` in the open project, started when it
    /// was not. `None` when there is none for it, the settings want none, or
    /// the project is not trusted.
    pub fn of(&self, language: &str) -> Option<Arc<Client>> {
        let kind = KNOWN.iter().find(|k| k.languages.contains(&language))?;
        if !self.settings.prefs_of(language).language_server {
            return None;
        }
        let mut held = self.held();
        if let Some(client) = held.running.get(kind.name) {
            return Some(Arc::clone(client));
        }
        let project = held.project.as_ref()?;
        // The folder of its own, or the nearest one it is in.
        let root = project.ancestors().find(|f| f.join(kind.mark).is_file());
        let root = root?.to_path_buf();
        let asks = !self.trust.has(project);
        let news = held.shown != Some(kind.name) || held.asks != asks;
        (held.shown, held.asks) = (Some(kind.name), asks);
        if asks {
            drop(held);
            if news {
                self.changed();
            }
            return None;
        }
        let how = self.how(kind);
        let hears = Arc::clone(self.hears.get()?);
        let options = Arc::clone(&how.options);
        let client = Client::start_in(
            self.lang(),
            kind.name,
            &how.program,
            &how.words,
            &root,
            options,
            hears,
        );
        held.running.insert(kind.name, Arc::clone(&client));
        held.how.insert(kind.name, how);
        drop(held);
        self.changed();
        Some(client)
    }

    fn how(&self, kind: &Kind) -> How {
        let own = self.settings.of_server(kind.name);
        let mut options = (kind.options)(&self.settings.prefs());
        if let Some(over) = own.get("initialization_options") {
            lay_over(&mut options, over);
        }
        let words = |of: &Value| -> Vec<String> {
            let words = of.as_array().into_iter().flatten();
            words
                .filter_map(|w| w.as_str().map(ToOwned::to_owned))
                .collect()
        };
        let program = match own.pointer("/binary/path").and_then(Value::as_str) {
            Some(path) => Some(PathBuf::from(path)),
            None => programs::find(kind.name),
        };
        let words = own.pointer("/binary/arguments").map(words);
        How {
            // One that is not there is told as one that did not start.
            program: program.unwrap_or_else(|| PathBuf::from(kind.name)),
            words: words.unwrap_or_default(),
            options: Arc::new(options),
        }
    }

    /// Ends the servers that the settings would start in another way now, and
    /// says whether there was one.
    pub fn follow_settings(&self) -> bool {
        let other = {
            let held = self.held();
            KNOWN.iter().any(|kind| {
                held.how
                    .get(kind.name)
                    .is_some_and(|how| *how != self.how(kind))
            })
        };
        if other {
            self.restart();
        }
        other
    }

    /// Trusts the open project from now on.
    ///
    /// # Errors
    ///
    /// When that cannot be kept for the next run.
    pub fn trust(&self) -> std::io::Result<()> {
        let project = {
            let mut held = self.held();
            held.asks = false;
            held.project.as_deref().map(Path::to_path_buf)
        };
        let kept = project.map_or(Ok(()), |project| self.trust.add(&project));
        self.changed();
        kept
    }

    /// Whether the open project is trusted.
    #[must_use]
    pub fn is_trusted(&self) -> bool {
        let held = self.held();
        held.project.as_ref().is_some_and(|p| self.trust.has(p))
    }

    /// Ends the servers that run, so that they are started again when a file
    /// needs them.
    pub fn restart(&self) {
        let running = {
            let mut held = self.held();
            held.found.clear();
            held.how.clear();
            std::mem::take(&mut held.running)
        };
        for client in running.values() {
            client.end();
        }
        self.changed();
    }

    /// Whether `client` is one of those that run, and not one from before.
    #[must_use]
    pub fn runs(&self, client: &Arc<Client>) -> bool {
        let held = self.held();
        held.running.values().any(|c| Arc::ptr_eq(c, client))
    }

    /// Keeps what a server found in the file at `path`.
    pub fn found(&self, path: &Path, diagnostics: Vec<Diagnostic>) {
        {
            let mut held = self.held();
            if diagnostics.is_empty() {
                if held.found.remove(path).is_none() {
                    return;
                }
            } else {
                held.found.insert(path.to_path_buf(), diagnostics);
            }
        }
        self.changed();
    }

    /// What a server found last in `range` of the file at `path`, as it says
    /// it.
    #[must_use]
    pub fn diagnostics(&self, path: &Path, range: &Range) -> Value {
        let held = self.held();
        let found = held.found.get(path).into_iter().flatten();
        let there = found.filter(|d| d.range.start <= range.end && d.range.end >= range.start);
        json!(there.collect::<Vec<_>>())
    }

    /// What the servers found in the files of the project.
    #[must_use]
    pub fn problems(&self) -> Vec<Problem> {
        let held = self.held();
        let root = held.project.as_deref().unwrap_or(Path::new(""));
        let of = |(path, found): (&PathBuf, &Vec<Diagnostic>)| {
            let found = found.iter().filter_map(|d| problem(root, path, d));
            found.collect::<Vec<Problem>>()
        };
        held.found.iter().flat_map(of).collect()
    }

    /// How the server is.
    #[must_use]
    pub fn now(&self) -> ServerNow {
        let held = self.held();
        let Some(kind) = held.shown.and_then(|n| KNOWN.iter().find(|k| k.name == n)) else {
            return ServerNow::default();
        };
        let lang = self.lang();
        let not_installed = || {
            let install = words::tr(lang, kind.install);
            words::say(
                lang,
                "{name} is not installed: {install}",
                &[
                    ("name", Arg::from(kind.name)),
                    ("install", Arg::from(install)),
                ],
            )
        };
        let (state, says) = match held.running.get(kind.name) {
            None if held.asks => ("asks", String::new()),
            None => ("off", String::new()),
            Some(client) => match client.state() {
                State::Starting => ("starting", String::new()),
                State::Ready => ("ready", client.doing()),
                State::NotStarted(_) => ("gone", not_installed()),
                State::Gone(why) => {
                    // These match rustup's English stderr text.
                    let missing =
                        why.contains("Unknown binary") || why.contains("is not installed");
                    let why = if missing { not_installed() } else { why };
                    ("gone", why)
                }
            },
        };
        ServerNow {
            name: kind.name.to_owned(),
            state: state.to_owned(),
            says,
        }
    }

    /// Whether what `told` says is for somebody still: it is what a server of
    /// the open project says.
    #[must_use]
    pub fn is_heard(&self, client: &Arc<Client>, told: &Told) -> bool {
        self.runs(client) || matches!(told, Told::Status)
    }
}

/// Puts what `over` says over what `under` does, one name at a time.
fn lay_over(under: &mut Value, over: &Value) {
    match (under, over) {
        (Value::Object(under), Value::Object(over)) => {
            for (name, value) in over {
                lay_over(under.entry(name.as_str()).or_insert(Value::Null), value);
            }
        }
        (_, Value::Null) => {}
        (under, over) => over.clone_into(under),
    }
}

/// A server's diagnostic as the list of problems shows it. What is only a hint
/// (a part of the code that is grey, how it could be written) is not one.
fn problem(root: &Path, path: &Path, d: &Diagnostic) -> Option<Problem> {
    let severity = match d.severity {
        Some(DiagnosticSeverity::HINT | DiagnosticSeverity::INFORMATION) => return None,
        Some(DiagnosticSeverity::WARNING) => "warning",
        _ => "error",
    };
    let inside = path.strip_prefix(root).ok();
    let from_one = |n: u32| i64::from(n) + 1;
    Some(Problem {
        severity: severity.to_owned(),
        kind: match &d.code {
            Some(NumberOrString::String(code)) => code.as_str().to_owned(),
            Some(NumberOrString::Number(code)) => code.to_string(),
            None => String::new(),
        },
        message: d.message.lines().next().unwrap_or_default().to_owned(),
        file: inside.map_or_else(|| crate::tree::home_relative(path), crate::tree::slashed),
        in_project: inside.is_some(),
        line: from_one(d.range.start.line),
        column: from_one(d.range.start.character),
    })
}

#[cfg(test)]
mod tests;
