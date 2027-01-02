//! The link's thread: finds the server, connects, says hello, and keeps
//! the editor's documents as the server tells them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use byld_channel::discovery::{self, Found};
use byld_channel::methods::{self, Changed, Closed, Cursor, Document, Hello, Show, Welcome};
use byld_channel::{CHANNEL, frame, text, transport};
use lsp_server::{ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::Uri;
use tokio::io::{AsyncWriteExt, BufReader, WriteHalf};
use tokio::sync::mpsc;

use super::{Buffer, Command, Heard, LinkStatus, Responder, Shared};
use crate::words::{self, Arg, Language};

/// How long connecting and the hello may take.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// A connection to a server.
struct Connection {
    server: Found,
    write: WriteHalf<transport::ClientStream>,
    /// What the reader task read, in order.
    incoming: mpsc::UnboundedReceiver<Message>,
    reader: tokio::task::JoinHandle<()>,
    next_id: i32,
    waiting: HashMap<RequestId, Option<Responder>>,
    /// The path each open document's URI names.
    paths: HashMap<Uri, Arc<Path>>,
    /// The documents asked for whole after a change that did not apply, by
    /// the request that asked.
    resync: HashMap<RequestId, Arc<Path>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Connection {
    async fn send(&mut self, message: &Message) -> std::io::Result<()> {
        frame::write(&mut self.write, message).await
    }

    fn next_id(&mut self) -> RequestId {
        self.next_id += 1;
        RequestId::from(self.next_id)
    }
}

/// What the loop takes next.
enum Next {
    Command(Option<Command>),
    Message(Option<Message>),
}

/// The link's loop, until it is told to quit.
pub(super) async fn run(
    dir: Option<PathBuf>,
    shared: Arc<Shared>,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    again: mpsc::UnboundedSender<Command>,
) {
    let watch = dir.as_deref().map(|dir| watch(dir, again, &shared));
    if let Some(Err(problem)) = &watch {
        set_problem(&shared, problem.clone());
    }
    let mut conn: Option<Connection> = None;
    // The server Iris started itself, while no editor runs one.
    let mut own: Option<super::own::OwnServer> = None;
    loop {
        let next = match conn.as_mut() {
            Some(c) => tokio::select! {
                command = inbox.recv() => Next::Command(command),
                message = c.incoming.recv() => Next::Message(message),
            },
            None => Next::Command(inbox.recv().await),
        };
        match next {
            Next::Command(None | Some(Command::Quit)) => {
                if let Some(mut c) = conn.take() {
                    let _ = c.write.shutdown().await;
                    drop_connection(&shared, c);
                }
                return;
            }
            Next::Command(Some(Command::Follow(root))) => {
                let same = shared.lock().project.as_deref() == Some(&*root);
                if own.as_ref().is_some_and(|o| o.project() != &*root) {
                    own = None;
                }
                if !same {
                    if let Some(c) = conn.take_if(|c| !c.server.server.serves(&root)) {
                        drop_connection(&shared, c);
                    }
                    shared.lock().project = Some(root);
                }
                if conn.is_none() {
                    conn = connect(dir.as_deref(), &shared).await;
                }
                start_own(&mut own, conn.as_ref(), &shared, dir.as_deref());
            }
            Next::Command(Some(Command::Rescan)) => {
                rescan(&mut conn, &mut own, &shared, dir.as_deref()).await;
            }
            Next::Command(Some(Command::Notify { method, params })) => {
                if let Some(c) = conn.as_mut() {
                    let note = Message::Notification(Notification::new(method.to_string(), params));
                    if c.send(&note).await.is_err() {
                        if let Some(c) = conn.take() {
                            drop_connection(&shared, c);
                        }
                    }
                }
            }
            Next::Command(Some(Command::Request {
                method,
                params,
                answer,
            })) => match conn.as_mut() {
                Some(c) => {
                    let id = c.next_id();
                    c.waiting.insert(id.clone(), answer);
                    let request = Message::Request(Request::new(id, method.to_string(), params));
                    if c.send(&request).await.is_err() {
                        if let Some(c) = conn.take() {
                            drop_connection(&shared, c);
                        }
                    }
                }
                None => {
                    if let Some(answer) = answer {
                        answer(Err(
                            words::tr(shared.lang(), "no editor is connected").to_owned()
                        ));
                    }
                }
            },
            Next::Message(Some(message)) => {
                if let Some(c) = conn.as_mut() {
                    if let Some(reply) = take(c, message, &shared) {
                        if c.send(&reply).await.is_err() {
                            if let Some(c) = conn.take() {
                                drop_connection(&shared, c);
                            }
                        }
                    }
                }
            }
            Next::Message(None) => {
                // The server went away: its editor closed. Another may come.
                if let Some(c) = conn.take() {
                    drop_connection(&shared, c);
                }
                conn = connect(dir.as_deref(), &shared).await;
                start_own(&mut own, conn.as_ref(), &shared, dir.as_deref());
            }
        }
    }
}

/// Looks at the servers again: connects when nothing is connected, and an
/// editor's server that came for the project is preferred to Iris's own.
async fn rescan(
    conn: &mut Option<Connection>,
    own: &mut Option<super::own::OwnServer>,
    shared: &Arc<Shared>,
    dir: Option<&Path>,
) {
    if let (Some(c), Some(o)) = (conn.as_ref(), own.as_ref()) {
        if c.server.server.pid == o.pid() && editors_server(dir, shared, o.pid()) {
            if let Some(c) = conn.take() {
                drop_connection(shared, c);
            }
            *own = None;
        }
    }
    if conn.is_none() {
        *conn = connect(dir, shared).await;
    }
    start_own(own, conn.as_ref(), shared, dir);
}

/// Starts Iris's own server when nothing serves the project followed,
/// one is to be started and none runs yet. Its file, once written, wakes
/// the link like any server's.
fn start_own(
    own: &mut Option<super::own::OwnServer>,
    conn: Option<&Connection>,
    shared: &Shared,
    dir: Option<&Path>,
) {
    if conn.is_some() || own.is_some() {
        return;
    }
    let (program, project) = {
        let state = shared.lock();
        match (&state.own_program, &state.project) {
            (Some(program), Some(project)) => (program.clone(), Arc::clone(project)),
            _ => return,
        }
    };
    match super::own::OwnServer::start(&program, &project, dir) {
        Ok(server) => *own = Some(server),
        Err(e) => {
            let path = program.display().to_string();
            let error = e.to_string();
            set_problem(
                shared,
                words::say(
                    shared.lang(),
                    "the language server {program} did not start: {error}",
                    &[
                        ("program", Arg::from(path.as_str())),
                        ("error", Arg::from(error.as_str())),
                    ],
                ),
            );
        }
    }
}

/// Whether a server other than Iris's own (`pid`) serves the project.
fn editors_server(dir: Option<&Path>, shared: &Shared, pid: u32) -> bool {
    let (Some(dir), Some(project)) = (dir, shared.lock().project.as_ref().map(Arc::clone)) else {
        return false;
    };
    discovery::list(dir)
        .into_iter()
        .any(|f| f.server.pid != pid && f.server.serves(&project))
}

/// Watches `dir` for servers that come and go.
fn watch(
    dir: &Path,
    again: mpsc::UnboundedSender<Command>,
    shared: &Shared,
) -> Result<notify::RecommendedWatcher, String> {
    use notify::Watcher;
    let lang = shared.lang();
    if let Some(parent) = dir.parent() {
        byard_inspect_protocol::discovery::prepare_dir(parent).map_err(|e| {
            let path = parent.display().to_string();
            let error = e.to_string();
            words::say(
                lang,
                "the folder {path} {error}",
                &[
                    ("path", Arg::from(path.as_str())),
                    ("error", Arg::from(error.as_str())),
                ],
            )
        })?;
    }
    byard_inspect_protocol::discovery::prepare_dir(dir).map_err(|e| {
        let path = dir.display().to_string();
        let error = e.to_string();
        words::say(
            lang,
            "the folder {path} {error}",
            &[
                ("path", Arg::from(path.as_str())),
                ("error", Arg::from(error.as_str())),
            ],
        )
    })?;
    let cannot_watch = |e: &dyn std::fmt::Display| {
        let path = dir.display().to_string();
        let error = e.to_string();
        words::say(
            lang,
            "cannot watch {dir}: {error}",
            &[
                ("dir", Arg::from(path.as_str())),
                ("error", Arg::from(error.as_str())),
            ],
        )
    };
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // Reading a file changes nothing; anything else is looked at again.
        if event.as_ref().map_or(true, |e| !e.kind.is_access()) {
            let _ = again.send(Command::Rescan);
        }
    })
    .map_err(|e| cannot_watch(&e))?;
    watcher
        .watch(dir, notify::RecursiveMode::NonRecursive)
        .map_err(|e| cannot_watch(&e))?;
    Ok(watcher)
}

