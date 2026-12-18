//! Lightweight binary IPC protocol between `byardd` and client apps (RFC-0076
//! Phase 2).
//!
//! Uses length-prefixed binary frames (`u32` LE length <= 64 KiB) over a
//! private Unix domain socket (`0o700` dir, `0o600` socket) with peer UID
//! verification (`SO_PEERCRED` / `getpeereid`).

#[cfg(unix)]
use std::io;

/// Wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum single IPC frame size (64 KiB).
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Which shared atlas updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AtlasKind {
    /// Standard-range glyph atlas (`BYGA`).
    Glyph = 1,
    /// MSDF icon atlas (`BYIA`).
    Icon = 2,
}

impl AtlasKind {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Glyph),
            2 => Some(Self::Icon),
            _ => None,
        }
    }
}

/// System-wide broadcast event sent from `byardd` to subscribed apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    /// The shared M3 theme snapshot updated.
    ThemeChanged {
        /// New snapshot generation.
        generation: u64,
        /// Whether dark mode is active.
        dark_mode: bool,
        /// Active ARGB32 accent color.
        accent_argb: u32,
    },
    /// System power-saving mode changed (apps can throttle background FPS).
    PowerModeChanged {
        /// `true` when low-power / battery-saver mode is active.
        low_power: bool,
    },
    /// Display scale factor changed (milli-units, e.g. `2000` = 2.0x).
    ScaleFactorChanged {
        /// Scale factor multiplied by 1000.
        scale_milli: u32,
    },
    /// A shared atlas file was atomically replaced on disk.
    AtlasUpdated {
        /// Which atlas updated.
        kind: AtlasKind,
        /// New atlas generation.
        generation: u64,
    },
}

/// Handshake metadata returned by `byardd` on connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeInfo {
    /// Daemon process ID.
    pub daemon_pid: u32,
    /// Current theme snapshot generation.
    pub generation: u64,
    /// Path to the shared `BYTH` theme snapshot.
    pub theme_path: String,
    /// Path to the shared `BYGA` glyph atlas.
    pub glyph_atlas_path: String,
    /// Path to the shared `BYIA` icon atlas.
    pub icon_atlas_path: String,
}

/// Messages sent from client to `byardd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
    /// Initial handshake.
    Hello {
        /// Client protocol version.
        protocol_version: u32,
        /// Client process ID.
        pid: u32,
    },
    /// Subscribe to [`SystemEvent`] broadcasts.
    Subscribe,
    /// Liveness ping.
    Ping,
    /// Request current shared segment paths (`Welcome`).
    QueryPaths,
}

/// Messages sent from `byardd` to client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerMessage {
    /// Handshake / path response.
    Welcome(WelcomeInfo),
    /// Broadcast system event.
    Event(SystemEvent),
    /// Response to [`ClientMessage::Ping`].
    Pong,
}

impl ClientMessage {
    /// Encodes the message into a length-prefixed frame.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        match self {
            Self::Hello {
                protocol_version,
                pid,
            } => {
                body.push(1);
                body.extend_from_slice(&protocol_version.to_le_bytes());
                body.extend_from_slice(&pid.to_le_bytes());
            }
            Self::Subscribe => body.push(2),
            Self::Ping => body.push(3),
            Self::QueryPaths => body.push(4),
        }
        frame_bytes(&body)
    }

    /// Decodes a message from frame body bytes (excluding the 4-byte length prefix).
    #[must_use]
    pub fn decode_body(body: &[u8]) -> Option<Self> {
        let (&tag, rest) = body.split_first()?;
        match tag {
            1 if rest.len() == 8 => {
                let protocol_version = u32::from_le_bytes(rest[0..4].try_into().ok()?);
                let pid = u32::from_le_bytes(rest[4..8].try_into().ok()?);
                Some(Self::Hello {
                    protocol_version,
                    pid,
                })
            }
            2 if rest.is_empty() => Some(Self::Subscribe),
            3 if rest.is_empty() => Some(Self::Ping),
            4 if rest.is_empty() => Some(Self::QueryPaths),
            _ => None,
        }
    }
}

