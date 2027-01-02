//! An attached app, as Iris keeps it: the connection over the inspect
//! protocol (RFC-0077 §1), the element tree it mirrors (§3), and the rows the
//! Live side draws from it.
//!
//! [`stream`] is what `iris.attachApp(key)` returns. It connects through the
//! [`AppSource`], watches the tree, and sends a [`Live`] each time what the
//! window shows changes. Its reader runs on a thread of its own, because the
//! protocol's client is blocking; the stream itself only waits on what that
//! thread hands it, so an attached app that draws nothing costs Iris
//! nothing. When the view that reads the stream goes away (detach, or the
//! project closing), the stream is dropped, and the session says `bye`, which
//! the app answers by closing the connection, so the reader thread ends too.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use byard_inspect_protocol::{
    ClientHello, ClientMessage, ClientWriter, ElementInfo, Feature, Incoming, Instance, Mirror,
    Picked, ROOT, Row, ServerHello, ServerMessage, Watch,
};

use crate::running::AppSource;
use crate::words::{self, Arg, Language};

pub mod sources;
pub mod state;
pub mod telemetry;

use sources::Sources;
use state::{LiveCall, LiveState};

/// How many messages the reader thread may be ahead of the stream before it
/// waits, which leaves the app to hold the rest (and, past its own buffer,
/// to send a fresh tree once Iris has caught up).
const EVENTS: usize = 64;

/// The longest text a row shows of an element's text.
const DETAIL: usize = 80;

/// One row of the element tree: an element, a view instance it was drawn by,
/// or a row of a `for`.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct LiveRow {
    /// `e<handle>` for an element; `v<handle>.<n>` for a view instance and
    /// `r<handle>.<n>` for a `for` row, named after the first element they
    /// hold, so a group keeps its id for as long as that element keeps its
    /// handle (across frames and reactive-compatible reloads).
    pub id: String,
    /// The element's handle; for a group, its first element's.
    pub handle: i64,
    /// `element`, `view` or `row`.
    pub kind: String,
    /// What it is: the element's kind, the view's name, or `item 3`.
    pub name: String,
    /// The text an element draws, cut short; empty for a group.
    pub detail: String,
    /// How deep it is in the tree, from 0.
    pub depth: i64,
    /// The ids of the rows it is under, outermost first.
    pub ancestors: Vec<String>,
    /// Whether rows are under it.
    pub expandable: bool,
    /// The view instance it was written in, `0` for none.
    pub inst: i64,
    /// Where it was drawn, in logical pixels of the app's window.
    pub x: f64,
    /// See `x`.
    pub y: f64,
    /// See `x`.
    pub width: f64,
    /// See `x`.
    pub height: f64,
    /// The index of its file in [`Live::files`], or -1 where it is written
    /// nowhere the app knows.
    pub file: i64,
    /// Its first byte in that file.
    pub start: i64,
    /// The byte after its last.
    pub end: i64,
}

/// A file of the attached app's program.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct LiveFile {
    /// Its path: from the project root for a project file, as the resolver
    /// names it for a package's.
    pub path: String,
    /// Whether it is the project's own, which may be edited, rather than a
    /// package's.
    pub editable: bool,
}

/// One line of a list of facts: a name and its value.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct LiveFact {
    /// What it is.
    pub name: String,
    /// Its value, as text.
    pub value: String,
}

/// One property of an element's resolved style, and where it was set.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct LiveStyle {
    /// The property: `bg`, `p`, `color`.
    pub name: String,
    /// Its value.
    pub value: String,
    /// The tier that set it (RFC-0016): `theme`, `style`, `state`, `inline`.
    pub tier: String,
    /// For `state`, the block's states; empty otherwise.
    pub state: String,
    /// The file it is written in, as the `files` table names it, or empty
    /// for a theme default.
    pub file: String,
    /// Whether that file is the project's own.
    pub editable: bool,
    /// The line, from 1, or 0 where it is not known.
    pub line: i64,
    /// The byte it starts at, which "Open in editor" takes.
    pub start: i64,
}

