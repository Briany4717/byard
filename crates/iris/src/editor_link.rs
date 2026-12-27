//! Iris and the user's editor in step, through the project's language
//! server (RFC-0077 §8, G16).
//!
//! [`EditorLink`] is the one connection Iris keeps to a `byld-lsp`: the
//! server whose workspace holds the open project, found in the channel's
//! discovery folder (`byld_channel::discovery`) and connected to when it
//! appears. It runs on a thread of its own with a current-thread runtime,
//! parked on the folder's watch and its connection, so an idle Iris
//! wakes nothing.
//!
//! What it gives the rest of Iris:
//!
//! - the editor's open documents ([`EditorLink::buffer`]), which the canvas
//!   edits and its previews draw in place of the files on disk;
//! - edits made in the editor's buffer ([`EditorLink::apply`]), so they are
//!   one step of the editor's undo;
//! - a place shown in the editor ([`EditorLink::reveal`]);
//! - what the editor says ([`Heard`]), to whoever subscribed: a buffer that
//!   changed, the cursor, a file to show.

pub mod app;
pub mod canvas;
mod editor;
pub mod own;
mod sink;
mod task;
#[cfg(test)]
mod tests;
pub mod view;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use byld_channel::methods::{self, Revealed};
use lsp_types::{
    ApplyWorkspaceEditParams, ApplyWorkspaceEditResponse, DocumentChanges, OneOf,
    OptionalVersionedTextDocumentIdentifier, TextDocumentEdit, TextEdit, Uri, WorkspaceEdit,
};
use tokio::sync::mpsc;

pub use editor::LinkedEditor;
pub use sink::LinkedSink;

/// How long an edit waits for the editor to make it.
const APPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// How long an edit the editor made waits for its change to come back.
const ECHO_TIMEOUT: Duration = Duration::from_secs(5);

/// What Iris knows of the editor, for the status bar.
// One flag for each thing the view shows, as the view reads them: grouping
// them would only add a level to its record.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct LinkStatus {
    /// Whether an editor is connected.
    pub connected: bool,
    /// The editor's name, or the empty text.
    pub editor: String,
    /// The language server's version.
    pub server: String,
    /// How many of the project's files the editor has open.
    pub documents: i64,
    /// Whether the editor sends its cursor (its plugin does).
    pub cursor: bool,
    /// Whether the editor takes edits in its buffers.
    pub edits: bool,
    /// Why no editor is connected, when something went wrong; empty
    /// otherwise.
    pub problem: String,
    /// Whether the server answers the language features of Iris's own
    /// documents (channel 1.1, RFC-0079 §6).
    pub language: bool,
    /// Whether the server is the one Iris started itself, with no editor
    /// behind it.
    pub own: bool,
}

/// What the editor said, as subscribers hear it. Called on the link's
/// thread, so a subscriber hands it on and returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// The editor's text of `path` changed, or `None` when it closed it and
    /// the file on disk speaks for it again.
    Buffer {
        /// The file.
        path: Arc<Path>,
        /// Its text in the editor, shared with the link's own copy until
        /// the next change.
        text: Option<Arc<String>>,
    },
    /// The editor's cursor is at byte `offset` of `path`, in the text the
    /// editor has.
    Cursor {
        /// The file.
        path: Arc<Path>,
        /// The byte.
        offset: usize,
        /// Its line, from 1.
        line: u32,
        /// Its column, from 1, in characters.
        column: u32,
    },
    /// The editor asks Iris to show `path` at `line` (from 1).
    Show {
        /// The file.
        path: PathBuf,
        /// The line.
        line: u32,
    },
    /// The server's diagnostics of `path`, of the text it had at `version`.
    Diagnostics {
        /// The file.
        path: Arc<Path>,
        /// The version of the text they are of, when the server gave one.
        version: Option<i32>,
        /// The diagnostics.
        diagnostics: Arc<Vec<lsp_types::Diagnostic>>,
    },
    /// The connection or what it can do changed.
    Status,
}

/// A subscriber.
pub type Listener = Arc<dyn Fn(&Heard) + Send + Sync>;

/// An open document.
#[derive(Debug, Clone)]
struct Buffer {
    uri: Uri,
    version: i32,
    /// Shared with what was last told of it: a change copies it only while
    /// a listener still holds it.
    text: Arc<String>,
}