impl ServerMessage {
    /// Encodes the message into a length-prefixed frame.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        match self {
            Self::Welcome(w) => {
                body.push(1);
                body.extend_from_slice(&w.daemon_pid.to_le_bytes());
                body.extend_from_slice(&w.generation.to_le_bytes());
                push_str(&mut body, &w.theme_path);
                push_str(&mut body, &w.glyph_atlas_path);
                push_str(&mut body, &w.icon_atlas_path);
            }
            Self::Event(ev) => {
                body.push(2);
                match ev {
                    SystemEvent::ThemeChanged {
                        generation,
                        dark_mode,
                        accent_argb,
                    } => {
                        body.push(1);
                        body.extend_from_slice(&generation.to_le_bytes());
                        body.push(u8::from(*dark_mode));
                        body.extend_from_slice(&accent_argb.to_le_bytes());
                    }
                    SystemEvent::PowerModeChanged { low_power } => {
                        body.push(2);
                        body.push(u8::from(*low_power));
                    }
                    SystemEvent::ScaleFactorChanged { scale_milli } => {
                        body.push(3);
                        body.extend_from_slice(&scale_milli.to_le_bytes());
                    }
                    SystemEvent::AtlasUpdated { kind, generation } => {
                        body.push(4);
                        body.push(*kind as u8);
                        body.extend_from_slice(&generation.to_le_bytes());
                    }
                }
            }
            Self::Pong => body.push(3),
        }
        frame_bytes(&body)
    }

    /// Decodes a message from frame body bytes (excluding the 4-byte length prefix).
    #[must_use]
    pub fn decode_body(body: &[u8]) -> Option<Self> {
        let (&tag, rest) = body.split_first()?;
        match tag {
            1 => {
                if rest.len() < 12 {
                    return None;
                }
                let daemon_pid = u32::from_le_bytes(rest[0..4].try_into().ok()?);
                let generation = u64::from_le_bytes(rest[4..12].try_into().ok()?);
                let mut pos = 12;
                let theme_path = read_str(rest, &mut pos)?;
                let glyph_atlas_path = read_str(rest, &mut pos)?;
                let icon_atlas_path = read_str(rest, &mut pos)?;
                if pos != rest.len() {
                    return None;
                }
                Some(Self::Welcome(WelcomeInfo {
                    daemon_pid,
                    generation,
                    theme_path,
                    glyph_atlas_path,
                    icon_atlas_path,
                }))
            }
            2 => {
                let (&ev_tag, ev_rest) = rest.split_first()?;
                let ev = match ev_tag {
                    1 if ev_rest.len() == 13 => SystemEvent::ThemeChanged {
                        generation: u64::from_le_bytes(ev_rest[0..8].try_into().ok()?),
                        dark_mode: ev_rest[8] != 0,
                        accent_argb: u32::from_le_bytes(ev_rest[9..13].try_into().ok()?),
                    },
                    2 if ev_rest.len() == 1 => SystemEvent::PowerModeChanged {
                        low_power: ev_rest[0] != 0,
                    },
                    3 if ev_rest.len() == 4 => SystemEvent::ScaleFactorChanged {
                        scale_milli: u32::from_le_bytes(ev_rest[0..4].try_into().ok()?),
                    },
                    4 if ev_rest.len() == 9 => SystemEvent::AtlasUpdated {
                        kind: AtlasKind::from_u8(ev_rest[0])?,
                        generation: u64::from_le_bytes(ev_rest[1..9].try_into().ok()?),
                    },
                    _ => return None,
                };
                Some(Self::Event(ev))
            }
            3 if rest.is_empty() => Some(Self::Pong),
            _ => None,
        }
    }
}

fn frame_bytes(body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bytes[..len as usize]);
}

fn read_str(buf: &[u8], pos: &mut usize) -> Option<String> {
    let len_bytes = buf.get(*pos..pos.checked_add(4)?)?;
    *pos += 4;
    let len = u32::from_le_bytes(len_bytes.try_into().ok()?) as usize;
    let str_bytes = buf.get(*pos..pos.checked_add(len)?)?;
    *pos += len;
    std::str::from_utf8(str_bytes).ok().map(ToOwned::to_owned)
}

#[cfg(unix)]
fn read_frame(reader: &mut impl io::Read) -> io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid IPC frame length",
        ));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    Ok(body)
}

#[cfg(unix)]
mod unix_impl {
    use std::collections::HashMap;
    use std::io::{self, Read as _, Write as _};
    use std::net::Shutdown;
    use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use super::{
        ClientMessage, MAX_FRAME_BYTES, ServerMessage, SystemEvent, WelcomeInfo, read_frame,
    };
    use crate::{paths, peer_cred};

