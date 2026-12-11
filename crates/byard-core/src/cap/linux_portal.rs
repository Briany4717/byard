//! Minimal async client for `org.freedesktop.portal.Notification` over D-Bus
//! (RFC-0073 §5).
//!
//! Talks directly to `$DBUS_SESSION_BUS_ADDRESS` over `tokio::net::UnixStream`
//! instead of pulling in `zbus` or spawning a child helper: no background
//! process, no polling (the reader suspends on the socket), and only a few
//! kilobytes in a stripped Linux binary.

#![cfg(any(
    all(unix, not(target_os = "macos"), feature = "notifications"),
    all(test, unix, feature = "notifications")
))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::net::UnixStream;
use tokio::sync::{Mutex as AsyncMutex, oneshot};

use super::system::{Notification, SystemError};

/// Callback invoked when the user clicks a posted notification.
pub type ClickCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Lazy, event-driven connection to the session D-Bus for XDG notifications.
pub(crate) struct PortalClient {
    app_id: String,
    on_click: ClickCallback,
    state: AsyncMutex<Option<Arc<Connection>>>,
    next_id: AtomicU32,
}

struct Connection {
    writer: AsyncMutex<tokio::net::unix::OwnedWriteHalf>,
    pending: Mutex<HashMap<u32, oneshot::Sender<Result<Message, DbusError>>>>,
    next_serial: AtomicU32,
    sent_ids: Mutex<HashMap<String, String>>,
}

struct DbusError {
    name: String,
    message: String,
}

impl PortalClient {
    pub(crate) fn new(app_id: String, on_click: ClickCallback) -> Self {
        Self {
            app_id,
            on_click,
            state: AsyncMutex::new(None),
            next_id: AtomicU32::new(1),
        }
    }

    /// Posts `notification` through `org.freedesktop.portal.Notification`,
    /// checking `PermissionStore` first on every call.
    #[cfg(all(unix, not(target_os = "macos"), feature = "notifications"))]
    pub(crate) async fn notify(&self, notification: Notification) -> Result<(), SystemError> {
        let addr = session_bus_address().ok_or_else(|| {
            SystemError::unsupported("no D-Bus session bus (DBUS_SESSION_BUS_ADDRESS is unset)")
        })?;
        self.notify_at(&addr, notification).await
    }

    async fn notify_at(&self, addr: &str, notification: Notification) -> Result<(), SystemError> {
        let conn = self.ensure_connected(addr).await?;
        self.check_permission(&conn).await?;

        let app_click_id = notification.id.clone().unwrap_or_default();
        let os_id = if app_click_id.is_empty() {
            let n = self.next_id.fetch_add(1, Ordering::Relaxed);
            format!("byard-notification-{n}")
        } else {
            app_click_id.clone()
        };

        {
            let mut sent = conn.sent_ids.lock().unwrap_or_else(PoisonError::into_inner);
            if sent.len() >= 256 {
                sent.clear();
            }
            sent.insert(os_id.clone(), app_click_id.clone());
        }

        let mut body = Writer::new();
        body.write_str(&os_id);
        let mut entries = vec![
            ("title", notification.title.as_str()),
            ("default-action", "default"),
            ("default-action-target", app_click_id.as_str()),
        ];
        if let Some(text) = notification.body.as_deref().filter(|b| !b.is_empty()) {
            entries.push(("body", text));
        }
        body.write_dict_str_variant_str(&entries);

        match conn
            .call(
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Notification",
                "AddNotification",
                "sa{sv}",
                body.into_bytes(),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_denied_error(&err.name) => Err(SystemError::denied(err.message)),
            Err(err) => Err(SystemError::failed(format!(
                "notification portal failed ({}): {}",
                err.name, err.message
            ))),
        }
    }

    async fn ensure_connected(&self, addr: &str) -> Result<Arc<Connection>, SystemError> {
        let mut guard = self.state.lock().await;
        if let Some(conn) = guard.as_ref() {
            return Ok(Arc::clone(conn));
        }
        let stream = connect_bus(addr).await.map_err(SystemError::failed)?;
        let uid = current_uid();
        authenticate(&stream, uid)
            .await
            .map_err(SystemError::failed)?;
        let (read_half, write_half) = stream.into_split();
        let conn = Arc::new(Connection {
            writer: AsyncMutex::new(write_half),
            pending: Mutex::new(HashMap::new()),
            next_serial: AtomicU32::new(1),
            sent_ids: Mutex::new(HashMap::new()),
        });

        let reader_conn = Arc::clone(&conn);
        let on_click = Arc::clone(&self.on_click);
        tokio::spawn(async move {
            reader_loop(read_half, reader_conn, on_click).await;
        });

        conn.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            "",
            Vec::new(),
        )
        .await
        .map_err(|e| SystemError::failed(format!("D-Bus Hello failed: {}", e.message)))?;