/// The element being inspected: its layout and resolved style.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct LiveElement {
    /// Its handle, 0 while none is inspected.
    pub handle: i64,
    /// The inputs the layout engine was given.
    pub inputs: Vec<LiveFact>,
    /// What the layout engine worked out: size, position, padding, border,
    /// margin, content size.
    pub boxes: Vec<LiveFact>,
    /// Its resolved style, each property with its tier and line.
    pub resolved: Vec<LiveStyle>,
    /// The interaction states it is in.
    pub states: Vec<String>,
}

/// What the Live side shows of an attached app.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct Live {
    /// The app's key, as the running-apps listing names it.
    pub key: String,
    /// `connecting`, `live` once the first tree arrived, `ended` when the
    /// app closed the session, or `failed` when it could not be attached to.
    pub status: String,
    /// What went wrong, or why it ended; empty while all is well.
    pub message: String,
    /// The app's name, from its `hello`.
    pub app: String,
    /// The Byard version it runs on.
    pub byard: String,
    /// The protocol version of the session.
    pub protocol: String,
    /// The size of its window in logical pixels, 0 by 0 until known.
    pub width: f64,
    /// See `width`.
    pub height: f64,
    /// The app's frame the tree was last brought to.
    pub frame: i64,
    /// How many elements are drawn.
    pub elements: i64,
    /// The tree, in order, groups and all.
    pub rows: Vec<LiveRow>,
    /// The files spans index into.
    pub files: Vec<LiveFile>,
    /// The element being inspected.
    pub element: LiveElement,
    /// The element under the pointer while picking in the app's window, 0
    /// for none.
    pub hovered: i64,
    /// The element last picked by a press in the app's window, 0 when
    /// picking ended without one.
    pub picked: i64,
    /// How many times picking has ended, by a press or `Escape`: a view
    /// that waits for a pick watches this move.
    pub picks: i64,
    /// The state of the view instance that drew the inspected element.
    pub state: LiveState,
    /// The controller calls, newest last.
    pub calls: Vec<LiveCall>,
    /// Why the last write to a `var` was refused, or empty.
    pub refused: String,
    /// The frames, reloads and faults, while the Frames pane watches them.
    pub telemetry: telemetry::LiveTelemetry,
}

impl Live {
    fn new(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            status: "connecting".to_owned(),
            message: String::new(),
            app: String::new(),
            byard: String::new(),
            protocol: String::new(),
            width: 0.0,
            height: 0.0,
            frame: 0,
            elements: 0,
            rows: Vec::new(),
            files: Vec::new(),
            element: LiveElement::default(),
            hovered: 0,
            picked: 0,
            picks: 0,
            state: LiveState::none(),
            calls: Vec::new(),
            refused: String::new(),
            telemetry: telemetry::LiveTelemetry::default(),
        }
    }
}

/// The session Iris has with an attached app: the writing half of its
/// connection, which the controller's other calls send requests through.
#[derive(Debug)]
struct Session {
    key: String,
    writer: ClientWriter,
    next_id: u64,
    /// The element whose layout and style are watched, 0 for none.
    inspected: u32,
    /// The view instance whose state is watched.
    instance: Option<u32>,
    /// What the app sent of its frames, reloads and faults.
    timeline: telemetry::SharedTimeline,
}

/// The one session Iris may have, shared by the stream that reads it and
/// the calls that send to it. Iris attaches to one app at a time.
#[derive(Debug, Default)]
pub struct Sessions {
    current: Mutex<Option<Session>>,
    /// Where the attached app's elements are written, once an editor link
    /// asks for it (G16): its cursor outlines the element under it.
    written: Mutex<Option<crate::editor_link::app::Written>>,
    /// Shared flag saying whether Iris currently speaks Spanish.
    language: OnceLock<Arc<AtomicBool>>,
}

