//! The files Iris edits itself, in its Code mode (RFC-0079 §7).
//!
//! A file shown in Code mode is a document of [`Documents`], under its
//! path. The `CodeEditor` element edits it on the logic thread; this module
//! is the rest:
//!
//! - opening a file reads it once; opening it again (another tab, back to
//!   it) shows the document as it was left, unsaved changes included;
//! - a thread of its own sleeps until a document changes, waits for typing
//!   to pause, and works out what the file says beyond its colours
//!   ([`source::analyse`]): its semantic colours and sticky lines, given to
//!   the document, and its structure and previews, sent to the views;
//! - every change is told to whoever listens: the canvas draws the buffer in
//!   its previews, so they follow what is typed as they follow the disk;
//! - saving writes the text through a temporary file and a rename;
//! - a file that something else wrote is read again, unless its document has
//!   changes not saved: those are kept, and saving them asks first.
//!
//! # Who owns a file's text
//!
//! With no editor linked, or one that does not have the file open, Iris
//! is the file's editor: it reads it, keeps its undo and writes it. When the
//! user's editor has the file open (G16), that editor owns the buffer: the
//! document is opened from the editor's text, every change typed in Iris
//! goes to it as a workspace edit (so it lands in its buffer and its undo),
//! and every change typed there comes back as an edit from outside. Saving
//! is the editor's then.

mod analysis;
mod changes;
pub mod find;
pub mod language;
mod outline;
mod plugged;
pub mod sink;
mod speaks;
#[cfg(test)]
mod tests;
mod typing;
mod unsaved;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use byard_compiler::code::{Buffer, Document, Documents, Pos, Selection};
use tokio::sync::broadcast;

use crate::controller::Failure;
use crate::editor_link::{EditorLink, Heard, Subscription};
use crate::globs::Globs;
use crate::languages::Language;
use crate::lsp::Servers;
use crate::lsp::client::Client;
use crate::lsp::trust::Trust;
use crate::plugins::Plugins;
use crate::settings::{Prefs, Settings};
use crate::source;
use crate::stops::Stops;
use unsaved::{Held, Unsaved};

pub use analysis::DocInfo;

/// How long typing pauses before a document is read again.
const SETTLE: Duration = Duration::from_millis(120);

/// What a listener hears: a document's text changed (or it was saved, or
/// closed, when the text is `None` and the disk speaks for it again).
pub type Listener = Arc<dyn Fn(&Path, Option<Arc<String>>) + Send + Sync>;

/// What Iris knows of an open file.
#[derive(Debug, Clone)]
struct File {
    root: PathBuf,
    id: String,
    language: Arc<Language>,
    /// The text last sent to the user's editor, when it owns the buffer.
    linked: Option<Arc<String>>,
    /// The text version and saved state last sent to the views.
    published: Option<(u64, bool)>,
    /// The digest of what the file said when Iris last read or wrote it, or
    /// `None` when that is not known.
    disk: Option<u64>,
    /// Whether its text is kept for the next run, since it is not saved.
    held: bool,
    /// Whether the settings say it is not to be written.
    read_only: bool,
    /// Whether it is of a library, and not of the project.
    outside: bool,
}

/// What came of a document when its file was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
    /// No document of Iris's holds the file.
    NotOpen,
    /// The file says what Iris knew it to, or what the document does.
    Same,
    /// The document has the file's new text.
    Taken,
    /// The file changed, and so had the document, which keeps its text.
    Kept,
}

/// How many documents may be read again before the views hear of the first.
const TOLD: usize = 256;

/// What is in the name of the files Iris writes beside those it saves.
pub(crate) const TEMPORARY: &str = ".iris-";

#[derive(Default)]
struct State {
    files: HashMap<Arc<str>, File>,
    /// The last analysis of each document, for the places of its lines.
    /// Each document's analysis, with the version it was made of.
    analyses: HashMap<Arc<str>, (u64, Arc<source::Analysis>)>,
    listeners: Vec<(u64, Listener)>,
    next: u64,
    /// The text of each document Iris edits itself that the language
    /// server was last given.
    sent: HashMap<Arc<str>, speaks::Sent>,
    /// Whether the server of byld answered when last looked.
    language: bool,
    /// The server that was given the documents last.
    ready: Option<Weak<Client>>,
    /// The files of libraries a server led to, by their id: they are opened
    /// to be read.
    outside: HashMap<String, PathBuf>,
    /// What a server offered last, to complete and to change.
    offer: Option<language::Offer>,
    offered: Option<language::Offered>,
}

/// What the buffers' thread and their callers share.
struct Shared {
    /// Itself, for what answers later.
    own: Weak<Shared>,
    docs: Arc<Documents>,
    /// The language servers of what is not byld.
    servers: Servers,
    state: Mutex<State>,
    info: broadcast::Sender<Arc<DocInfo>>,
    link: Option<Arc<EditorLink>>,
    settings: Arc<Settings>,
    /// Where a program that is debugged stops.
    stops: Arc<Stops>,
    /// The languages, the snippets and the actions there are.
    plugins: Arc<Plugins>,
    /// Where a text that is not saved waits for the next run.
    unsaved: Option<Unsaved>,
    /// Shared spoken-language flag for user-facing messages.
    language: OnceLock<Arc<AtomicBool>>,
}