        let mut match_body = Writer::new();
        match_body.write_str(
            "type='signal',sender='org.freedesktop.portal.Desktop',\
             interface='org.freedesktop.portal.Notification',member='ActionInvoked',\
             path='/org/freedesktop/portal/desktop'",
        );
        let _ = conn
            .call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "AddMatch",
                "s",
                match_body.into_bytes(),
            )
            .await;

        *guard = Some(Arc::clone(&conn));
        Ok(conn)
    }

    async fn check_permission(&self, conn: &Connection) -> Result<(), SystemError> {
        let mut body = Writer::new();
        body.write_str("notifications");
        body.write_str("notification");
        let reply = conn
            .call(
                "org.freedesktop.impl.portal.PermissionStore",
                "/org/freedesktop/impl/portal/PermissionStore",
                "org.freedesktop.impl.portal.PermissionStore",
                "Lookup",
                "ss",
                body.into_bytes(),
            )
            .await;
        let Ok(msg) = reply else {
            // PermissionStore may be absent or have no entry yet; let the
            // portal itself decide on `AddNotification`.
            return Ok(());
        };
        if let Some(perms) = parse_permission_table(&msg) {
            if is_permission_denied(&perms, &self.app_id) {
                return Err(SystemError::denied("notification permission was denied"));
            }
        }
        Ok(())
    }
}

impl Connection {
    async fn call(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        signature: &str,
        body: Vec<u8>,
    ) -> Result<Message, DbusError> {
        let serial = self.next_serial.fetch_add(1, Ordering::Relaxed);
        let packet = encode_method_call(
            serial,
            destination,
            path,
            interface,
            member,
            signature,
            &body,
        );
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            pending.insert(serial, tx);
        }
        {
            let mut writer = self.writer.lock().await;
            if let Err(err) = write_all(&mut writer, &packet).await {
                let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                pending.remove(&serial);
                return Err(DbusError {
                    name: "org.freedesktop.DBus.Error.IOError".to_string(),
                    message: err,
                });
            }
        }
        rx.await.unwrap_or_else(|_| {
            Err(DbusError {
                name: "org.freedesktop.DBus.Error.Disconnected".to_string(),
                message: "D-Bus connection closed".to_string(),
            })
        })
    }
}

async fn reader_loop(
    mut reader: tokio::net::unix::OwnedReadHalf,
    conn: Arc<Connection>,
    on_click: ClickCallback,
) {
    while let Ok(msg) = read_message(&mut reader).await {
        match msg.msg_type {
            MSG_METHOD_RETURN | MSG_ERROR => {
                if let Some(serial) = msg.reply_serial {
                    let tx = conn
                        .pending
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&serial);
                    if let Some(tx) = tx {
                        if msg.msg_type == MSG_ERROR {
                            let name = msg
                                .error_name
                                .clone()
                                .unwrap_or_else(|| "org.freedesktop.DBus.Error.Failed".into());
                            let message = parse_first_string(&msg).unwrap_or_else(|| name.clone());
                            let _ = tx.send(Err(DbusError { name, message }));
                        } else {
                            let _ = tx.send(Ok(msg));
                        }
                    }
                }
            }
            MSG_SIGNAL
                if msg.interface.as_deref() == Some("org.freedesktop.portal.Notification")
                    && msg.member.as_deref() == Some("ActionInvoked") =>
            {
                if let Some((os_id, param)) = parse_action_invoked(&msg) {
                    let resolved = {
                        let mut sent = conn.sent_ids.lock().unwrap_or_else(PoisonError::into_inner);
                        sent.remove(&os_id)
                    }
                    .or(param)
                    .unwrap_or(os_id);
                    on_click(resolved);
                }
            }
            _ => {}
        }
    }
    let mut pending = conn.pending.lock().unwrap_or_else(PoisonError::into_inner);
    for (_, tx) in pending.drain() {
        let _ = tx.send(Err(DbusError {
            name: "org.freedesktop.DBus.Error.Disconnected".to_string(),
            message: "D-Bus connection closed".to_string(),
        }));
    }
}

