//! Glowjar's side of the server (RFC-0077 §8): the second channel, and what
//! the server relays between it and the editor.
//!
//! - The editor's open documents, and every change to them, go to each
//!   connected Glowjar, so its previews draw what is being typed.
//! - Glowjar's edits go to the editor as `workspace/applyEdit`, and the
//!   editor's answer goes back: the edit is the editor's, one undo step in
//!   its buffer, and refused there if the document changed since.
//! - Glowjar's `byld/reveal` goes to the editor as `window/showDocument`, or
//!   as the plugins' `byld/reveal` where the editor lacks it.
//! - The plugins' `byld/cursor` goes to each connected Glowjar.
//! - "Open in Glowjar" ([`SHOW_COMMAND`]) shows a file in the Glowjar whose
//!   project holds it, or starts one.
//!
//! [`SHOW_COMMAND`]: byld_channel::methods::SHOW_COMMAND

pub mod channel;
pub mod language;
pub mod launch;
pub mod setup;
mod wire;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use byld_channel::CHANNEL;
use byld_channel::methods::{self, Closed, Hello, Mismatch, Reveal, Revealed, Show, Shown};
use crossbeam_channel::Sender;
use lsp_server::{ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    PublishDiagnosticsParams, ShowDocumentParams, ShowDocumentResult,
    TextDocumentContentChangeEvent, Uri,
};
use serde::Serialize;

use self::channel::{Channel, Event, Id, Outbox};
use self::setup::Setup;
use self::wire::{ChangedRef, DocumentRef, WelcomeRef};
use crate::state::document::{Document, DocumentStore};
use crate::state::project::ProjectCache;

/// One Glowjar connected to the channel.
#[derive(Debug)]
struct Session {
    outbox: Outbox,
    /// Its project, once it said hello. Until then it is sent nothing.
    project: Option<PathBuf>,
}

/// A request the server made of the editor for a Glowjar, waiting for the
/// editor's answer.
#[derive(Debug)]
enum Pending {
    /// `workspace/applyEdit`, for Glowjar's `byld/applyEdit` `id`.
    ApplyEdit { session: Id, id: RequestId },
    /// `window/showDocument`, for Glowjar's `byld/reveal` `id`.
    ShowDocument {
        session: Id,
        id: RequestId,
        reveal: Reveal,
    },
}

/// The channel and the relay's state, owned by the main loop.
#[derive(Debug)]
pub struct Bridge {
    setup: Setup,
    channel: Option<Channel>,
    sessions: HashMap<Id, Session>,
    pending: HashMap<RequestId, Pending>,
    next_request: u64,
    /// What a Glowjar the server started is to show once it says hello, by
    /// the file: the last one asked for each.
    to_show: Vec<(PathBuf, Show)>,
    /// The documents Glowjar edits itself (channel 1.1): their text is
    /// Glowjar's, not the editor's, so the editor is told nothing of them.
    glowjars: HashSet<Uri>,
}

/// The most shows kept for Glowjars that have not said hello yet.
const MAX_TO_SHOW: usize = 8;

/// A notification of `method` with `params`, or `None` when they do not
/// serialize (which a type of this crate always does).
fn notification(method: &str, params: impl Serialize) -> Option<Message> {
    serde_json::to_value(params)
        .ok()
        .map(|params| Message::Notification(Notification::new(method.to_string(), params)))
}

fn error(id: RequestId, code: i32, message: String) -> Message {
    Message::Response(Response::new_err(id, code, message))
}

fn answer(id: RequestId, result: impl Serialize) -> Message {
    match serde_json::to_value(result) {
        Ok(value) => Message::Response(Response::new_ok(id, value)),
        Err(e) => error(id, ErrorCode::InternalError as i32, e.to_string()),
    }
}

impl Bridge {
    /// The relay for an editor set up as `setup`, with no channel open yet.
    #[must_use]
    pub fn new(setup: Setup) -> Self {
        Self {
            setup,
            channel: None,
            sessions: HashMap::new(),
            pending: HashMap::new(),
            next_request: 0,
            to_show: Vec::new(),
            glowjars: HashSet::new(),
        }
    }

    /// Opens the channel, unless the editor's options keep it closed, and
    /// sends its events to `events`.
    ///
    /// # Errors
    ///
    /// Why it could not be opened; the server serves the editor all the same.
    pub fn open(&mut self, events: Sender<Event>) -> Result<(), String> {
        if !self.setup.channel {
            return Ok(());
        }
        let server = byld_channel::discovery::Server {
            channel: CHANNEL,
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            roots: self
                .setup
                .roots
                .iter()
                .map(|r| r.to_string_lossy().into_owned())
                .collect(),
            editor: self.setup.editor.name.clone(),
            endpoint: String::new(),
        };
        self.channel = Some(Channel::open(server, events)?);
        Ok(())
    }

