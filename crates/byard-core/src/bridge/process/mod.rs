//! Process controller runtime (RFC-0080 §14, §3–§7, §9–§12).
//!
//! Runs a controller in a child process speaking newline-delimited JSON over
//! standard input and output. This module is compiled only when the opt-in
//! `process-controllers` Cargo feature is enabled.

pub mod child;
pub mod limits;
pub mod protocol;
pub mod value;

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::bridge::contract::{self, Answer, Interface, Method, Mode};
use crate::bridge::stream::{STREAM_QUEUE, StreamEnd, StreamError, StreamItem};
use crate::bridge::{
    BoxFuture, CallHandle, Controller, ControllerReply, DispatchContext, HostValue, PoolTimes,
    TimedReply,
};
use crate::relay::{CallGuard, IoSender};

pub use child::{HandshakeError, LiveChild, describe_process};

/// Default timeout waiting for a child process to reply with `hello` (RFC-0080 §14).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default grace period after sending `bye` and closing stdin before killing the child.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// Default restart backoff sequence (RFC-0080 §12).
pub const DEFAULT_RESTART_DELAYS: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(4),
];

/// Default sliding window for counting consecutive process deaths (RFC-0080 §12).
pub const DEFAULT_FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// Default number of deaths inside [`DEFAULT_FAILURE_WINDOW`] that leaves the process down.
pub const DEFAULT_MAX_FAILURES: usize = 4;

/// Default bounded outbound queue capacity from the logic thread to the writer.
pub const DEFAULT_OUTBOUND_QUEUE: usize = 1024;

/// When a process controller is started (RFC-0080 §14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartMode {
    /// Start before the window opens and wait for `hello`.
    #[default]
    First,
    /// Start on the first call, comparing against the descriptor file at startup.
    Lazy,
}

/// Callback that parses a JSON descriptor string into an [`Interface`].
///
/// Supplied by a higher crate (`byard-project`) so `byard-core` does not
/// duplicate descriptor JSON parsing.
pub type DescriptorParser = Arc<dyn Fn(&str) -> Result<Interface, String> + Send + Sync>;

/// The contract the views expect of a process controller (RFC-0080 §4).
pub struct ExpectedContract {
    /// The expected interface loaded from `controllers/<Name>.json`.
    pub interface: Interface,
    /// The digest string sent in the app's `hello` message.
    pub digest: String,
    /// Display path of the contract file (e.g. `controllers/Stock.json`).
    pub file: String,
    /// Package name if this contract belongs to a dependency package.
    pub package: Option<String>,
    /// View call sites keyed by method name, attached to mismatch diagnostics.
    pub calls: Vec<(String, Vec<String>)>,
}

/// Configuration for starting and supervising a [`ProcessController`].
pub struct ProcessSpec {
    /// Controller name as used in `inject`.
    pub name: String,
    /// Command and arguments (executed directly, without a shell).
    pub run: Vec<String>,
    /// Working directory for the child process.
    pub cwd: PathBuf,
    /// Startup timing mode.
    pub start: StartMode,
    /// Byard version string reported in `hello`.
    pub byard_version: String,
    /// Expected contract from `controllers/<Name>.json`, if present.
    pub expected: Option<ExpectedContract>,
    /// Parser for the peer's `hello.descriptor` JSON object.
    pub parse_descriptor: DescriptorParser,
    /// Timeout waiting for the peer's `hello`.
    pub handshake_timeout: Duration,
    /// Grace period after `bye` before killing the child.
    pub shutdown_grace: Duration,
    /// Backoff delays before restarting after the 1st, 2nd, 3rd deaths.
    pub restart_delays: Vec<Duration>,
    /// Sliding window in which deaths are counted.
    pub failure_window: Duration,
    /// Stay down after this many deaths inside `failure_window`.
    pub max_failures_in_window: usize,
    /// Capacity of the bounded outbound queue from the logic thread.
    pub outbound_queue_capacity: usize,
}

impl ProcessSpec {
    /// Creates a spec with RFC-0080 default timeouts, backoff, and queue bounds.
    #[must_use]
    pub fn new(
        name: String,
        run: Vec<String>,
        cwd: PathBuf,
        start: StartMode,
        byard_version: String,
        expected: Option<ExpectedContract>,
        parse_descriptor: DescriptorParser,
    ) -> Self {
        Self {
            name,
            run,
            cwd,
            start,
            byard_version,
            expected,
            parse_descriptor,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
            restart_delays: Vec::from(DEFAULT_RESTART_DELAYS),
            failure_window: DEFAULT_FAILURE_WINDOW,
            max_failures_in_window: DEFAULT_MAX_FAILURES,
            outbound_queue_capacity: DEFAULT_OUTBOUND_QUEUE,
        }
    }
}

/// Plug-in hook for per-method deadlines (`#[byard(deadline)]`, RFC-0080 §12).
///
/// Returns `None` until deadline metadata is added to [`Method`].
#[must_use]
pub fn method_deadline(_method: &Method) -> Option<Duration> {
    None
}

/// Disarmable cancellation token held by [`CallHandle`].
///
/// Sends a `cancel` message to the process controller on drop unless disarmed
/// (via [`CallHandle::detach`](crate::bridge::CallHandle::detach)).
pub(crate) struct CancelToken {
    wire_id: u64,
    state: Arc<State>,
    armed: bool,
}

impl CancelToken {
    /// Disarms the token so dropping it does not send `cancel`.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl crate::bridge::CancelHandle for CancelToken {
    fn disarm(&mut self) {
        self.disarm();
    }
}

impl Drop for CancelToken {
    fn drop(&mut self) {
        if self.armed {
            let removed = self
                .state
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.wire_id);
            if removed.is_some() {
                self.state.release_slot();
            }
            if let Some(tx) = self.state.outbound_tx.get()
                && let Ok(bytes) = protocol::encode_cancel(self.wire_id)
            {
                let _ = tx.try_send(Outbound::RawLine(bytes));
            }
        }
    }
}