fn is_denied_error(name: &str) -> bool {
    name == "org.freedesktop.portal.Error.NotAllowed"
        || name == "org.freedesktop.DBus.Error.AccessDenied"
}

fn is_permission_denied(perms: &HashMap<String, Vec<String>>, app_id: &str) -> bool {
    let entries = perms.get(app_id).or_else(|| perms.get(""));
    entries.is_some_and(|vals| vals.iter().any(|v| v == "no") && !vals.iter().any(|v| v == "yes"))
}

fn current_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").map_or(1000, |m| m.uid())
}

#[cfg(all(unix, not(target_os = "macos"), feature = "notifications"))]
fn session_bus_address() -> Option<String> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        if !addr.is_empty() {
            return Some(addr);
        }
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    Some(format!("unix:path={runtime}/bus"))
}

async fn connect_bus(addr: &str) -> Result<UnixStream, String> {
    for entry in addr.split(';') {
        let Some(rest) = entry.strip_prefix("unix:") else {
            continue;
        };
        for pair in rest.split(',') {
            if let Some(path) = pair.strip_prefix("path=") {
                let path = unescape_dbus_addr(path);
                return UnixStream::connect(&path)
                    .await
                    .map_err(|e| format!("could not connect to D-Bus socket {path}: {e}"));
            }
            #[cfg(target_os = "linux")]
            if let Some(name) = pair.strip_prefix("abstract=") {
                use std::os::linux::net::SocketAddrExt;
                let name = unescape_dbus_addr(name);
                let sock_addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())
                    .map_err(|e| format!("invalid abstract D-Bus socket: {e}"))?;
                let std_stream = std::os::unix::net::UnixStream::connect_addr(&sock_addr)
                    .map_err(|e| format!("could not connect to abstract D-Bus socket: {e}"))?;
                std_stream
                    .set_nonblocking(true)
                    .map_err(|e| format!("D-Bus socket set_nonblocking failed: {e}"))?;
                return UnixStream::from_std(std_stream)
                    .map_err(|e| format!("D-Bus socket wrap failed: {e}"));
            }
        }
    }
    Err(format!("unsupported D-Bus session address: {addr}"))
}

fn unescape_dbus_addr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte as char);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

async fn authenticate(stream: &UnixStream, uid: u32) -> Result<(), String> {
    let uid_str = uid.to_string();
    let mut hex_uid = String::with_capacity(uid_str.len() * 2);
    for b in uid_str.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(hex_uid, "{b:02x}");
    }
    let auth = format!("\0AUTH EXTERNAL {hex_uid}\r\n");
    write_stream_all(stream, auth.as_bytes()).await?;
    let line = read_line(stream).await?;
    if !line.starts_with("OK ") {
        return Err(format!("D-Bus EXTERNAL auth refused: {line}"));
    }
    write_stream_all(stream, b"BEGIN\r\n").await?;
    Ok(())
}

async fn write_stream_all(stream: &UnixStream, mut buf: &[u8]) -> Result<(), String> {
    while !buf.is_empty() {
        stream
            .writable()
            .await
            .map_err(|e| format!("D-Bus write wait failed: {e}"))?;
        match stream.try_write(buf) {
            Ok(0) => return Err("D-Bus socket closed during write".to_string()),
            Ok(n) => buf = &buf[n..],
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("D-Bus write failed: {e}")),
        }
    }
    Ok(())
}

async fn write_all(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    mut buf: &[u8],
) -> Result<(), String> {
    while !buf.is_empty() {
        writer
            .writable()
            .await
            .map_err(|e| format!("D-Bus write wait failed: {e}"))?;
        match writer.try_write(buf) {
            Ok(0) => return Err("D-Bus socket closed during write".to_string()),
            Ok(n) => buf = &buf[n..],
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("D-Bus write failed: {e}")),
        }
    }
    Ok(())
}

async fn read_line(stream: &UnixStream) -> Result<String, String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream
            .readable()
            .await
            .map_err(|e| format!("D-Bus read wait failed: {e}"))?;
        match stream.try_read(&mut byte) {
            Ok(0) => return Err("D-Bus socket closed during auth".to_string()),
            Ok(_) => {
                line.push(byte[0]);
                if line.ends_with(b"\r\n") {
                    line.truncate(line.len() - 2);
                    return String::from_utf8(line)
                        .map_err(|e| format!("invalid UTF-8 in D-Bus auth reply: {e}"));
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("D-Bus auth read failed: {e}")),
        }
    }
}