impl Shared {
    fn lang(&self) -> crate::words::Language {
        match self.language.get() {
            Some(flag) if flag.load(Ordering::Relaxed) => crate::words::Language::Es,
            _ => crate::words::Language::En,
        }
    }

    /// What the settings say for the language of document `key`.
    fn prefs_of(&self, key: &str) -> Arc<Prefs> {
        let language = self.plugins.languages().of(Path::new(key));
        self.settings.prefs_of(&language.name)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Every change to the state is a few assignments of whole values.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, path: &Path, text: Option<&Arc<String>>) {
        let listeners: Vec<Listener> = self
            .lock()
            .listeners
            .iter()
            .map(|(_, l)| Arc::clone(l))
            .collect();
        for l in listeners {
            l(path, text.map(Arc::clone));
        }
    }
}

/// Iris's open files.
pub struct Buffers {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
    _following: Option<Subscription>,
}

impl std::fmt::Debug for Buffers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffers").finish_non_exhaustive()
    }
}

impl Drop for Buffers {
    fn drop(&mut self) {
        self.shared.docs.stop();
        if let Some(worker) = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = worker.join();
        }
        self.keep();
    }
}

/// A handle that ends a listener when dropped.
pub struct Listening {
    shared: std::sync::Weak<Shared>,
    id: u64,
}

impl Drop for Listening {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.lock().listeners.retain(|(id, _)| *id != self.id);
        }
    }
}

impl Buffers {
    /// Buffers in step with `link` when there is one, their thread started.
    #[must_use]
    pub fn new(link: Option<Arc<EditorLink>>) -> Self {
        Self::keeping(link, Arc::new(Settings::usual()), Arc::default(), None)
    }

    /// [`new`](Self::new), as `settings` say and with what `plugins` add,
    /// keeping what is not saved in the data directory `data` when there is
    /// one.
    #[must_use]
    pub fn keeping(
        link: Option<Arc<EditorLink>>,
        settings: Arc<Settings>,
        plugins: Arc<Plugins>,
        data: Option<&Path>,
    ) -> Self {
        let trust = data.map(Trust::at).unwrap_or_default();
        let shared = Arc::new_cyclic(|own| Shared {
            own: Weak::clone(own),
            servers: Servers::new(Arc::clone(&settings), trust),
            docs: Arc::new(Documents::new()),
            state: Mutex::new(State::default()),
            info: broadcast::Sender::new(TOLD),
            link,
            settings,
            stops: Arc::default(),
            plugins,
            unsaved: data.map(Unsaved::at),
            language: OnceLock::new(),
        });
        speaks::hear(&shared);
        let following = shared.link.as_ref().map(|link| {
            let weak = Arc::downgrade(&shared);
            link.subscribe(Arc::new(move |heard| {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                match heard {
                    Heard::Buffer { path, text } => from_editor(&shared, path, text.as_ref()),
                    Heard::Diagnostics {
                        path,
                        version,
                        diagnostics,
                    } => speaks::diagnosed(&shared, path, *version, diagnostics),
                    Heard::Status => speaks::status(&shared),
                    Heard::Cursor { .. } | Heard::Show { .. } => {}
                }
            }))
        });
        let worker = {
            let shared = Arc::clone(&shared);
            // Read here, not on the thread: a change made before it runs is
            // one it has not seen.
            let seen = shared.docs.serial();
            std::thread::Builder::new()
                .name("iris-buffers".to_string())
                .spawn(move || follow(&shared, seen))
                .ok()
        };
        Self {
            shared,
            worker: Mutex::new(worker),
            _following: following,
        }
    }

    /// The documents, shared with the `CodeEditor` elements.
    #[must_use]
    pub fn documents(&self) -> Arc<Documents> {
        Arc::clone(&self.shared.docs)
    }

    /// Calls `listener` with every change of a document's text.
    #[must_use]
    pub fn listen(&self, listener: Listener) -> Listening {
        let mut state = self.shared.lock();
        state.next += 1;
        let id = state.next;
        state.listeners.push((id, listener));
        Listening {
            shared: Arc::downgrade(&self.shared),
            id,
        }
    }

    /// What the views are told of documents, each time one is read again.
    #[must_use]
    pub fn info(&self) -> broadcast::Receiver<Arc<DocInfo>> {
        self.shared.info.subscribe()
    }

    /// The language servers of what is not byld.
    #[must_use]
    pub fn servers(&self) -> &Servers {
        &self.shared.servers
    }