impl Sessions {
    /// No session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Follows the shared language flag for user-facing live messages.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.language.set(is_spanish);
    }

    pub(crate) fn lang(&self) -> Language {
        match self.language.get() {
            Some(flag) if flag.load(Ordering::Relaxed) => Language::Es,
            _ => Language::En,
        }
    }

    /// Sends a request to the app `key` names, with a fresh id that `make`
    /// puts in it, and returns that id.
    ///
    /// # Errors
    ///
    /// A line saying why: Iris is not attached to that app, or the
    /// connection failed.
    pub fn send(&self, key: &str, make: impl FnOnce(u64) -> ClientMessage) -> Result<u64, String> {
        let lang = self.lang();
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        let session = current.as_mut().filter(|s| s.key == key).ok_or_else(|| {
            words::say(
                lang,
                "Iris is not attached to {key}",
                &[("key", Arg::from(key))],
            )
        })?;
        session.next_id += 1;
        let id = session.next_id;
        session.writer.send(&make(id)).map_err(|e| {
            let error = e.to_string();
            words::say(
                lang,
                "cannot reach {key}: {error}",
                &[
                    ("key", Arg::from(key)),
                    ("error", Arg::from(error.as_str())),
                ],
            )
        })?;
        Ok(id)
    }

    /// Inspects the element `handle` of the app `key` names: watches its
    /// layout and style, and outlines it in the app's window, its padding and
    /// gaps tinted when `layout`. Handle 0 stops inspecting.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send).
    pub fn inspect(&self, key: &str, handle: u32, layout: bool) -> Result<(), String> {
        let previous = self.with_session(key, |s| std::mem::replace(&mut s.inspected, handle))?;
        if previous != 0 && previous != handle {
            self.send(key, |id| ClientMessage::Unwatch {
                id,
                what: Watch::Element,
                key: Some(previous),
            })?;
        }
        if handle != 0 {
            self.send(key, |id| ClientMessage::Watch {
                id,
                what: Watch::Element,
                key: Some(handle),
            })?;
        }
        let keys = if handle == 0 {
            Vec::new()
        } else {
            vec![handle]
        };
        self.send(key, |id| ClientMessage::Highlight { id, keys, layout })?;
        Ok(())
    }

    /// Watches the state of view instance `inst` of the app `key` names,
    /// in place of the one watched before.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send).
    pub fn watch_state(&self, key: &str, inst: u32) -> Result<(), String> {
        let previous = self.with_session(key, |s| s.instance.replace(inst))?;
        if previous == Some(inst) {
            return Ok(());
        }
        if let Some(previous) = previous {
            self.send(key, |id| ClientMessage::Unwatch {
                id,
                what: Watch::State,
                key: Some(previous),
            })?;
        }
        self.send(key, |id| ClientMessage::Watch {
            id,
            what: Watch::State,
            key: Some(inst),
        })?;
        Ok(())
    }

    /// The view instance whose state is watched in the app `key` names.
    fn watched_instance(&self, key: &str) -> Option<u32> {
        self.with_session(key, |s| s.instance).ok().flatten()
    }

    /// The element inspected in the app `key` names, 0 for none.
    fn inspected(&self, key: &str) -> u32 {
        self.with_session(key, |s| s.inspected).unwrap_or(0)
    }

    fn with_session<T>(&self, key: &str, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        let lang = self.lang();
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        current
            .as_mut()
            .filter(|s| s.key == key)
            .map(f)
            .ok_or_else(|| {
                words::say(
                    lang,
                    "Iris is not attached to {key}",
                    &[("key", Arg::from(key))],
                )
            })
    }

    /// The timeline of the app `key` names.
    ///
    /// # Errors
    ///
    /// Iris is not attached to that app.
    pub fn timeline(&self, key: &str) -> Result<telemetry::SharedTimeline, String> {
        self.with_session(key, |s| Arc::clone(&s.timeline))
    }

    /// Keeps where the attached app's elements are written from now on.
    pub fn keep_written(&self) {
        self.written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(Default::default);
    }

    fn note_written(&self, live: &Live) {
        if let Some(written) = self
            .written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            written.note(live);
        }
    }

    /// Outlines in the attached app the innermost element written in the
    /// project file `file` (by its id) at byte `offset`. Whether there was
    /// one.
    pub fn outline_written_at(&self, file: &str, offset: usize) -> bool {
        let found = self
            .written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|w| {
                w.at(file, offset)
                    .map(|(key, handle)| (key.to_owned(), handle))
            });
        let Some((key, handle)) = found else {
            return false;
        };
        self.send(&key, |id| ClientMessage::Highlight {
            id,
            keys: vec![handle],
            layout: false,
        })
        .is_ok()
    }

    /// Where the attached app's element `handle` is written: its project
    /// file's id and bytes.
    #[must_use]
    pub fn written_of(&self, handle: u32) -> Option<(String, usize, usize)> {
        self.written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|w| w.of(handle))
            .map(|(file, start, end)| (file.to_owned(), start, end))
    }

    /// Whether Iris is attached to the app `key` names.
    #[must_use]
    pub fn is_attached(&self, key: &str) -> bool {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|s| s.key == key)
    }

    fn open(&self, key: &str, writer: ClientWriter) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut old) = current.replace(Session {
            key: key.to_owned(),
            writer,
            next_id: 0,
            inspected: 0,
            instance: None,
            timeline: telemetry::SharedTimeline::default(),
        }) {
            // A session left open by a stream that is still going away.
            let _ = old.writer.send(&ClientMessage::Bye);
        }
    }

    /// Ends the session with the app `key` names, if it is the current one:
    /// says `bye`, which the app answers by closing the connection.
    fn close(&self, key: &str) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current.as_ref().is_some_and(|s| s.key == key)
            && let Some(mut session) = current.take()
        {
            // An app that is gone already closed its side.
            let _ = session.writer.send(&ClientMessage::Bye);
        }
    }
}