fn set_problem(shared: &Shared, problem: String) {
    let mut state = shared.lock();
    if state.status.problem != problem {
        state.status.problem = problem;
        drop(state);
        shared.status_changed();
    }
}

/// The server that serves `project` best: the one whose folder holding it
/// is deepest, then the newest.
fn choose(found: Vec<Found>, project: &Path) -> Option<Found> {
    found
        .into_iter()
        .filter(|f| f.server.serves(project))
        .max_by_key(|f| {
            let depth = f
                .server
                .roots
                .iter()
                .filter(|r| project.starts_with(r))
                .map(|r| Path::new(r).components().count())
                .max()
                .unwrap_or(0);
            (depth, f.server.pid)
        })
}

/// Connects to the server that serves the project followed, if one does.
async fn connect(dir: Option<&Path>, shared: &Arc<Shared>) -> Option<Connection> {
    let dir = dir?;
    let project = shared.lock().project.as_ref().map(Arc::clone)?;
    let found = choose(discovery::list(dir), &project)?;
    match tokio::time::timeout(HELLO_TIMEOUT, hello(found, &project, shared.lang())).await {
        Ok(Ok((conn, welcome))) => Some(welcomed(shared, conn, welcome)),
        Ok(Err(problem)) => {
            set_problem(shared, problem);
            None
        }
        Err(_) => {
            set_problem(
                shared,
                words::tr(shared.lang(), "the language server did not answer in time").to_owned(),
            );
            None
        }
    }
}