    struct ClientWriter {
        stream: Mutex<UnixStream>,
        control: UnixStream,
    }
    type Writer = Arc<ClientWriter>;
    type Clients = Arc<Mutex<HashMap<u64, UnixStream>>>;

    /// Lightweight local `byardd` IPC server over a private Unix socket.
    pub struct DaemonServer {
        socket_path: PathBuf,
        socket_identity: (u64, u64),
        running: Arc<AtomicBool>,
        subscribers: Arc<Mutex<Vec<Writer>>>,
        welcome: Arc<Mutex<WelcomeInfo>>,
        accept_thread: Option<JoinHandle<()>>,
        wake: UnixStream,
    }

    impl DaemonServer {
        /// Binds a private socket and serves same-user clients in the background.
        #[allow(clippy::too_many_lines)] // Keep the listener and its shutdown path together.
        pub fn bind(socket_path: PathBuf, welcome: WelcomeInfo) -> io::Result<Self> {
            if let Some(parent) = socket_path.parent() {
                paths::ensure_private_dir(parent)?;
            }
            // Only remove a socket that is demonstrably stale. Never replace a
            // live listener or an unrelated file.
            match std::fs::symlink_metadata(&socket_path) {
                Ok(meta) => {
                    if !meta.file_type().is_socket() {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "socket path is occupied",
                        ));
                    }
                    match UnixStream::connect(&socket_path) {
                        Ok(_) => {
                            return Err(io::Error::new(
                                io::ErrorKind::AddrInUse,
                                "daemon already running",
                            ));
                        }
                        Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => {
                            let current = std::fs::symlink_metadata(&socket_path)?;
                            if (meta.dev(), meta.ino()) != (current.dev(), current.ino()) {
                                return Err(io::Error::new(
                                    io::ErrorKind::AddrInUse,
                                    "socket changed",
                                ));
                            }
                            std::fs::remove_file(&socket_path)?;
                        }
                        Err(err) => return Err(err),
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
            let listener = UnixListener::bind(&socket_path)?;
            let meta = std::fs::symlink_metadata(&socket_path)?;
            let socket_identity = (meta.dev(), meta.ino());
            if let Err(err) =
                std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))
            {
                let _ = std::fs::remove_file(&socket_path);
                return Err(err);
            }

            let (wake, wake_reader) = UnixStream::pair()?;
            let running = Arc::new(AtomicBool::new(true));
            let subscribers: Arc<Mutex<Vec<Writer>>> = Arc::new(Mutex::new(Vec::new()));
            let welcome = Arc::new(Mutex::new(welcome));
            let t_running = Arc::clone(&running);
            let t_subs = Arc::clone(&subscribers);
            let t_welcome = Arc::clone(&welcome);
            let handle = std::thread::Builder::new()
                .name("byardd-ipc".into())
                .spawn(move || {
                    let clients: Clients = Arc::new(Mutex::new(HashMap::new()));
                    let mut workers: Vec<JoinHandle<()>> = Vec::new();
                    let mut id = 0_u64;
                    // Blocking accept sleeps in the kernel until a connection or shutdown.
                    while wait_for_connection(&listener, &wake_reader) {
                        let Ok((stream, _)) = listener.accept() else {
                            break;
                        };
                        if !t_running.load(Ordering::Acquire) {
                            break;
                        }
                        if peer_cred::verify_peer_uid(&stream).is_err() {
                            continue;
                        }
                        let Ok(control) = stream.try_clone() else {
                            continue;
                        };
                        let Ok(mut registry) = clients.lock() else {
                            break;
                        };
                        id = id.wrapping_add(1);
                        let client_id = id;
                        registry.insert(client_id, control);
                        drop(registry);
                        let subs = Arc::clone(&t_subs);
                        let wel = Arc::clone(&t_welcome);
                        let registry = Arc::clone(&clients);
                        match std::thread::Builder::new()
                            .name("byardd-client".into())
                            .spawn(move || {
                                handle_client(stream, &subs, &wel);
                                if let Ok(mut clients) = registry.lock() {
                                    clients.remove(&client_id);
                                }
                            }) {
                            Ok(worker) => workers.push(worker),
                            Err(_) => {
                                if let Ok(mut registry) = clients.lock() {
                                    registry.remove(&client_id);
                                }
                            }
                        }
                        let mut i = 0;
                        while i < workers.len() {
                            if workers[i].is_finished() {
                                let _ = workers.swap_remove(i).join();
                            } else {
                                i += 1;
                            }
                        }
                    }
                    if let Ok(registry) = clients.lock() {
                        for stream in registry.values() {
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                    }
                    for worker in workers {
                        let _ = worker.join();
                    }
                });
            let handle = match handle {
                Ok(handle) => handle,
                Err(err) => {
                    let _ = std::fs::remove_file(&socket_path);
                    return Err(err);
                }
            };
            Ok(Self {
                socket_path,
                socket_identity,
                running,
                subscribers,
                welcome,
                accept_thread: Some(handle),
                wake,
            })
        }