/// Ends the session when the stream that opened it is dropped.
struct Leave {
    sessions: Arc<Sessions>,
    key: String,
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.sessions.close(&self.key);
    }
}

/// What the reader thread hands the stream.
enum Event {
    /// The handshake is done.
    Attached {
        writer: ClientWriter,
        server: Box<ServerHello>,
    },
    /// A message from the app.
    Message(Box<ServerMessage>),
    /// The session is over: the app said `bye` or closed, or could not be
    /// attached to. `failed` tells the two apart.
    Ended { failed: bool, message: String },
}

/// The hello Iris attaches with: every feature it shows.
#[must_use]
pub fn hello() -> ClientHello {
    ClientHello::new(
        "iris",
        env!("CARGO_PKG_VERSION"),
        vec![
            Feature::Tree,
            Feature::State,
            Feature::Calls,
            Feature::Telemetry,
            Feature::Write,
            Feature::Pick,
        ],
    )
}

/// Attaches to the app `key` names and streams what the Live side
/// shows of it, until the stream is dropped or the app ends the session.
pub fn stream(
    source: Arc<dyn AppSource>,
    sessions: Arc<Sessions>,
    key: String,
) -> impl byard::Stream<Item = Live> {
    byard::feed(move |tx| async move {
        let (events_tx, mut events) = tokio::sync::mpsc::channel(EVENTS);
        let thread_key = key.clone();
        let spawned = std::thread::Builder::new()
            .name("iris-live".to_owned())
            .spawn(move || read(&*source, &thread_key, &events_tx));
        let mut live = Live::new(&key);
        if let Err(e) = spawned {
            let error = e.to_string();
            "failed".clone_into(&mut live.status);
            live.message = words::say(
                sessions.lang(),
                "cannot start the connection's thread: {error}",
                &[("error", Arg::from(error.as_str()))],
            );
            let _ = tx.send(live).await;
            return;
        }
        if tx.send(live.clone()).await.is_err() {
            return;
        }
        let _leave = Leave {
            sessions: Arc::clone(&sessions),
            key: key.clone(),
        };
        let mut tree = Tree::default();
        while let Some(first) = events.recv().await {
            let mut next = Some(first);
            let mut ended = false;
            // What arrived while the last update was being sent is taken in
            // one go: the window shows the newest tree, not every one.
            while let Some(event) = next {
                ended |= tree.take(event, &mut live, &sessions);
                next = if ended { None } else { events.try_recv().ok() };
            }
            tree.show(sessions.lang(), &mut live);
            sessions.note_written(&live);
            if tx.send(live.clone()).await.is_err() || ended {
                return;
            }
        }
    })
}