    /// Shares the spoken-language flag for user-facing messages.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        self.shared.servers.follow_language(Arc::clone(&is_spanish));
        let _ = self.shared.language.set(is_spanish);
    }

    /// The id of the file at `path` for the project in `root`. One of a library
    /// can be opened by it from here on, to be read.
    #[must_use]
    pub fn id_in(&self, root: &Path, path: &Path) -> String {
        self.shared.id_in(root, path).0
    }

    /// Where a program that is debugged stops.
    #[must_use]
    pub fn stops(&self) -> &Arc<Stops> {
        &self.shared.stops
    }

    /// Has `change` change where a program stops in the file at `path`, whose
    /// document has them pinned to its lines.
    pub fn change_stops(&self, path: &Path, change: impl FnOnce(&Stops)) {
        let stops = &self.shared.stops;
        let doc = self.shared.docs.get(&Self::key_of(path));
        if let Some(doc) = &doc {
            follow_pins(&self.shared, path, doc);
        }
        change(stops);
        if let Some(doc) = doc {
            doc.update(|b| b.set_pins(stops.pins(path)));
        }
    }

    /// Selects `line` (from 1) of document `key`, with where it ends.
    pub fn select_line(&self, key: &str, line: i64) {
        let Some(doc) = self.shared.docs.get(key) else {
            return;
        };
        let line = usize::try_from(line - 1).unwrap_or(0);
        doc.update(|b| {
            let last = b.text().len_lines() - 1;
            let (line, below) = (line.min(last), line + 1);
            let head = if below > last {
                Pos::new(line, b.text().line(line).chars().count())
            } else {
                Pos::new(below, 0)
            };
            let anchor = Pos::new(line, 0);
            b.set_selection(Selection { anchor, head });
        });
    }

    /// The names of what can be run of document `key`.
    #[must_use]
    pub fn runs_in(&self, key: &str) -> HashSet<String> {
        let state = self.shared.lock();
        let runs = state.analyses.get(key).map(|(_, a)| a.runs.iter());
        let runs = runs.into_iter().flatten();
        runs.map(|r| r.name.as_str().to_owned()).collect()
    }

    /// Gives each document to the server that reads its language, started when
    /// it does not run: the project was trusted, or they were ended.
    pub fn begin_servers(&self) {
        speaks::begin(&self.shared);
    }

    /// The key file `id` of the project at `root` is open under. A file of a
    /// library has one once a server led to it.
    ///
    /// # Errors
    ///
    /// [`Failure`] when `id` is not inside `root`.
    pub fn key_in(&self, root: &str, id: &str) -> Result<String, Failure> {
        if let Some(path) = self.shared.lock().outside.get(id) {
            return Ok(Self::key_of(path));
        }
        let path = crate::controller::inside(Path::new(root), id)?;
        Ok(Self::key_of(&path.canonicalize().unwrap_or(path)))
    }

    /// The key a file is open under: its path.
    #[must_use]
    pub fn key_of(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// Opens file `id` of the project at `root`, with the caret at `line`
    /// and `column` (from 1), and gives what the views show of it. A file
    /// open already keeps its text.
    ///
    /// # Errors
    ///
    /// [`Failure`] when the file cannot be read or is not text.
    pub fn open(&self, root: &str, id: &str, line: i64, column: i64) -> Result<DocInfo, Failure> {
        let key = self.key_in(root, id)?;
        let path = PathBuf::from(&key);
        let language = self.shared.plugins.languages().of(&path);
        let docs = &self.shared.docs;
        let prefs = self.shared.settings.prefs();
        let doc = if let Some(doc) = docs.get(&key) {
            doc
        } else {
            let linked = self
                .shared
                .link
                .as_ref()
                .and_then(|link| link.buffer(&path))
                .map(|(_, text)| text);
            let held = self.shared.unsaved.as_ref().filter(|_| linked.is_none());
            let held = held.and_then(|unsaved| unsaved.of(&key));
            let text = match (&linked, read_text(&path)) {
                (Some(text), _) => text.as_str().to_string(),
                (None, Ok(text)) => text,
                // Its text is all there is of a file that is gone.
                (None, Err(_)) if held.is_some() => String::new(),
                (None, Err(e)) => return Err(e),
            };
            let disk = match &held {
                Some(held) => held.disk,
                None => linked.is_none().then(|| digest(&text)),
            };
            // What another package of the project's workspace has is as much the
            // person's as what is in the project.
            let is_ours = || {
                let workspace = crate::cargo::workspace_of(Path::new(root));
                workspace.is_some_and(|w| Path::new(&key).starts_with(w))
            };
            let outside = self.shared.lock().outside.contains_key(id) && !is_ours();
            self.shared.lock().files.insert(
                Arc::from(key.as_str()),
                File {
                    outside,
                    root: PathBuf::from(root),
                    id: id.to_string(),
                    language: Arc::clone(&language),
                    linked,
                    published: None,
                    disk,
                    held: held.is_some(),
                    read_only: outside || Globs::new(&prefs.read_only_files).name(id),
                },
            );
            let doc = docs.open(&key, &text, language.highlighter());
            doc.update(|b| {
                let prefs = self.shared.settings.prefs_of(&language.name);
                b.set_language(language.highlighter(), language.comment());
                b.set_settings(typing::typed(&prefs, b));
                b.set_pins(self.shared.stops.pins(&path));
                if let Some(held) = &held {
                    b.replace_all(&held.text);
                }
            });
            doc
        };
        let at = Pos::new(usize::try_from(line - 1).unwrap_or(0), 0);
        reveal_at(&doc, at, column);
        // The analysis of a document opened now is worked out here, so the
        // views have its structure with its first frame.
        let analysis = self.analysed(&key, &doc.snapshot().text, &language);
        let known: Arc<str> = Arc::from(key.as_str());
        speaks::send(&self.shared, &known);
        speaks::look(&self.shared, &known);
        let state = self.shared.lock();
        let file = state.files.get(key.as_str());
        let file = file.ok_or_else(|| Failure::not_found(format!("{key} was closed")))?;
        Ok(DocInfo::of(&key, file, &doc, &analysis))
    }

    /// Opens the files of the project at `root` with a text that was not saved
    /// when Iris was last open, and gives their ids.
    #[must_use]
    pub fn restore(&self, root: &str) -> Vec<String> {
        let folder = Path::new(root);
        let folder = folder
            .canonicalize()
            .unwrap_or_else(|_| folder.to_path_buf());
        let unsaved = self.shared.unsaved.as_ref();
        if !self.shared.settings.prefs().restore_unsaved {
            return Vec::new();
        }
        unsaved
            .map_or_else(Vec::new, |unsaved| unsaved.under(&folder))
            .iter()
            .filter_map(|path| {
                let id = crate::tree::slashed(path.strip_prefix(&folder).ok()?);
                self.open(root, &id, 1, 1).is_ok().then_some(id)
            })
            .collect()
    }

    /// Keeps the text of what is not saved, as the thread does at each pause,
    /// for a program that ends now.
    pub fn keep(&self) {
        for doc in self.own_documents() {
            hold(&self.shared, &doc);
        }
    }

    /// Has every document in the language it is of now, when the plugins that
    /// are on are others.
    pub fn follow_languages(&self) {
        let languages = self.shared.plugins.languages();
        for key in self.shared.docs.keys() {
            let language = languages.of(Path::new(&*key));
            let Some(doc) = self.shared.docs.get(&key) else {
                continue;
            };
            {
                let mut state = self.shared.lock();
                match state.files.get_mut(&key) {
                    Some(file) if !Arc::ptr_eq(&file.language, &language) => {
                        file.language = Arc::clone(&language);
                    }
                    _ => continue,
                }
                state.analyses.remove(&key);
            }
            doc.update(|b| b.set_language(language.highlighter(), language.comment()));
            self.analysed(&key, &doc.snapshot().text, &language);
        }
        self.follow_settings();
    }

    /// Has every document typed in as the settings say now, and tells the views
    /// what of them is another.
    pub fn follow_settings(&self) {
        let globs = Globs::new(&self.shared.settings.prefs().read_only_files);
        for key in self.shared.docs.keys() {
            let Some(doc) = self.shared.docs.get(&key) else {
                continue;
            };
            let mut state = self.shared.lock();
            let State {
                files, analyses, ..
            } = &mut *state;
            let Some(file) = files.get_mut(&key) else {
                continue;
            };
            file.read_only = file.outside || globs.name(&file.id);
            let prefs = self.shared.settings.prefs_of(&file.language.name);
            let was = doc.read(Buffer::settings);
            let now = doc.read(|b| typing::typed(&prefs, b));
            if was != now {
                doc.update(|b| b.set_settings(now));
            }
            if let Some((_, analysis)) = analyses.get(&key) {
                let info = DocInfo::of(&key, file, &doc, analysis);
                let _ = self.shared.info.send(Arc::new(info));
            }
        }
        if self.shared.servers.follow_settings() {
            speaks::begin(&self.shared);
        }
    }

    fn analysed(&self, key: &str, text: &str, language: &Arc<Language>) -> Arc<source::Analysis> {
        let doc = self.shared.docs.get(key);
        let version = doc.as_ref().map_or(0, |d| d.read(Buffer::version));
        if let Some((made, a)) = self.shared.lock().analyses.get(key) {
            if *made == version {
                return Arc::clone(a);
            }
        }
        let mut analysis = source::analyse(text, Path::new(key), language);
        if let Some(doc) = doc {
            give(&doc, version, &mut analysis);
        }
        let analysis = Arc::new(analysis);
        self.shared
            .lock()
            .analyses
            .insert(Arc::from(key), (version, Arc::clone(&analysis)));
        analysis
    }

    /// Puts the caret of document `key` at `line` and `column` (from 1) and
    /// shows it.
    pub fn reveal(&self, key: &str, line: i64, column: i64) {
        if let Some(doc) = self.shared.docs.get(key) {
            let at = Pos::new(usize::try_from(line - 1).unwrap_or(0), 0);
            reveal_at(&doc, at, column);
        }
    }

    /// Writes document `key` to its file, when Iris owns it, and says
    /// whether it was written: a file the user's editor owns is saved there.
    ///
    /// # Errors
    ///
    /// [`Failure`] when the file cannot be written, or is no longer what Iris
    /// read (`changed`), which [`overwrite`](Self::overwrite) or
    /// [`reload`](Self::reload) settle. The document stays modified.
    pub fn save(&self, key: &str) -> Result<bool, Failure> {
        self.write(key, false)
    }

    /// [`save`](Self::save)s document `key` whatever its file says now.
    ///
    /// # Errors
    ///
    /// [`Failure`] when the file cannot be written.
    pub fn overwrite(&self, key: &str) -> Result<bool, Failure> {
        self.write(key, true)
    }

    /// Puts what its file says now in document `key`, as one step of its undo,
    /// and marks it saved.
    ///
    /// # Errors
    ///
    /// [`Failure`] when the file cannot be read or is not text.
    pub fn reload(&self, key: &str) -> Result<(), Failure> {
        let Some(doc) = self.shared.docs.get(key) else {
            return Err(Failure::not_found(format!("{key} is not open")));
        };
        let text = read_text(Path::new(key))?;
        take(&self.shared, key, &doc, &text);
        Ok(())
    }

    /// Looks at the file at `path`, which may have changed, and gives its
    /// document the new text unless it has changes not saved.
    pub fn follow_disk(&self, path: &Path) -> Followed {
        follow_disk(&self.shared, path)
    }

    fn write(&self, key: &str, over: bool) -> Result<bool, Failure> {
        let prefs = self.shared.prefs_of(key);
        if prefs.format_on_save == "on" {
            // With no server there is nobody to ask, and it is saved as it is.
            let _ = self.format(key);
        }
        write(&self.shared, key, over, Some(&prefs))
    }

    /// Saves every modified document of the project at `root`, and says how
    /// many were written.
    ///
    /// # Errors
    ///
    /// The first [`Failure`] met; the others are still saved.
    pub fn save_all(&self, root: &str) -> Result<usize, Failure> {
        let keys: Vec<Arc<str>> = self
            .shared
            .lock()
            .files
            .iter()
            .filter(|(_, f)| f.root == Path::new(root))
            .map(|(k, _)| Arc::clone(k))
            .collect();
        let mut first = None;
        let mut written = 0;
        for key in keys {
            let modified = self
                .shared
                .docs
                .get(&key)
                .is_some_and(|d| d.read(Buffer::modified));
            if !modified {
                continue;
            }
            match self.save(&key) {
                Ok(true) => written += 1,
                Ok(false) => {}
                Err(e) => {
                    first.get_or_insert(e);
                }
            }
        }
        first.map_or(Ok(written), Err)
    }

    /// Closes document `key`, saving it first when it is modified: closing a
    /// file never loses what was typed.
    ///
    /// # Errors
    ///
    /// [`Failure`] when it could not be saved; it is then kept open.
    pub fn close(&self, key: &str) -> Result<(), Failure> {
        let Some(doc) = self.shared.docs.get(key) else {
            return Ok(());
        };
        if doc.read(Buffer::modified) {
            self.save(key)?;
        }
        hold(&self.shared, &doc);
        speaks::closed(&self.shared, key);
        self.shared.docs.close(key);
        let mut state = self.shared.lock();
        state.files.remove(key);
        state.analyses.remove(key);
        drop(state);
        self.shared.tell(Path::new(key), None);
        Ok(())
    }

    /// Closes every document of the project at `root`, saving those
    /// modified.
    ///
    /// # Errors
    ///
    /// The first [`Failure`] met.
    pub fn close_all(&self, root: &str) -> Result<(), Failure> {
        self.close_those(|_, file| file.root == Path::new(root))
    }

    /// Closes the document of the file at `path`, or those of the files in it
    /// when it is a folder, saving the modified.
    ///
    /// # Errors
    ///
    /// The first [`Failure`] met.
    pub fn close_under(&self, path: &Path) -> Result<(), Failure> {
        let path = path.canonicalize();
        let path = path.map_err(|e| Failure::not_found(format!("it is not there: {e}")))?;
        self.close_those(|key, _| Path::new(key).starts_with(&path))
    }

    fn close_those(&self, wanted: impl Fn(&str, &File) -> bool) -> Result<(), Failure> {
        let keys: Vec<Arc<str>> = self
            .shared
            .lock()
            .files
            .iter()
            .filter(|(key, file)| wanted(key, file))
            .map(|(key, _)| Arc::clone(key))
            .collect();
        let mut first = None;
        for key in keys {
            if let Err(e) = self.close(&key) {
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Whether Iris edits document `key` itself: it is open, and no
    /// editor of the user's owns it.
    #[must_use]
    pub fn owns(&self, key: &str) -> bool {
        self.shared
            .lock()
            .files
            .get(key)
            .is_some_and(|f| f.linked.is_none())
    }

    /// The documents Iris edits itself.
    #[must_use]
    pub fn own_documents(&self) -> Vec<Arc<Document>> {
        let keys = self.shared.docs.keys();
        let files = &self.shared.lock().files;
        keys.iter()
            .filter(|key| files.get(&***key).is_some_and(|f| f.linked.is_none()))
            .filter_map(|key| self.shared.docs.get(key))
            .collect()
    }

    /// The files whose documents differ from what was saved, with their
    /// texts, for a canvas that starts showing their project.
    #[must_use]
    pub fn modified(&self) -> Vec<(PathBuf, Arc<String>)> {
        self.shared
            .docs
            .keys()
            .into_iter()
            .filter_map(|key| {
                let snapshot = self.shared.docs.get(&key)?.snapshot();
                snapshot
                    .modified
                    .then(|| (PathBuf::from(&*key), Arc::new(snapshot.text)))
            })
            .collect()
    }

    /// The text of the file at `path` as Iris has it open, if it does.
    #[must_use]
    pub fn text_of(&self, path: &Path) -> Option<String> {
        let doc = self.shared.docs.get(&Self::key_of(path))?;
        Some(doc.snapshot().text)
    }

    /// The project file id of document `key` and its project's folder.
    #[must_use]
    pub fn file_of(&self, key: &str) -> Option<(PathBuf, String)> {
        self.shared
            .lock()
            .files
            .get(key)
            .map(|f| (f.root.clone(), f.id.clone()))
    }
}

/// Writes document `key` to its file, whatever the file says when `over`, and
/// tidied as `tidied` says when it is given. Says whether it was written: a
/// file the user's editor owns is saved there.
fn write(shared: &Shared, key: &str, over: bool, tidied: Option<&Prefs>) -> Result<bool, Failure> {
    let Some(doc) = shared.docs.get(key) else {
        return Err(Failure::not_found(format!("{key} is not open")));
    };
    let name = Path::new(key).file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    let spaces_say = match shared.lock().files.get(key) {
        Some(file) if file.linked.is_some() => return Ok(false),
        Some(file) if file.outside => {
            return Err(Failure::io(format!(
                "{name} is of a library, which is only read."
            )));
        }
        Some(file) if file.read_only => {
            return Err(Failure::io(format!(
                "{name} is not to be written: it is one of `read_only_files` in the settings."
            )));
        }
        // Two spaces at the end of a line of Markdown are a line break.
        Some(file) => file.language.name == "Markdown",
        None => false,
    };
    if !over && follow_disk(shared, Path::new(key)) == Followed::Kept {
        return Err(Failure::changed(format!(
            "{name} changed on disk after it was opened, so it was not saved."
        )));
    }
    if let Some(prefs) = tidied {
        doc.update(|b| typing::tidy(prefs, b, spaces_say));
    }
    let snapshot = doc.snapshot();
    write_atomically(Path::new(key), &snapshot.text)
        .map_err(|e| Failure::io(format!("cannot write {key}: {e}")))?;
    if let Some(file) = shared.lock().files.get_mut(key) {
        file.disk = Some(digest(&snapshot.text));
    }
    // Saved as it was read: a change typed meanwhile keeps it modified.
    doc.update(|b| {
        if b.version() == snapshot.version {
            b.mark_saved();
        }
    });
    speaks::saved(shared, key);
    follow_pins(shared, Path::new(key), &doc);
    shared.stops.keep_moved();
    Ok(true)
}

/// The structure of document `key`, in its text of `version`, as its server
/// tells it: the views are told when that is still its text.
fn outlined(shared: &Shared, key: &Arc<str>, version: u64, rows: Vec<source::OutlineRow>) {
    let Some(doc) = shared.docs.get(key) else {
        return;
    };
    let mut state = shared.lock();
    let State {
        files, analyses, ..
    } = &mut *state;
    let (Some(file), Some((made, analysis))) = (files.get(key), analyses.get_mut(key)) else {
        return;
    };
    if *made != version || analysis.outline == rows {
        return;
    }
    Arc::make_mut(analysis).outline = rows;
    let info = DocInfo::of(key, file, &doc, analysis);
    drop(state);
    let _ = shared.info.send(Arc::new(info));
}

/// Keeps the text of `doc` for the next run when it is not saved, and forgets
/// it when it is.
fn hold(shared: &Shared, doc: &Document) {
    let Some(unsaved) = &shared.unsaved else {
        return;
    };
    let key = doc.key();
    let modified = doc.read(Buffer::modified);
    let mut state = shared.lock();
    let Some(file) = state.files.get_mut(key) else {
        return;
    };
    let wanted = modified && file.linked.is_none() && shared.settings.prefs().restore_unsaved;
    let (held, disk) = (std::mem::replace(&mut file.held, wanted), file.disk);
    drop(state);
    if wanted {
        let text = doc.snapshot().text;
        // It is a convenience: what is in the editor is still there.
        let _ = unsaved.keep(key, &Held { disk, text });
    } else if held {
        unsaved.forget(key);
    }
}

/// Puts the caret of `doc` on line `at.line`, at column `column` (from 1, in
/// characters as a reader counts them), and asks for it to be shown.
fn reveal_at(doc: &Document, at: Pos, column: i64) {
    doc.update(|b| {
        let line = at.line.min(b.text().len_lines() - 1);
        let text = b.text().line(line);
        let tab = b.settings().tab_width;
        let col = byard_compiler::code::motion::col_at_visual(
            text,
            usize::try_from(column - 1).unwrap_or(0),
            tab,
        );
        b.set_selection(Selection::caret(Pos::new(line, col)));
    });
}

/// Gives `doc` what `analysis`, made on its text of `version`, says of its
/// lines, which is not kept in the analysis: nobody else asks for it.
fn give(doc: &Document, version: u64, analysis: &mut source::Analysis) {
    let semantic = std::mem::take(&mut analysis.semantic);
    let sticky = std::mem::take(&mut analysis.sticky);
    doc.update(|b| {
        // Those of what is not byld come from its server, later.
        if !semantic.is_empty() {
            b.set_semantic(version, semantic);
        }
        b.set_sticky(version, sticky);
    });
}

/// Has the places where a program stops in the file at `path` be on the lines
/// they are on in `doc` by now.
fn follow_pins(shared: &Shared, path: &Path, doc: &Document) {
    doc.read(|b| shared.stops.follow(path, b.pins()));
}

/// What tells one text of a file from another, now and in the next run.
fn digest(text: &str) -> u64 {
    crate::layout::fnv1a(text.as_bytes())
}

/// [`Buffers::follow_disk`].
fn follow_disk(shared: &Shared, path: &Path) -> Followed {
    let key = Buffers::key_of(path);
    let Some(doc) = shared.docs.get(&key) else {
        return Followed::NotOpen;
    };
    // One the user's editor has open is what that editor says.
    let known = match shared.lock().files.get(key.as_str()) {
        Some(file) if file.linked.is_none() => file.disk,
        _ => return Followed::NotOpen,
    };
    // A file that is gone, or is no text now, leaves the document as it is.
    let Ok(text) = read_text(path) else {
        return Followed::Same;
    };
    if known == Some(digest(&text)) {
        return Followed::Same;
    }
    let (same, modified) = doc.read(|b| (b.to_text() == text, b.modified()));
    if modified && !same {
        return Followed::Kept;
    }
    take(shared, &key, &doc, &text);
    if same {
        Followed::Same
    } else {
        Followed::Taken
    }
}

/// Gives `doc` the `text` its file has, and marks it saved.
fn take(shared: &Shared, key: &str, doc: &Document, text: &str) {
    if let Some(file) = shared.lock().files.get_mut(key) {
        file.disk = Some(digest(text));
    }
    doc.update(|b| {
        b.replace_all(text);
        b.mark_saved();
    });
}

/// The file a server's `uri` is, named as the roots and the open files are,
/// which on Windows is not how a URI names it.
fn file_of(uri: &lsp_types::Uri) -> Option<PathBuf> {
    let path = byld_channel::text::path_of(uri)?;
    Some(path.canonicalize().unwrap_or(path))
}

/// Reads the text of the file at `path` for the editor.
fn read_text(path: &Path) -> Result<String, Failure> {
    let bytes =
        std::fs::read(path).map_err(|e| Failure::io(format!("cannot read the file: {e}")))?;
    if bytes.len() > source::MAX_BYTES {
        return Err(Failure::not_text(
            source::SourceError::TooLarge(bytes.len()).to_string(),
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::not_text(source::SourceError::NotText.to_string()))?;
    if text.contains('\0') {
        return Err(Failure::not_text(source::SourceError::NotText.to_string()));
    }
    Ok(text)
}

/// Writes `text` to `path` through a temporary file beside it and a rename,
/// so a reader never sees half of it.
pub(crate) fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = path.with_file_name(format!(".{name}{TEMPORARY}{}", std::process::id()));
    std::fs::write(&temp, text)?;
    if let Err(e) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

/// The buffers' thread: sleeps until a document changes, waits for the
/// typing to pause, then reads each changed document again, tells its
/// listeners and the views, and hands a change of a file the user's editor
/// owns to it.
/// `seen` is the last change made before following began.
fn follow(shared: &Arc<Shared>, mut seen: u64) {
    let docs = Arc::clone(&shared.docs);
    // When each document that saves itself after a while is to be saved.
    let mut due: HashMap<Arc<str>, Instant> = HashMap::new();
    loop {
        let next = due.values().min();
        let left = next.map(|at| at.saturating_duration_since(Instant::now()));
        let Some((mut serial, mut keys)) = docs.wait(seen, left) else {
            return;
        };
        if keys.is_empty() {
            let now = Instant::now();
            due.retain(|key, at| {
                let later = *at > now;
                if !later {
                    // One that cannot be written stays modified, as its tab
                    // says, and saving it by hand says why.
                    let _ = write(shared, key, false, None);
                }
                later
            });
            continue;
        }
        // Typing goes on: wait for a pause, gathering what changed.
        loop {
            match docs.wait(serial, Some(SETTLE)) {
                None => return,
                Some((now, more)) if now > serial => {
                    serial = now;
                    for k in more {
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                }
                Some(_) => break,
            }
        }
        seen = serial;
        let prefs = shared.settings.prefs();
        let after = u64::try_from(prefs.autosave_delay).unwrap_or(1000);
        let after = Duration::from_millis(after).saturating_sub(SETTLE);
        for key in keys {
            if settle(shared, &key) && prefs.autosave == "after_delay" {
                due.insert(key, Instant::now() + after);
            } else {
                due.remove(&key);
            }
        }
    }
}

/// Reads document `key` again after a change, and says whether it is one of
/// Iris's with something to save.
fn settle(shared: &Arc<Shared>, key: &Arc<str>) -> bool {
    let Some(doc) = shared.docs.get(key) else {
        return false;
    };
    let file = shared.lock().files.get(key).cloned();
    let Some(file) = file else {
        return false;
    };
    let snapshot = doc.snapshot();
    let revision = (snapshot.version, snapshot.modified);
    let unsaved = snapshot.modified && file.linked.is_none();
    if file.published == Some(revision) {
        return unsaved;
    }
    hold(shared, &doc);
    follow_pins(shared, Path::new(&**key), &doc);
    // A save changes the modified flag without changing the text version.
    // Reuse the analysis, but still tell the tab and release the overlay.
    let cached = shared
        .lock()
        .analyses
        .get(key)
        .and_then(|(version, analysis)| {
            (*version == snapshot.version).then(|| Arc::clone(analysis))
        });
    let text = Arc::new(snapshot.text);
    let analysis = if let Some(analysis) = cached {
        analysis
    } else {
        if let (Some(link), Some(before)) = (&shared.link, &file.linked) {
            if before.as_str() != text.as_str() {
                send_to_editor(shared, link, key, before, &text);
            }
        }
        speaks::send(shared, key);
        let mut analysis = source::analyse(&text, Path::new(&**key), &file.language);
        if !file.language.is_byld() {
            // Its server says it again, and the one of before is nearly that.
            let state = shared.lock();
            let before = state.analyses.get(key);
            analysis.outline = before.map_or_else(Vec::new, |(_, a)| Vec::clone(&a.outline));
        }
        give(&doc, snapshot.version, &mut analysis);
        let analysis = Arc::new(analysis);
        shared
            .lock()
            .analyses
            .insert(Arc::clone(key), (snapshot.version, Arc::clone(&analysis)));
        speaks::look(shared, key);
        analysis
    };
    let mut state = shared.lock();
    let Some(current) = state.files.get_mut(key) else {
        return false;
    };
    current.published = Some(revision);
    let info = DocInfo::of(key, current, &doc, &analysis);
    drop(state);
    // With nobody to tell there is nothing to say.
    let _ = shared.info.send(Arc::new(info));
    // The previews draw a modified document's text, and the disk's once it
    // is saved or back to what was saved. One that the user's editor owns is
    // drawn as it is there, which may not be on disk yet.
    let drawn = (snapshot.modified || file.linked.is_some()).then_some(text);
    shared.tell(Path::new(&**key), drawn.as_ref());
    unsaved
}

/// Makes in the user's editor the change from `before` to `after` of the
/// file `key` it owns. When the editor's buffer has moved on meanwhile, its
/// text is the one kept: it comes back as a change from the editor.
fn send_to_editor(
    shared: &Shared,
    link: &EditorLink,
    key: &Arc<str>,
    before: &str,
    after: &Arc<String>,
) {
    let Some(edit) = crate::canvas::edits::difference(before, after) else {
        return;
    };
    let path = Path::new(&**key);
    let sent = link.apply(
        path,
        before,
        &[(edit.start, edit.end, edit.text.as_str())],
        "Iris",
    );
    if sent.is_ok() {
        if let Some(f) = shared.lock().files.get_mut(key) {
            f.linked = Some(Arc::clone(after));
        }
        // The editor's buffer holds it now; saving it is the editor's.
        if let Some(doc) = shared.docs.get(key) {
            doc.update(|b| {
                if b.to_text() == **after {
                    b.mark_saved();
                }
            });
        }
    }
}

/// The user's editor changed, opened or closed the file at `path`.
fn from_editor(shared: &Shared, path: &Path, text: Option<&Arc<String>>) {
    let key = Buffers::key_of(path);
    let Some(doc) = shared.docs.get(&key) else {
        return;
    };
    let mut state = shared.lock();
    let Some(file) = state.files.get_mut(key.as_str()) else {
        return;
    };
    let Some(text) = text else {
        // The editor closed it: Iris owns it again, as the disk has it.
        file.linked = None;
        file.disk = None;
        drop(state);
        follow_disk(shared, path);
        speaks::send(shared, &Arc::from(key.as_str()));
        return;
    };
    if file.linked.as_deref().map(String::as_str) == Some(text.as_str()) {
        return;
    }
    file.linked = Some(Arc::clone(text));
    // The editor's text from now on: the server reads that one.
    state.sent.remove(key.as_str());
    drop(state);
    let now = doc.snapshot().text;
    if let Some(edit) = crate::canvas::edits::difference(&now, text) {
        doc.update(|b| {
            let t = b.text();
            let (a, z) = (t.pos_at(edit.start), t.pos_at(edit.end));
            b.edit(&[(a, z, &edit.text)], None);
            b.mark_saved();
        });
    }
}