        /// Returns the bound socket path.
        #[must_use]
        pub fn socket_path(&self) -> &Path {
            &self.socket_path
        }

        /// Publishes a new welcome record and broadcasts its corresponding event.
        /// Call after atomically writing the referenced resource files.
        pub fn publish(&self, welcome: WelcomeInfo, event: SystemEvent) {
            if let Ok(mut current) = self.welcome.lock() {
                *current = welcome;
            }
            self.broadcast(event);
        }

        /// Broadcasts an event without waiting for slow subscribers.
        pub fn broadcast(&self, event: SystemEvent) {
            if let SystemEvent::ThemeChanged { generation, .. } = event
                && let Ok(mut w) = self.welcome.lock()
            {
                w.generation = generation;
            }
            let frame = ServerMessage::Event(event).encode();
            if let Ok(mut subs) = self.subscribers.lock() {
                subs.retain(|writer| {
                    // A partial frame cannot be retried independently. Disconnect
                    // immediately on backpressure or concurrent writes.
                    let Ok(stream) = writer.stream.try_lock() else {
                        let _ = writer.control.shutdown(Shutdown::Both);
                        return false;
                    };
                    if send_now(&stream, &frame) {
                        true
                    } else {
                        let _ = stream.shutdown(Shutdown::Both);
                        false
                    }
                });
            }
        }

        /// Stops the accept loop and all connected clients.
        pub fn shutdown(mut self) {
            self.stop_inner();
        }

        fn stop_inner(&mut self) {
            if self.accept_thread.is_none() {
                return;
            }
            self.running.store(false, Ordering::Release);
            // Wake the blocking accept. The listener checks running before serving.
            let _ = self.wake.shutdown(Shutdown::Both);
            if let Some(handle) = self.accept_thread.take() {
                let _ = handle.join();
            }
            if let Ok(mut subs) = self.subscribers.lock() {
                subs.clear();
            }
            if let Ok(meta) = std::fs::symlink_metadata(&self.socket_path)
                && (meta.dev(), meta.ino()) == self.socket_identity
            {
                let _ = std::fs::remove_file(&self.socket_path);
            }
        }
    }

    impl Drop for DaemonServer {
        fn drop(&mut self) {
            self.stop_inner();
        }
    }

    #[allow(unsafe_code)]
    fn wait_for_connection(listener: &UnixListener, wake: &UnixStream) -> bool {
        use std::os::unix::io::AsRawFd as _;
        let mut fds = [
            libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: fds points to two initialized pollfd values for the call.
            let result = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            if result < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return result > 0 && fds[1].revents == 0 && fds[0].revents & libc::POLLIN != 0;
        }
    }

