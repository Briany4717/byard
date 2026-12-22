//! The endpoint Glowjar connects to (RFC-0077 §8).
//!
//! It runs on a thread of its own with a current-thread runtime, parked on
//! its listener while nobody is connected. Each connection has a task that
//! reads its messages and hands them to the main loop as [`Event`]s, and a
//! task that writes what the main loop queues on its [`Outbox`]. The main
//! loop never waits on a connection, and a connection that stops reading
//! keeps only its own queue waiting.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use byld_channel::discovery::{self, Server};
use byld_channel::{frame, transport};
use crossbeam_channel::Sender;
use lsp_server::Message;
use tokio::io::BufReader;
use tokio::sync::{mpsc, oneshot};

/// A connection, numbered from 1 in the order they came.
pub type Id = u64;

/// The most connections at once: Glowjar, and a second Glowjar on another
/// project of the same workspace, with room for a test or a script. A fifth
/// is closed as soon as it is accepted.
pub const MAX_CONNECTIONS: usize = 4;

/// What the endpoint tells the main loop.
#[derive(Debug)]
pub enum Event {
    /// A connection was accepted; what goes to it is sent on the outbox.
    Opened(Id, Outbox),
    /// A connection sent a message.
    Message(Id, Message),
    /// A connection closed, or sent something that is not a message.
    Closed(Id),
}

/// Where the main loop queues messages for one connection. A message sent
/// to every connection is shared, not copied.
#[derive(Clone, Debug)]
pub struct Outbox(mpsc::UnboundedSender<Arc<Message>>);

impl Outbox {
    /// Queues `message`. A connection that is gone takes nothing; the main
    /// loop hears of it from its [`Event::Closed`].
    pub fn send(&self, message: Arc<Message>) {
        let _ = self.0.send(message);
    }
}

/// The open endpoint and its discovery file. Dropping it closes every
/// connection and removes both.
#[derive(Debug)]
pub struct Channel {
    endpoint: String,
    file: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Channel {
    /// Opens the endpoint in the channel's discovery folder and writes the
    /// file that names it, with `server`'s details (its endpoint is filled
    /// in here). Events go to `events`.
    ///
    /// # Errors
    ///
    /// A line saying why: no discovery folder on this platform, a folder
    /// another user could open, or an endpoint that cannot be made.
    pub fn open(server: Server, events: Sender<Event>) -> Result<Self, String> {
        let dir = discovery::dir().ok_or("this platform has no folder for the channel")?;
        Self::open_in(&dir, server, events)
    }

    /// [`open`](Self::open) in the folder `dir`.
    ///
    /// # Errors
    ///
    /// As [`open`](Self::open).
    pub fn open_in(dir: &Path, mut server: Server, events: Sender<Event>) -> Result<Self, String> {
        // The folder above is the inspect protocol's, checked by the same
        // rule, so a folder someone else made first is never trusted.
        if let Some(parent) = dir.parent() {
            byard_inspect_protocol::discovery::prepare_dir(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        byard_inspect_protocol::discovery::prepare_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let stem = discovery::stem(server.pid);
        let (bound, bound_rx) = std::sync::mpsc::channel();
        let (stop, stopped) = oneshot::channel();
        let dir_owned = dir.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("byld-lsp glowjar".to_string())
            .spawn(move || serve(&dir_owned, &stem, &bound, stopped, &events))
            .map_err(|e| format!("cannot start the channel's thread: {e}"))?;
        let endpoint = match bound_rx.recv() {
            Ok(Ok(endpoint)) => endpoint,
            Ok(Err(why)) => {
                let _ = thread.join();
                return Err(why);
            }
            Err(_) => {
                let _ = thread.join();
                return Err("the channel's thread stopped before it listened".to_string());
            }
        };
        server.endpoint.clone_from(&endpoint);
        let file = server
            .publish(dir)
            .map_err(|e| format!("cannot write the channel's file in {}: {e}", dir.display()))?;
        Ok(Self {
            endpoint,
            file,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// Where Glowjar connects.
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The channel's thread: listens, says where (or why not) on `bound`, and
/// serves until `stopped`.
fn serve(
    dir: &Path,
    stem: &str,
    bound: &std::sync::mpsc::Sender<Result<String, String>>,
    stopped: oneshot::Receiver<()>,
    events: &Sender<Event>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = bound.send(Err(format!("cannot start the channel's runtime: {e}")));
            return;
        }
    };
    runtime.block_on(async move {
        let mut listener = match transport::bind(dir, stem) {
            Ok((listener, endpoint)) => {
                let _ = bound.send(Ok(endpoint));
                listener
            }
            Err(e) => {
                let _ = bound.send(Err(e.to_string()));
                return;
            }
        };
        let (gone_tx, mut gone) = mpsc::unbounded_channel::<()>();
        let mut open = 0usize;
        let mut next: Id = 0;
        let mut stopped = stopped;
        loop {
            tokio::select! {
                _ = &mut stopped => return,
                Some(()) = gone.recv() => open = open.saturating_sub(1),
                accepted = listener.accept() => {
                    let Ok(stream) = accepted else { continue };
                    if open >= MAX_CONNECTIONS {
                        drop(stream);
                        continue;
                    }
                    open += 1;
                    next += 1;
                    tokio::spawn(connection(next, stream, events.clone(), gone_tx.clone()));
                }
            }
        }
    });
}

/// One connection: its reads go to the main loop, and what the main loop
/// queues is written to it, until either side ends.
async fn connection(
    id: Id,
    stream: transport::ServerStream,
    events: Sender<Event>,
    gone: mpsc::UnboundedSender<()>,
) {
    let (read, mut write) = tokio::io::split(stream);
    let (outbox, mut queued) = mpsc::unbounded_channel();
    if events.send(Event::Opened(id, Outbox(outbox))).is_err() {
        let _ = gone.send(());
        return;
    }
    let writer = tokio::spawn(async move {
        while let Some(message) = queued.recv().await {
            if frame::write(&mut write, &message).await.is_err() {
                break;
            }
        }
    });
    let mut read = BufReader::new(read);
    while let Ok(Some(message)) = frame::read(&mut read).await {
        if events.send(Event::Message(id, message)).is_err() {
            break;
        }
    }
    // The main loop drops the outbox when it hears this, which ends the
    // writer once it has written what was queued.
    let _ = events.send(Event::Closed(id));
    let _ = writer.await;
    let _ = gone.send(());
}