async fn read_exact(
    reader: &mut tokio::net::unix::OwnedReadHalf,
    buf: &mut [u8],
) -> Result<(), String> {
    let mut offset = 0;
    while offset < buf.len() {
        reader
            .readable()
            .await
            .map_err(|e| format!("D-Bus read wait failed: {e}"))?;
        match reader.try_read(&mut buf[offset..]) {
            Ok(0) => return Err("D-Bus socket closed".to_string()),
            Ok(n) => offset += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("D-Bus read failed: {e}")),
        }
    }
    Ok(())
}

// ── Minimal D-Bus wire codec ────────────────────────────────────────────────

const MSG_METHOD_CALL: u8 = 1;
const MSG_METHOD_RETURN: u8 = 2;
const MSG_ERROR: u8 = 3;
const MSG_SIGNAL: u8 = 4;

const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
const FIELD_SIGNATURE: u8 = 8;

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    fn align(&mut self, n: usize) {
        let rem = self.buf.len() % n;
        if rem != 0 {
            self.buf.resize(self.buf.len() + (n - rem), 0);
        }
    }

    fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn write_u32(&mut self, v: u32) {
        self.align(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn write_str(&mut self, s: &str) {
        let len = u32::try_from(s.len()).unwrap_or(u32::MAX);
        self.write_u32(len);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    fn write_sig(&mut self, s: &str) {
        let len = u8::try_from(s.len()).unwrap_or(u8::MAX);
        self.write_u8(len);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    fn write_header_str(&mut self, code: u8, sig: &str, value: &str) {
        self.align(8);
        self.write_u8(code);
        self.write_sig(sig);
        self.write_str(value);
    }

    fn write_header_sig(&mut self, code: u8, value: &str) {
        self.align(8);
        self.write_u8(code);
        self.write_sig("g");
        self.write_sig(value);
    }

    fn write_dict_str_variant_str(&mut self, entries: &[(&str, &str)]) {
        self.align(4);
        let len_pos = self.buf.len();
        self.buf.extend_from_slice(&0u32.to_le_bytes());
        self.align(8);
        let start = self.buf.len();
        for (key, value) in entries {
            self.align(8);
            self.write_str(key);
            self.write_sig("s");
            self.write_str(value);
        }
        let byte_len = u32::try_from(self.buf.len() - start).unwrap_or(u32::MAX);
        self.buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
    }
}

fn encode_method_call(
    serial: u32,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut w = Writer::new();
    w.write_u8(b'l');
    w.write_u8(MSG_METHOD_CALL);
    w.write_u8(0);
    w.write_u8(1);
    w.write_u32(u32::try_from(body.len()).unwrap_or(u32::MAX));
    w.write_u32(serial);
    let fields_len_pos = w.buf.len();
    w.write_u32(0);

    w.write_header_str(FIELD_PATH, "o", path);
    w.write_header_str(FIELD_DESTINATION, "s", destination);
    w.write_header_str(FIELD_INTERFACE, "s", interface);
    w.write_header_str(FIELD_MEMBER, "s", member);
    if !signature.is_empty() {
        w.write_header_sig(FIELD_SIGNATURE, signature);
    }

    let fields_len = u32::try_from(w.buf.len() - 16).unwrap_or(u32::MAX);
    w.buf[fields_len_pos..fields_len_pos + 4].copy_from_slice(&fields_len.to_le_bytes());
    w.align(8);
    w.buf.extend_from_slice(body);
    w.into_bytes()
}

struct Message {
    little_endian: bool,
    msg_type: u8,
    interface: Option<String>,
    member: Option<String>,
    error_name: Option<String>,
    reply_serial: Option<u32>,
    body: Vec<u8>,
}

async fn read_message(reader: &mut tokio::net::unix::OwnedReadHalf) -> Result<Message, String> {
    let mut hdr = [0u8; 16];
    read_exact(reader, &mut hdr).await?;
    let le = match hdr[0] {
        b'l' => true,
        b'B' => false,
        other => return Err(format!("invalid D-Bus endian byte: {other}")),
    };
    let msg_type = hdr[1];
    let body_len = read_u32_slice(&hdr[4..8], le) as usize;
    let fields_len = read_u32_slice(&hdr[12..16], le) as usize;
    let pad = (8 - (fields_len % 8)) % 8;

    let mut fields_buf = vec![0u8; fields_len + pad];
    read_exact(reader, &mut fields_buf).await?;

    let mut body = vec![0u8; body_len];
    if body_len > 0 {
        read_exact(reader, &mut body).await?;
    }

    let mut interface = None;
    let mut member = None;
    let mut error_name = None;
    let mut reply_serial = None;

    let mut r = Reader::new(&fields_buf[..fields_len], le);
    while r.pos < fields_len {
        r.align(8);
        if r.pos >= fields_len {
            break;
        }
        let code = r.read_u8()?;
        let sig = r.read_sig()?;
        match code {
            FIELD_INTERFACE if sig == "s" => interface = Some(r.read_str()?),
            FIELD_MEMBER if sig == "s" => member = Some(r.read_str()?),
            FIELD_ERROR_NAME if sig == "s" => error_name = Some(r.read_str()?),
            FIELD_REPLY_SERIAL if sig == "u" => reply_serial = Some(r.read_u32()?),
            _ => r.skip_value(&sig)?,
        }
    }

    Ok(Message {
        little_endian: le,
        msg_type,
        interface,
        member,
        error_name,
        reply_serial,
        body,
    })
}

fn read_u32_slice(bytes: &[u8], le: bool) -> u32 {
    let arr: [u8; 4] = bytes.try_into().unwrap_or([0; 4]);
    if le {
        u32::from_le_bytes(arr)
    } else {
        u32::from_be_bytes(arr)
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    le: bool,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8], le: bool) -> Self {
        Self { buf, pos: 0, le }
    }

    fn align(&mut self, n: usize) {
        let rem = self.pos % n;
        if rem != 0 {
            self.pos += n - rem;
        }
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        let b = *self
            .buf
            .get(self.pos)
            .ok_or_else(|| "unexpected end of D-Bus message".to_string())?;
        self.pos += 1;
        Ok(b)
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        self.align(4);
        let slice = self
            .buf
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "unexpected end of D-Bus u32".to_string())?;
        self.pos += 4;
        Ok(read_u32_slice(slice, self.le))
    }

    fn read_u64(&mut self) -> Result<u64, String> {
        self.align(8);
        let slice = self
            .buf
            .get(self.pos..self.pos + 8)
            .ok_or_else(|| "unexpected end of D-Bus u64".to_string())?;
        self.pos += 8;
        let arr: [u8; 8] = slice.try_into().unwrap_or([0; 8]);
        Ok(if self.le {
            u64::from_le_bytes(arr)
        } else {
            u64::from_be_bytes(arr)
        })
    }

    fn read_str(&mut self) -> Result<String, String> {
        let len = self.read_u32()? as usize;
        let slice = self
            .buf
            .get(self.pos..self.pos + len)
            .ok_or_else(|| "unexpected end of D-Bus string".to_string())?;
        self.pos += len + 1;
        String::from_utf8(slice.to_vec()).map_err(|e| format!("invalid D-Bus UTF-8: {e}"))
    }

    fn read_sig(&mut self) -> Result<String, String> {
        let len = self.read_u8()? as usize;
        let slice = self
            .buf
            .get(self.pos..self.pos + len)
            .ok_or_else(|| "unexpected end of D-Bus signature".to_string())?;
        self.pos += len + 1;
        String::from_utf8(slice.to_vec()).map_err(|e| format!("invalid D-Bus signature: {e}"))
    }

    fn skip_value(&mut self, sig: &str) -> Result<(), String> {
        let mut chars = sig.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                'y' => {
                    let _ = self.read_u8()?;
                }
                'b' | 'u' | 'i' | 'h' => {
                    let _ = self.read_u32()?;
                }
                'n' | 'q' => {
                    self.align(2);
                    self.pos += 2;
                }
                'x' | 't' | 'd' => {
                    let _ = self.read_u64()?;
                }
                's' | 'o' => {
                    let _ = self.read_str()?;
                }
                'g' => {
                    let _ = self.read_sig()?;
                }
                'v' => {
                    let inner = self.read_sig()?;
                    self.skip_value(&inner)?;
                }
                'a' => {
                    let byte_len = self.read_u32()? as usize;
                    let elem_sig = collect_single_type(&mut chars);
                    self.align(sig_alignment(&elem_sig));
                    let end = self.pos + byte_len;
                    self.pos = end;
                }
                '(' => {
                    self.align(8);
                    let inner = collect_until(&mut chars, ')');
                    self.skip_value(&inner)?;
                }
                '{' => {
                    self.align(8);
                    let inner = collect_until(&mut chars, '}');
                    self.skip_value(&inner)?;
                }
                _ => return Err(format!("unsupported D-Bus signature `{sig}`")),
            }
        }
        Ok(())
    }
}