/// Returned stream credit guard held by [`StreamItem`].
///
/// Increments the stream's pending credit counter on drop and nudges the writer
/// task to send a coalesced `credit` message.
pub(crate) struct CreditGuard {
    pending: Arc<AtomicU32>,
    dirty: Arc<AtomicBool>,
    state: Arc<State>,
}

impl crate::bridge::stream::StreamPermit for CreditGuard {}

impl Drop for CreditGuard {
    fn drop(&mut self) {
        self.pending.fetch_add(1, Ordering::Release);
        if !self.dirty.swap(true, Ordering::AcqRel)
            && let Some(tx) = self.state.outbound_tx.get()
        {
            let _ = tx.try_send(Outbound::DrainCredits);
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// Lazy controller has not started its first process yet.
    Starting = 0,
    /// Process is live and accepting calls.
    Running = 1,
    /// Process died and is waiting for backoff before restart.
    Restarting = 2,
    /// Process exceeded retry budget and stays down until restart/dev reload.
    Down = 3,
    /// Lazy start or restart failed contract comparison.
    Incompatible = 4,
    /// Controller is permanently shut down.
    Stopped = 5,
}

impl Status {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Starting,
            1 => Self::Running,
            2 => Self::Restarting,
            3 => Self::Down,
            4 => Self::Incompatible,
            _ => Self::Stopped,
        }
    }
}

enum Outbound {
    StartLine(Arc<[u8]>),
    RawLine(Vec<u8>),
    DrainCredits,
    AttachStdin(ChildStdin),
    DetachStdin,
    Shutdown,
}

enum SupervisorEvent {
    StartLazy,
    Died { session: u64, reason: String },
    Restart,
    ExitReads,
    Shutdown,
}

struct InFlightEntry {
    continuation_id: u64,
    method: Arc<str>,
    kind: EntryKind,
}

enum EntryKind {
    Call {
        timed: bool,
        started_ns: Option<u64>,
        hold_exit: Option<CallGuard>,
        abandoned_on_exit: bool,
    },
    Stream {
        reopen_line: Option<Arc<[u8]>>,
        credit_pending: Arc<AtomicU32>,
        credit_dirty: Arc<AtomicBool>,
    },
}

struct PendingChild {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<std::process::ChildStdout>>,
}

struct State {
    spec: ProcessSpec,
    attached: AtomicBool,
    io_tx: OnceLock<IoSender>,
    outbound_tx: OnceLock<mpsc::Sender<Outbound>>,
    supervisor_tx: OnceLock<mpsc::UnboundedSender<SupervisorEvent>>,
    next_wire_id: AtomicU64,
    next_session_id: AtomicU64,
    interface: Mutex<Option<Interface>>,
    expected: Mutex<Option<ExpectedContract>>,
    status: AtomicU8,
    shutting_down: AtomicBool,
    in_flight: Mutex<HashMap<u64, InFlightEntry>>,
    active_count: AtomicUsize,
    pending_child: Mutex<Option<PendingChild>>,
    active_child: Mutex<Option<Child>>,
    lazy_queue: Mutex<Vec<Arc<[u8]>>>,
    failure_times: Mutex<VecDeque<Instant>>,
}

impl State {
    fn status(&self) -> Status {
        Status::from_u8(self.status.load(Ordering::Acquire))
    }

    fn set_status(&self, status: Status) {
        self.status.store(status as u8, Ordering::Release);
    }

    fn method_info(&self, method: &str) -> (bool, bool, bool, bool, bool) {
        let info_from = |iface: &Interface| -> Option<(bool, bool, bool, bool, bool)> {
            let meth = iface.method(method)?;
            let is_stream = matches!(meth.answer, Answer::Each(_));
            let is_complete = meth.mode == Some(Mode::Complete);
            let is_read = meth.mode == Some(Mode::Read);
            let is_latest = matches!(meth.mode, Some(Mode::Latest | Mode::State));
            let is_state = meth.mode == Some(Mode::State);
            Some((is_stream, is_complete, is_read, is_latest, is_state))
        };
        {
            let iface = self
                .interface
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(i) = iface.as_ref() {
                return info_from(i).unwrap_or((false, false, false, false, false));
            }
        }
        let expected = self.expected.lock().unwrap_or_else(PoisonError::into_inner);
        expected
            .as_ref()
            .and_then(|e| info_from(&e.interface))
            .unwrap_or((false, false, false, false, false))
    }

    fn encode_args(
        &self,
        method: &str,
        args: Vec<HostValue>,
    ) -> Result<Vec<serde_json::Value>, HostValue> {
        {
            let iface = self
                .interface
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(i) = iface.as_ref() {
                return value::encode_args(Some(i), method, args);
            }
        }
        let expected = self.expected.lock().unwrap_or_else(PoisonError::into_inner);
        value::encode_args(expected.as_ref().map(|e| &e.interface), method, args)
    }

    fn send_call_error(tx: &IoSender, continuation_id: u64, timed: bool, error: HostValue) {
        let reply = ControllerReply {
            continuation_id,
            result: Err(error),
        };
        let _ = if timed {
            let now = crate::telemetry::now_ns();
            tx.send(Box::new(TimedReply {
                reply,
                pool: PoolTimes {
                    started_ns: now,
                    finished_ns: now,
                },
            }))
        } else {
            tx.send(Box::new(reply))
        };
    }

    fn send_stream_error(tx: &IoSender, continuation_id: u64, error: HostValue) {
        let _ = tx.send(Box::new(StreamError {
            continuation_id,
            error,
        }));
    }

    fn release_slot(&self) {
        self.active_count.fetch_sub(1, Ordering::AcqRel);
    }

