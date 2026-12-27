//! Process controller runtime (RFC-0080 §14, §3–§7, §9–§12).
//!
//! Runs a controller in a child process speaking newline-delimited JSON over
//! standard input and output. This module is compiled only when the opt-in
//! `process-controllers` Cargo feature is enabled.

pub mod child;
pub mod protocol;
pub mod value;

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::bridge::contract::{self, Answer, Interface, Method, Mode};
use crate::bridge::stream::{STREAM_QUEUE, StreamEnd, StreamError, StreamItem};
use crate::bridge::strict;
pub use crate::bridge::strict::{MAX_DEPTH, MAX_IN_FLIGHT, MAX_MESSAGE_BYTES};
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

/// Hook for per-method deadlines (`#[byard(deadline)]`, RFC-0080 §12).
///
/// Always returns `None` until the RFC-0080 descriptor format adds a deadline
/// field to [`Method`]; in-process Rust controllers enforce `#[byard(deadline)]`
/// through [`Controller::deadline`].
#[must_use]
pub fn method_deadline(_method: &Method) -> Option<Duration> {
    None
}

/// Disarmable cancellation token held by [`CallHandle`].
pub(crate) struct CancelToken {
    wire_id: u64,
    state: Arc<State>,
    armed: bool,
}

impl CancelToken {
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
        if !self.armed {
            return;
        }
        let removed = self
            .state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.wire_id);
        let Some(entry) = removed else {
            return;
        };
        self.state.release_slot();
        // Control ops are authoritative state, never dropped on a full queue.
        if entry.session != 0 {
            let mut writer = self
                .state
                .writer
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            writer.pending_cancels.push((entry.session, self.wire_id));
            self.state.writer_cv.notify_one();
        }
    }
}

/// Returned stream credit guard held by [`StreamItem`].
pub(crate) struct CreditGuard {
    pending: Arc<AtomicU32>,
    dirty: Arc<AtomicBool>,
    state: Arc<State>,
}

impl crate::bridge::stream::StreamPermit for CreditGuard {}