/// The reader thread: connects, hands the writer over, then hands over every
/// message until the session ends or the stream has gone.
fn read(source: &dyn AppSource, key: &str, events: &tokio::sync::mpsc::Sender<Event>) {
    let link = match source.attach(key, &hello()) {
        Ok(link) => link,
        Err(message) => {
            let _ = events.blocking_send(Event::Ended {
                failed: true,
                message,
            });
            return;
        }
    };
    let mut reader = link.reader;
    let attached = Event::Attached {
        writer: link.writer,
        server: Box::new(reader.server().clone()),
    };
    if events.blocking_send(attached).is_err() {
        return;
    }
    loop {
        let event = match reader.recv() {
            Ok(Incoming::Message(message)) => Event::Message(Box::new(message)),
            // A message of a later minor, which this Iris does not show.
            Ok(Incoming::Unknown(_)) => continue,
            Err(byard_inspect_protocol::ClientError::Closed) => Event::Ended {
                failed: false,
                message: String::new(),
            },
            Err(e) => Event::Ended {
                failed: true,
                message: e.to_string(),
            },
        };
        let ended = matches!(event, Event::Ended { .. });
        if events.blocking_send(event).is_err() || ended {
            return;
        }
    }
}

/// The tree as the stream keeps it between updates.
#[derive(Debug, Default)]
struct Tree {
    mirror: Mirror,
    /// Whether the mirror changed since the rows were last made.
    dirty: bool,
    /// The app's files on disk, for the lines of what it sends.
    sources: Sources,
    /// The session's timeline, once attached, and whether it changed since
    /// it was last shown.
    timeline: Option<telemetry::SharedTimeline>,
    timeline_changed: bool,
}

impl Tree {
    /// Takes one event in. Returns whether the session is over.
    fn take(&mut self, event: Event, live: &mut Live, sessions: &Sessions) -> bool {
        match event {
            Event::Attached { writer, server } => {
                sessions.open(&live.key, writer);
                self.timeline = sessions.timeline(&live.key).ok();
                self.sources = Sources::new(std::path::Path::new(&server.project));
                live.app = server.app;
                live.byard = server.byard;
                live.protocol = byard_inspect_protocol::negotiate(
                    server.protocol,
                    byard_inspect_protocol::PROTOCOL,
                )
                .unwrap_or(server.protocol)
                .to_string();
                Self::watch(live, sessions);
                false
            }
            Event::Message(message) => self.message(*message, live, sessions),
            Event::Ended { failed, message } => {
                (if failed { "failed" } else { "ended" }).clone_into(&mut live.status);
                if live.message.is_empty() {
                    let lang = sessions.lang();
                    live.message = if message.is_empty() {
                        words::say(
                            lang,
                            "{app} closed the connection.",
                            &[("app", Arg::from(app_name(lang, live)))],
                        )
                    } else {
                        message
                    };
                }
                true
            }
        }
    }

    /// Asks for the tree, from the start.
    fn watch(live: &mut Live, sessions: &Sessions) {
        let sent = sessions.send(&live.key, |id| ClientMessage::Watch {
            id,
            what: Watch::Tree,
            key: None,
        });
        if let Err(message) = sent {
            live.message = message;
        }
    }