    fn fail_non_state_in_flight(&self, error_kind: &str, reason: &str) {
        let Some(tx) = self.io_tx.get() else {
            return;
        };
        let mut to_fail = Vec::new();
        {
            let mut map = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let keys_to_remove: Vec<u64> = map
                .iter()
                .filter_map(|(&id, entry)| match &entry.kind {
                    EntryKind::Stream {
                        reopen_line: Some(_),
                        ..
                    } => None,
                    _ => Some(id),
                })
                .collect();
            for key in keys_to_remove {
                if let Some(entry) = map.remove(&key) {
                    to_fail.push(entry);
                }
            }
            for entry in map.values() {
                if let EntryKind::Stream {
                    credit_pending,
                    credit_dirty,
                    ..
                } = &entry.kind
                {
                    credit_pending.store(0, Ordering::Release);
                    credit_dirty.store(false, Ordering::Release);
                }
            }
        }
        for entry in to_fail {
            self.release_slot();
            let err = crate::cap::error(error_kind, reason);
            match entry.kind {
                EntryKind::Call {
                    timed, hold_exit, ..
                } => {
                    drop(hold_exit);
                    Self::send_call_error(tx, entry.continuation_id, timed, err);
                }
                EntryKind::Stream { .. } => {
                    Self::send_stream_error(tx, entry.continuation_id, err);
                }
            }
        }
    }

    fn fail_all_in_flight(&self, error_kind: &str, reason: &str) {
        let Some(tx) = self.io_tx.get() else {
            return;
        };
        let entries: Vec<InFlightEntry> = {
            let mut map = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            map.drain().map(|(_, v)| v).collect()
        };
        for entry in entries {
            self.release_slot();
            let err = crate::cap::error(error_kind, reason);
            match entry.kind {
                EntryKind::Call {
                    timed, hold_exit, ..
                } => {
                    drop(hold_exit);
                    Self::send_call_error(tx, entry.continuation_id, timed, err);
                }
                EntryKind::Stream { .. } => {
                    Self::send_stream_error(tx, entry.continuation_id, err);
                }
            }
        }
    }

    fn collect_state_reopen_lines(&self) -> Vec<Arc<[u8]>> {
        let mut lines = Vec::new();
        let map = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for entry in map.values() {
            if let EntryKind::Stream {
                reopen_line: Some(line),
                credit_pending,
                credit_dirty,
            } = &entry.kind
            {
                credit_pending.store(0, Ordering::Release);
                credit_dirty.store(false, Ordering::Release);
                lines.push(Arc::clone(line));
            }
        }
        lines
    }

    fn shutdown_active_child(&self) {
        if let Some(outbound) = self.outbound_tx.get() {
            let _ = outbound.try_send(Outbound::DetachStdin);
        }
        let child = self
            .active_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut c) = child {
            child::shutdown_process(&mut c, None, self.spec.shutdown_grace);
        }
        let pending = self
            .pending_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut p) = pending {
            child::shutdown_process(&mut p.child, p.stdin.take(), self.spec.shutdown_grace);
        }
    }

    fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        self.set_status(Status::Stopped);
        if let Some(sup) = self.supervisor_tx.get() {
            let _ = sup.send(SupervisorEvent::Shutdown);
        }
        handle_exit_reads(self);
        if let Some(outbound) = self.outbound_tx.get() {
            let _ = outbound.try_send(Outbound::Shutdown);
        }
        self.shutdown_active_child();
        self.fail_all_in_flight("disconnected", "controller shut down");
    }
}

fn spawn_writer_thread(state: Arc<State>, mut rx: mpsc::Receiver<Outbound>) {
    let name = format!("byard-proc-wr-{}", state.spec.name);
    let _ = thread::Builder::new().name(name).spawn(move || {
        let mut stdin: Option<ChildStdin> = None;
        while let Some(first) = rx.blocking_recv() {
            let mut batch = vec![first];
            while let Ok(more) = rx.try_recv() {
                batch.push(more);
            }
            let mut wrote = false;
            let mut drain_credits = false;
            let mut stop = false;
            for cmd in batch {
                match cmd {
                    Outbound::AttachStdin(pipe) => {
                        stdin = Some(pipe);
                    }
                    Outbound::DetachStdin => {
                        if let Some(mut pipe) = stdin.take()
                            && let Ok(bye) = protocol::encode_bye()
                        {
                            let _ = pipe.write_all(&bye);
                            let _ = pipe.flush();
                        }
                    }
                    Outbound::Shutdown => {
                        if let Some(mut pipe) = stdin.take()
                            && let Ok(bye) = protocol::encode_bye()
                        {
                            let _ = pipe.write_all(&bye);
                            let _ = pipe.flush();
                        }
                        stop = true;
                    }
                    Outbound::StartLine(bytes) => {
                        if let Some(pipe) = stdin.as_mut() {
                            if pipe.write_all(&bytes).is_ok() {
                                wrote = true;
                            } else {
                                let _ = stdin.take();
                            }
                        }
                    }
                    Outbound::RawLine(bytes) => {
                        if let Some(pipe) = stdin.as_mut() {
                            if pipe.write_all(&bytes).is_ok() {
                                wrote = true;
                            } else {
                                let _ = stdin.take();
                            }
                        }
                    }
                    Outbound::DrainCredits => {
                        drain_credits = true;
                    }
                }
            }
            if drain_credits && let Some(pipe) = stdin.as_mut() {
                let credits = collect_pending_credits(&state);
                for (wire_id, n) in credits {
                    if let Ok(bytes) = protocol::encode_credit(wire_id, n) {
                        if pipe.write_all(&bytes).is_ok() {
                            wrote = true;
                        } else {
                            let _ = stdin.take();
                            break;
                        }
                    }
                }
            }
            if wrote
                && let Some(pipe) = stdin.as_mut()
                && pipe.flush().is_err()
            {
                let _ = stdin.take();
            }
            if stop {
                break;
            }
        }
    });
}