impl Drop for CreditGuard {
    fn drop(&mut self) {
        self.pending.fetch_add(1, Ordering::Release);
        if !self.dirty.swap(true, Ordering::AcqRel) {
            let mut writer = self
                .state
                .writer
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            writer.credits_dirty = true;
            self.state.writer_cv.notify_one();
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Starting = 0,
    Running = 1,
    Restarting = 2,
    Down = 3,
    Incompatible = 4,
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

struct PendingStart {
    wire_id: u64,
    session: u64,
    method: Arc<str>,
    args: Vec<HostValue>,
    initial_credit: Option<u32>,
    is_state: bool,
}

#[derive(Default, PartialEq, Eq)]
enum WriterLifecycle {
    #[default]
    Running,
    Stopping,
    Stopped,
}

#[derive(Default)]
struct WriterState {
    pending_attach: Option<(u64, ChildStdin)>,
    detach_stdin: bool,
    lifecycle: WriterLifecycle,
    pending_cancels: Vec<(u64, u64)>,
    pending_raw: Vec<(u64, Vec<u8>)>,
    credits_dirty: bool,
    pending_reopens: Vec<(u64, Arc<[u8]>)>,
    pending_starts: VecDeque<PendingStart>,
    lazy_queue: VecDeque<PendingStart>,
}

impl WriterState {
    fn has_work(&self) -> bool {
        self.pending_attach.is_some()
            || self.detach_stdin
            || self.lifecycle == WriterLifecycle::Stopping
            || !self.pending_cancels.is_empty()
            || !self.pending_raw.is_empty()
            || self.credits_dirty
            || !self.pending_reopens.is_empty()
            || !self.pending_starts.is_empty()
    }
}

enum SupervisorEvent {
    StartLazy,
    Died { session: u64, reason: String },
    Restart,
    ExitReads,
    Shutdown,
}

struct InFlightEntry {
    session: u64,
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
        is_state: bool,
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
    supervisor_tx: OnceLock<mpsc::UnboundedSender<SupervisorEvent>>,
    next_wire_id: AtomicU64,
    next_session_id: AtomicU64,
    current_session: AtomicU64,
    // Lock-free reads on the logic thread: never held across handshake I/O.
    interface: ArcSwapOption<Interface>,
    expected: ArcSwapOption<ExpectedContract>,
    status: AtomicU8,
    shutting_down: AtomicBool,
    // Lock ordering: always acquire `in_flight` before `writer`.
    in_flight: Mutex<HashMap<u64, InFlightEntry>>,
    writer: Mutex<WriterState>,
    writer_cv: Condvar,
    active_count: AtomicUsize,
    pending_child: Mutex<Option<PendingChild>>,
    active_child: Mutex<Option<(u64, Child)>>,
    failure_times: Mutex<VecDeque<Instant>>,
}

impl State {
    fn status(&self) -> Status {
        Status::from_u8(self.status.load(Ordering::Acquire))
    }

    fn set_status(&self, status: Status) {
        // Shutdown is terminal even if a handshake completes concurrently.
        let mut old = self.status.load(Ordering::Acquire);
        while old != Status::Stopped as u8 {
            match self.status.compare_exchange_weak(
                old,
                status as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(current) => old = current,
            }
        }
    }

    // A reopened state stream keeps its wire id. Check the session while
    // holding the same lock that moves the subscription to the next child.
    fn take_reply(&self, session: u64, id: u64) -> Option<InFlightEntry> {
        let mut entries = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.current_session.load(Ordering::Acquire) != session
            || entries.get(&id)?.session != session
        {
            return None;
        }
        entries.remove(&id)
    }

    fn active_interface(&self) -> Option<Arc<Interface>> {
        self.interface.load_full()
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
        if let Some(iface) = self.interface.load_full() {
            return info_from(&iface).unwrap_or((false, false, false, false, false));
        }
        self.expected
            .load_full()
            .and_then(|exp| info_from(&exp.interface))
            .unwrap_or((false, false, false, false, false))
    }

    fn encode_args(
        &self,
        method: &str,
        args: Vec<HostValue>,
    ) -> Result<Vec<serde_json::Value>, HostValue> {
        if let Some(iface) = self.interface.load_full() {
            return value::encode_args(Some(&iface), method, args);
        }
        let expected = self.expected.load_full();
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

    fn fail_non_state_in_flight(&self, up_to_session: Option<u64>, error_kind: &str, reason: &str) {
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
                .filter_map(|(&id, entry)| {
                    if let Some(limit) = up_to_session
                        && entry.session != 0
                        && entry.session > limit
                    {
                        return None;
                    }
                    match &entry.kind {
                        EntryKind::Stream { is_state: true, .. } => None,
                        _ => Some(id),
                    }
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

    fn fail_one(&self, wire_id: u64, err: HostValue) {
        let Some(tx) = self.io_tx.get() else {
            return;
        };
        let removed = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&wire_id);
        let Some(entry) = removed else {
            return;
        };
        self.release_slot();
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

    fn prepare_state_reopens(&self, new_session: u64) -> Vec<(u64, Arc<[u8]>)> {
        let mut lines = Vec::new();
        let mut map = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for entry in map.values_mut() {
            if entry.session == new_session {
                continue;
            }
            if let EntryKind::Stream {
                is_state: true,
                reopen_line: Some(line),
                credit_pending,
                credit_dirty,
            } = &mut entry.kind
            {
                entry.session = new_session;
                // A guard for a previous session may still be held by the view.
                *credit_pending = Arc::new(AtomicU32::new(0));
                *credit_dirty = Arc::new(AtomicBool::new(false));
                lines.push((new_session, Arc::clone(line)));
            }
        }
        lines
    }

    fn detach_active_child(&self) {
        self.current_session.store(0, Ordering::Release);
        {
            let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
            writer.detach_stdin = true;
            self.writer_cv.notify_one();
        }
        let child = self
            .active_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let pending = self
            .pending_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let grace = self.spec.shutdown_grace;
        let name = format!("byard-proc-stop-{}", self.spec.name);
        if child.is_some() || pending.is_some() {
            let _ = thread::Builder::new().name(name).spawn(move || {
                if let Some((_, mut c)) = child {
                    child::shutdown_process(&mut c, None, grace);
                }
                if let Some(mut p) = pending {
                    child::shutdown_process(&mut p.child, p.stdin.take(), grace);
                }
            });
        }
    }

    fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        self.set_status(Status::Stopped);
        self.current_session.store(0, Ordering::Release);
        if let Some(sup) = self.supervisor_tx.get() {
            let _ = sup.send(SupervisorEvent::Shutdown);
        }
        handle_exit_reads(self);
        {
            let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
            writer.lifecycle = WriterLifecycle::Stopping;
            writer.detach_stdin = true;
            writer.pending_starts.clear();
            writer.lazy_queue.clear();
            writer.pending_reopens.clear();
            self.writer_cv.notify_all();
            if self.attached.load(Ordering::Acquire) {
                let _ = self
                    .writer_cv
                    .wait_timeout_while(writer, self.spec.shutdown_grace, |w| {
                        w.lifecycle != WriterLifecycle::Stopped
                    });
            }
        }
        let child = self
            .active_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let pending = self
            .pending_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((_, mut c)) = child {
            child::shutdown_process(&mut c, None, self.spec.shutdown_grace);
        }
        if let Some(mut p) = pending {
            child::shutdown_process(&mut p.child, p.stdin.take(), self.spec.shutdown_grace);
        }
        self.fail_all_in_flight("disconnected", "controller shut down");
    }

    fn in_flight_count(&self) -> usize {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

struct WriterBatch {
    pending_attach: Option<(u64, ChildStdin)>,
    detach_after: bool,
    cancels: Vec<(u64, u64)>,
    raws: Vec<(u64, Vec<u8>)>,
    drain_credits: bool,
    reopens: Vec<(u64, Arc<[u8]>)>,
    starts: VecDeque<PendingStart>,
    stop: bool,
}

fn take_writer_batch(state: &State) -> WriterBatch {
    let mut w = state.writer.lock().unwrap_or_else(PoisonError::into_inner);
    while !w.has_work() {
        w = state
            .writer_cv
            .wait(w)
            .unwrap_or_else(PoisonError::into_inner);
    }
    let stop = w.lifecycle == WriterLifecycle::Stopping;
    WriterBatch {
        pending_attach: w.pending_attach.take(),
        detach_after: std::mem::take(&mut w.detach_stdin) || stop,
        cancels: std::mem::take(&mut w.pending_cancels),
        raws: std::mem::take(&mut w.pending_raw),
        drain_credits: std::mem::take(&mut w.credits_dirty),
        reopens: std::mem::take(&mut w.pending_reopens),
        starts: std::mem::take(&mut w.pending_starts),
        stop,
    }
}

fn spawn_writer_thread(state: Arc<State>) {
    let name = format!("byard-proc-wr-{}", state.spec.name);
    let _ = thread::Builder::new().name(name).spawn(move || {
        let mut stdin: Option<(u64, ChildStdin)> = None;
        loop {
            let WriterBatch {
                pending_attach,
                detach_after,
                cancels,
                raws,
                drain_credits,
                reopens,
                starts,
                stop,
            } = take_writer_batch(&state);

            if let Some((session, pipe)) = pending_attach {
                stdin = Some((session, pipe));
            }
            let mut wrote = false;
            let mut failed_session: Option<u64> = None;

            for (session, line) in reopens {
                if !write_for_session(&mut stdin, session, &line, &mut wrote, &mut failed_session) {
                    break;
                }
            }
            for start in starts {
                write_pending_start(
                    &state,
                    &mut stdin,
                    start,
                    stop,
                    &mut wrote,
                    &mut failed_session,
                );
            }
            for (session, wire_id) in cancels {
                if let Ok(bytes) = protocol::encode_cancel(wire_id) {
                    let _ = write_for_session(
                        &mut stdin,
                        session,
                        &bytes,
                        &mut wrote,
                        &mut failed_session,
                    );
                }
            }
            for (session, bytes) in raws {
                let _ =
                    write_for_session(&mut stdin, session, &bytes, &mut wrote, &mut failed_session);
            }
            if drain_credits {
                write_credits(&state, &mut stdin, &mut wrote, &mut failed_session);
            }
            if wrote
                && let Some((cur, pipe)) = stdin.as_mut()
                && pipe.flush().is_err()
            {
                failed_session = Some(*cur);
                stdin = None;
            }
            if detach_after {
                detach_stdin(&mut stdin);
            }
            if let Some(session) = failed_session
                && !stop
                && session != 0
            {
                let _ = state.current_session.compare_exchange(
                    session,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                if let Some(sup_tx) = state.supervisor_tx.get() {
                    let _ = sup_tx.send(SupervisorEvent::Died {
                        session,
                        reason: "process closed stdin".to_owned(),
                    });
                }
            }
            if stop {
                let mut w = state.writer.lock().unwrap_or_else(PoisonError::into_inner);
                w.lifecycle = WriterLifecycle::Stopped;
                state.writer_cv.notify_all();
                break;
            }
        }
    });
}

fn write_credits(
    state: &State,
    stdin: &mut Option<(u64, ChildStdin)>,
    wrote: &mut bool,
    failed_session: &mut Option<u64>,
) {
    let Some((cur, _)) = stdin.as_ref() else {
        return;
    };
    let cur = *cur;
    for (wire_id, n) in collect_pending_credits(state, cur) {
        if let Ok(bytes) = protocol::encode_credit(wire_id, n)
            && !write_for_session(stdin, cur, &bytes, wrote, failed_session)
        {
            break;
        }
    }
}

fn detach_stdin(stdin: &mut Option<(u64, ChildStdin)>) {
    if let Some((_, mut pipe)) = stdin.take()
        && let Ok(bye) = protocol::encode_bye()
    {
        let _ = pipe.write_all(&bye);
        let _ = pipe.flush();
    }
}

fn write_for_session(
    stdin: &mut Option<(u64, ChildStdin)>,
    session: u64,
    bytes: &[u8],
    wrote: &mut bool,
    failed_session: &mut Option<u64>,
) -> bool {
    if let Some((cur, pipe)) = stdin.as_mut()
        && *cur == session
    {
        if pipe.write_all(bytes).is_ok() {
            *wrote = true;
            return true;
        }
        *failed_session = Some(*cur);
        *stdin = None;
        return false;
    }
    true
}

fn write_pending_start(
    state: &State,
    stdin: &mut Option<(u64, ChildStdin)>,
    start: PendingStart,
    stop: bool,
    wrote: &mut bool,
    failed_session: &mut Option<u64>,
) {
    // Encode off the logic thread while preserving strict FIFO order (§9).
    let args_json = match state.encode_args(&start.method, start.args) {
        Ok(a) => a,
        Err(err) => {
            state.fail_one(start.wire_id, err);
            return;
        }
    };
    let bytes: Arc<[u8]> = match protocol::encode_start(
        start.wire_id,
        &start.method,
        &args_json,
        start.initial_credit,
    ) {
        Ok(b) => Arc::from(b),
        Err(msg) => {
            state.fail_one(start.wire_id, crate::cap::error("too_large", &msg));
            return;
        }
    };
    let still_live = {
        let mut map = state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match map.get_mut(&start.wire_id) {
            Some(entry) if entry.session == start.session => {
                if start.is_state
                    && let EntryKind::Stream { reopen_line, .. } = &mut entry.kind
                {
                    *reopen_line = Some(Arc::clone(&bytes));
                }
                true
            }
            _ => false,
        }
    };
    if !still_live {
        return;
    }
    match stdin.as_mut() {
        Some((cur, pipe)) if *cur == start.session => {
            if pipe.write_all(&bytes).is_ok() {
                *wrote = true;
            } else {
                *failed_session = Some(*cur);
                *stdin = None;
            }
        }
        Some(_) => {
            state.fail_one(
                start.wire_id,
                crate::cap::error("disconnected", "controller session changed"),
            );
        }
        None => {
            if !stop {
                *failed_session = (*failed_session).or(Some(start.session));
            }
            state.fail_one(
                start.wire_id,
                crate::cap::error("disconnected", "process closed stdin"),
            );
        }
    }
}

fn collect_pending_credits(state: &State, session: u64) -> Vec<(u64, u32)> {
    let mut credits = Vec::new();
    let map = state
        .in_flight
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for (&wire_id, entry) in map.iter() {
        if entry.session != session {
            continue;
        }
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
            handle_peer_message(&state, session, msg);
        };
        if let Some(sup_tx) = state.supervisor_tx.get() {
            let _ = sup_tx.send(SupervisorEvent::Died { session, reason });
        }
    });
}

fn handle_peer_message(state: &Arc<State>, session: u64, msg: protocol::PeerMessage) {
    if session != state.current_session.load(Ordering::Acquire) {
        return;
    }
    let Some(io_tx) = state.io_tx.get() else {
        return;
    };
    match msg {
        protocol::PeerMessage::Ok { id, value } => handle_peer_ok(state, io_tx, session, id, value),
        protocol::PeerMessage::Item { id, value } => {
            handle_peer_item(state, io_tx, session, id, value);
        }
        protocol::PeerMessage::Done { id } => handle_peer_done(state, io_tx, session, id),
        protocol::PeerMessage::Err { id, error } => {
            handle_peer_err(state, io_tx, session, id, error);
        }
        protocol::PeerMessage::Unknown { of } => {
            eprintln!("[{}] peer reported unknown message `{of}`", state.spec.name);
        }
        protocol::PeerMessage::Unrecognized { tag } => {
            if let Ok(line) = protocol::encode_unknown(&tag) {
                let mut writer = state.writer.lock().unwrap_or_else(PoisonError::into_inner);
                writer.pending_raw.push((session, line));
                state.writer_cv.notify_one();
            }
        }
    }
}

fn handle_peer_ok(
    state: &State,
    io_tx: &IoSender,
    session: u64,
    id: u64,
    value: serde_json::Value,
) {
    let entry = state.take_reply(session, id);
    let Some(entry) = entry else {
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
    let decoded = match state.active_interface().and_then(|iface| {
        let meth = iface.method(&entry.method)?;
        match &meth.answer {
            Answer::Once(ty) => {
                let ty = ty.to_owned();
                Some((iface, ty))
            }
            Answer::Each(_) => None,
        }
    }) {
        Some((iface, ty)) => value::decode_answer(&iface, &ty, value),
        None => Err(crate::cap::error(
            "bad_reply",
            &format!("unexpected `ok` for method `{}`", entry.method),
        )),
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

fn handle_peer_item(
    state: &Arc<State>,
    io_tx: &IoSender,
    session: u64,
    id: u64,
    value: serde_json::Value,
) {
    let (continuation_id, method, credit_pending, credit_dirty) = {
        let map = state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = map.get(&id).filter(|entry| entry.session == session) else {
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
    let decoded = match state.active_interface().and_then(|iface| {
        let meth = iface.method(&method)?;
        match &meth.answer {
            Answer::Each(ty) => {
                let ty = ty.to_owned();
                Some((iface, ty))
            }
            Answer::Once(_) => None,
        }
    }) {
        Some((iface, ty)) => value::decode_answer(&iface, &ty, value),
        None => Err(crate::cap::error(
            "bad_reply",
            &format!("unexpected `item` for method `{method}`"),
        )),
    };
    match decoded {
        Ok(item) => {
            if session != state.current_session.load(Ordering::Acquire) {
                return;
            }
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
            let removed = state.take_reply(session, id);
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

fn handle_peer_done(state: &State, io_tx: &IoSender, session: u64, id: u64) {
    let entry = state.take_reply(session, id);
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

fn handle_peer_err(state: &State, io_tx: &IoSender, session: u64, id: u64, error: HostValue) {
    let entry = state.take_reply(session, id);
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
    drain_lazy: bool,
) -> u64 {
    let session = state.next_session_id.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let mut active = state
            .active_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.shutting_down.load(Ordering::Acquire) {
            drop(active);
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            return 0;
        }
        *active = Some((session, child));
    }
    {
        let mut map = state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut writer = state.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if state.shutting_down.load(Ordering::Acquire) {
            return 0;
        }
        state.current_session.store(session, Ordering::Release);
        state.set_status(Status::Running);
        if let Some(pipe) = stdin {
            writer.pending_attach = Some((session, pipe));
            writer.detach_stdin = false;
        } else {
            writer.detach_stdin = true;
        }
        if drain_lazy {
            let queued = std::mem::take(&mut writer.lazy_queue);
            for mut start in queued {
                if let Some(entry) = map.get_mut(&start.wire_id) {
                    entry.session = session;
                    start.session = session;
                    writer.pending_starts.push_back(start);
                }
            }
        }
        state.writer_cv.notify_one();
    }
    if let Some(reader) = stdout {
        spawn_reader_thread(Arc::clone(state), session, reader);
    }
    session
}

fn install_live_child(state: &Arc<State>, live: LiveChild, drain_lazy: bool) -> u64 {
    let LiveChild {
        child,
        stdin,
        stdout,
        interface,
        ..
    } = live;
    state.interface.store(Some(Arc::new(interface)));
    install_child_pipes(state, child, stdin, stdout, drain_lazy)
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
        let mut restart_at: Option<tokio::time::Instant> = None;
        loop {
            let next_ev = if let Some(deadline) = restart_at {
                tokio::select! {
                    ev = sup_rx.recv() => match ev {
                        Some(ev) => Some(ev),
                        None => break,
                    },
                    () = tokio::time::sleep_until(deadline) => None,
                }
            } else {
                match sup_rx.recv().await {
                    Some(ev) => Some(ev),
                    None => break,
                }
            };

            let Some(ev) = next_ev else {
                restart_at = None;
                if state.shutting_down.load(Ordering::Acquire) {
                    break;
                }
                match spawn_and_reopen(&state, false).await {
                    SpawnOutcome::Running(session) => current_session = session,
                    SpawnOutcome::Retry => {
                        restart_at = schedule_death(&state, "restart failed");
                    }
                    SpawnOutcome::Stop => {}
                }
                continue;
            };

            match ev {
                SupervisorEvent::StartLazy => {
                    if lazy_started || state.shutting_down.load(Ordering::Acquire) {
                        continue;
                    }
                    lazy_started = true;
                    match spawn_and_reopen(&state, true).await {
                        SpawnOutcome::Running(session) => current_session = session,
                        SpawnOutcome::Retry | SpawnOutcome::Stop => {
                            let mut w = state.writer.lock().unwrap_or_else(PoisonError::into_inner);
                            w.lazy_queue.clear();
                        }
                    }
                }
                SupervisorEvent::Died { session, reason } => {
                    if session != current_session || state.shutting_down.load(Ordering::Acquire) {
                        continue;
                    }
                    // Both pipes can report the same death. Count it once.
                    current_session = 0;
                    state.detach_active_child();
                    state.fail_non_state_in_flight(Some(session), "disconnected", &reason);
                    restart_at = schedule_death(&state, &reason);
                }
                SupervisorEvent::Restart => {
                    if state.shutting_down.load(Ordering::Acquire) {
                        continue;
                    }
                    restart_at = None;
                    state
                        .failure_times
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clear();
                    let prev = current_session;
                    current_session = 0;
                    state.detach_active_child();
                    state.fail_non_state_in_flight(
                        Some(prev),
                        "disconnected",
                        "controller restarted",
                    );
                    state.set_status(Status::Restarting);
                    match spawn_and_reopen(&state, false).await {
                        SpawnOutcome::Running(session) => current_session = session,
                        SpawnOutcome::Retry => {
                            restart_at = schedule_death(&state, "manual restart failed");
                        }
                        SpawnOutcome::Stop => {}
                    }
                }
                SupervisorEvent::ExitReads => handle_exit_reads(&state),
                SupervisorEvent::Shutdown => break,
            }
        }
    });
}

enum SpawnOutcome {
    Running(u64),
    Retry,
    Stop,
}

fn schedule_death(state: &State, _reason: &str) -> Option<tokio::time::Instant> {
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
        return None;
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
    Some(tokio::time::Instant::now() + delay)
}

async fn spawn_and_reopen(state: &Arc<State>, drain_lazy: bool) -> SpawnOutcome {
    match spawn_child_blocking(Arc::clone(state)).await {
        Ok(live) => {
            let session = install_live_child(state, live, drain_lazy);
            if session == 0 {
                return SpawnOutcome::Stop;
            }
            let reopens = state.prepare_state_reopens(session);
            if !reopens.is_empty() {
                let mut writer = state.writer.lock().unwrap_or_else(PoisonError::into_inner);
                writer.pending_reopens.extend(reopens);
                state.writer_cv.notify_one();
            }
            SpawnOutcome::Running(session)
        }
        Err(HandshakeError::Mismatch(mismatch)) => {
            state.set_status(Status::Incompatible);
            state.fail_all_in_flight("incompatible", &format!("{mismatch}"));
            SpawnOutcome::Stop
        }
        Err(err) => {
            if drain_lazy {
                state.set_status(Status::Down);
                state.fail_all_in_flight("disconnected", &format!("{err}"));
                SpawnOutcome::Stop
            } else {
                eprintln!("[{}] restart failed: {err}", state.spec.name);
                SpawnOutcome::Retry
            }
        }
    }
}

fn handle_exit_reads(state: &State) {
    let read_entries: Vec<(u64, u64)> = {
        let mut map = state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let ids: Vec<(u64, u64)> = map
            .iter()
            .filter_map(|(&id, entry)| match entry.kind {
                EntryKind::Call {
                    abandoned_on_exit: true,
                    ..
                } => Some((entry.session, id)),
                _ => None,
            })
            .collect();
        for &(_, id) in &ids {
            map.remove(&id);
        }
        ids
    };
    if !read_entries.is_empty() {
        let mut writer = state.writer.lock().unwrap_or_else(PoisonError::into_inner);
        for (session, id) in read_entries {
            state.release_slot();
            if session != 0 {
                writer.pending_cancels.push((session, id));
            }
        }
        state.writer_cv.notify_one();
    }
}

async fn spawn_child_blocking(state: Arc<State>) -> Result<LiveChild, HandshakeError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let name = format!("byard-proc-sp-{}", state.spec.name);
    let spawned = thread::Builder::new().name(name).spawn(move || {
        // Wait-free load: never holds a lock the logic thread takes.
        let expected = state.expected.load_full();
        let result = child::spawn_and_handshake(&child::SpawnConfig {
            controller_name: &state.spec.name,
            run: &state.spec.run,
            cwd: &state.spec.cwd,
            byard_version: &state.spec.byard_version,
            expected: expected.as_deref(),
            timeout: state.spec.handshake_timeout,
            shutdown_grace: state.spec.shutdown_grace,
            parse_descriptor: &state.spec.parse_descriptor,
        });
        if let Err(Ok(live)) = tx.send(result) {
            live.shutdown(state.spec.shutdown_grace);
        }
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
    pub fn start(mut spec: ProcessSpec) -> Result<Arc<Self>, HandshakeError> {
        let expected = spec.expected.take().map(Arc::new);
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
                    expected: expected.as_deref(),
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
                    Some(Arc::new(interface)),
                    Status::Running,
                )
            }
            StartMode::Lazy => (None, None, Status::Starting),
        };

        let state = Arc::new(State {
            spec,
            attached: AtomicBool::new(false),
            io_tx: OnceLock::new(),
            supervisor_tx: OnceLock::new(),
            next_wire_id: AtomicU64::new(1),
            next_session_id: AtomicU64::new(0),
            current_session: AtomicU64::new(0),
            interface: ArcSwapOption::from(initial_iface),
            expected: ArcSwapOption::from(expected),
            status: AtomicU8::new(initial_status as u8),
            shutting_down: AtomicBool::new(false),
            in_flight: Mutex::new(HashMap::new()),
            writer: Mutex::new(WriterState::default()),
            writer_cv: Condvar::new(),
            active_count: AtomicUsize::new(0),
            pending_child: Mutex::new(initial_child),
            active_child: Mutex::new(None),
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
        if let Some(exp) = &expected
            && let Some(iface) = self.state.active_interface()
            && let Some(mismatch) = child::compare_contract(exp, &iface)
        {
            return Err(mismatch);
        }
        self.state.expected.store(expected.map(Arc::new));
        Ok(())
    }

    /// Returns the current number of entries tracked in `in_flight`.
    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        self.state.in_flight_count()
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

    fn enqueue_pending_start(
        &self,
        wire_id: u64,
        entry: InFlightEntry,
        method: Arc<str>,
        args: Vec<HostValue>,
        initial_credit: Option<u32>,
        is_state: bool,
    ) -> Result<(), HostValue> {
        let mut map = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if self.shutting_down.load(Ordering::Acquire) {
            self.release_slot();
            return Err(crate::cap::error(
                "disconnected",
                &format!("process controller `{}` is stopped", self.spec.name),
            ));
        }
        let status = self.status();
        match status {
            Status::Starting => {
                map.insert(wire_id, entry);
                writer.lazy_queue.push_back(PendingStart {
                    wire_id,
                    session: 0,
                    method,
                    args,
                    initial_credit,
                    is_state,
                });
                drop(writer);
                drop(map);
                if let Some(sup) = self.supervisor_tx.get() {
                    let _ = sup.send(SupervisorEvent::StartLazy);
                }
                Ok(())
            }
            Status::Running => {
                let session = self.current_session.load(Ordering::Acquire);
                if session == 0 {
                    self.release_slot();
                    return Err(crate::cap::error(
                        "disconnected",
                        &format!("process controller `{}` is restarting", self.spec.name),
                    ));
                }
                if writer.pending_starts.len() >= self.spec.outbound_queue_capacity {
                    self.release_slot();
                    return Err(crate::cap::error(
                        "busy",
                        &format!("outbound queue for `{}` is full", self.spec.name),
                    ));
                }
                let mut entry = entry;
                entry.session = session;
                map.insert(wire_id, entry);
                writer.pending_starts.push_back(PendingStart {
                    wire_id,
                    session,
                    method,
                    args,
                    initial_credit,
                    is_state,
                });
                self.writer_cv.notify_one();
                Ok(())
            }
            Status::Incompatible => {
                self.release_slot();
                Err(crate::cap::error(
                    "incompatible",
                    &format!(
                        "process controller `{}` does not match the expected contract",
                        self.spec.name
                    ),
                ))
            }
            Status::Down | Status::Stopped | Status::Restarting => {
                self.release_slot();
                Err(crate::cap::error(
                    "disconnected",
                    &format!("process controller `{}` is not running", self.spec.name),
                ))
            }
        }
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
        let (sup_tx, sup_rx) = mpsc::unbounded_channel();
        let _ = self.state.io_tx.set(tx.share());
        let _ = self.state.supervisor_tx.set(sup_tx);

        let initial = self
            .state
            .pending_child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let initial_session = initial.map_or(0, |p| {
            install_child_pipes(&self.state, p.child, p.stdin, p.stdout, false)
        });

        spawn_writer_thread(Arc::clone(&self.state));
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
        if prev >= strict::MAX_IN_FLIGHT {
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
                        strict::MAX_IN_FLIGHT
                    ),
                ),
            );
            return Some(CallHandle::detached());
        }

        if let Err(err) = self.state.check_dispatch_status() {
            self.state.release_slot();
            State::send_call_error(ctx.tx, ctx.continuation_id, ctx.timed, err);
            return Some(CallHandle::detached());
        }

        let (_, is_complete, is_read, _, _) = self.state.method_info(method);
        let wire_id = self.state.next_wire_id.fetch_add(1, Ordering::Relaxed);
        let method_arc: Arc<str> = Arc::from(method);
        let hold_exit = (is_complete || !is_read).then(|| ctx.tx.hold_exit());
        let started_ns = ctx.timed.then(crate::telemetry::now_ns);
        let entry = InFlightEntry {
            session: 0,
            continuation_id: ctx.continuation_id,
            method: Arc::clone(&method_arc),
            kind: EntryKind::Call {
                timed: ctx.timed,
                started_ns,
                hold_exit,
                abandoned_on_exit: is_read && !is_complete,
            },
        };

        // Raw HostValue args move off the logic thread; writer encodes JSON (§9).
        if let Err(err) = self.state.enqueue_pending_start(
            wire_id,
            entry,
            method_arc,
            std::mem::take(args),
            None,
            false,
        ) {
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
        if prev >= strict::MAX_IN_FLIGHT {
            self.state.release_slot();
            State::send_stream_error(
                ctx.tx,
                ctx.continuation_id,
                crate::cap::error(
                    "busy",
                    &format!(
                        "`{}` already has {} calls in flight",
                        self.state.spec.name,
                        strict::MAX_IN_FLIGHT
                    ),
                ),
            );
            return Some(CallHandle::detached());
        }

        if let Err(err) = self.state.check_dispatch_status() {
            self.state.release_slot();
            State::send_stream_error(ctx.tx, ctx.continuation_id, err);
            return Some(CallHandle::detached());
        }

        let (_, _, _, is_latest, is_state) = self.state.method_info(method);
        let initial_credit = if is_latest || is_state {
            1
        } else {
            u32::try_from(STREAM_QUEUE).unwrap_or(64)
        };
        let wire_id = self.state.next_wire_id.fetch_add(1, Ordering::Relaxed);
        let method_arc: Arc<str> = Arc::from(method);
        let entry = InFlightEntry {
            session: 0,
            continuation_id: ctx.continuation_id,
            method: Arc::clone(&method_arc),
            kind: EntryKind::Stream {
                is_state,
                reopen_line: None,
                credit_pending: Arc::new(AtomicU32::new(0)),
                credit_dirty: Arc::new(AtomicBool::new(false)),
            },
        };

        if let Err(err) = self.state.enqueue_pending_start(
            wire_id,
            entry,
            method_arc,
            std::mem::take(args),
            Some(initial_credit),
            is_state,
        ) {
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
        assert_eq!(strict::MAX_DEPTH, 32);
        assert_eq!(strict::MAX_MESSAGE_BYTES, 16 * 1024 * 1024);
        assert_eq!(strict::MAX_IN_FLIGHT, 1024);
    }

    #[test]
    fn a_reopened_stream_rejects_old_replies_and_credit() {
        let pc = ProcessController::start(ProcessSpec::new(
            "test".to_owned(),
            vec!["unused".to_owned()],
            PathBuf::from("."),
            StartMode::Lazy,
            "0.2.0".to_owned(),
            None,
            Arc::new(|_| Err("unused".to_owned())),
        ))
        .unwrap();
        let state = &pc.state;
        let pending = Arc::new(AtomicU32::new(0));
        let dirty = Arc::new(AtomicBool::new(false));
        let old = CreditGuard {
            pending: Arc::clone(&pending),
            dirty: Arc::clone(&dirty),
            state: Arc::clone(state),
        };
        state.in_flight.lock().unwrap().insert(
            42,
            InFlightEntry {
                session: 7,
                continuation_id: 1,
                method: Arc::from("watch"),
                kind: EntryKind::Stream {
                    is_state: true,
                    reopen_line: Some(Arc::from(&b"start"[..])),
                    credit_pending: pending,
                    credit_dirty: dirty,
                },
            },
        );
        state.current_session.store(8, Ordering::Release);
        assert!(state.take_reply(7, 42).is_none());
        assert_eq!(state.prepare_state_reopens(8).len(), 1);
        assert_eq!(state.prepare_state_reopens(8), []);
        drop(old);
        assert_eq!(collect_pending_credits(state, 8), []);
        assert!(state.take_reply(7, 42).is_none());
        assert!(state.take_reply(8, 42).is_some());
    }

    #[test]
    fn cancel_and_credit_are_authoritative_state_never_dropped() {
        let spec = ProcessSpec::new(
            "test".to_owned(),
            vec!["true".to_owned()],
            PathBuf::from("."),
            StartMode::Lazy,
            "0.2.0".to_owned(),
            None,
            Arc::new(|_| Err("unused".to_owned())),
        );
        let pc = ProcessController::start(spec).unwrap();
        let entry = InFlightEntry {
            session: 7,
            continuation_id: 1,
            method: Arc::from("watch"),
            kind: EntryKind::Stream {
                is_state: false,
                reopen_line: None,
                credit_pending: Arc::new(AtomicU32::new(0)),
                credit_dirty: Arc::new(AtomicBool::new(false)),
            },
        };
        let credit_pending = match &entry.kind {
            EntryKind::Stream { credit_pending, .. } => Arc::clone(credit_pending),
            EntryKind::Call { .. } => unreachable!(),
        };
        let credit_dirty = match &entry.kind {
            EntryKind::Stream { credit_dirty, .. } => Arc::clone(credit_dirty),
            EntryKind::Call { .. } => unreachable!(),
        };
        pc.state
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(42, entry);
        pc.state.active_count.store(1, Ordering::Release);

        // Even with a full pending_starts queue, credit and cancel are retained.
        let guard = CreditGuard {
            pending: credit_pending,
            dirty: credit_dirty,
            state: Arc::clone(&pc.state),
        };
        drop(guard);
        let cancel = CancelToken {
            wire_id: 42,
            state: Arc::clone(&pc.state),
            armed: true,
        };
        drop(cancel);

        let writer = pc
            .state
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(writer.credits_dirty);
        assert_eq!(writer.pending_cancels, vec![(7, 42)]);
        assert_eq!(pc.in_flight_count(), 0);
    }

    #[test]
    fn method_info_and_encode_args_never_block_on_expected_contract() {
        let spec = ProcessSpec::new(
            "noblock".to_owned(),
            vec!["true".to_owned()],
            PathBuf::from("."),
            StartMode::Lazy,
            "0.2.0".to_owned(),
            None,
            Arc::new(|_| Err("unused".to_owned())),
        );
        let pc = ProcessController::start(spec).unwrap();
        let _held = pc.state.expected.load_full();
        assert_eq!(
            pc.state.method_info("missing"),
            (false, false, false, false, false)
        );
        assert!(
            pc.state
                .encode_args("missing", vec![HostValue::Int(1)])
                .is_ok()
        );
    }
}
