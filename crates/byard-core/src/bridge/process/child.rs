//! Child process spawning, stderr capture, handshake, and graceful shutdown
//! (RFC-0080 §14).

use std::collections::VecDeque;
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::bridge::contract::{self, Interface};

use super::protocol::{self, ReadLine};
use super::{DescriptorParser, ExpectedContract};

/// Maximum number of stderr lines retained for error reporting.
const STDERR_TAIL_LINES: usize = 32;

/// Maximum total byte length of stderr tail retained for error reporting.
const STDERR_TAIL_BYTES: usize = 4096;

#[derive(Default)]
struct TailInner {
    lines: VecDeque<String>,
    bytes: usize,
}

/// Bounded ring buffer capturing the end of a child process's stderr stream.
pub struct StderrTail {
    inner: Arc<Mutex<TailInner>>,
}

impl StderrTail {
    /// Creates an empty tail buffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::default(),
        }
    }

    /// Returns a handle sharing the same underlying buffer.
    #[must_use]
    pub fn share(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Appends one line, evicting oldest entries past the line or byte bound.
    fn push(&self, line: String) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.bytes = inner.bytes.saturating_add(line.len());
        inner.lines.push_back(line);
        while inner.lines.len() > STDERR_TAIL_LINES || inner.bytes > STDERR_TAIL_BYTES {
            if let Some(old) = inner.lines.pop_front() {
                inner.bytes = inner.bytes.saturating_sub(old.len());
            } else {
                break;
            }
        }
    }

    /// Formats the captured lines joined by `\n`.
    #[must_use]
    pub fn snapshot(&self) -> String {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = String::new();
        for (i, line) in inner.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
        out
    }
}

impl Default for StderrTail {
    fn default() -> Self {
        Self::new()
    }
}

/// Spawns a background thread draining `stderr` into `tail` and logging each
/// line to the app's stderr prefixed with `[{controller_name}]`.
fn spawn_stderr_drain(
    controller_name: &str,
    stderr: ChildStderr,
    tail: StderrTail,
) -> Option<mpsc::Receiver<()>> {
    let (done, drained) = mpsc::channel();
    let prefix = format!("[{controller_name}]");
    thread::Builder::new()
        .name(format!("byard-proc-err-{controller_name}"))
        .spawn(move || {
            let mut reader = BufReader::new(stderr);
            // Drain even binary output and lines with no terminator. A single
            // write to stderr must not make the reader allocate without bound.
            let mut bytes = Vec::new();
            loop {
                bytes.clear();
                match reader
                    .by_ref()
                    .take(STDERR_TAIL_BYTES as u64)
                    .read_until(b'\n', &mut bytes)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&bytes);
                        let line = text.trim_end_matches(['\r', '\n']);
                        eprintln!("{prefix} {line}");
                        tail.push(line.to_owned());
                    }
                }
            }
            let _ = done.send(());
        })
        .ok()?;
    Some(drained)
}

