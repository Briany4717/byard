//! What all of the server's connections share: the clients, the tree they
//! watch, and the records the logic thread hands over (RFC-0077 §1, §3).
//!
//! The hub runs on the server's one thread. It turns recording on when the
//! first client watches the tree and off when the last stops, applies each
//! record once, writes the frame's changes once, and copies those bytes to
//! every client that watches. A client whose outbox is full is skipped, and
//! counted, until it has read everything; then it gets one `dropped` and a
//! fresh `tree`. Nothing here ever waits on a client.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use byard_core::inspect::{
    Answer, ElementDetail, FrameRecord, Highlight, InspectChannel, PageRequest, Request, VarWrite,
};
use byard_inspect_protocol::{
    ElementInfo, LayoutInfo, MAX_LINE, PageInfo, Picked, Reason, Refused, ServerMessage, StateInfo,
    StyleValue, Traced, Wrote, encode_line,
};
use tokio::sync::Notify;

use crate::diff::TreeState;
use crate::outbox::Outbox;
use crate::telemetry::Traces;

/// One connected client, from its handshake on.
#[derive(Debug)]
struct Client {
    id: u64,
    outbox: Rc<Outbox>,
    /// Whether it watches the tree.
    watching: bool,
    /// Whether it is owed a whole tree.
    owed: Owed,
    /// It fell behind: how many frames of changes it was not sent.
    behind: Option<u64>,
    /// The element whose layout and style it watches, by handle, and the
    /// `watch` to answer with the first detail sent.
    element: Option<(u32, Option<u64>)>,
    /// What it asked the app to outline.
    outline: Outline,
    /// Whether it is picking.
    picking: bool,
    /// The view instances whose bindings it watches, each with the `watch`
    /// to answer with the first state sent.
    state: Vec<(u32, Option<u64>)>,
    /// What it watches as it happens, besides the tree.
    feeds: Feeds,
}

/// What a client watches as it happens, besides the tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Feeds {
    /// Controller calls.
    calls: bool,
    /// Telemetry, reloads, faults and memory pressure.
    telemetry: bool,
}

/// What a client asked the app to outline.
#[derive(Debug, Default)]
struct Outline {
    /// The elements, by handle.
    keys: Vec<u32>,
    /// Whether the first one's layout is tinted.
    layout: bool,
}

#[derive(Debug)]
struct State {
    channel: Arc<InspectChannel>,
    max_clients: usize,
    clients: Vec<Client>,
    /// How many clients watch the tree.
    watchers: usize,
    tree: TreeState,
    /// The latest record, held until a frame is presented.
    pending: Option<FrameRecord>,
    /// The presented-frame count the last sent frame was paced by.
    last_presented: u64,
    /// The last frame's changes, written once for every client.
    frame: Vec<u8>,
    /// A `files` and `tree` pair, written for one client.
    snapshot: Vec<u8>,
    /// What the app was last asked to watch, outline and pick, so it is asked
    /// again only when that changes.
    asked: Asked,
    /// The element under the pointer while picking, by handle.
    hovered: Option<u32>,
    /// A message for one or a few clients, kept for its capacity.
    line: Vec<u8>,
    /// The last state the app sent of each watched instance, for a client
    /// that starts watching one another client watches.
    states: HashMap<u32, StateInfo>,
    /// The writes and pages asked of the app, by the server's own request
    /// id: the client and the request it answers.
    asking: HashMap<u64, (u64, u64)>,
    /// The next of the server's own request ids.
    next_ask: u64,
    /// Where a client's traces are written, and the client whose trace is
    /// open: it is closed when that client leaves.
    traces: Traces,
    tracer: Option<u64>,
}

/// What the app's logic thread was last asked for.
#[derive(Debug, Default, PartialEq)]
struct Asked {
    watch: Vec<u32>,
    highlight: Highlight,
    pick: bool,
    state: Vec<u32>,
    calls: bool,
    telemetry: bool,
}