/// Opens the connection and says hello.
async fn hello(
    server: Found,
    project: &Path,
    lang: Language,
) -> Result<(Connection, Welcome), String> {
    let stream = transport::connect(&server.server.endpoint, server.server.pid)
        .await
        .map_err(|e| e.to_string())?;
    let (read, mut write) = tokio::io::split(stream);
    let hello = Hello {
        channel: CHANNEL,
        client: "iris".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        project: project.to_string_lossy().into_owned(),
    };
    let params = serde_json::to_value(hello).map_err(|e| e.to_string())?;
    let request = Message::Request(Request::new(
        RequestId::from(0),
        methods::HELLO.into(),
        params,
    ));
    frame::write(&mut write, &request)
        .await
        .map_err(|e| e.to_string())?;
    let mut read = BufReader::new(read);
    let welcome = loop {
        match frame::read(&mut read).await {
            Ok(Some(Message::Response(response))) if response.id == RequestId::from(0) => {
                if let Some(error) = response.error {
                    // Another major version names both in its message.
                    return Err(words::say(
                        lang,
                        "the language server refused Iris: {error}",
                        &[("error", Arg::from(error.message.as_str()))],
                    ));
                }
                let result = response.result.unwrap_or_default();
                break serde_json::from_value::<Welcome>(result).map_err(|e| e.to_string())?;
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(words::tr(lang, "the language server closed the connection").to_owned());
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let (tx, incoming) = mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        while let Ok(Some(message)) = frame::read(&mut read).await {
            if tx.send(message).is_err() {
                return;
            }
        }
    });
    Ok((
        Connection {
            server,
            write,
            incoming,
            reader,
            next_id: 0,
            waiting: HashMap::new(),
            paths: HashMap::new(),
            resync: HashMap::new(),
        },
        welcome,
    ))
}

/// Takes the welcome's documents in, and says the editor is connected.
fn welcomed(shared: &Shared, mut conn: Connection, welcome: Welcome) -> Connection {
    let mut heard = Vec::with_capacity(welcome.documents.len());
    {
        let mut state = shared.lock();
        for doc in welcome.documents {
            if let Some(path) = path_of(&doc.uri) {
                let text = Arc::new(doc.text);
                heard.push(Heard::Buffer {
                    path: Arc::clone(&path),
                    text: Some(Arc::clone(&text)),
                });
                conn.paths.insert(doc.uri.clone(), Arc::clone(&path));
                state.buffers.insert(
                    path,
                    Buffer {
                        uri: doc.uri,
                        version: doc.version,
                        text,
                    },
                );
            }
        }
        state.connected = true;
        let editor = welcome.editor;
        // The server Iris started itself names Iris as its editor.
        let own = editor.name == super::own::CLIENT;
        state.status = LinkStatus {
            connected: true,
            editor: if editor.name.is_empty() {
                words::tr(shared.lang(), "an editor").to_owned()
            } else {
                editor.name
            },
            server: welcome.version,
            documents: 0,
            cursor: editor.cursor,
            edits: editor.apply_edit,
            problem: String::new(),
            language: welcome.channel >= byard_inspect_protocol::version::Version::new(1, 1),
            own,
        };
        count_documents(&mut state);
    }
    for h in &heard {
        shared.tell(h);
    }
    shared.status_changed();
    conn
}

fn count_documents(state: &mut super::State) {
    let n = match &state.project {
        Some(project) => state
            .buffers
            .keys()
            .filter(|p| p.starts_with(project))
            .count(),
        None => 0,
    };
    state.status.documents = i64::try_from(n).unwrap_or(i64::MAX);
}

/// Forgets the connection: its documents speak for themselves on disk
/// again, and its waiting requests are answered with that.
fn drop_connection(shared: &Shared, conn: Connection) {
    let mut conn = conn;
    for (_, answer) in conn.waiting.drain() {
        if let Some(answer) = answer {
            answer(Err(words::tr(
                shared.lang(),
                "the editor closed the connection",
            )
            .to_owned()));
        }
    }
    let closed: Vec<Arc<Path>> = {
        let mut state = shared.lock();
        state.connected = false;
        state.status.connected = false;
        state.status.documents = 0;
        state.buffers.drain().map(|(path, _)| path).collect()
    };
    shared.changed.notify_all();
    for path in closed {
        shared.tell(&Heard::Buffer { path, text: None });
    }
    shared.status_changed();
}

/// The canonical path `uri` names.
fn path_of(uri: &Uri) -> Option<Arc<Path>> {
    let path = text::path_of(uri)?;
    Some(Arc::from(path.canonicalize().unwrap_or(path)))
}

/// Takes one message from the server in; returns what to answer it with.
fn take(conn: &mut Connection, message: Message, shared: &Shared) -> Option<Message> {
    match message {
        Message::Response(response) => {
            if let Some(path) = conn.resync.remove(&response.id) {
                let whole = response
                    .result
                    .and_then(|r| serde_json::from_value::<Document>(r).ok());
                if let Some(doc) = whole {
                    replace(&path, doc, shared);
                }
            } else if let Some(Some(answer)) = conn.waiting.remove(&response.id) {
                answer(match response.error {
                    Some(error) => Err(error.message),
                    None => Ok(response.result.unwrap_or_default()),
                });
            }
            None
        }
        Message::Request(request) => Some(Message::Response(Response::new_err(
            request.id,
            ErrorCode::MethodNotFound as i32,
            words::say(
                shared.lang(),
                "Iris takes no `{method}`",
                &[("method", Arg::from(request.method.as_str()))],
            ),
        ))),
        Message::Notification(note) => notification(conn, note, shared),
    }
}

/// Takes a notification in; returns a request to send when a document
/// must be asked for whole.
fn notification(conn: &mut Connection, note: Notification, shared: &Shared) -> Option<Message> {
    match note.method.as_str() {
        methods::DID_OPEN => {
            if let Ok(doc) = serde_json::from_value::<Document>(note.params) {
                opened(conn, doc, shared);
            }
        }
        methods::DID_CHANGE => {
            if let Ok(changed) = serde_json::from_value::<Changed>(note.params) {
                return change(conn, &changed, shared);
            }
        }
        methods::DID_CLOSE => {
            if let Ok(Closed { uri }) = serde_json::from_value::<Closed>(note.params) {
                if let Some(path) = conn.paths.remove(&uri) {
                    {
                        let mut state = shared.lock();
                        state.buffers.remove(&path);
                        count_documents(&mut state);
                    }
                    shared.changed.notify_all();
                    shared.tell(&Heard::Buffer { path, text: None });
                    shared.status_changed();
                }
            }
        }
        methods::CURSOR => {
            if let Ok(cursor) = serde_json::from_value::<Cursor>(note.params) {
                if let Some(heard) = cursor_at(conn, &cursor, shared) {
                    shared.tell(&heard);
                }
            }
        }
        methods::DIAGNOSTICS => {
            if let Ok(published) =
                serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(note.params)
            {
                if let Some(path) = path_of(&published.uri) {
                    shared.tell(&Heard::Diagnostics {
                        path,
                        version: published.version,
                        diagnostics: Arc::new(published.diagnostics),
                    });
                }
            }
        }
        methods::SHOW => {
            if let Ok(show) = serde_json::from_value::<Show>(note.params) {
                if let Some(path) = path_of(&show.uri) {
                    shared.tell(&Heard::Show {
                        path: path.to_path_buf(),
                        line: show.line.saturating_add(1),
                    });
                }
            }
        }
        _ => {}
    }
    None
}

fn opened(conn: &mut Connection, doc: Document, shared: &Shared) {
    let Some(path) = path_of(&doc.uri) else {
        return;
    };
    let text = Arc::new(doc.text);
    let heard = Heard::Buffer {
        path: Arc::clone(&path),
        text: Some(Arc::clone(&text)),
    };
    conn.paths.insert(doc.uri.clone(), Arc::clone(&path));
    {
        let mut state = shared.lock();
        state.buffers.insert(
            path,
            Buffer {
                uri: doc.uri,
                version: doc.version,
                text,
            },
        );
        count_documents(&mut state);
    }
    shared.changed.notify_all();
    shared.tell(&heard);
    shared.status_changed();
}

/// Makes the editor's changes on Iris's copy. A change whose version is
/// not the next, or that does not apply, makes the copy whole again from
/// the server.
fn change(conn: &mut Connection, changed: &Changed, shared: &Shared) -> Option<Message> {
    let path = conn.paths.get(&changed.uri)?;
    let text = {
        let mut state = shared.lock();
        let buffer = state.buffers.get_mut(path)?;
        let next = buffer.version.checked_add(1) == Some(changed.version);
        // Copied only while a listener still holds the text it was told.
        if next && text::apply(Arc::make_mut(&mut buffer.text), &changed.content_changes).is_ok() {
            buffer.version = changed.version;
            Some(Arc::clone(&buffer.text))
        } else {
            None
        }
    };
    let path = Arc::clone(path);
    if let Some(text) = text {
        shared.changed.notify_all();
        shared.tell(&Heard::Buffer {
            path,
            text: Some(text),
        });
        None
    } else {
        Some(ask_whole(conn, &changed.uri, path))
    }
}

/// The request for the whole text of `uri` (the file `path`), whose answer
/// [`take`] makes the copy of.
fn ask_whole(conn: &mut Connection, uri: &Uri, path: Arc<Path>) -> Message {
    let id = conn.next_id();
    conn.resync.insert(id.clone(), path);
    let params = serde_json::json!({ "uri": uri });
    Message::Request(Request::new(id, methods::DOCUMENT_TEXT.into(), params))
}

/// Makes Iris's copy of `path` the server's whole `doc`.
fn replace(path: &Arc<Path>, doc: Document, shared: &Shared) {
    let text = {
        let mut state = shared.lock();
        let Some(buffer) = state.buffers.get_mut(path) else {
            return;
        };
        buffer.version = doc.version;
        buffer.text = Arc::new(doc.text);
        Arc::clone(&buffer.text)
    };
    shared.changed.notify_all();
    shared.tell(&Heard::Buffer {
        path: Arc::clone(path),
        text: Some(text),
    });
}

/// Where the editor's cursor is, as Iris hears it.
fn cursor_at(conn: &Connection, cursor: &Cursor, shared: &Shared) -> Option<Heard> {
    // An open document's path is known; another file's is looked up.
    let uri = &cursor.text_document.uri;
    let path = match conn.paths.get(uri) {
        Some(path) => Arc::clone(path),
        None => path_of(uri)?,
    };
    let in_buffer = shared
        .lock()
        .buffers
        .get(&path)
        .map(|buffer| place(&buffer.text, cursor.position));
    // A file the editor does not have open is read with the lock let go.
    let (offset, column) = match in_buffer {
        Some(place) => place,
        None => place(&std::fs::read_to_string(&path).ok()?, cursor.position),
    };
    Some(Heard::Cursor {
        path,
        offset,
        line: cursor.position.line.saturating_add(1),
        column,
    })
}

/// The byte offset of `position` in `text`, and its column from 1 in
/// characters.
fn place(text: &str, position: lsp_types::Position) -> (usize, u32) {
    let offset = text::offset(text, position);
    let line_start = text[..offset].rfind('\n').map_or(0, |n| n + 1);
    let column = text[line_start..offset].chars().count() + 1;
    (offset, u32::try_from(column).unwrap_or(u32::MAX))
}