    fn message(&mut self, message: ServerMessage, live: &mut Live, sessions: &Sessions) -> bool {
        match message {
            ServerMessage::Files { files } => {
                self.sources.forget();
                live.files = files
                    .into_iter()
                    .map(|f| LiveFile {
                        editable: f.origin.is_editable(),
                        path: f.path.into_owned(),
                    })
                    .collect();
            }
            ServerMessage::Tree(tree) => {
                if let Err(e) = self.mirror.set_tree(tree) {
                    let error = e.to_string();
                    live.message = words::say(
                        sessions.lang(),
                        "the app sent a tree that does not read: {error}",
                        &[("error", Arg::from(error.as_str()))],
                    );
                    return false;
                }
                "live".clone_into(&mut live.status);
                live.message.clear();
                self.dirty = true;
            }
            ServerMessage::Ops(ops) => {
                if let Err(e) = self.mirror.apply(ops) {
                    let error = e.to_string();
                    // A batch that does not fit the tree kept: start over
                    // from a fresh one rather than show a wrong tree.
                    live.message = words::say(
                        sessions.lang(),
                        "the tree fell out of step ({error}); asking for it again",
                        &[("error", Arg::from(error.as_str()))],
                    );
                    let _ = sessions.send(&live.key, |id| ClientMessage::Unwatch {
                        id,
                        what: Watch::Tree,
                        key: None,
                    });
                    Self::watch(live, sessions);
                    return false;
                }
                self.dirty = true;
            }
            ServerMessage::Element(info) => {
                if info.handle == sessions.inspected(&live.key) {
                    live.element = self.element(info, &live.files);
                }
            }
            ServerMessage::Picked(picked) => Self::picked(&picked, live),
            ServerMessage::State(info) => {
                if sessions.watched_instance(&live.key) == Some(info.inst) {
                    live.state = LiveState::from_info(info);
                }
            }
            ServerMessage::Wrote(wrote) => live.refused = wrote.refused.unwrap_or_default(),
            ServerMessage::Call(info) => state::apply_call(&mut live.calls, info),
            message @ (ServerMessage::Telemetry(_)
            | ServerMessage::Reload(_)
            | ServerMessage::Fault(_)
            | ServerMessage::Pressure(_)
            | ServerMessage::Traced(_)) => {
                if let Some(timeline) = &self.timeline {
                    telemetry::lock(timeline).take_in(
                        sessions.lang(),
                        message,
                        &live.files,
                        &mut self.sources,
                    );
                    self.timeline_changed = true;
                }
            }
            ServerMessage::Bye => {
                let lang = sessions.lang();
                live.message = words::say(
                    lang,
                    "{app} closed.",
                    &[("app", Arg::from(app_name(lang, live)))],
                );
                "ended".clone_into(&mut live.status);
                return true;
            }
            ServerMessage::Refused(refused) if refused.id.is_none() => {
                "failed".clone_into(&mut live.status);
                live.message = refused.to_string();
                return true;
            }
            // A refused request, a `dropped` before a fresh tree, and the
            // answers later issues show, are not the tree's.
            _ => {}
        }
        false
    }

    /// An element's detail as the window shows it, each value with its line.
    fn element(&mut self, info: ElementInfo, files: &[LiveFile]) -> LiveElement {
        let fact = |name: &str, value: String| LiveFact {
            name: name.to_owned(),
            value,
        };
        let layout = &info.layout;
        let sides = |s: [f32; 4]| {
            if s.iter().all(|v| v.to_bits() == s[0].to_bits()) {
                number(s[0])
            } else {
                format!(
                    "{} {} {} {}",
                    number(s[0]),
                    number(s[1]),
                    number(s[2]),
                    number(s[3])
                )
            }
        };
        let pair = |p: [f32; 2], by: &str| format!("{}{by}{}", number(p[0]), number(p[1]));
        let boxes = vec![
            fact("size", pair(layout.size, " × ")),
            fact("position", pair(layout.location, ", ")),
            fact("padding", sides(layout.padding)),
            fact("border", sides(layout.border)),
            fact("margin", sides(layout.margin)),
            fact("content", pair(layout.content, " × ")),
        ];
        let resolved = info
            .style
            .into_iter()
            .map(|v| {
                let file = v.span.and_then(|s| files.get(s.file as usize));
                let line = match (file, v.span) {
                    (Some(f), Some(span)) => self
                        .sources
                        .position(&f.path, f.editable, span.start)
                        .map_or(0, |(line, _)| i64::from(line)),
                    _ => 0,
                };
                LiveStyle {
                    name: v.name,
                    value: v.value,
                    tier: v.tier,
                    state: v.state.unwrap_or_default(),
                    file: file.map(|f| f.path.clone()).unwrap_or_default(),
                    editable: file.is_some_and(|f| f.editable),
                    line,
                    start: v.span.map_or(0, |s| i64::from(s.start)),
                }
            })
            .collect();
        LiveElement {
            handle: i64::from(info.handle),
            inputs: info
                .layout
                .inputs
                .into_iter()
                .map(|(name, value)| LiveFact { name, value })
                .collect(),
            boxes,
            resolved,
            states: info.states,
        }
    }