/// The state the link's thread and its callers share.
#[derive(Default)]
struct State {
    /// The project followed.
    project: Option<Arc<Path>>,
    status: LinkStatus,
    /// The editor's open documents, by path.
    buffers: HashMap<Arc<Path>, Buffer>,
    /// Whether the link's thread has a connection to write to.
    connected: bool,
    /// The language server to start for the project when no editor runs
    /// one, once Iris is to start one.
    own_program: Option<PathBuf>,
}

struct Shared {
    state: Mutex<State>,
    /// Woken each time a buffer changes, for an edit waiting for its echo.
    changed: Condvar,
    /// Counts up with each change of the status.
    status: tokio::sync::watch::Sender<u64>,
    listeners: Mutex<Listeners>,
    /// Shared spoken-language flag for user-facing messages.
    language: OnceLock<Arc<AtomicBool>>,
}

/// The subscribers, each with the number its [`Subscription`] names.
#[derive(Default)]
struct Listeners {
    next: u64,
    all: Vec<(u64, Listener)>,
}

impl Shared {
    fn lang(&self) -> crate::words::Language {
        match self.language.get() {
            Some(flag) if flag.load(Ordering::Relaxed) => crate::words::Language::Es,
            _ => crate::words::Language::En,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Every change to the state is a few assignments of whole values.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, heard: &Heard) {
        // Called with the list let go, so a listener may subscribe or leave.
        let listeners: Vec<Listener> = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .all
            .iter()
            .map(|(_, l)| Arc::clone(l))
            .collect();
        for listener in listeners {
            listener(heard);
        }
    }

    fn status_changed(&self) {
        self.status.send_modify(|n| *n += 1);
        self.tell(&Heard::Status);
    }
}

/// What the callers ask of the link's thread.
enum Command {
    /// Follow the project at this folder: connect to the server that
    /// serves it.
    Follow(Arc<Path>),
    /// Look at the discovery folder again.
    Rescan,
    /// Send a request, and hand its answer to `answer`, on the link's
    /// thread.
    Request {
        method: &'static str,
        params: serde_json::Value,
        answer: Option<Responder>,
    },
    /// Send a notification.
    Notify {
        method: &'static str,
        params: serde_json::Value,
    },
    /// Stop.
    Quit,
}

/// A request's answer: its result, or the error's message.
type Answer = Result<serde_json::Value, String>;

/// What takes a request's answer. It runs on the link's thread, so it hands
/// the answer on and returns.
type Responder = Box<dyn FnOnce(Answer) + Send>;

/// The connection to the editor, through its language server.
pub struct EditorLink {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedSender<Command>,
    thread: Option<JoinHandle<()>>,
    runtime: tokio::runtime::Handle,
}

impl std::fmt::Debug for EditorLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditorLink")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl EditorLink {
    /// The link, looking for servers in the channel's discovery folder. It
    /// follows no project until [`follow`](Self::follow) names one.
    ///
    /// # Errors
    ///
    /// When its thread cannot start.
    pub fn start() -> std::io::Result<Self> {
        Self::start_in(byld_channel::discovery::dir())
    }