fn collect_pending_credits(state: &State) -> Vec<(u64, u32)> {
    let mut credits = Vec::new();
    let map = state
        .in_flight
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for (&wire_id, entry) in map.iter() {
        if let EntryKind::Stream {
            credit_pending,
            credit_dirty,
            ..
        } = &entry.kind
            && credit_dirty.swap(false, Ordering::AcqRel)
        {
            let n = credit_pending.swap(0, Ordering::AcqRel);
            if n > 0 {
                credits.push((wire_id, n));
            }
        }
    }
    credits
}

fn spawn_reader_thread(
    state: Arc<State>,
    session: u64,
    mut reader: BufReader<std::process::ChildStdout>,
) {
    let name = format!("byard-proc-rd-{}", state.spec.name);
    let _ = thread::Builder::new().name(name).spawn(move || {
        let mut buf = Vec::new();
        let reason = loop {
            match protocol::read_line_limited(&mut reader, &mut buf, protocol::MAX_LINE_BYTES) {
                Ok(protocol::ReadLine::Line) => {}
                Ok(protocol::ReadLine::Eof) => break "process closed stdout".to_owned(),
                Ok(protocol::ReadLine::Truncated) => {
                    break "process output truncated before newline".to_owned();
                }
                Ok(protocol::ReadLine::TooLong) => {
                    break format!(
                        "process output line exceeded {} bytes",
                        protocol::MAX_LINE_BYTES
                    );
                }
                Err(e) => break format!("failed reading process output: {e}"),
            }
            let msg = match protocol::decode_peer_message(&buf) {
                Ok(m) => m,
                Err(e) => break format!("invalid message from process: {e}"),
            };
            handle_peer_message(&state, msg);
        };
        if let Some(sup_tx) = state.supervisor_tx.get() {
            let _ = sup_tx.send(SupervisorEvent::Died { session, reason });
        }
    });
}

fn handle_peer_message(state: &Arc<State>, msg: protocol::PeerMessage) {
    let Some(io_tx) = state.io_tx.get() else {
        return;
    };
    match msg {
        protocol::PeerMessage::Ok { id, value } => handle_peer_ok(state, io_tx, id, value),
        protocol::PeerMessage::Item { id, value } => handle_peer_item(state, io_tx, id, value),
        protocol::PeerMessage::Done { id } => handle_peer_done(state, io_tx, id),
        protocol::PeerMessage::Err { id, error } => handle_peer_err(state, io_tx, id, error),
        protocol::PeerMessage::Unknown { of } => {
            eprintln!("[{}] peer reported unknown message `{of}`", state.spec.name);
        }
        protocol::PeerMessage::Unrecognized { tag } => {
            if let Ok(line) = protocol::encode_unknown(&tag)
                && let Some(outbound_tx) = state.outbound_tx.get()
            {
                let _ = outbound_tx.try_send(Outbound::RawLine(line));
            }
        }
    }
}

fn handle_peer_ok(state: &State, io_tx: &IoSender, id: u64, value: serde_json::Value) {
    let entry = state
        .in_flight
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
    let Some(entry) = entry else {
        // Unknown or late id: drop silently (RFC-0080 §9 / §14).
        return;
    };
    state.release_slot();
    let EntryKind::Call {
        timed,
        started_ns,
        hold_exit,
        ..
    } = entry.kind
    else {
        return;
    };
    let decoded = {
        let iface_guard = state
            .interface
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match iface_guard.as_ref().and_then(|i| {
            let meth = i.method(&entry.method)?;
            match &meth.answer {
                Answer::Once(ty) => Some((i, ty)),
                Answer::Each(_) => None,
            }
        }) {
            Some((iface, ty)) => value::decode_answer(iface, ty, value),
            None => Err(crate::cap::error(
                "bad_reply",
                &format!("unexpected `ok` for method `{}`", entry.method),
            )),
        }
    };
    drop(hold_exit);
    let reply = ControllerReply {
        continuation_id: entry.continuation_id,
        result: decoded,
    };
    let _ = if timed {
        let finished_ns = crate::telemetry::now_ns();
        io_tx.send(Box::new(TimedReply {
            reply,
            pool: PoolTimes {
                started_ns: started_ns.unwrap_or(finished_ns),
                finished_ns,
            },
        }))
    } else {
        io_tx.send(Box::new(reply))
    };
}

fn handle_peer_item(state: &Arc<State>, io_tx: &IoSender, id: u64, value: serde_json::Value) {
    let (continuation_id, method, credit_pending, credit_dirty) = {
        let map = state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = map.get(&id) else {
            return;
        };
        let EntryKind::Stream {
            credit_pending,
            credit_dirty,
            ..
        } = &entry.kind
        else {
            return;
        };
        (
            entry.continuation_id,
            Arc::clone(&entry.method),
            Arc::clone(credit_pending),
            Arc::clone(credit_dirty),
        )
    };
    let decoded = {
        let iface_guard = state
            .interface
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match iface_guard.as_ref().and_then(|i| {
            let meth = i.method(&method)?;
            match &meth.answer {
                Answer::Each(ty) => Some((i, ty)),
                Answer::Once(_) => None,
            }
        }) {
            Some((iface, ty)) => value::decode_answer(iface, ty, value),
            None => Err(crate::cap::error(
                "bad_reply",
                &format!("unexpected `item` for method `{method}`"),
            )),
        }
    };
    match decoded {
        Ok(item) => {
            let guard = CreditGuard {
                pending: credit_pending,
                dirty: credit_dirty,
                state: Arc::clone(state),
            };
            let _ = io_tx.send(Box::new(StreamItem::with_credit(
                continuation_id,
                item,
                Box::new(guard),
            )));
        }
        Err(error) => {
            let removed = state
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            if removed.is_some() {
                state.release_slot();
                let _ = io_tx.send(Box::new(StreamError {
                    continuation_id,
                    error,
                }));
            }
        }
    }
}