/// Why starting or handshaking with a process controller failed.
#[derive(Debug)]
pub enum HandshakeError {
    /// Failed to spawn the child process or configure pipes.
    Spawn(String),
    /// Timed out waiting for the peer's `hello` reply.
    Timeout {
        /// Description of the timeout.
        message: String,
        /// Captured tail of the child's stderr.
        stderr: String,
    },
    /// Peer violated the wire protocol, version, or descriptor rules.
    Protocol {
        /// Description of the protocol error.
        message: String,
        /// Captured tail of the child's stderr.
        stderr: String,
    },
    /// Peer's descriptor is incompatible with the contract the views need.
    Mismatch(contract::Mismatch),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(msg) => write!(f, "failed to start process controller: {msg}"),
            Self::Timeout { message, stderr } | Self::Protocol { message, stderr } => {
                if stderr.is_empty() {
                    f.write_str(message)
                } else {
                    write!(f, "{message}\nstderr:\n{stderr}")
                }
            }
            Self::Mismatch(mismatch) => write!(f, "{mismatch}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// A spawned child process that has completed the `hello` handshake.
pub struct LiveChild {
    /// The OS child process handle.
    pub child: Child,
    /// Writable stdin pipe (taken by the writer task).
    pub stdin: Option<ChildStdin>,
    /// Buffered stdout pipe returned by the handshake reader (taken by the reader task).
    pub stdout: Option<BufReader<ChildStdout>>,
    /// Captured tail of the child's stderr.
    pub stderr: StderrTail,
    /// Negotiated protocol version `[major, minor]`.
    pub negotiated_version: [u16; 2],
    /// Optional SDK version string reported by the peer.
    pub sdk: Option<String>,
    /// Parsed controller interface from the peer's `hello` descriptor.
    pub interface: Interface,
}

impl LiveChild {
    /// Sends `bye`, closes stdin, waits up to `grace`, and kills if still alive.
    pub fn shutdown(mut self, grace: Duration) {
        shutdown_process(&mut self.child, self.stdin.take(), grace);
    }
}

/// Sends `bye` (if `stdin` is still open), closes stdin, waits up to `grace`
/// for exit, and forcibly kills and reaps the child if it does not exit in time.
pub fn shutdown_process(child: &mut Child, mut stdin: Option<ChildStdin>, grace: Duration) {
    if let Some(mut pipe) = stdin.take()
        && let Ok(bye) = protocol::encode_bye()
    {
        let _ = pipe.write_all(&bye);
        let _ = pipe.flush();
    }
    let deadline = Instant::now() + grace;
    let mut step = Duration::from_millis(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline.saturating_duration_since(now);
                thread::sleep(step.min(remaining));
                step = (step * 2).min(Duration::from_millis(50));
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Compares `offer` against `expected` (§4), attaching view call sites to each
/// matching method difference.
#[must_use]
#[allow(
    clippy::useless_format,
    reason = "builds owned Mismatch strings from borrowed ExpectedContract"
)]
pub fn compare_contract(
    expected: &ExpectedContract,
    offer: &Interface,
) -> Option<contract::Mismatch> {
    let called: Vec<&str> = if expected.calls.is_empty() {
        expected
            .interface
            .methods
            .iter()
            .map(|m| m.name.as_ref())
            .collect()
    } else {
        expected.calls.iter().map(|(m, _)| m.as_str()).collect()
    };
    let mut diffs = contract::differences(&expected.interface, offer, called, &expected.file);
    if diffs.is_empty() {
        return None;
    }
    for diff in &mut diffs {
        if let Some(method_name) = &diff.method
            && let Some((_, sites)) = expected.calls.iter().find(|(m, _)| m == method_name)
        {
            diff.calls = sites.iter().map(|s| format!("{s}")).collect();
        }
    }
    Some(contract::Mismatch {
        controller: format!("{}", offer.name),
        file: format!("{}", expected.file),
        package: expected.package.as_deref().map(|p| format!("{p}")),
        differences: diffs,
    })
}

/// Parameters for [`spawn_and_handshake`].
pub struct SpawnConfig<'a> {
    /// Controller name as used in `inject`.
    pub controller_name: &'a str,
    /// Command and arguments (executed directly, without a shell).
    pub run: &'a [String],
    /// Working directory for the child process.
    pub cwd: &'a Path,
    /// Byard version string reported in `hello`.
    pub byard_version: &'a str,
    /// Expected contract to compare against, if present.
    pub expected: Option<&'a ExpectedContract>,
    /// Timeout waiting for the peer's `hello`.
    pub timeout: Duration,
    /// Grace period after `bye` before killing the child.
    pub shutdown_grace: Duration,
    /// Parser for the peer's `hello.descriptor` JSON object.
    pub parse_descriptor: &'a DescriptorParser,
}

fn finish_stderr(drain: &mut Option<mpsc::Receiver<()>>, tail: &StderrTail) -> String {
    // Descendants can retain the inherited pipe after the controller exits.
    // Allow final diagnostics to arrive without waiting indefinitely for EOF.
    if let Some(drained) = drain.take() {
        let _ = drained.recv_timeout(Duration::from_millis(100));
    }
    tail.snapshot()
}

/// Spawns `cfg.run` in `cfg.cwd` (without a shell) and completes the `hello`
/// handshake within `cfg.timeout`.
pub fn spawn_and_handshake(cfg: &SpawnConfig<'_>) -> Result<LiveChild, HandshakeError> {
    let Some((program, args)) = cfg.run.split_first() else {
        return Err(HandshakeError::Spawn("empty `run` command".to_owned()));
    };

    let mut child = Command::new(program)
        .args(args)
        .current_dir(cfg.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| HandshakeError::Spawn(format!("failed to execute `{program}`: {e}")))?;

    let stderr_tail = StderrTail::new();
    let mut stderr_drain = child
        .stderr
        .take()
        .and_then(|stderr| spawn_stderr_drain(cfg.controller_name, stderr, stderr_tail.share()));

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = finish_stderr(&mut stderr_drain, &stderr_tail);
        return Err(HandshakeError::Spawn("missing child stdin pipe".to_owned()));
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = finish_stderr(&mut stderr_drain, &stderr_tail);
        return Err(HandshakeError::Spawn(
            "missing child stdout pipe".to_owned(),
        ));
    };