    /// Where Glowjar connects, once the channel is open.
    #[must_use]
    pub fn endpoint(&self) -> Option<&str> {
        self.channel.as_ref().map(Channel::endpoint)
    }

    /// Whether a Glowjar is connected and introduced, so the editor's
    /// documents are worth sending.
    #[must_use]
    pub fn listening(&self) -> bool {
        self.sessions.values().any(|s| s.project.is_some())
    }

    /// Sends `message` to every Glowjar that said hello, one copy for all.
    fn broadcast(&self, message: Message) {
        let shared = Arc::new(message);
        for session in self.sessions.values().filter(|s| s.project.is_some()) {
            session.outbox.send(Arc::clone(&shared));
        }
    }

    /// The editor opened `doc`: its text is the editor's from now on.
    pub fn opened(&mut self, doc: &Document) {
        self.glowjars.remove(&doc.uri);
        if !self.listening() {
            return;
        }
        if let Some(message) = notification(methods::DID_OPEN, DocumentRef::of(doc)) {
            self.broadcast(message);
        }
    }

    /// The message that tells Glowjar about `changes` to `uri`, when one is
    /// listening: made before the server applies the changes (which takes
    /// them), sent with [`send`](Self::send) once they applied.
    #[must_use]
    pub fn change(
        &self,
        uri: &Uri,
        version: i32,
        changes: &[TextDocumentContentChangeEvent],
    ) -> Option<Message> {
        if !self.listening() {
            return None;
        }
        notification(
            methods::DID_CHANGE,
            ChangedRef {
                uri,
                version,
                content_changes: changes,
            },
        )
    }

    /// Sends `message` to every Glowjar.
    pub fn send(&self, message: Message) {
        self.broadcast(message);
    }

    /// The editor closed `uri`.
    pub fn closed(&self, uri: &Uri) {
        if !self.listening() {
            return;
        }
        if let Some(message) = notification(methods::DID_CLOSE, wire::ClosedRef { uri }) {
            self.broadcast(message);
        }
    }

    /// The editor's plugin says where its cursor is.
    pub fn cursor(&self, params: serde_json::Value) {
        if !self.listening() {
            return;
        }
        match serde_json::from_value::<methods::Cursor>(params) {
            Ok(cursor) => {
                if let Some(message) = notification(methods::CURSOR, cursor) {
                    self.broadcast(message);
                }
            }
            Err(e) => eprintln!("[byld-lsp] a byld/cursor that does not read: {e}"),
        }
    }

    /// Whether the text of `uri` is Glowjar's: one Glowjar edits itself and
    /// the editor does not have open.
    #[must_use]
    pub fn is_glowjars(&self, uri: &Uri) -> bool {
        self.glowjars.contains(uri)
    }

    /// Hands the diagnostics of a document to every Glowjar.
    pub fn diagnostics(&self, params: &PublishDiagnosticsParams) {
        if !self.listening() {
            return;
        }
        if let Some(message) = notification(methods::DIAGNOSTICS, params) {
            self.broadcast(message);
        }
    }

    /// The editor's settings changed.
    pub fn configure(&mut self, settings: &serde_json::Value) {
        self.setup.configure(settings);
    }

    /// Something happened on the channel. Gives the documents whose text
    /// Glowjar changed, whose diagnostics are owed.
    pub fn on_event(
        &mut self,
        event: Event,
        editor: &Sender<Message>,
        documents: &DocumentStore,
        projects: &ProjectCache,
    ) -> Vec<Uri> {
        match event {
            Event::Opened(id, outbox) => {
                self.sessions.insert(
                    id,
                    Session {
                        outbox,
                        project: None,
                    },
                );
            }
            Event::Closed(id) => {
                self.sessions.remove(&id);
                self.pending.retain(|_, p| match p {
                    Pending::ApplyEdit { session, .. } | Pending::ShowDocument { session, .. } => {
                        *session != id
                    }
                });
            }
            Event::Message(id, Message::Request(request)) => {
                self.request(id, request, editor, documents, projects);
            }
            Event::Message(_, Message::Notification(note)) => {
                return self.glowjar_document(&note, documents);
            }
            // The server asks Glowjar nothing that it answers.
            Event::Message(_, Message::Response(_)) => {}
        }
        Vec::new()
    }