fn handle_peer_done(state: &State, io_tx: &IoSender, id: u64) {
    let entry = state
        .in_flight
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
    let Some(entry) = entry else {
        return;
    };
    state.release_slot();
    if matches!(entry.kind, EntryKind::Stream { .. }) {
        let _ = io_tx.send(Box::new(StreamEnd {
            continuation_id: entry.continuation_id,
        }));
    }
}

fn handle_peer_err(state: &State, io_tx: &IoSender, id: u64, error: HostValue) {
    let entry = state
        .in_flight
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
    let Some(entry) = entry else {
        return;
    };
    state.release_slot();
    match entry.kind {
        EntryKind::Call {
            timed,
            started_ns,
            hold_exit,
            ..
        } => {
            drop(hold_exit);
            let reply = ControllerReply {
                continuation_id: entry.continuation_id,
                result: Err(error),
            };
            let _ = if timed {
                let finished_ns = crate::telemetry::now_ns();
                io_tx.send(Box::new(TimedReply {
                    reply,
                    pool: PoolTimes {
                        started_ns: started_ns.unwrap_or(finished_ns),
                        finished_ns,
                    },
                }))
            } else {
                io_tx.send(Box::new(reply))
            };
        }
        EntryKind::Stream { .. } => {
            let _ = io_tx.send(Box::new(StreamError {
                continuation_id: entry.continuation_id,
                error,
            }));
        }
    }
}

fn install_child_pipes(
    state: &Arc<State>,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<std::process::ChildStdout>>,
) -> u64 {
    let session = state.next_session_id.fetch_add(1, Ordering::Relaxed) + 1;
    *state
        .active_child
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(child);
    state.set_status(Status::Running);
    if let Some(pipe) = stdin
        && let Some(outbound_tx) = state.outbound_tx.get()
    {
        let _ = outbound_tx.try_send(Outbound::AttachStdin(pipe));
    }
    if let Some(reader) = stdout {
        spawn_reader_thread(Arc::clone(state), session, reader);
    }
    session
}

fn install_live_child(state: &Arc<State>, live: LiveChild) -> u64 {
    let LiveChild {
        child,
        stdin,
        stdout,
        interface,
        ..
    } = live;
    *state
        .interface
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(interface);
    install_child_pipes(state, child, stdin, stdout)
}

fn start_supervisor(
    state: Arc<State>,
    handle: &Handle,
    mut sup_rx: mpsc::UnboundedReceiver<SupervisorEvent>,
    initial_session: u64,
) {
    if let Some(io_tx) = state.io_tx.get() {
        let mut exit_rx = io_tx.on_exit();
        let exit_state = Arc::clone(&state);
        handle.spawn(async move {
            let _ = exit_rx.wait_for(|v| *v).await;
            if let Some(sup_tx) = exit_state.supervisor_tx.get() {
                let _ = sup_tx.send(SupervisorEvent::ExitReads);
            }
        });
    }

    handle.spawn(async move {
        let mut current_session: u64 = initial_session;
        let mut lazy_started = current_session != 0;
        while let Some(ev) = sup_rx.recv().await {
            match ev {
                SupervisorEvent::StartLazy => {
                    if lazy_started || state.shutting_down.load(Ordering::Acquire) {
                        continue;
                    }
                    lazy_started = true;
                    if let Some(session) = handle_start_lazy(&state).await {
                        current_session = session;
                    }
                }
                SupervisorEvent::Died { session, reason } => {
                    if session != current_session || state.shutting_down.load(Ordering::Acquire) {
                        continue;
                    }
                    match handle_died(&state, current_session, &reason).await {
                        DiedOutcome::StayDown => {}
                        DiedOutcome::Shutdown => break,
                        DiedOutcome::Restarted(session) => current_session = session,
                    }
                }
                SupervisorEvent::Restart => {
                    if state.shutting_down.load(Ordering::Acquire) {
                        continue;
                    }
                    current_session = current_session.wrapping_add(1);
                    if let Some(session) = handle_restart(&state).await {
                        current_session = session;
                    }
                }
                SupervisorEvent::ExitReads => handle_exit_reads(&state),
                SupervisorEvent::Shutdown => break,
            }
        }
    });
}

enum DiedOutcome {
    StayDown,
    Shutdown,
    Restarted(u64),
}

async fn handle_start_lazy(state: &Arc<State>) -> Option<u64> {
    match spawn_child_blocking(Arc::clone(state)).await {
        Ok(live) => {
            let session = install_live_child(state, live);
            let queued = std::mem::take(
                &mut *state
                    .lazy_queue
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            if let Some(outbound_tx) = state.outbound_tx.get() {
                for line in queued {
                    let _ = outbound_tx.try_send(Outbound::StartLine(line));
                }
            }
            Some(session)
        }
        Err(HandshakeError::Mismatch(mismatch)) => {
            state.set_status(Status::Incompatible);
            state
                .lazy_queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            state.fail_all_in_flight("incompatible", &format!("{mismatch}"));
            None
        }
        Err(err) => {
            state.set_status(Status::Down);
            state
                .lazy_queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            state.fail_all_in_flight("disconnected", &format!("{err}"));
            None
        }
    }
}

async fn handle_died(state: &Arc<State>, current_session: u64, reason: &str) -> DiedOutcome {
    state.shutdown_active_child();
    state.fail_non_state_in_flight("disconnected", reason);

    let now = Instant::now();
    let failure_count = {
        let mut times = state
            .failure_times
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) > state.spec.failure_window)
        {
            times.pop_front();
        }
        times.push_back(now);
        times.len()
    };

    if failure_count >= state.spec.max_failures_in_window {
        state.set_status(Status::Down);
        state.fail_all_in_flight(
            "disconnected",
            &format!(
                "`{}` stopped {} times within {:?}; staying down",
                state.spec.name, failure_count, state.spec.failure_window
            ),
        );
        return DiedOutcome::StayDown;
    }

    state.set_status(Status::Restarting);
    let delay_idx = failure_count.saturating_sub(1);
    let delay = state
        .spec
        .restart_delays
        .get(delay_idx)
        .copied()
        .or_else(|| state.spec.restart_delays.last().copied())
        .unwrap_or(Duration::from_secs(4));
    tokio::time::sleep(delay).await;

    if state.shutting_down.load(Ordering::Acquire) {
        return DiedOutcome::Shutdown;
    }
    match spawn_child_blocking(Arc::clone(state)).await {
        Ok(live) => {
            let session = install_live_child(state, live);
            if let Some(outbound_tx) = state.outbound_tx.get() {
                for line in state.collect_state_reopen_lines() {
                    let _ = outbound_tx.try_send(Outbound::StartLine(line));
                }
            }
            DiedOutcome::Restarted(session)
        }
        Err(HandshakeError::Mismatch(mismatch)) => {
            state.set_status(Status::Incompatible);
            state.fail_all_in_flight("incompatible", &format!("{mismatch}"));
            DiedOutcome::StayDown
        }
        Err(err) => {
            eprintln!("[{}] restart failed: {err}", state.spec.name);
            if let Some(sup_tx) = state.supervisor_tx.get() {
                let _ = sup_tx.send(SupervisorEvent::Died {
                    session: current_session,
                    reason: format!("{err}"),
                });
            }
            DiedOutcome::StayDown
        }
    }
}