    let digest = cfg.expected.map(|e| e.digest.as_str());
    let hello_line = match protocol::encode_hello(cfg.byard_version, cfg.controller_name, digest) {
        Ok(line) => line,
        Err(msg) => {
            shutdown_process(&mut child, Some(stdin), cfg.shutdown_grace);
            return Err(HandshakeError::Protocol {
                message: msg,
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
    };
    if let Err(e) = stdin.write_all(&hello_line).and_then(|()| stdin.flush()) {
        shutdown_process(&mut child, Some(stdin), cfg.shutdown_grace);
        return Err(HandshakeError::Protocol {
            message: format!("failed to write `hello` to child stdin: {e}"),
            stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
        });
    }

    let (tx, rx) = mpsc::channel();
    let reader_name = format!("byard-proc-hs-{}", cfg.controller_name);
    let spawned = thread::Builder::new().name(reader_name).spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        let outcome = protocol::read_line_limited(&mut reader, &mut buf, protocol::MAX_LINE_BYTES);
        let _ = tx.send((outcome, buf, reader));
    });
    if let Err(e) = spawned {
        shutdown_process(&mut child, Some(stdin), cfg.shutdown_grace);
        return Err(HandshakeError::Spawn(format!(
            "failed to spawn handshake reader thread: {e}"
        )));
    }

    let (read_outcome, buf, reader) = match rx.recv_timeout(cfg.timeout) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(HandshakeError::Timeout {
                message: format!(
                    "timed out after {} ms waiting for `hello` from `{}`",
                    cfg.timeout.as_millis(),
                    cfg.controller_name,
                ),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            shutdown_process(&mut child, Some(stdin), cfg.shutdown_grace);
            return Err(HandshakeError::Protocol {
                message: format!(
                    "handshake reader stopped unexpectedly for `{}`",
                    cfg.controller_name
                ),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
    };

    finish_handshake(
        cfg,
        child,
        stdin,
        reader,
        stderr_tail,
        stderr_drain,
        read_outcome,
        &buf,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_handshake(
    cfg: &SpawnConfig<'_>,
    mut child: Child,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
    stderr_tail: StderrTail,
    mut stderr_drain: Option<mpsc::Receiver<()>>,
    read_outcome: std::io::Result<ReadLine>,
    buf: &[u8],
) -> Result<LiveChild, HandshakeError> {
    let controller_name = cfg.controller_name;
    let grace = cfg.shutdown_grace;

    let line_kind = match read_outcome {
        Ok(kind) => kind,
        Err(e) => {
            shutdown_process(&mut child, Some(stdin), grace);
            return Err(HandshakeError::Protocol {
                message: format!("failed reading `hello` from `{controller_name}`: {e}"),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
    };

    match line_kind {
        ReadLine::Line => {}
        ReadLine::TooLong => {
            shutdown_process(&mut child, Some(stdin), grace);
            return Err(HandshakeError::Protocol {
                message: format!(
                    "`hello` line from `{controller_name}` exceeded {} bytes",
                    protocol::MAX_LINE_BYTES
                ),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
        ReadLine::Truncated => {
            shutdown_process(&mut child, Some(stdin), grace);
            return Err(HandshakeError::Protocol {
                message: format!("`hello` from `{controller_name}` was truncated before newline"),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
        ReadLine::Eof => {
            shutdown_process(&mut child, Some(stdin), grace);
            return Err(HandshakeError::Protocol {
                message: format!("`{controller_name}` exited before sending `hello`"),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
    }

    let peer_hello = match protocol::decode_hello(buf) {
        Ok(h) => h,
        Err(msg) => {
            shutdown_process(&mut child, Some(stdin), grace);
            return Err(HandshakeError::Protocol {
                message: format!("invalid `hello` from `{controller_name}`: {msg}"),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
    };

    let Some(negotiated_version) =
        protocol::negotiate_version(protocol::PROTOCOL_VERSION, peer_hello.protocol)
    else {
        shutdown_process(&mut child, Some(stdin), grace);
        return Err(HandshakeError::Protocol {
            message: format!(
                "incompatible protocol version: app speaks {:?}, `{controller_name}` speaks {:?}",
                protocol::PROTOCOL_VERSION,
                peer_hello.protocol
            ),
            stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
        });
    };

    let interface = match (cfg.parse_descriptor)(&peer_hello.descriptor_json) {
        Ok(iface) => iface,
        Err(msg) => {
            shutdown_process(&mut child, Some(stdin), grace);
            return Err(HandshakeError::Protocol {
                message: format!("invalid descriptor from `{controller_name}`: {msg}"),
                stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
            });
        }
    };

    if interface.name.as_ref() != controller_name {
        shutdown_process(&mut child, Some(stdin), grace);
        return Err(HandshakeError::Protocol {
            message: format!(
                "expected descriptor for `{controller_name}`, got `{}`",
                interface.name
            ),
            stderr: finish_stderr(&mut stderr_drain, &stderr_tail),
        });
    }

    if let Some(exp) = cfg.expected
        && let Some(mismatch) = compare_contract(exp, &interface)
    {
        shutdown_process(&mut child, Some(stdin), grace);
        return Err(HandshakeError::Mismatch(mismatch));
    }

    Ok(LiveChild {
        child,
        stdin: Some(stdin),
        stdout: Some(reader),
        stderr: stderr_tail,
        negotiated_version,
        sdk: peer_hello.sdk,
        interface,
    })
}

/// Spawns a process controller just long enough to read its `hello` descriptor,
/// then sends `bye` and closes it (RFC-0080 §3 / §14).
#[allow(
    clippy::needless_pass_by_value,
    reason = "public API takes DescriptorParser by value for caller ergonomics"
)]
pub fn describe_process(
    name: &str,
    run: &[String],
    cwd: &Path,
    timeout: Duration,
    parse_descriptor: DescriptorParser,
) -> Result<Interface, String> {
    let grace = Duration::from_secs(1);
    let live = spawn_and_handshake(&SpawnConfig {
        controller_name: name,
        run,
        cwd,
        byard_version: env!("CARGO_PKG_VERSION"),
        expected: None,
        timeout,
        shutdown_grace: grace,
        parse_descriptor: &parse_descriptor,
    })
    .map_err(|e| format!("{e}"))?;
    let LiveChild {
        mut child,
        stdin,
        interface,
        ..
    } = live;
    shutdown_process(&mut child, stdin, grace);
    Ok(interface)
}

#[cfg(test)]
mod drain_tests {
    use super::*;

    #[test]
    fn inherited_stderr_cannot_hold_the_handshake_open() {
        let (sender, receiver) = mpsc::channel();
        let tail = StderrTail::new();
        tail.push("startup failed".to_owned());
        let (result, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _ = result.send(finish_stderr(&mut Some(receiver), &tail));
        });
        let captured = wait.recv_timeout(Duration::from_secs(2));
        drop(sender);
        worker.join().unwrap();
        assert!(captured.unwrap().contains("startup failed"));
    }
}