    /// A document Glowjar edits itself, opened, changed or closed. One the
    /// editor has open keeps the editor's text.
    fn glowjar_document(&mut self, note: &Notification, documents: &DocumentStore) -> Vec<Uri> {
        match note.method.as_str() {
            methods::GLOWJAR_OPEN | methods::GLOWJAR_CHANGE => {
                let Ok(doc) = serde_json::from_value::<methods::Document>(note.params.clone())
                else {
                    eprintln!("[byld-lsp] a {} that does not read", note.method);
                    return Vec::new();
                };
                let editors =
                    documents.get(&doc.uri).is_some() && !self.glowjars.contains(&doc.uri);
                if editors {
                    return Vec::new();
                }
                documents.insert(doc.uri.clone(), Some(doc.version), doc.text);
                self.glowjars.insert(doc.uri.clone());
                vec![doc.uri]
            }
            methods::GLOWJAR_CLOSE => {
                if let Ok(Closed { uri }) = serde_json::from_value::<Closed>(note.params.clone()) {
                    if self.glowjars.remove(&uri) {
                        documents.remove(&uri);
                        self.diagnostics(&PublishDiagnosticsParams {
                            uri,
                            diagnostics: Vec::new(),
                            version: None,
                        });
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn reply(&self, session: Id, message: Message) {
        if let Some(s) = self.sessions.get(&session) {
            s.outbox.send(Arc::new(message));
        }
    }

    fn request_id(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId::from(format!("byld-glowjar-{}", self.next_request))
    }

    fn request(
        &mut self,
        session: Id,
        request: Request,
        editor: &Sender<Message>,
        documents: &DocumentStore,
        projects: &ProjectCache,
    ) {
        let Request { id, method, params } = request;
        if method == methods::HELLO {
            self.hello(session, id, params, documents);
            return;
        }
        if self
            .sessions
            .get(&session)
            .is_none_or(|s| s.project.is_none())
        {
            let message = format!("`{method}` before `byld/hello`");
            self.reply(session, error(id, methods::NOT_INTRODUCED, message));
            return;
        }
        match method.as_str() {
            methods::APPLY_EDIT => {
                if !self.setup.editor.apply_edit {
                    let message = "the editor does not take edits from the language server \
                                   (workspace/applyEdit)"
                        .to_string();
                    self.reply(session, error(id, ErrorCode::RequestFailed as i32, message));
                    return;
                }
                let ours = self.request_id();
                self.pending
                    .insert(ours.clone(), Pending::ApplyEdit { session, id });
                let request = Request::new(ours, "workspace/applyEdit".to_string(), params);
                let _ = editor.send(Message::Request(request));
            }
            methods::DOCUMENT_TEXT => match serde_json::from_value::<Closed>(params) {
                Ok(Closed { uri }) => {
                    let found = documents
                        .get(&uri)
                        .filter(|_| !self.glowjars.contains(&uri));
                    let reply = answer(id, found.as_deref().map(DocumentRef::of));
                    self.reply(session, reply);
                }
                Err(e) => self.reply(
                    session,
                    error(id, ErrorCode::InvalidParams as i32, e.to_string()),
                ),
            },
            methods::REVEAL => match serde_json::from_value::<Reveal>(params) {
                Ok(reveal) => self.reveal(session, id, reveal, editor),
                Err(e) => self.reply(
                    session,
                    error(id, ErrorCode::InvalidParams as i32, e.to_string()),
                ),
            },
            other if methods::LANGUAGE_REQUESTS.contains(&other) => {
                let reply = match language::answer(other, params, documents, projects) {
                    Some(Ok(result)) => Message::Response(Response::new_ok(id, result)),
                    Some(Err((code, message))) => error(id, code, message),
                    None => error(id, ErrorCode::MethodNotFound as i32, other.to_string()),
                };
                self.reply(session, reply);
            }
            other => {
                let message = format!("`{other}` is not a method of the channel");
                self.reply(
                    session,
                    error(id, ErrorCode::MethodNotFound as i32, message),
                );
            }
        }
    }

    fn hello(
        &mut self,
        session: Id,
        id: RequestId,
        params: serde_json::Value,
        documents: &DocumentStore,
    ) {
        let hello = match serde_json::from_value::<Hello>(params) {
            Ok(hello) => hello,
            Err(e) => {
                self.reply(
                    session,
                    error(id, ErrorCode::InvalidParams as i32, e.to_string()),
                );
                return;
            }
        };
        let Some(channel) = byard_inspect_protocol::version::negotiate(CHANNEL, hello.channel)
        else {
            let mismatch = Mismatch {
                server: CHANNEL,
                client: hello.channel,
            };
            let response = Response {
                id,
                result: None,
                error: Some(lsp_server::ResponseError {
                    code: methods::VERSION_MISMATCH,
                    message: mismatch.to_string(),
                    data: serde_json::to_value(mismatch).ok(),
                }),
            };
            self.reply(session, Message::Response(response));
            // Nothing more is sent; its queue ends once that is written.
            self.sessions.remove(&session);
            return;
        };
        let open: Vec<_> = documents
            .all()
            .into_iter()
            .filter(|doc| !self.glowjars.contains(&doc.uri))
            .collect();
        let roots: Vec<String> = self
            .setup
            .roots
            .iter()
            .map(|r| r.to_string_lossy().into_owned())
            .collect();
        let welcome = WelcomeRef {
            channel,
            server: "byld-lsp",
            version: env!("CARGO_PKG_VERSION"),
            roots: &roots,
            editor: &self.setup.editor,
            documents: open.iter().map(|doc| DocumentRef::of(doc)).collect(),
        };
        let reply = answer(id, welcome);
        let project = PathBuf::from(hello.project);
        let project = project.canonicalize().unwrap_or(project);
        self.reply(session, reply);
        // What it was started to show, after the documents it shows it with.
        let (shows, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.to_show)
            .into_iter()
            .partition(|(file, _)| file.starts_with(&project));
        self.to_show = kept;
        for (_, show) in shows {
            if let Some(message) = notification(methods::SHOW, show) {
                self.reply(session, message);
            }
        }
        if let Some(s) = self.sessions.get_mut(&session) {
            s.project = Some(project);
        }
    }

    fn reveal(&mut self, session: Id, id: RequestId, reveal: Reveal, editor: &Sender<Message>) {
        if self.setup.editor.show_document {
            let params = ShowDocumentParams {
                uri: reveal.uri.clone(),
                external: Some(false),
                take_focus: Some(reveal.take_focus),
                selection: Some(reveal.range),
            };
            let ours = self.request_id();
            self.pending.insert(
                ours.clone(),
                Pending::ShowDocument {
                    session,
                    id,
                    reveal,
                },
            );
            let request = Request::new(ours, "window/showDocument".to_string(), params);
            let _ = editor.send(Message::Request(request));
        } else {
            let how = self.notify_reveal(&reveal, editor);
            self.reply(session, answer(id, how));
        }
    }

    /// Sends the plugins' `byld/reveal`, where the editor has a plugin that
    /// takes it.
    fn notify_reveal(&self, reveal: &Reveal, editor: &Sender<Message>) -> Revealed {
        if !self.setup.editor.reveal {
            return Revealed::Unsupported;
        }
        let sent = notification(methods::REVEAL, reveal).is_some_and(|m| editor.send(m).is_ok());
        if sent {
            Revealed::Notification
        } else {
            Revealed::Unsupported
        }
    }

    /// The editor answered a request. Answers the Glowjar that asked, and
    /// gives back an answer that was not to one of the bridge's requests.
    pub fn on_response(
        &mut self,
        response: Response,
        editor: &Sender<Message>,
    ) -> Option<Response> {
        let Some(pending) = self.pending.remove(&response.id) else {
            return Some(response);
        };
        match pending {
            Pending::ApplyEdit { session, id } => {
                let answer = Response {
                    id,
                    result: response.result,
                    error: response.error,
                };
                self.reply(session, Message::Response(answer));
            }
            Pending::ShowDocument {
                session,
                id,
                reveal,
            } => {
                let shown = response
                    .result
                    .and_then(|r| serde_json::from_value::<ShowDocumentResult>(r).ok())
                    .is_some_and(|r| r.success);
                let how = if shown {
                    Revealed::ShowDocument
                } else {
                    self.notify_reveal(&reveal, editor)
                };
                self.reply(session, answer(id, how));
            }
        }
        None
    }

    /// Shows `show` in the Glowjar whose project holds its file, or starts a
    /// Glowjar on it.
    ///
    /// # Errors
    ///
    /// An error code and a line: a URI that is not a file, no Glowjar to
    /// start (the line names the command that installs it), or one that
    /// would not start.
    pub fn show(&mut self, show: Show) -> Result<Shown, (i32, String)> {
        let path = byld_channel::text::path_of(&show.uri).ok_or_else(|| {
            (
                ErrorCode::InvalidParams as i32,
                format!("{} is not a file", show.uri.as_str()),
            )
        })?;
        let path = path.canonicalize().unwrap_or(path);
        let connected = self
            .sessions
            .values()
            .find(|s| s.project.as_ref().is_some_and(|p| path.starts_with(p)));
        if let Some(session) = connected {
            let line = show.line;
            if let Some(message) = notification(methods::SHOW, show) {
                session.outbox.send(Arc::new(message));
            }
            eprintln!(
                "[byld-lsp] asked Glowjar to show {} at line {line}",
                path.display()
            );
            return Ok(Shown::Connected);
        }
        let program = launch::find(self.setup.glowjar_path.as_deref())
            .ok_or_else(|| (methods::GLOWJAR_MISSING, launch::missing()))?;
        launch::start(&program, &launch::arguments(&path), path.parent()).map_err(|e| {
            (
                ErrorCode::RequestFailed as i32,
                format!("cannot start {}: {e}", program.display()),
            )
        })?;
        self.to_show.retain(|(file, _)| *file != path);
        if self.to_show.len() >= MAX_TO_SHOW {
            self.to_show.remove(0);
        }
        self.to_show.push((path, show));
        Ok(Shown::Started)
    }
}