    /// What picking found.
    fn picked(picked: &Picked, live: &mut Live) {
        if picked.press || picked.ended {
            live.picked = if picked.press {
                i64::from(picked.handle)
            } else {
                0
            };
            live.picks += 1;
            live.hovered = 0;
        } else {
            live.hovered = i64::from(picked.handle);
        }
    }

    /// Brings `live` to the mirror, if it changed.
    fn show(&mut self, lang: Language, live: &mut Live) {
        if self.timeline_changed
            && let Some(timeline) = &self.timeline
        {
            self.timeline_changed = false;
            live.telemetry = telemetry::lock(timeline).view_in(lang, 0);
        }
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let [width, height] = self.mirror.window().unwrap_or([0.0; 2]);
        live.width = f64::from(width);
        live.height = f64::from(height);
        live.frame = i64::try_from(self.mirror.frame()).unwrap_or(i64::MAX);
        live.elements = i64::try_from(self.mirror.len()).unwrap_or(i64::MAX);
        rows_in(lang, &self.mirror, &mut live.rows);
    }
}

/// A length without a trailing `.0`.
fn number(value: f32) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn app_name(lang: Language, live: &Live) -> &str {
    if live.app.is_empty() {
        words::tr(lang, "The app")
    } else {
        &live.app
    }
}

/// A group a run of siblings is drawn under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    /// A row of a `for`.
    Row(Row),
    /// A view instance, by id.
    View(u32),
}

/// The rows of the tree `mirror` holds, into `out`: each element under its
/// parent, and a run of siblings drawn by one view instance, or rooted in one
/// row of a `for`, under a row of its own for that instance or `for` row.
pub fn rows(mirror: &Mirror, out: &mut Vec<LiveRow>) {
    rows_in(Language::En, mirror, out);
}

/// As [`rows`], with user-facing group names spoken in `lang`.
pub fn rows_in(lang: Language, mirror: &Mirror, out: &mut Vec<LiveRow>) {
    out.clear();
    let mut ancestors = Vec::new();
    walk(lang, mirror, ROOT, 0, 0, &mut ancestors, out);
    // A row is expandable when the row after it is deeper.
    let deeper: Vec<bool> = out
        .windows(2)
        .map(|pair| pair[1].depth > pair[0].depth)
        .chain(std::iter::once(false))
        .collect();
    for (row, deeper) in out.iter_mut().zip(deeper) {
        row.expandable = deeper;
    }
}