fn collect_until(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, close: char) -> String {
    let mut out = String::new();
    let mut depth = 1usize;
    let open = if close == ')' { '(' } else { '{' };
    for c in chars.by_ref() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        out.push(c);
    }
    out
}

fn collect_single_type(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::new();
    out.push(first);
    match first {
        'a' => out.push_str(&collect_single_type(chars)),
        '(' => {
            out.push_str(&collect_until(chars, ')'));
            out.push(')');
        }
        '{' => {
            out.push_str(&collect_until(chars, '}'));
            out.push('}');
        }
        _ => {}
    }
    out
}

fn sig_alignment(sig: &str) -> usize {
    match sig.chars().next() {
        Some('y' | 'g' | 'v') => 1,
        Some('n' | 'q') => 2,
        Some('x' | 't' | 'd' | '(' | '{') => 8,
        _ => 4,
    }
}

fn parse_first_string(msg: &Message) -> Option<String> {
    let mut r = Reader::new(&msg.body, msg.little_endian);
    r.read_str().ok()
}

fn parse_action_invoked(msg: &Message) -> Option<(String, Option<String>)> {
    let mut r = Reader::new(&msg.body, msg.little_endian);
    let os_id = r.read_str().ok()?;
    let _action = r.read_str().ok()?;
    let arr_len = r.read_u32().ok()? as usize;
    let end = (r.pos + arr_len).min(msg.body.len());
    let mut target = None;
    while r.pos < end {
        let sig = r.read_sig().ok()?;
        if sig == "s" && target.is_none() {
            target = r.read_str().ok();
        } else {
            r.skip_value(&sig).ok()?;
        }
    }
    Some((os_id, target))
}