async fn handle_restart(state: &Arc<State>) -> Option<u64> {
    state
        .failure_times
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    state.shutdown_active_child();
    state.fail_non_state_in_flight("disconnected", "controller restarted");
    state.set_status(Status::Restarting);
    match spawn_child_blocking(Arc::clone(state)).await {
        Ok(live) => {
            let session = install_live_child(state, live);
            if let Some(outbound_tx) = state.outbound_tx.get() {
                for line in state.collect_state_reopen_lines() {
                    let _ = outbound_tx.try_send(Outbound::StartLine(line));
                }
            }
            Some(session)
        }
        Err(HandshakeError::Mismatch(mismatch)) => {
            state.set_status(Status::Incompatible);
            state.fail_all_in_flight("incompatible", &format!("{mismatch}"));
            None
        }
        Err(err) => {
            state.set_status(Status::Down);
            state.fail_all_in_flight("disconnected", &format!("{err}"));
            None
        }
    }
}

fn handle_exit_reads(state: &State) {
    let read_ids: Vec<u64> = {
        let mut map = state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let ids: Vec<u64> = map
            .iter()
            .filter_map(|(&id, entry)| match entry.kind {
                EntryKind::Call {
                    abandoned_on_exit: true,
                    ..
                } => Some(id),
                _ => None,
            })
            .collect();
        for id in &ids {
            map.remove(id);
        }
        ids
    };
    if let Some(outbound_tx) = state.outbound_tx.get() {
        for id in read_ids {
            state.release_slot();
            if let Ok(bytes) = protocol::encode_cancel(id) {
                let _ = outbound_tx.try_send(Outbound::RawLine(bytes));
            }
        }
    }
}

async fn spawn_child_blocking(state: Arc<State>) -> Result<LiveChild, HandshakeError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let name = format!("byard-proc-sp-{}", state.spec.name);
    let spawned = thread::Builder::new().name(name).spawn(move || {
        let expected_guard = state
            .expected
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let result = child::spawn_and_handshake(&child::SpawnConfig {
            controller_name: &state.spec.name,
            run: &state.spec.run,
            cwd: &state.spec.cwd,
            byard_version: &state.spec.byard_version,
            expected: expected_guard.as_ref(),
            timeout: state.spec.handshake_timeout,
            shutdown_grace: state.spec.shutdown_grace,
            parse_descriptor: &state.spec.parse_descriptor,
        });
        drop(expected_guard);
        let _ = tx.send(result);
    });
    if let Err(e) = spawned {
        return Err(HandshakeError::Spawn(format!(
            "failed to spawn starter thread: {e}"
        )));
    }
    rx.await
        .unwrap_or_else(|_| Err(HandshakeError::Spawn("starter thread dropped".to_owned())))
}

/// A [`Controller`] backed by a child process speaking RFC-0080 §14 over
/// stdin/stdout JSON lines.
pub struct ProcessController {
    state: Arc<State>,
}

impl ProcessController {
    /// Constructs and (for [`StartMode::First`]) spawns and handshakes with the
    /// child process.
    ///
    /// For [`StartMode::Lazy`], returns immediately and spawns the process on
    /// the first call.
    pub fn start(mut spec: ProcessSpec) -> Result<Arc<Self>, HandshakeError> {
        let expected = spec.expected.take();
        let (initial_child, initial_iface, initial_status) = match spec.start {
            StartMode::First => {
                let LiveChild {
                    child,
                    stdin,
                    stdout,
                    interface,
                    ..
                } = child::spawn_and_handshake(&child::SpawnConfig {
                    controller_name: &spec.name,
                    run: &spec.run,
                    cwd: &spec.cwd,
                    byard_version: &spec.byard_version,
                    expected: expected.as_ref(),
                    timeout: spec.handshake_timeout,
                    shutdown_grace: spec.shutdown_grace,
                    parse_descriptor: &spec.parse_descriptor,
                })?;
                (
                    Some(PendingChild {
                        child,
                        stdin,
                        stdout,
                    }),
                    Some(interface),
                    Status::Running,
                )
            }
            StartMode::Lazy => (None, None, Status::Starting),
        };

        let state = Arc::new(State {
            spec,
            attached: AtomicBool::new(false),
            io_tx: OnceLock::new(),
            outbound_tx: OnceLock::new(),
            supervisor_tx: OnceLock::new(),
            next_wire_id: AtomicU64::new(1),
            next_session_id: AtomicU64::new(0),
            interface: Mutex::new(initial_iface),
            expected: Mutex::new(expected),
            status: AtomicU8::new(initial_status as u8),
            shutting_down: AtomicBool::new(false),
            in_flight: Mutex::new(HashMap::new()),
            active_count: AtomicUsize::new(0),
            pending_child: Mutex::new(initial_child),
            active_child: Mutex::new(None),
            lazy_queue: Mutex::new(Vec::new()),
            failure_times: Mutex::new(VecDeque::new()),
        });
        Ok(Arc::new(Self { state }))
    }

