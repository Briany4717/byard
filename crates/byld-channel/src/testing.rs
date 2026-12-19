//! A stand-in for `byld-lsp`'s side of the channel, for a client's tests
//! (feature `testing`): it listens where the server would, writes its
//! discovery file, answers `byld/hello` with the documents it was given,
//! and lets the test send notifications, read requests and answer them.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification, Request, RequestId, Response};
use serde::Serialize;
use serde_json::Value;
use tokio::io::BufReader;
use tokio::sync::{mpsc, oneshot};

use crate::discovery::{self, Server};
use crate::methods::{self, Document, EditorInfo, Hello, Welcome};
use crate::{CHANNEL, frame, transport};

/// How long the test waits for anything.
const PATIENCE: Duration = Duration::from_secs(60);

/// What the stand-in tells the test.
enum Heard {
    Hello(Hello),
    Message(Message),
}

/// The stand-in server. Dropping it closes the connection and removes its
/// files.
pub struct FakeServer {
    file: PathBuf,
    outgoing: mpsc::UnboundedSender<Message>,
    heard: Receiver<Heard>,
    pending: Vec<Message>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for FakeServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeServer")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl FakeServer {
    /// Listens in `dir` (made and checked as the server makes it), as a
    /// server whose workspace is `roots`, for an editor that is `editor` and
    /// has `documents` open.
    ///
    /// # Errors
    ///
    /// When the folder, the endpoint or the discovery file cannot be made.
    pub fn start(
        dir: &Path,
        roots: &[&Path],
        editor: EditorInfo,
        documents: Vec<Document>,
    ) -> Result<Self, String> {
        if let Some(parent) = dir.parent() {
            byard_inspect_protocol::discovery::prepare_dir(parent).map_err(|e| e.to_string())?;
        }
        byard_inspect_protocol::discovery::prepare_dir(dir).map_err(|e| e.to_string())?;
        // A pid of the test's own process, so a listing keeps the file.
        let pid = std::process::id();
        let (heard_tx, heard) = std::sync::mpsc::channel();
        let (outgoing, queued) = mpsc::unbounded_channel();
        let (stop, stopped) = oneshot::channel();
        let (bound_tx, bound) = std::sync::mpsc::channel();
        let dir_owned = dir.to_path_buf();
        let roots_owned: Vec<String> = roots
            .iter()
            .map(|r| r.to_string_lossy().into_owned())
            .collect();
        let welcome = Welcome {
            channel: CHANNEL,
            server: "byld-lsp".into(),
            version: "test".into(),
            roots: roots_owned.clone(),
            editor: editor.clone(),
            documents,
        };
        let thread = std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = bound_tx.send(Err(e.to_string()));
                    return;
                }
            };
            runtime.block_on(serve(
                &dir_owned,
                &discovery::stem(pid),
                welcome,
                queued,
                heard_tx,
                stopped,
                bound_tx,
            ));
        });
        let endpoint = bound
            .recv()
            .map_err(|_| "the stand-in stopped before it listened".to_string())??;
        let file = Server {
            channel: CHANNEL,
            version: "test".into(),
            pid,
            roots: roots_owned,
            editor: editor.name,
            endpoint,
        }
        .publish(dir)
        .map_err(|e| e.to_string())?;
        Ok(Self {
            file,
            outgoing,
            heard,
            pending: Vec::new(),
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    fn next(&self, deadline: Instant) -> Heard {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.heard.recv_timeout(left) {
            Ok(heard) => heard,
            Err(RecvTimeoutError::Timeout) => panic!("Glowjar said nothing within {PATIENCE:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("the stand-in stopped"),
        }
    }

    /// Waits for Glowjar's hello, which was answered already.
    ///
    /// # Panics
    ///
    /// When none comes in time.
    pub fn hello(&mut self) -> Hello {
        let deadline = Instant::now() + PATIENCE;
        loop {
            match self.next(deadline) {
                Heard::Hello(hello) => return hello,
                Heard::Message(message) => self.pending.push(message),
            }
        }
    }

    /// The next request of `method` from Glowjar: its id and params.
    ///
    /// # Panics
    ///
    /// When none comes in time.
    pub fn request(&mut self, method: &str) -> (RequestId, Value) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(at) = self
                .pending
                .iter()
                .position(|m| matches!(m, Message::Request(r) if r.method == method))
            {
                if let Message::Request(r) = self.pending.remove(at) {
                    return (r.id, r.params);
                }
            }
            match self.next(deadline) {
                Heard::Message(message) => self.pending.push(message),
                Heard::Hello(_) => {}
            }
        }
    }

    /// The params of the next notification of `method` from Glowjar.
    ///
    /// # Panics
    ///
    /// When none comes in time.
    pub fn notification(&mut self, method: &str) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(at) = self
                .pending
                .iter()
                .position(|m| matches!(m, Message::Notification(n) if n.method == method))
            {
                if let Message::Notification(n) = self.pending.remove(at) {
                    return n.params;
                }
            }
            match self.next(deadline) {
                Heard::Message(message) => self.pending.push(message),
                Heard::Hello(_) => {}
            }
        }
    }

    /// Whether Glowjar sent a request of `method` within `wait`.
    pub fn asked_within(&mut self, method: &str, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            if self
                .pending
                .iter()
                .any(|m| matches!(m, Message::Request(r) if r.method == method))
            {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.heard.recv_timeout(left) {
                Ok(Heard::Message(message)) => self.pending.push(message),
                Ok(Heard::Hello(_)) => {}
                Err(_) => return false,
            }
        }
    }

    /// Answers request `id` with `result`.
    pub fn respond(&self, id: RequestId, result: impl Serialize) {
        let result = serde_json::to_value(result).unwrap_or(Value::Null);
        let _ = self
            .outgoing
            .send(Message::Response(Response::new_ok(id, result)));
    }

    /// Sends Glowjar the notification `method` with `params`.
    pub fn notify(&self, method: &str, params: impl Serialize) {
        let params = serde_json::to_value(params).unwrap_or(Value::Null);
        let _ = self.outgoing.send(Message::Notification(Notification::new(
            method.into(),
            params,
        )));
    }
}

