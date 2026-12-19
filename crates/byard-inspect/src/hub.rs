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
use std::rc::Rc;
use std::sync::Arc;

use byard_core::inspect::{FrameRecord, InspectChannel};
use byard_inspect_protocol::{MAX_LINE, Reason, Refused, ServerMessage, encode_line};
use tokio::sync::Notify;

use crate::diff::TreeState;
use crate::outbox::Outbox;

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
    pub(crate) fn new(channel: Arc<InspectChannel>, max_clients: usize) -> Rc<Self> {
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
        });
        Ok(())
    }

    /// Lets a client go: it stops watching, and its outbox closes.
    pub(crate) fn remove(&self, id: u64) {
        let mut state = self.state.borrow_mut();
        state.unwatch(id);
        if let Some(at) = state.clients.iter().position(|c| c.id == id) {
            let client = state.clients.swap_remove(at);
            client.outbox.close();
        }
    }

    /// The client starts watching the tree. It is sent the whole tree, now if
    /// the server has one that is current, or with the next record.
    pub(crate) fn watch_tree(&self, id: u64, request: u64) {
        let mut state = self.state.borrow_mut();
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
        // Another client keeps the tree current; a first watcher turns
        // recording on and waits for the record that brings.
        if *watchers > 1 && tree.has_frame() {
            if !send_snapshot(tree, snapshot, client, Some(request)) {
                // Others still watch, so recording stays on.
                *watchers -= 1;
            }
        } else {
            client.owed = Owed::Tree(Some(request));
            if *watchers == 1 {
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

    fn on_wake(&mut self) {
        if let Some(record) = self.channel.take()
            && let Some(old) = self.pending.replace(record)
        {
            self.channel.give_back(old);
        }
        if self.watchers == 0 {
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
        let presented = self.channel.presented();
        let owed = self
            .clients
            .iter()
            .any(|c| c.watching && c.owed != Owed::Nothing);
        if !owed && self.tree.has_frame() && presented == self.last_presented {
            return;
        }
        let Some(record) = self.pending.take() else {
            return;
        };
        self.tree.apply(&record);
        self.channel.give_back(record);
        self.last_presented = presented;
        self.send_frame();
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
        self.watchers = self.watchers.saturating_sub(1);
        if self.watchers == 0 {
            self.channel.set_active(false);
            self.tree.reset();
            if let Some(record) = self.pending.take() {
                self.channel.give_back(record);
            }
        }
    }
}