/// Adds the rows of `parent`'s children, at `depth`, under `ancestors`.
/// `parent_inst` is the view instance `parent` was written in.
fn walk(
    lang: Language,
    mirror: &Mirror,
    parent: u32,
    parent_inst: u32,
    depth: i64,
    ancestors: &mut Vec<String>,
    out: &mut Vec<LiveRow>,
) {
    let mut open: Vec<Group> = Vec::new();
    let around = ancestors.len();
    let mut wanted = Vec::new();
    for &handle in mirror.children(parent) {
        let Some(element) = mirror.get(handle) else {
            continue;
        };
        groups(mirror, element.row, element.inst, parent_inst, &mut wanted);
        let kept = open.iter().zip(&wanted).take_while(|(a, b)| a == b).count();
        open.truncate(kept);
        ancestors.truncate(around + kept);
        for (n, group) in wanted.iter().enumerate().skip(kept) {
            let (prefix, name, inst) = match *group {
                Group::Row(row) => (
                    "r",
                    words::say(
                        lang,
                        "item {index}",
                        &[("index", Arg::from(u64::from(row.slot) + 1))],
                    ),
                    0,
                ),
                Group::View(inst) => (
                    "v",
                    mirror
                        .instance(inst)
                        .and_then(|i| mirror.name(i.view))
                        .unwrap_or("?")
                        .to_owned(),
                    inst,
                ),
            };
            let id = format!("{prefix}{handle}.{n}");
            out.push(LiveRow {
                id: id.clone(),
                handle: i64::from(handle),
                kind: if prefix == "r" { "row" } else { "view" }.to_owned(),
                name,
                detail: String::new(),
                depth: depth + i64::try_from(n).unwrap_or(i64::MAX),
                ancestors: ancestors.clone(),
                expandable: true,
                inst: i64::from(inst),
                x: f64::from(element.rect[0]),
                y: f64::from(element.rect[1]),
                width: f64::from(element.rect[2]),
                height: f64::from(element.rect[3]),
                file: -1,
                start: 0,
                end: 0,
            });
            ancestors.push(id);
            open.push(*group);
        }
        let id = format!("e{handle}");
        let span = element.span;
        out.push(LiveRow {
            id: id.clone(),
            handle: i64::from(handle),
            kind: "element".to_owned(),
            name: mirror.name(element.kind).unwrap_or("?").to_owned(),
            detail: cut(&element.text),
            depth: depth + i64::try_from(open.len()).unwrap_or(i64::MAX),
            ancestors: ancestors.clone(),
            expandable: false,
            inst: i64::from(element.inst),
            x: f64::from(element.rect[0]),
            y: f64::from(element.rect[1]),
            width: f64::from(element.rect[2]),
            height: f64::from(element.rect[3]),
            file: span.map_or(-1, |s| i64::from(s.file)),
            start: span.map_or(0, |s| i64::from(s.start)),
            end: span.map_or(0, |s| i64::from(s.end)),
        });
        ancestors.push(id);
        let inner = depth + i64::try_from(open.len()).unwrap_or(i64::MAX) + 1;
        walk(lang, mirror, handle, element.inst, inner, ancestors, out);
        ancestors.truncate(around + open.len());
    }
    ancestors.truncate(around);
}

/// The groups an element written in instance `inst`, under a parent written
/// in `parent_inst`, opens: its `for` row, then each view instance between
/// the nearest instance it shares with its parent and its own, outermost
/// first. An element passed into a view as content was written in an outer
/// instance and opens none of the view's.
fn groups(mirror: &Mirror, row: Option<Row>, inst: u32, parent_inst: u32, out: &mut Vec<Group>) {
    out.clear();
    if let Some(row) = row {
        out.push(Group::Row(row));
    }
    let start = out.len();
    let mut at = inst;
    let mut steps = 0usize;
    while at != 0 && !encloses(mirror, at, parent_inst) && steps < mirror.instances().len() {
        out.push(Group::View(at));
        at = mirror.instance(at).map_or(0, |i: &Instance| i.parent);
        steps += 1;
    }
    out[start..].reverse();
}

/// Whether instance `outer` is `inner` or one of the instances `inner` was
/// called from.
fn encloses(mirror: &Mirror, outer: u32, inner: u32) -> bool {
    let mut at = inner;
    let mut steps = 0usize;
    while at != 0 && steps <= mirror.instances().len() {
        if at == outer {
            return true;
        }
        at = mirror.instance(at).map_or(0, |i| i.parent);
        steps += 1;
    }
    false
}

/// `text` on one line, cut to [`DETAIL`] characters.
fn cut(text: &str) -> String {
    let mut line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(DETAIL)
        .collect();
    if text.chars().nth(DETAIL).is_some() {
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests;