/// What a watching client is owed besides the next frame's changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owed {
    /// Nothing: it has the tree.
    Nothing,
    /// The whole tree, answering the `watch` with this id (`None` for one
    /// sent after `dropped`).
    Tree(Option<u64>),
}

/// The shared state, behind the one handle every task holds.
#[derive(Debug)]
pub(crate) struct Hub {
    state: RefCell<State>,
    /// How many connections are open, so a closing server can wait for its
    /// `bye` to be written.
    sessions: Cell<usize>,
    sessions_done: Notify,
}

/// A refused admission: the server already has as many clients as it takes.
#[derive(Debug)]
pub(crate) struct Full;

impl Hub {
    pub(crate) fn new(
        channel: Arc<InspectChannel>,
        max_clients: usize,
        traces: Traces,
    ) -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(State {
                channel,
                max_clients,
                clients: Vec::new(),
                watchers: 0,
                tree: TreeState::new(),
                pending: None,
                last_presented: 0,
                frame: Vec::new(),
                snapshot: Vec::new(),
                asked: Asked::default(),
                hovered: None,
                line: Vec::new(),
                states: HashMap::new(),
                asking: HashMap::new(),
                next_ask: 0,
                traces,
                tracer: None,
            }),
            sessions: Cell::new(0),
            sessions_done: Notify::new(),
        })
    }

    /// Takes a client in, unless the server already has as many as it takes.
    pub(crate) fn admit(&self, id: u64, outbox: &Rc<Outbox>) -> Result<(), Full> {
        let mut state = self.state.borrow_mut();
        if state.clients.len() >= state.max_clients {
            return Err(Full);
        }
        state.clients.push(Client {
            id,
            outbox: Rc::clone(outbox),
            watching: false,
            owed: Owed::Nothing,
            behind: None,
            element: None,
            outline: Outline::default(),
            picking: false,
            state: Vec::new(),
            feeds: Feeds::default(),
        });
        Ok(())
    }

    /// Lets a client go: it stops watching, and its outbox closes. What it
    /// asked the app to outline is taken off on the next frame.
    pub(crate) fn remove(&self, id: u64) {
        let mut state = self.state.borrow_mut();
        state.unwatch(id);
        // A trace its client can no longer stop is closed.
        if state.tracer == Some(id) {
            state.tracer = None;
            let _ = state.channel.telemetry().stop_trace();
        }
        if let Some(at) = state.clients.iter().position(|c| c.id == id) {
            let client = state.clients.swap_remove(at);
            client.outbox.close();
        }
        state.sync();
    }

    /// The client watches the layout and style of the element `handle`,
    /// answering the `watch` `request` with the first detail.
    pub(crate) fn watch_element(&self, id: u64, request: u64, handle: u32) {
        let mut state = self.state.borrow_mut();
        if let Some(client) = state.clients.iter_mut().find(|c| c.id == id) {
            client.element = Some((handle, Some(request)));
        }
        state.sync();
    }

    /// The client stops watching an element.
    pub(crate) fn unwatch_element(&self, id: u64) {
        let mut state = self.state.borrow_mut();
        if let Some(client) = state.clients.iter_mut().find(|c| c.id == id) {
            client.element = None;
        }
        state.sync();
    }

    /// The client asks the app to outline `keys`, and to tint the first
    /// one's layout when `layout`.
    pub(crate) fn highlight(&self, id: u64, keys: Vec<u32>, layout: bool) {
        let mut state = self.state.borrow_mut();
        if let Some(client) = state.clients.iter_mut().find(|c| c.id == id) {
            client.outline = Outline { keys, layout };
        }
        state.sync();
    }

    /// The client turns picking on or off. Picking needs the tree, so it
    /// keeps recording on while any client picks.
    pub(crate) fn pick(&self, id: u64, on: bool) {
        let mut state = self.state.borrow_mut();
        let was = state.keeps_tree();
        if let Some(client) = state.clients.iter_mut().find(|c| c.id == id) {
            client.picking = on;
        }
        if !on && !state.clients.iter().any(|c| c.picking) {
            state.hovered = None;
        }
        state.tree_kept(was);
        state.sync();
    }

    /// The client watches the bindings of view instance `inst`, answering
    /// the `watch` `request` with the first state: now, when another client
    /// already watches it, or when the app sends it.
    pub(crate) fn watch_state(&self, id: u64, request: u64, inst: u32) {
        let mut state = self.state.borrow_mut();
        let known = state.states.get(&inst).cloned();
        let State { clients, line, .. } = &mut *state;
        if let Some(client) = clients.iter_mut().find(|c| c.id == id) {
            client.state.retain(|(i, _)| *i != inst);
            match known {
                Some(mut info) => {
                    info.id = Some(request);
                    line.clear();
                    if encode_line(&ServerMessage::State(info), line).is_ok() {
                        client.outbox.try_push(line);
                    }
                    client.state.push((inst, None));
                }
                None => client.state.push((inst, Some(request))),
            }
        }
        state.sync();
    }

    /// The client stops watching instance `inst`, or every instance.
    pub(crate) fn unwatch_state(&self, id: u64, inst: Option<u32>) {
        let mut state = self.state.borrow_mut();
        if let Some(client) = state.clients.iter_mut().find(|c| c.id == id) {
            client
                .state
                .retain(|(i, _)| inst.is_some_and(|inst| inst != *i));
        }
        state.sync();
    }

    /// The client starts or stops watching controller calls.
    pub(crate) fn watch_calls(&self, id: u64, on: bool) {
        let mut state = self.state.borrow_mut();
        if let Some(client) = state.clients.iter_mut().find(|c| c.id == id) {
            client.feeds.calls = on;
        }
        state.sync();
    }

    /// The client starts or stops watching telemetry, reloads, faults and
    /// memory pressure.
    pub(crate) fn watch_telemetry(&self, id: u64, on: bool) {
        let mut state = self.state.borrow_mut();
        if let Some(client) = state.clients.iter_mut().find(|c| c.id == id) {
            client.feeds.telemetry = on;
        }
        state.sync();
    }

    /// Starts or stops the app's trace for the client's `request`, and
    /// answers it with `traced`. The file is made here, on the server's
    /// thread, so an app that is not drawing still answers at once.
    pub(crate) fn trace(&self, id: u64, request: u64, on: bool) {
        let mut state = self.state.borrow_mut();
        let tap = state.channel.telemetry();
        let traced = if on {
            match state.traces.start(tap) {
                Ok(path) => Traced {
                    id: request,
                    on: true,
                    path: Some(path.to_string_lossy().into_owned()),
                    refused: None,
                },
                Err(why) => Traced {
                    id: request,
                    on: tap.trace_path().is_some(),
                    path: None,
                    refused: Some(why),
                },
            }
        } else {
            Traced {
                id: request,
                on: false,
                path: tap.stop_trace().map(|p| p.to_string_lossy().into_owned()),
                refused: None,
            }
        };
        if traced.refused.is_none() {
            state.tracer = traced.on.then_some(id);
        }
        state.send_to(id, &ServerMessage::Traced(traced));
    }

    /// Asks the app to write `value` to the `var` `name` of instance `inst`,
    /// for the client's `request`, or says why the value cannot be written.
    pub(crate) fn write_var(
        &self,
        id: u64,
        request: u64,
        inst: u32,
        name: String,
        value: &serde_json::Value,
    ) -> Result<(), String> {
        let value = crate::wire::from_json(value)?;
        let mut state = self.state.borrow_mut();
        let ask = state.ask(id, request);
        let write = VarWrite {
            id: ask,
            inst,
            name,
            value,
        };
        if state.channel.request(Request::Write(Box::new(write))) {
            Ok(())
        } else {
            state.asking.remove(&ask);
            Err("the app has too many requests waiting".to_owned())
        }
    }

    /// Asks the app for the next page of the long value `of` names, from
    /// `from`, for the client's `request`.
    pub(crate) fn more(&self, id: u64, request: u64, of: &str, from: u64) -> Result<(), String> {
        let (inst, name) = byard_inspect_protocol::state::paged(of)
            .ok_or_else(|| format!("`{of}` names no binding of a view instance"))?;
        let from = usize::try_from(from).map_err(|_| format!("{from} is past any value"))?;
        let mut state = self.state.borrow_mut();
        let ask = state.ask(id, request);
        let page = PageRequest {
            id: ask,
            inst,
            name: name.to_owned(),
            from,
        };
        if state.channel.request(Request::More(Box::new(page))) {
            Ok(())
        } else {
            state.asking.remove(&ask);
            Err("the app has too many requests waiting".to_owned())
        }
    }

    /// The client starts watching the tree. It is sent the whole tree, now if
    /// the server has one that is current, or with the next record.
    pub(crate) fn watch_tree(&self, id: u64, request: u64) {
        let mut state = self.state.borrow_mut();
        let kept = state.keeps_tree();
        let State {
            channel,
            clients,
            watchers,
            tree,
            snapshot,
            ..
        } = &mut *state;
        let Some(client) = clients.iter_mut().find(|c| c.id == id) else {
            return;
        };
        if !client.watching {
            client.watching = true;
            *watchers += 1;
        }
        client.behind = None;
        // Another client keeps the tree current; the first turns recording
        // on and waits for the record that brings.
        if kept && tree.has_frame() {
            if !send_snapshot(tree, snapshot, client, Some(request)) {
                // Others still keep the tree, so recording stays on.
                *watchers -= 1;
            }
        } else {
            client.owed = Owed::Tree(Some(request));
            if !kept {
                tree.reset();
                channel.set_active(true);
            }
        }
    }

    /// The client stops watching the tree.
    pub(crate) fn unwatch_tree(&self, id: u64) {
        self.state.borrow_mut().unwatch(id);
    }

    /// A record or a presented frame arrived.
    pub(crate) fn on_wake(&self) {
        self.state.borrow_mut().on_wake();
    }

    /// Whether a record waits for a frame to be presented.
    pub(crate) fn holds_frame(&self) -> bool {
        self.state.borrow().pending.is_some()
    }

    /// Sends the record that waits without a presented frame.
    pub(crate) fn send_unseen(&self) {
        self.state.borrow_mut().send_pending();
    }

    /// The client's writer wrote everything it had. A client that fell
    /// behind is told how many frames it missed and sent the whole tree.
    pub(crate) fn drained(&self, id: u64) {
        let mut state = self.state.borrow_mut();
        let State {
            clients,
            tree,
            snapshot,
            ..
        } = &mut *state;
        let Some(client) = clients.iter_mut().find(|c| c.id == id) else {
            return;
        };
        let Some(frames) = client.behind else {
            return;
        };
        snapshot.clear();
        if encode_line(&ServerMessage::Dropped { frames }, snapshot).is_err()
            || !client.outbox.try_push(snapshot)
        {
            return;
        }
        client.behind = None;
        if !tree.has_frame() {
            client.owed = Owed::Tree(None);
        } else if !send_snapshot(tree, snapshot, client, None) {
            state.lost_watcher();
        }
    }

    /// Says `bye` to every client and closes them, when the app is closing.
    pub(crate) fn close_all(&self) {
        let mut state = self.state.borrow_mut();
        let mut bye = Vec::new();
        let said = encode_line(&ServerMessage::Bye, &mut bye).is_ok();
        for client in &state.clients {
            if said {
                client.outbox.try_push(&bye);
            }
            client.outbox.close();
        }
        if state.watchers > 0 {
            state.watchers = 0;
            state.channel.set_active(false);
        }
        state.channel.telemetry().set_watched(false);
        if state.tracer.take().is_some() {
            let _ = state.channel.telemetry().stop_trace();
        }
        state.clients.clear();
        if let Some(record) = state.pending.take() {
            state.channel.give_back(record);
        }
    }

    /// A connection opened.
    pub(crate) fn session_started(&self) {
        self.sessions.set(self.sessions.get() + 1);
    }

    /// A connection closed.
    pub(crate) fn session_ended(&self) {
        self.sessions.set(self.sessions.get().saturating_sub(1));
        if self.sessions.get() == 0 {
            self.sessions_done.notify_waiters();
        }
    }

    /// Resolves once every connection has closed.
    pub(crate) async fn sessions_ended(&self) {
        loop {
            let notified = self.sessions_done.notified();
            if self.sessions.get() == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// Queues the file table and the whole tree for `client`, answering the
/// `watch` `request` when there is one. A tree that does not fit in its
/// outbox leaves the client behind, to be sent once it has read.
///
/// Returns `false` for a tree longer than a line may be: the client is told
/// so and stops watching, since it cannot be brought up to date, and the
/// caller counts it out of the watchers.
fn send_snapshot(
    tree: &mut TreeState,
    buf: &mut Vec<u8>,
    client: &mut Client,
    request: Option<u64>,
) -> bool {
    buf.clear();
    let written = tree
        .write_files(buf)
        .and_then(|()| tree.write_tree(request, buf));
    if written.is_err() {
        refuse_tree(client, buf);
        return false;
    }
    client.owed = Owed::Nothing;
    if !client.outbox.try_push(buf) {
        client.behind = Some(client.behind.unwrap_or(0));
    }
    true
}

/// Tells `client` its tree is longer than a line may be, and stops sending
/// it the tree.
fn refuse_tree(client: &mut Client, buf: &mut Vec<u8>) {
    buf.clear();
    let mut refused = Refused::limit(Reason::Line, u64::try_from(MAX_LINE).unwrap_or(u64::MAX));
    refused.of = Some("tree".to_owned());
    if encode_line(&ServerMessage::Refused(refused), buf).is_ok() {
        client.outbox.try_push(buf);
    }
    client.watching = false;
    client.owed = Owed::Nothing;
    client.behind = None;
}

impl State {
    fn unwatch(&mut self, id: u64) {
        let Some(client) = self.clients.iter_mut().find(|c| c.id == id) else {
            return;
        };
        if !client.watching {
            return;
        }
        client.watching = false;
        client.owed = Owed::Nothing;
        client.behind = None;
        self.lost_watcher();
    }

    /// Whether the app records frames for this server: some client watches
    /// the tree or picks.
    fn keeps_tree(&self) -> bool {
        self.watchers > 0 || self.clients.iter().any(|c| c.picking)
    }

    /// Turns recording on or off after a change that may have changed
    /// [`keeps_tree`](Self::keeps_tree), which was `was` before it.
    fn tree_kept(&mut self, was: bool) {
        let now = self.keeps_tree();
        if now && !was {
            self.tree.reset();
            self.channel.set_active(true);
        } else if was && !now {
            self.channel.set_active(false);
            self.tree.reset();
            if let Some(record) = self.pending.take() {
                self.channel.give_back(record);
            }
        }
    }

    /// Asks the app for what the clients want of it, when that changed: the
    /// elements watched, what is outlined (the element under the pointer
    /// while someone picks, else what clients asked for) and picking.
    fn sync(&mut self) {
        let tree = &self.tree;
        let mut watch: Vec<u32> = self
            .clients
            .iter()
            .filter_map(|c| c.element)
            .filter_map(|(handle, _)| tree.uid_of(handle))
            .collect();
        watch.sort_unstable();
        watch.dedup();
        let pick = self.clients.iter().any(|c| c.picking);
        let mut highlight = Highlight::default();
        if let Some(uid) = self.hovered.filter(|_| pick).and_then(|h| tree.uid_of(h)) {
            highlight.uids.push(uid);
        } else {
            for client in &self.clients {
                highlight.layout |= client.outline.layout && highlight.uids.is_empty();
                highlight
                    .uids
                    .extend(client.outline.keys.iter().filter_map(|&h| tree.uid_of(h)));
            }
        }
        if watch != self.asked.watch {
            self.channel.request(Request::Watch(watch.clone()));
            self.asked.watch = watch;
        }
        if highlight != self.asked.highlight {
            self.channel.request(Request::Highlight(highlight.clone()));
            self.asked.highlight = highlight;
        }
        if pick != self.asked.pick {
            self.channel.request(Request::Pick(pick));
            self.asked.pick = pick;
        }
        let mut insts: Vec<u32> = self
            .clients
            .iter()
            .flat_map(|c| c.state.iter().map(|(inst, _)| *inst))
            .collect();
        insts.sort_unstable();
        insts.dedup();
        if insts != self.asked.state {
            self.states.retain(|inst, _| insts.contains(inst));
            self.channel.request(Request::State(insts.clone()));
            self.asked.state = insts;
        }
        let calls = self.clients.iter().any(|c| c.feeds.calls);
        if calls != self.asked.calls {
            self.channel.request(Request::Calls(calls));
            self.asked.calls = calls;
        }
        // Read by the app's threads with a relaxed load each: nothing to
        // queue and no thread to wake.
        let telemetry = self.clients.iter().any(|c| c.feeds.telemetry);
        if telemetry != self.asked.telemetry {
            self.channel.telemetry().set_watched(telemetry);
            self.asked.telemetry = telemetry;
        }
    }

    /// Sends `message` to every client that watches telemetry.
    fn send_telemetry(&mut self, message: &ServerMessage) {
        self.line.clear();
        if encode_line(message, &mut self.line).is_err() {
            return;
        }
        for client in self.clients.iter().filter(|c| c.feeds.telemetry) {
            // A client far behind misses a reading; the next one replaces it.
            client.outbox.try_push(&self.line);
        }
    }

    /// A request id of the server's own, for a client's `request`.
    fn ask(&mut self, client: u64, request: u64) -> u64 {
        self.next_ask += 1;
        self.asking.insert(self.next_ask, (client, request));
        self.next_ask
    }

    /// Sends `message` to the client `id`, if it is still here.
    fn send_to(&mut self, id: u64, message: &ServerMessage) {
        let Some(client) = self.clients.iter().find(|c| c.id == id) else {
            return;
        };
        self.line.clear();
        if encode_line(message, &mut self.line).is_ok() {
            client.outbox.try_push(&self.line);
        }
    }

    /// Sends a watched instance's state to the clients that watch it.
    fn send_state(&mut self, info: StateInfo) {
        let inst = info.inst;
        // Written once for every client past its first state.
        let mut shared: Option<Vec<u8>> = None;
        for client in &mut self.clients {
            let Some((_, request)) = client.state.iter_mut().find(|(i, _)| *i == inst) else {
                continue;
            };
            if let Some(id) = request.take() {
                // The first state of a watch names it.
                let mut first = info.clone();
                first.id = Some(id);
                self.line.clear();
                if encode_line(&ServerMessage::State(first), &mut self.line).is_ok() {
                    client.outbox.try_push(&self.line);
                }
                continue;
            }
            if shared.is_none() {
                let mut bytes = Vec::new();
                if encode_line(&ServerMessage::State(info.clone()), &mut bytes).is_err() {
                    return;
                }
                shared = Some(bytes);
            }
            if let Some(bytes) = &shared {
                client.outbox.try_push(bytes);
            }
        }
        self.states.insert(inst, info);
    }

    /// Sends a call's event to the clients that watch calls.
    fn send_call(&mut self, info: byard_inspect_protocol::CallInfo) {
        self.line.clear();
        if encode_line(&ServerMessage::Call(info), &mut self.line).is_err() {
            return;
        }
        for client in self.clients.iter().filter(|c| c.feeds.calls) {
            client.outbox.try_push(&self.line);
        }
    }

    /// Takes in what the app answered.
    fn take_answers(&mut self) {
        while let Some(answer) = self.channel.take_answer() {
            match answer {
                Answer::Element(detail) => self.send_element(&detail),
                Answer::Pointer { x, y, press } => self.pointer(x, y, press),
                Answer::PickEnded => {
                    self.send_picked(&Picked {
                        ended: true,
                        ..Picked::default()
                    });
                    for client in &mut self.clients {
                        client.picking = false;
                    }
                    self.hovered = None;
                    self.asked.pick = false;
                    self.sync();
                }
                Answer::State(state) => self.send_state(crate::wire::state_info(&state)),
                Answer::Wrote { id, refused } => {
                    if let Some((client, request)) = self.asking.remove(&id) {
                        let wrote = Wrote {
                            id: request,
                            refused,
                        };
                        self.send_to(client, &ServerMessage::Wrote(wrote));
                    }
                }
                Answer::Page(page) => {
                    if let Some((client, request)) = self.asking.remove(&page.id) {
                        let info = PageInfo {
                            id: request,
                            from: page.from as u64,
                            value: page
                                .page
                                .as_ref()
                                .map_or(serde_json::Value::Null, crate::wire::to_json),
                        };
                        self.send_to(client, &ServerMessage::Page(info));
                    }
                }
                Answer::Call(event) => self.send_call(crate::wire::call_info(&event)),
                Answer::Telemetry(reading) => self.send_telemetry(&ServerMessage::Telemetry(
                    crate::telemetry::telemetry_info(&reading),
                )),
                Answer::Reload(event) => self.send_telemetry(&ServerMessage::Reload(
                    crate::telemetry::reload_info(*event),
                )),
                Answer::Fault(event) => {
                    self.send_telemetry(&ServerMessage::Fault(crate::telemetry::fault_info(
                        *event,
                    )));
                }
                Answer::Pressure(event) => self.send_telemetry(&ServerMessage::Pressure(
                    crate::telemetry::pressure_info(&event),
                )),
            }
        }
    }

    /// The pointer moved or pressed at `(x, y)` while picking: the element
    /// under it is outlined, and the picking clients are told; a press picks
    /// it and ends picking.
    fn pointer(&mut self, x: f32, y: f32, press: bool) {
        let handle = self.tree.topmost_at(x, y);
        let picked = Picked {
            handle: handle.unwrap_or(0),
            rect: handle.and_then(|h| self.tree.rect_of(h)),
            press,
            ended: false,
        };
        if handle != self.hovered || press {
            self.send_picked(&picked);
        }
        self.hovered = handle;
        if press {
            let was = self.keeps_tree();
            for client in &mut self.clients {
                client.picking = false;
            }
            self.hovered = None;
            self.tree_kept(was);
        }
        self.sync();
    }

    fn send_picked(&mut self, picked: &Picked) {
        self.line.clear();
        if encode_line(&ServerMessage::Picked(picked.clone()), &mut self.line).is_err() {
            return;
        }
        for client in self.clients.iter().filter(|c| c.picking) {
            // A client far behind misses a hover; the next one tells it.
            client.outbox.try_push(&self.line);
        }
    }

    /// Sends a watched element's detail to the clients that watch it.
    fn send_element(&mut self, detail: &ElementDetail) {
        let Some(handle) = self.tree.handle_of(detail.uid) else {
            return;
        };
        let mut info = ElementInfo {
            id: None,
            handle,
            layout: LayoutInfo {
                inputs: detail
                    .layout
                    .inputs
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.clone()))
                    .collect(),
                location: detail.layout.location,
                size: detail.layout.size,
                content: detail.layout.content,
                padding: detail.layout.padding,
                border: detail.layout.border,
                margin: detail.layout.margin,
            },
            style: detail
                .style
                .iter()
                .map(|s| StyleValue {
                    name: s.name.clone(),
                    value: s.value.clone(),
                    tier: s.tier.as_str().to_owned(),
                    state: s.state.clone(),
                    span: s.span.and_then(crate::diff::span),
                })
                .collect(),
            states: detail.states.clone(),
        };
        for client in &mut self.clients {
            let Some((watched, request)) = client.element.as_mut() else {
                continue;
            };
            if *watched != handle {
                continue;
            }
            info.id = request.take();
            self.line.clear();
            if encode_line(&ServerMessage::Element(info.clone()), &mut self.line).is_ok() {
                client.outbox.try_push(&self.line);
            }
        }
    }

    fn on_wake(&mut self) {
        self.take_answers();
        self.take_frame(InspectChannel::take);
    }

    fn take_frame(&mut self, take: impl FnOnce(&InspectChannel) -> Option<FrameRecord>) {
        // Read before the record is taken: a frame presented in between may
        // be the next record's, which would then wait for another.
        let presented = self.channel.presented();
        if let Some(record) = take(&self.channel)
            && let Some(old) = self.pending.replace(record)
        {
            self.channel.give_back(old);
        }
        if !self.keeps_tree() {
            if let Some(record) = self.pending.take() {
                self.channel.give_back(record);
            }
            return;
        }
        if self.pending.is_none() {
            return;
        }
        // At most one frame of changes per frame that reached the screen; a
        // client owed its first tree is sent it at once.
        let owed = self
            .clients
            .iter()
            .any(|c| c.watching && c.owed != Owed::Nothing);
        if !owed && self.tree.has_frame() && presented == self.last_presented {
            return;
        }
        self.last_presented = presented;
        self.send_pending();
    }

    /// Sends the changes of the record that waits, if one does.
    fn send_pending(&mut self) {
        let Some(record) = self.pending.take() else {
            return;
        };
        self.tree.apply(&record);
        self.channel.give_back(record);
        self.send_frame();
        // A reload gives elements new uids: the app is asked again by them.
        self.sync();
    }

    /// Queues the last applied frame for every watching client.
    fn send_frame(&mut self) {
        self.frame.clear();
        let mut written = Ok(());
        if self.tree.files_changed() {
            written = self.tree.write_files(&mut self.frame);
        }
        written = written.and_then(|()| self.tree.write_ops(&mut self.frame));
        let Self {
            clients,
            tree,
            frame,
            snapshot,
            ..
        } = self;
        let mut lost = 0;
        for client in clients.iter_mut().filter(|c| c.watching) {
            if let Owed::Tree(request) = client.owed {
                if !send_snapshot(tree, snapshot, client, request) {
                    lost += 1;
                }
            } else if written.is_err() {
                refuse_tree(client, snapshot);
                lost += 1;
            } else if frame.is_empty() {
                // Nothing changed.
            } else if let Some(skipped) = client.behind.as_mut() {
                *skipped += 1;
            } else if !client.outbox.try_push(frame) {
                client.behind = Some(1);
            }
        }
        for _ in 0..lost {
            self.lost_watcher();
        }
    }

    /// A client stopped watching without asking to (its tree could not be
    /// sent): count it out, and stop recording if it was the last.
    fn lost_watcher(&mut self) {
        let was = self.keeps_tree();
        self.watchers = self.watchers.saturating_sub(1);
        self.tree_kept(was);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish(channel: &InspectChannel, frame: u64) {
        let _spare = channel.publish(FrameRecord {
            frame,
            ..FrameRecord::default()
        });
    }

    #[test]
    fn a_record_waits_for_a_presented_frame_of_its_own() {
        let channel = Arc::new(InspectChannel::detached());
        let traces = Traces::new(std::path::Path::new("."), "test");
        let hub = Hub::new(Arc::clone(&channel), 1, traces);
        let mut state = hub.state.borrow_mut();
        state.watchers = 1;
        state.tree_kept(false);
        publish(&channel, 1);
        state.on_wake();
        assert_eq!(state.tree.frame(), 1, "the first is sent at once");

        publish(&channel, 2);
        state.on_wake();
        assert_eq!(state.tree.frame(), 1, "not presented yet");
        channel.note_presented();
        // The app publishes and presents the next while this one is taken.
        state.take_frame(|records| {
            let taken = records.take();
            publish(records, 3);
            records.note_presented();
            taken
        });
        assert_eq!(state.tree.frame(), 2);
        state.on_wake();
        assert_eq!(state.tree.frame(), 3, "its frame was already presented");
    }
}