    /// The link, looking for servers in `dir` (`None` where the platform has
    /// no folder for them: the link then never connects).
    ///
    /// # Errors
    ///
    /// When its thread cannot start.
    pub fn start_in(dir: Option<PathBuf>) -> std::io::Result<Self> {
        let (status, _) = tokio::sync::watch::channel(0);
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            status,
            listeners: Mutex::new(Listeners::default()),
            language: OnceLock::new(),
        });
        let (commands, inbox) = mpsc::unbounded_channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        let handle = runtime.handle().clone();
        let task_shared = Arc::clone(&shared);
        let again = commands.clone();
        let thread = std::thread::Builder::new()
            .name("iris editor".to_string())
            .spawn(move || {
                runtime.block_on(task::run(dir, task_shared, inbox, again));
            })?;
        Ok(Self {
            shared,
            commands,
            thread: Some(thread),
            runtime: handle,
        })
    }

    /// Shares the spoken-language flag for user-facing messages.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.shared.language.set(is_spanish);
    }

    /// Follows the project at `root`: connects to the language server whose
    /// workspace holds it, now or when one starts, and drops a connection to
    /// a server that does not.
    pub fn follow(&self, root: &Path) {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let _ = self.commands.send(Command::Follow(Arc::from(root)));
    }

    /// Calls `listener` with everything the editor says from now on, until
    /// the [`Subscription`] is dropped.
    #[must_use = "the listener is dropped with its subscription"]
    pub fn subscribe(&self, listener: Listener) -> Subscription {
        let mut listeners = self
            .shared
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        listeners.next += 1;
        let id = listeners.next;
        listeners.all.push((id, listener));
        Subscription {
            shared: Arc::downgrade(&self.shared),
            id,
        }
    }

    /// Runs `future` on the link's thread: a follower of something else
    /// that tells the editor about it. It must not wait on the link.
    pub fn spawn(&self, future: impl std::future::Future<Output = ()> + Send + 'static) {
        self.runtime.spawn(future);
    }

    /// The project followed, as its canonical folder.
    #[must_use]
    pub fn project(&self) -> Option<Arc<Path>> {
        self.shared.lock().project.as_ref().map(Arc::clone)
    }

    /// What Iris knows of the editor now.
    #[must_use]
    pub fn status(&self) -> LinkStatus {
        self.shared.lock().status.clone()
    }

    /// A receiver that changes each time [`status`](Self::status) does.
    #[must_use]
    pub fn status_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.shared.status.subscribe()
    }

    /// The editor's text of `path`, and its version, when the editor has it
    /// open.
    #[must_use]
    pub fn buffer(&self, path: &Path) -> Option<(i32, Arc<String>)> {
        self.shared
            .lock()
            .buffers
            .get(path)
            .map(|b| (b.version, Arc::clone(&b.text)))
    }

    /// Starts `program` as the project's language server whenever no
    /// editor runs one for it (RFC-0079 §6), from now on.
    pub fn serve_language_with(&self, program: PathBuf) {
        self.shared.lock().own_program = Some(program);
        let _ = self.commands.send(Command::Rescan);
    }

    /// Sends the notification `method` with `params`, when a server is
    /// connected; nothing otherwise.
    pub fn notify(&self, method: &'static str, params: serde_json::Value) {
        let _ = self.commands.send(Command::Notify { method, params });
    }

    /// Sends the request `method` with `params` and hands its answer, or
    /// why there is none, to `answer` on the link's thread, which must not
    /// wait on the link.
    pub fn ask(
        &self,
        method: &'static str,
        params: serde_json::Value,
        answer: impl FnOnce(Result<serde_json::Value, String>) + Send + 'static,
    ) {
        let sent = self.commands.send(Command::Request {
            method,
            params,
            answer: Some(Box::new(answer)),
        });
        if let Err(mpsc::error::SendError(Command::Request {
            answer: Some(answer),
            ..
        })) = sent
        {
            answer(Err("the editor link has stopped".to_string()));
        }
    }

    /// The paths of the documents the editor has open under `root`.
    #[must_use]
    pub fn open_under(&self, root: &Path) -> Vec<Arc<Path>> {
        self.shared
            .lock()
            .buffers
            .keys()
            .filter(|p| p.starts_with(root))
            .map(Arc::clone)
            .collect()
    }

    fn request(&self, method: &'static str, params: serde_json::Value) -> Result<Answer, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.commands
            .send(Command::Request {
                method,
                params,
                answer: Some(Box::new(move |answer| {
                    let _ = tx.send(answer);
                })),
            })
            .map_err(|_| "the editor link has stopped".to_string())?;
        rx.recv_timeout(APPLY_TIMEOUT)
            .map_err(|_| "the editor did not answer in time".to_string())
    }

    /// Makes `edits` (each a byte range of `before` and its new text) on
    /// `path` in the editor's buffer, whose text must be `before`, as one
    /// edit named `label`, and waits until the editor's change comes back.
    ///
    /// # Errors
    ///
    /// A line saying why nothing was made: the editor does not have the file
    /// open, its text is not `before` any more, or the editor refused.
    pub fn apply(
        &self,
        path: &Path,
        before: &str,
        edits: &[(usize, usize, &str)],
        label: &str,
    ) -> Result<(), String> {
        let (uri, version) = {
            let state = self.shared.lock();
            let buffer = state
                .buffers
                .get(path)
                .ok_or_else(|| format!("the editor does not have {} open", path.display()))?;
            if buffer.text.as_str() != before {
                return Err(format!(
                    "{} changed in the editor since it was read; nothing was written",
                    file_name(path)
                ));
            }
            (buffer.uri.clone(), buffer.version)
        };
        let text_edits = edits
            .iter()
            .map(|(start, end, text)| {
                OneOf::Left(TextEdit {
                    range: byld_channel::text::range(before, *start, *end),
                    new_text: (*text).to_string(),
                })
            })
            .collect();
        let params = ApplyWorkspaceEditParams {
            label: Some(label.to_string()),
            edit: WorkspaceEdit {
                changes: None,
                document_changes: Some(DocumentChanges::Edits(vec![TextDocumentEdit {
                    text_document: OptionalVersionedTextDocumentIdentifier {
                        uri,
                        version: Some(version),
                    },
                    edits: text_edits,
                }])),
                change_annotations: None,
            },
        };
        let params = serde_json::to_value(params).map_err(|e| e.to_string())?;
        let result = self.request(methods::APPLY_EDIT, params)??;
        let response: ApplyWorkspaceEditResponse =
            serde_json::from_value(result).map_err(|e| e.to_string())?;
        if !response.applied {
            return Err(response.failure_reason.map_or_else(
                || "the editor did not make the edit".to_string(),
                |why| format!("the editor did not make the edit: {why}"),
            ));
        }
        // The edit is made once the editor's change of it is here: the next
        // read is of the text after it.
        let deadline = Instant::now() + ECHO_TIMEOUT;
        let mut state = self.shared.lock();
        while state
            .buffers
            .get(path)
            .is_some_and(|b| b.version == version)
        {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the editor made the edit but did not say so in time".to_string());
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Ok(())
    }

    /// Asks the editor to show bytes `start..end` of `path`, taking the focus
    /// when `focus`, and returns at once. `unsupported` runs on the link's
    /// thread if the editor cannot show it, so the caller opens it another
    /// way; it must not wait on the link.
    ///
    /// # Errors
    ///
    /// When no editor is connected; nothing is asked then.
    pub fn reveal(
        &self,
        path: &Path,
        start: usize,
        end: usize,
        focus: bool,
        unsupported: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<(), String> {
        let open = {
            let state = self.shared.lock();
            if !state.connected {
                return Err("no editor is connected".to_string());
            }
            state
                .buffers
                .get(path)
                .map(|buffer| Arc::clone(&buffer.text))
        };
        // A file the editor does not have open is read with the lock let go.
        let range = if let Some(text) = open {
            byld_channel::text::range(&text, start, end)
        } else {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            byld_channel::text::range(&text, start, end)
        };
        let uri = byld_channel::text::uri_of(path)
            .ok_or_else(|| format!("{} is not a file the editor can open", path.display()))?;
        let params = serde_json::to_value(methods::Reveal {
            uri,
            range,
            take_focus: focus,
        })
        .map_err(|e| e.to_string())?;
        let answer: Option<Responder> = unsupported.map(|fallback| -> Responder {
            Box::new(move |answer: Answer| {
                let shown = answer
                    .ok()
                    .and_then(|v| serde_json::from_value::<Revealed>(v).ok());
                if !matches!(shown, Some(Revealed::ShowDocument | Revealed::Notification)) {
                    fallback();
                }
            })
        });
        self.commands
            .send(Command::Request {
                method: methods::REVEAL,
                params,
                answer,
            })
            .map_err(|_| "the editor link has stopped".to_string())?;
        Ok(())
    }
}

/// A listener of the link, which stops hearing when this is dropped.
pub struct Subscription {
    shared: std::sync::Weak<Shared>,
    id: u64,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared
                .listeners
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .all
                .retain(|(id, _)| *id != self.id);
        }
    }
}

impl Drop for EditorLink {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            // The last holder may be a listener or a follower on the link's
            // own thread, which ends by itself on the quit and cannot wait
            // for itself.
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

/// The last part of `path`, for a line a person reads.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}