    #[allow(unsafe_code)]
    fn send_now(stream: &UnixStream, frame: &[u8]) -> bool {
        use std::os::unix::io::AsRawFd as _;
        // SAFETY: the descriptor and frame remain valid for this call. The
        // nonblocking send prevents a stalled peer from blocking publishers.
        let n = unsafe {
            libc::send(
                stream.as_raw_fd(),
                frame.as_ptr().cast(),
                frame.len(),
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        };
        usize::try_from(n).ok() == Some(frame.len())
    }

    fn write_message(writer: &Writer, message: &ServerMessage) -> bool {
        writer
            .stream
            .lock()
            .is_ok_and(|mut stream| stream.write_all(&message.encode()).is_ok())
    }

    fn handle_client(
        mut stream: UnixStream,
        subscribers: &Arc<Mutex<Vec<Writer>>>,
        welcome: &Arc<Mutex<WelcomeInfo>>,
    ) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let Ok(body) = read_frame(&mut stream) else {
            return;
        };
        let Some(ClientMessage::Hello {
            protocol_version, ..
        }) = ClientMessage::decode_body(&body)
        else {
            return;
        };
        if protocol_version != super::PROTOCOL_VERSION {
            return;
        }
        let Ok(output) = stream.try_clone() else {
            return;
        };
        let Ok(control) = stream.try_clone() else {
            return;
        };
        let writer = Arc::new(ClientWriter {
            stream: Mutex::new(output),
            control,
        });
        let Ok(info) = welcome.lock().map(|w| w.clone()) else {
            return;
        };
        if !write_message(&writer, &ServerMessage::Welcome(info)) {
            return;
        }
        let _ = stream.set_read_timeout(None);
        while let Ok(body) = read_frame(&mut stream) {
            match ClientMessage::decode_body(&body) {
                Some(ClientMessage::QueryPaths) => {
                    let Ok(info) = welcome.lock().map(|w| w.clone()) else {
                        break;
                    };
                    if !write_message(&writer, &ServerMessage::Welcome(info)) {
                        break;
                    }
                }
                Some(ClientMessage::Ping) => {
                    if !write_message(&writer, &ServerMessage::Pong) {
                        break;
                    }
                }
                Some(ClientMessage::Subscribe) => {
                    let Ok(mut subs) = subscribers.lock() else {
                        break;
                    };
                    if !write_message(&writer, &ServerMessage::Pong) {
                        break;
                    }
                    if !subs.iter().any(|w| Arc::ptr_eq(w, &writer)) {
                        subs.push(Arc::clone(&writer));
                    }
                }
                _ => break,
            }
        }
        if let Ok(mut subs) = subscribers.lock() {
            subs.retain(|w| !Arc::ptr_eq(w, &writer));
        }
        let _ = stream.shutdown(Shutdown::Both);
    }

    #[test]
    fn partial_events_survive_polling() {
        let (stream, mut writer) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut client = DaemonClient {
            stream,
            connected: true,
            subscribed: true,
            pending: Vec::new(),
            welcome: WelcomeInfo {
                daemon_pid: 1,
                generation: 1,
                theme_path: String::new(),
                glyph_atlas_path: String::new(),
                icon_atlas_path: String::new(),
            },
        };
        let event = SystemEvent::ThemeChanged {
            generation: 2,
            dark_mode: false,
            accent_argb: 0,
        };
        let frame = ServerMessage::Event(event).encode();
        for byte in &frame[..frame.len() - 1] {
            writer.write_all(&[*byte]).unwrap();
            assert!(client.poll_event().is_none());
            assert!(client.is_connected());
        }
        writer.write_all(&frame[frame.len() - 1..]).unwrap();
        assert_eq!(client.poll_event(), Some(event));
    }

    /// Crash-tolerant client connection to `byardd`.
    pub struct DaemonClient {
        stream: UnixStream,
        welcome: WelcomeInfo,
        connected: bool,
        subscribed: bool,
        pending: Vec<u8>,
    }

    impl DaemonClient {
        /// Attempts to connect at the default user socket path.
        #[must_use]
        pub fn try_connect_default() -> Option<Self> {
            Self::try_connect(&paths::daemon_socket_path().ok()?)
        }

        /// Connects and completes the versioned handshake.
        #[must_use]
        pub fn try_connect(socket_path: &Path) -> Option<Self> {
            let mut stream = UnixStream::connect(socket_path).ok()?;
            peer_cred::verify_peer_uid(&stream).ok()?;
            stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .ok()?;
            stream
                .write_all(
                    &ClientMessage::Hello {
                        protocol_version: super::PROTOCOL_VERSION,
                        pid: std::process::id(),
                    }
                    .encode(),
                )
                .ok()?;
            let body = read_frame(&mut stream).ok()?;
            let ServerMessage::Welcome(welcome) = ServerMessage::decode_body(&body)? else {
                return None;
            };
            stream.set_read_timeout(None).ok()?;
            Some(Self {
                stream,
                welcome,
                connected: true,
                subscribed: false,
                pending: Vec::new(),
            })
        }

        /// Returns the handshake metadata.
        #[must_use]
        pub fn welcome(&self) -> &WelcomeInfo {
            &self.welcome
        }