impl Drop for FakeServer {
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

async fn serve(
    dir: &Path,
    stem: &str,
    welcome: Welcome,
    mut queued: mpsc::UnboundedReceiver<Message>,
    heard: std::sync::mpsc::Sender<Heard>,
    mut stopped: oneshot::Receiver<()>,
    bound: std::sync::mpsc::Sender<Result<String, String>>,
) {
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
    let stream = tokio::select! {
        _ = &mut stopped => return,
        accepted = listener.accept() => match accepted {
            Ok(stream) => stream,
            Err(_) => return,
        },
    };
    let (read, mut write) = tokio::io::split(stream);
    let (read_tx, mut read_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut read = BufReader::new(read);
        while let Ok(Some(message)) = frame::read(&mut read).await {
            if read_tx.send(message).is_err() {
                return;
            }
        }
    });
    loop {
        tokio::select! {
            _ = &mut stopped => return,
            Some(message) = queued.recv() => {
                if frame::write(&mut write, &message).await.is_err() {
                    return;
                }
            }
            message = read_rx.recv() => match message {
                Some(Message::Request(Request { id, method, params })) if method == methods::HELLO => {
                    if let Ok(hello) = serde_json::from_value::<Hello>(params) {
                        let result = serde_json::to_value(&welcome).unwrap_or(Value::Null);
                        let answer = Message::Response(Response::new_ok(id, result));
                        if frame::write(&mut write, &answer).await.is_err() {
                            return;
                        }
                        let _ = heard.send(Heard::Hello(hello));
                    }
                }
                Some(message) => {
                    let _ = heard.send(Heard::Message(message));
                }
                None => return,
            },
        }
    }
}