    /// Resets the failure counter, restarts the child process, re-compares its
    /// descriptor against the expected contract, and re-opens open `state`
    /// streams (RFC-0080 §12).
    pub fn restart(&self) {
        if let Some(sup) = self.state.supervisor_tx.get() {
            let _ = sup.send(SupervisorEvent::Restart);
        }
    }

    /// Updates the expected contract and checks it against the live interface
    /// without restarting the child process (RFC-0080 §12).
    pub fn update_expected(
        &self,
        expected: Option<ExpectedContract>,
    ) -> Result<(), contract::Mismatch> {
        if let Some(exp) = &expected {
            let live = self
                .state
                .interface
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(iface) = live.as_ref()
                && let Some(mismatch) = child::compare_contract(exp, iface)
            {
                return Err(mismatch);
            }
        }
        *self
            .state
            .expected
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = expected;
        Ok(())
    }

    /// Gracefully shuts down the child process (idempotent).
    pub fn shutdown(&self) {
        self.state.shutdown();
    }
}

impl Drop for ProcessController {
    fn drop(&mut self) {
        self.state.shutdown();
    }
}

impl State {
    fn check_dispatch_status(&self) -> Result<Status, HostValue> {
        let status = self.status();
        match status {
            Status::Down | Status::Stopped | Status::Restarting => Err(crate::cap::error(
                "disconnected",
                &format!("process controller `{}` is not running", self.spec.name),
            )),
            Status::Incompatible => Err(crate::cap::error(
                "incompatible",
                &format!(
                    "process controller `{}` does not match the expected contract",
                    self.spec.name
                ),
            )),
            Status::Starting | Status::Running => Ok(status),
        }
    }

    fn enqueue_start_line(
        &self,
        wire_id: u64,
        status: Status,
        line: Arc<[u8]>,
        kind_label: &str,
    ) -> Result<(), HostValue> {
        let Some(outbound_tx) = self.outbound_tx.get() else {
            self.in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&wire_id);
            self.release_slot();
            return Err(crate::cap::error(
                "disconnected",
                "controller is not attached",
            ));
        };
        if status == Status::Starting {
            self.lazy_queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line);
            if let Some(sup) = self.supervisor_tx.get() {
                let _ = sup.send(SupervisorEvent::StartLazy);
            }
            return Ok(());
        }
        if let Err(err) = outbound_tx.try_send(Outbound::StartLine(line)) {
            self.in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&wire_id);
            self.release_slot();
            let kind = match err {
                mpsc::error::TrySendError::Full(_) => "busy",
                mpsc::error::TrySendError::Closed(_) => "disconnected",
            };
            return Err(crate::cap::error(
                kind,
                &format!("failed to enqueue controller {kind_label}"),
            ));
        }
        Ok(())
    }
}