        /// Returns whether the connection has observed a failure.
        #[must_use]
        pub fn is_connected(&self) -> bool {
            self.connected
        }

        /// Subscribes to live events and enables nonblocking polling.
        pub fn subscribe(&mut self) -> io::Result<()> {
            if self.subscribed {
                return Ok(());
            }
            self.stream.write_all(&ClientMessage::Subscribe.encode())?;
            self.stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let ack = read_frame(&mut self.stream);
            self.stream.set_read_timeout(None)?;
            if !matches!(
                ack.and_then(|body| ServerMessage::decode_body(&body).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid subscription acknowledgement",
                    )
                })),
                Ok(ServerMessage::Pong)
            ) {
                self.connected = false;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "subscription failed",
                ));
            }
            self.stream.set_nonblocking(true)?;
            self.subscribed = true;
            Ok(())
        }

        /// Polls for an event, retaining incomplete frames across calls.
        pub fn poll_event(&mut self) -> Option<SystemEvent> {
            if !self.connected {
                return None;
            }
            loop {
                if self.pending.len() >= 4 {
                    let len = u32::from_le_bytes(self.pending[..4].try_into().ok()?) as usize;
                    if len == 0 || len > MAX_FRAME_BYTES {
                        self.connected = false;
                        return None;
                    }
                    if self.pending.len() >= 4 + len {
                        let message = ServerMessage::decode_body(&self.pending[4..4 + len]);
                        self.pending.drain(..4 + len);
                        match message {
                            Some(ServerMessage::Event(event)) => return Some(event),
                            Some(_) => continue,
                            None => {
                                self.connected = false;
                                return None;
                            }
                        }
                    }
                }
                let mut buf = [0_u8; 4096];
                match self.stream.read(&mut buf) {
                    Ok(0) => {
                        self.connected = false;
                        return None;
                    }
                    Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => return None,
                    Err(_) => {
                        self.connected = false;
                        return None;
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
pub use unix_impl::{DaemonClient, DaemonServer};

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::theme_snapshot::{MappedThemeSnapshot, ThemeSnapshotBuilder};

    #[test]
    fn daemon_broadcast_and_crash_tolerance() {
        let dir = std::env::temp_dir().join(format!("byard-ipc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::paths::ensure_private_dir(&dir).expect("create private dir");

        let theme_path = dir.join("theme.byth");
        let mut builder = ThemeSnapshotBuilder::new(1, false, 0xFF67_50A4);
        builder.push_light_color("primary", [0.4, 0.31, 0.64, 1.0]);
        builder.write_to(&theme_path).expect("write theme snapshot");

        let sock_path = dir.join("byardd.sock");
        let welcome = WelcomeInfo {
            daemon_pid: std::process::id(),
            generation: 1,
            theme_path: theme_path.to_string_lossy().into_owned(),
            glyph_atlas_path: dir.join("glyphs.byga").to_string_lossy().into_owned(),
            icon_atlas_path: dir.join("icons.byia").to_string_lossy().into_owned(),
        };

        let server = DaemonServer::bind(sock_path.clone(), welcome.clone()).expect("bind server");
        assert!(
            matches!(DaemonServer::bind(sock_path.clone(), welcome), Err(e) if e.kind() == std::io::ErrorKind::AddrInUse)
        );
        let mut client = DaemonClient::try_connect(&sock_path).expect("connect client");
        assert!(client.is_connected());
        assert_eq!(client.welcome().generation, 1);

        let mapped_theme =
            MappedThemeSnapshot::open(Path::new(&client.welcome().theme_path)).expect("map theme");

        client.subscribe().expect("subscribe");

        let expected = SystemEvent::ThemeChanged {
            generation: 2,
            dark_mode: true,
            accent_argb: 0xFFD0_BCFF,
        };
        server.broadcast(expected);

        let mut received = None;
        for _ in 0..50 {
            if let Some(ev) = client.poll_event() {
                received = Some(ev);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(received, Some(expected));

        // Simulate daemon crash / shutdown: client degrades gracefully and
        // already-mapped theme memory remains valid.
        server.shutdown();
        for _ in 0..50 {
            let _ = client.poll_event();
            if !client.is_connected() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!client.is_connected());
        assert_eq!(
            mapped_theme.color(false, "primary"),
            Some([0.4, 0.31, 0.64, 1.0])
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