fn parse_permission_table(msg: &Message) -> Option<HashMap<String, Vec<String>>> {
    let mut r = Reader::new(&msg.body, msg.little_endian);
    let byte_len = r.read_u32().ok()? as usize;
    r.align(8);
    let end = (r.pos + byte_len).min(msg.body.len());
    let mut map = HashMap::new();
    while r.pos < end {
        r.align(8);
        if r.pos >= end {
            break;
        }
        let key = r.read_str().ok()?;
        let arr_len = r.read_u32().ok()? as usize;
        let arr_end = (r.pos + arr_len).min(msg.body.len());
        let mut vals = Vec::new();
        while r.pos < arr_end {
            vals.push(r.read_str().ok()?);
        }
        map.insert(key, vals);
    }
    Some(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    fn encode_reply(
        serial: u32,
        reply_serial: u32,
        msg_type: u8,
        error_name: Option<&str>,
        signature: &str,
        body: &[u8],
    ) -> Vec<u8> {
        let mut w = Writer::new();
        w.write_u8(b'l');
        w.write_u8(msg_type);
        w.write_u8(0);
        w.write_u8(1);
        w.write_u32(u32::try_from(body.len()).unwrap_or(u32::MAX));
        w.write_u32(serial);
        let fields_len_pos = w.buf.len();
        w.write_u32(0);

        w.align(8);
        w.write_u8(FIELD_REPLY_SERIAL);
        w.write_sig("u");
        w.write_u32(reply_serial);
        if let Some(err) = error_name {
            w.write_header_str(FIELD_ERROR_NAME, "s", err);
        }
        if !signature.is_empty() {
            w.write_header_sig(FIELD_SIGNATURE, signature);
        }

        let fields_len = u32::try_from(w.buf.len() - 16).unwrap_or(u32::MAX);
        w.buf[fields_len_pos..fields_len_pos + 4].copy_from_slice(&fields_len.to_le_bytes());
        w.align(8);
        w.buf.extend_from_slice(body);
        w.into_bytes()
    }

    fn encode_action_invoked(serial: u32, os_id: &str, action: &str, target: &str) -> Vec<u8> {
        let mut body = Writer::new();
        body.write_str(os_id);
        body.write_str(action);
        let mut arr = Writer::new();
        arr.write_sig("s");
        arr.write_str(target);
        let arr_bytes = arr.into_bytes();
        body.write_u32(u32::try_from(arr_bytes.len()).unwrap_or(u32::MAX));
        body.buf.extend_from_slice(&arr_bytes);
        let body = body.into_bytes();

        let mut w = Writer::new();
        w.write_u8(b'l');
        w.write_u8(MSG_SIGNAL);
        w.write_u8(0);
        w.write_u8(1);
        w.write_u32(u32::try_from(body.len()).unwrap_or(u32::MAX));
        w.write_u32(serial);
        let fields_len_pos = w.buf.len();
        w.write_u32(0);

        w.write_header_str(FIELD_PATH, "o", "/org/freedesktop/portal/desktop");
        w.write_header_str(FIELD_INTERFACE, "s", "org.freedesktop.portal.Notification");
        w.write_header_str(FIELD_MEMBER, "s", "ActionInvoked");
        w.write_header_sig(FIELD_SIGNATURE, "ssav");

        let fields_len = u32::try_from(w.buf.len() - 16).unwrap_or(u32::MAX);
        w.buf[fields_len_pos..fields_len_pos + 4].copy_from_slice(&fields_len.to_le_bytes());
        w.align(8);
        w.buf.extend_from_slice(&body);
        w.into_bytes()
    }

    fn encode_permission_table(entries: &[(&str, &[&str])]) -> Vec<u8> {
        let mut body = Writer::new();
        let len_pos = body.buf.len();
        body.write_u32(0);
        body.align(8);
        let start = body.buf.len();
        for (app, vals) in entries {
            body.align(8);
            body.write_str(app);
            let inner_pos = body.buf.len();
            body.write_u32(0);
            let inner_start = body.buf.len();
            for val in *vals {
                body.write_str(val);
            }
            let inner_len = u32::try_from(body.buf.len() - inner_start).unwrap_or(u32::MAX);
            body.buf[inner_pos..inner_pos + 4].copy_from_slice(&inner_len.to_le_bytes());
        }
        let byte_len = u32::try_from(body.buf.len() - start).unwrap_or(u32::MAX);
        body.buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
        body.write_sig("b");
        body.write_u32(0);
        body.into_bytes()
    }

    async fn read_server_call(
        reader: &mut tokio::net::unix::OwnedReadHalf,
    ) -> (u32, String, Vec<u8>) {
        let mut hdr = [0u8; 16];
        read_exact(reader, &mut hdr).await.unwrap();
        let serial = read_u32_slice(&hdr[8..12], true);
        let body_len = read_u32_slice(&hdr[4..8], true) as usize;
        let fields_len = read_u32_slice(&hdr[12..16], true) as usize;
        let pad = (8 - (fields_len % 8)) % 8;
        let mut fields_buf = vec![0u8; fields_len + pad];
        read_exact(reader, &mut fields_buf).await.unwrap();
        let mut body = vec![0u8; body_len];
        if body_len > 0 {
            read_exact(reader, &mut body).await.unwrap();
        }
        let mut r = Reader::new(&fields_buf[..fields_len], true);
        let mut member = String::new();
        while r.pos < fields_len {
            r.align(8);
            if r.pos >= fields_len {
                break;
            }
            let code = r.read_u8().unwrap();
            let sig = r.read_sig().unwrap();
            if code == FIELD_MEMBER {
                member = r.read_str().unwrap();
            } else {
                r.skip_value(&sig).unwrap();
            }
        }
        (serial, member, body)
    }

    async fn run_mock_portal_server(listener: UnixListener) {
        let (stream, _) = listener.accept().await.unwrap();
        let (mut r, mut w) = stream.into_split();
        let mut auth_buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            r.readable().await.unwrap();
            match r.try_read(&mut byte) {
                Ok(1) => {
                    auth_buf.push(byte[0]);
                    if auth_buf.ends_with(b"\r\n") {
                        break;
                    }
                }
                Ok(_) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("auth read: {e}"),
            }
        }
        assert!(auth_buf.starts_with(b"\0AUTH EXTERNAL "));
        write_all(&mut w, b"OK 1234\r\n").await.unwrap();
        let mut begin = Vec::new();
        loop {
            r.readable().await.unwrap();
            match r.try_read(&mut byte) {
                Ok(1) => {
                    begin.push(byte[0]);
                    if begin.ends_with(b"\r\n") {
                        break;
                    }
                }
                Ok(_) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("auth read: {e}"),
            }
        }
        assert_eq!(begin, b"BEGIN\r\n");

        // 1. Hello
        let (s, m, _) = read_server_call(&mut r).await;
        assert_eq!(m, "Hello");
        let mut hello_body = Writer::new();
        hello_body.write_str(":1.1");
        write_all(
            &mut w,
            &encode_reply(
                10,
                s,
                MSG_METHOD_RETURN,
                None,
                "s",
                &hello_body.into_bytes(),
            ),
        )
        .await
        .unwrap();

        // 2. AddMatch
        let (s, m, _) = read_server_call(&mut r).await;
        assert_eq!(m, "AddMatch");
        write_all(
            &mut w,
            &encode_reply(11, s, MSG_METHOD_RETURN, None, "", &[]),
        )
        .await
        .unwrap();

        // 3. First notify: PermissionStore says "yes"
        let (s, m, _) = read_server_call(&mut r).await;
        assert_eq!(m, "Lookup");
        let perm = encode_permission_table(&[("com.example.app", &["yes"])]);
        write_all(
            &mut w,
            &encode_reply(12, s, MSG_METHOD_RETURN, None, "a{sas}v", &perm),
        )
        .await
        .unwrap();

        // 4. AddNotification
        let (s, m, body) = read_server_call(&mut r).await;
        assert_eq!(m, "AddNotification");
        let mut br = Reader::new(&body, true);
        let notif_id = br.read_str().unwrap();
        assert_eq!(notif_id, "build-42");
        write_all(
            &mut w,
            &encode_reply(13, s, MSG_METHOD_RETURN, None, "", &[]),
        )
        .await
        .unwrap();

        // 5. Emit ActionInvoked signal
        write_all(
            &mut w,
            &encode_action_invoked(14, "build-42", "default", "build-42"),
        )
        .await
        .unwrap();

        // 6. Second notify: PermissionStore says "no"
        let (s, m, _) = read_server_call(&mut r).await;
        assert_eq!(m, "Lookup");
        let perm = encode_permission_table(&[("com.example.app", &["no"])]);
        write_all(
            &mut w,
            &encode_reply(15, s, MSG_METHOD_RETURN, None, "a{sas}v", &perm),
        )
        .await
        .unwrap();
    }

    #[test]
    fn dbus_portal_posts_notification_handles_denial_and_delivers_click() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let sock_path =
                std::env::temp_dir().join(format!("byard-dbus-test-{}.sock", std::process::id()));
            let _ = std::fs::remove_file(&sock_path);
            let listener = UnixListener::bind(&sock_path).unwrap();
            let addr = format!("unix:path={}", sock_path.display());

            let server = tokio::spawn(run_mock_portal_server(listener));

            let clicked = Arc::new(Mutex::new(Vec::<String>::new()));
            let clicked_tx = Arc::clone(&clicked);
            let client = PortalClient::new(
                "com.example.app".to_string(),
                Arc::new(move |id| {
                    clicked_tx.lock().unwrap().push(id);
                }),
            );

            client
                .notify_at(
                    &addr,
                    Notification {
                        title: "Build done".into(),
                        body: Some("Ready".into()),
                        id: Some("build-42".into()),
                    },
                )
                .await
                .expect("first notification succeeds");

            // Give the reader task a tick to deliver the signal.
            for _ in 0..20 {
                if !clicked.lock().unwrap().is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert_eq!(*clicked.lock().unwrap(), vec!["build-42"]);

            let denied = client
                .notify_at(
                    &addr,
                    Notification {
                        title: "Blocked".into(),
                        body: None,
                        id: None,
                    },
                )
                .await
                .expect_err("denied permission");
            assert_eq!(denied.kind, crate::cap::system::SystemErrorKind::Denied);

            server.await.unwrap();
            let _ = std::fs::remove_file(&sock_path);
        });
    }

    #[cfg(all(unix, not(target_os = "macos"), feature = "notifications"))]
    #[test]
    fn dbus_session_bus_connects_and_queries_permission_store_when_available() {
        let Some(addr) = session_bus_address() else {
            return;
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            if connect_bus(&addr).await.is_err() {
                return;
            }
            let client = PortalClient::new("com.example.byard.test".to_string(), Arc::new(|_| {}));
            let conn = client
                .ensure_connected(&addr)
                .await
                .expect("session D-Bus Hello and AddMatch should succeed");
            // PermissionStore may allow, have no entry, or deny, but must not fail
            // with a wire/protocol error.
            if let Err(err) = client.check_permission(&conn).await {
                assert_eq!(err.kind, crate::cap::system::SystemErrorKind::Denied);
            }
        });
    }
}