impl Controller for ProcessController {
    fn type_name(&self) -> &'static str {
        "ProcessController"
    }

    fn name(&self) -> &str {
        &self.state.spec.name
    }

    fn is_stream_method(&self, method: &str) -> bool {
        let (is_stream, _, _, _, _) = self.state.method_info(method);
        is_stream
    }

    fn is_latest_method(&self, method: &str) -> bool {
        let (_, _, _, is_latest, _) = self.state.method_info(method);
        is_latest
    }

    fn completes_on_unmount(&self, method: &str) -> bool {
        let (_, is_complete, _, _, _) = self.state.method_info(method);
        is_complete
    }

    fn abandoned_on_exit(&self, method: &str) -> bool {
        let (_, _, is_read, _, _) = self.state.method_info(method);
        is_read
    }

    fn attach(&self, handle: &Handle, tx: &IoSender) {
        if self.state.attached.swap(true, Ordering::AcqRel) {
            return;
        }
        let (outbound_tx, outbound_rx) = mpsc::channel(self.state.spec.outbound_queue_capacity);
        let (sup_tx, sup_rx) = mpsc::unbounded_channel();
        let _ = self.state.io_tx.set(tx.share());
        let _ = self.state.outbound_tx.set(outbound_tx);
        let _ = self.state.supervisor_tx.set(sup_tx);

        // Install a `StartMode::First` child synchronously before returning so
        // `Outbound::AttachStdin` is strictly queued ahead of any call placed
        // immediately after `attach`.
        let initial = self
            .state
            .pending_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let initial_session = initial.map_or(0, |p| {
            install_child_pipes(&self.state, p.child, p.stdin, p.stdout)
        });

        spawn_writer_thread(Arc::clone(&self.state), outbound_rx);
        start_supervisor(Arc::clone(&self.state), handle, sup_rx, initial_session);

        let shutdown_state = Arc::clone(&self.state);
        tx.on_shutdown(move || shutdown_state.shutdown());
    }

    fn dispatch_call(
        &self,
        ctx: DispatchContext<'_>,
        method: &str,
        args: &mut Vec<HostValue>,
    ) -> Option<CallHandle> {
        let prev = self.state.active_count.fetch_add(1, Ordering::AcqRel);
        if prev >= limits::MAX_IN_FLIGHT {
            self.state.release_slot();
            State::send_call_error(
                ctx.tx,
                ctx.continuation_id,
                ctx.timed,
                crate::cap::error(
                    "busy",
                    &format!(
                        "`{}` already has {} calls in flight",
                        self.state.spec.name,
                        limits::MAX_IN_FLIGHT
                    ),
                ),
            );
            return Some(CallHandle::detached());
        }

        let args_json = match self.state.encode_args(method, std::mem::take(args)) {
            Ok(a) => a,
            Err(err) => {
                self.state.release_slot();
                State::send_call_error(ctx.tx, ctx.continuation_id, ctx.timed, err);
                return Some(CallHandle::detached());
            }
        };

        let status = match self.state.check_dispatch_status() {
            Ok(s) => s,
            Err(err) => {
                self.state.release_slot();
                State::send_call_error(ctx.tx, ctx.continuation_id, ctx.timed, err);
                return Some(CallHandle::detached());
            }
        };

        let (_, is_complete, is_read, _, _) = self.state.method_info(method);
        let wire_id = self.state.next_wire_id.fetch_add(1, Ordering::Relaxed);
        let line: Arc<[u8]> = match protocol::encode_start(wire_id, method, &args_json, None) {
            Ok(l) => Arc::from(l),
            Err(msg) => {
                self.state.release_slot();
                State::send_call_error(
                    ctx.tx,
                    ctx.continuation_id,
                    ctx.timed,
                    crate::cap::error("too_large", &msg),
                );
                return Some(CallHandle::detached());
            }
        };

        let hold_exit = (is_complete || !is_read).then(|| ctx.tx.hold_exit());
        let started_ns = ctx.timed.then(crate::telemetry::now_ns);
        self.state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                wire_id,
                InFlightEntry {
                    continuation_id: ctx.continuation_id,
                    method: Arc::from(method),
                    kind: EntryKind::Call {
                        timed: ctx.timed,
                        started_ns,
                        hold_exit,
                        abandoned_on_exit: is_read && !is_complete,
                    },
                },
            );

        if let Err(err) = self.state.enqueue_start_line(wire_id, status, line, "call") {
            State::send_call_error(ctx.tx, ctx.continuation_id, ctx.timed, err);
            return Some(CallHandle::detached());
        }

        if is_complete {
            Some(CallHandle::detached())
        } else {
            Some(CallHandle::custom(Box::new(CancelToken {
                wire_id,
                state: Arc::clone(&self.state),
                armed: true,
            })))
        }
    }

    fn dispatch_stream(
        &self,
        ctx: DispatchContext<'_>,
        method: &str,
        args: &mut Vec<HostValue>,
    ) -> Option<CallHandle> {
        let prev = self.state.active_count.fetch_add(1, Ordering::AcqRel);
        if prev >= limits::MAX_IN_FLIGHT {
            self.state.release_slot();
            State::send_stream_error(
                ctx.tx,
                ctx.continuation_id,
                crate::cap::error(
                    "busy",
                    &format!(
                        "`{}` already has {} calls in flight",
                        self.state.spec.name,
                        limits::MAX_IN_FLIGHT
                    ),
                ),
            );
            return Some(CallHandle::detached());
        }

        let args_json = match self.state.encode_args(method, std::mem::take(args)) {
            Ok(a) => a,
            Err(err) => {
                self.state.release_slot();
                State::send_stream_error(ctx.tx, ctx.continuation_id, err);
                return Some(CallHandle::detached());
            }
        };

        let status = match self.state.check_dispatch_status() {
            Ok(s) => s,
            Err(err) => {
                self.state.release_slot();
                State::send_stream_error(ctx.tx, ctx.continuation_id, err);
                return Some(CallHandle::detached());
            }
        };

        let (_, _, _, is_latest, is_state) = self.state.method_info(method);
        let initial_credit = if is_latest || is_state {
            1
        } else {
            u32::try_from(STREAM_QUEUE).unwrap_or(64)
        };
        let wire_id = self.state.next_wire_id.fetch_add(1, Ordering::Relaxed);
        let line: Arc<[u8]> =
            match protocol::encode_start(wire_id, method, &args_json, Some(initial_credit)) {
                Ok(l) => Arc::from(l),
                Err(msg) => {
                    self.state.release_slot();
                    State::send_stream_error(
                        ctx.tx,
                        ctx.continuation_id,
                        crate::cap::error("too_large", &msg),
                    );
                    return Some(CallHandle::detached());
                }
            };

        let reopen_line = is_state.then(|| Arc::clone(&line));
        self.state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                wire_id,
                InFlightEntry {
                    continuation_id: ctx.continuation_id,
                    method: Arc::from(method),
                    kind: EntryKind::Stream {
                        reopen_line,
                        credit_pending: Arc::new(AtomicU32::new(0)),
                        credit_dirty: Arc::new(AtomicBool::new(false)),
                    },
                },
            );

        if let Err(err) = self
            .state
            .enqueue_start_line(wire_id, status, line, "stream")
        {
            State::send_stream_error(ctx.tx, ctx.continuation_id, err);
            return Some(CallHandle::detached());
        }

        Some(CallHandle::custom(Box::new(CancelToken {
            wire_id,
            state: Arc::clone(&self.state),
            armed: true,
        })))
    }

    fn invoke(
        &self,
        _method: &str,
        _args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        Box::pin(async {
            Err(crate::cap::error(
                "disconnected",
                "process controller must be dispatched through Dispatcher",
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_backoff_and_limits_match_rfc() {
        assert_eq!(DEFAULT_HANDSHAKE_TIMEOUT, Duration::from_secs(5));
        assert_eq!(DEFAULT_SHUTDOWN_GRACE, Duration::from_secs(1));
        assert_eq!(
            DEFAULT_RESTART_DELAYS,
            [
                Duration::from_millis(250),
                Duration::from_secs(1),
                Duration::from_secs(4),
            ]
        );
        assert_eq!(DEFAULT_FAILURE_WINDOW, Duration::from_secs(60));
        assert_eq!(DEFAULT_MAX_FAILURES, 4);
        assert_eq!(limits::MAX_DEPTH, 32);
        assert_eq!(limits::MAX_MESSAGE_BYTES, 16 * 1024 * 1024);
        assert_eq!(limits::MAX_IN_FLIGHT, 1024);
    }
}
