//! The other side of a connection, in the hands of the test.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use byard_dbus::{Connection, Kind, Limits, Message, Order};
use tokio::net::{UnixListener, UnixStream};

/// Listens where a bus would.
pub struct StandIn {
    listener: UnixListener,
    path: PathBuf,
}

/// One program connected to it.
pub struct Client {
    stream: UnixStream,
    bytes: Vec<u8>,
    serial: u32,
}

impl StandIn {
    pub fn new() -> Self {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let nth = LAST.fetch_add(1, Ordering::Relaxed);
        let name = format!("byard-stand-in-{}-{nth}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let listener = UnixListener::bind(&path).unwrap();
        Self { listener, path }
    }

    pub fn address(&self) -> String {
        format!("unix:path={}", self.path.display())
    }

    /// The next program, before it has said who it is.
    pub async fn accept_raw(&self) -> Client {
        let (stream, _) = self.listener.accept().await.unwrap();
        Client {
            stream,
            bytes: Vec::new(),
            serial: 0,
        }
    }

    /// Lets the next program in, up to the first byte of a message.
    pub async fn accept(&self) -> Client {
        let mut client = self.accept_raw().await;
        assert!(client.line().await.starts_with("\0AUTH EXTERNAL 3"));
        client
            .write(b"OK 0123456789abcdef0123456789abcdef\r\n")
            .await;
        assert_eq!(client.line().await, "BEGIN");
        client
    }

    /// A connection to it, and its other side, after both have said hello.
    pub async fn connect(&self) -> (Arc<Connection>, Client) {
        let address = self.address();
        let (bus, client) = tokio::join!(Connection::open(&address), async {
            let mut client = self.accept().await;
            let hello = client.read().await;
            assert_eq!(hello.member.as_deref(), Some("Hello"));
            client.answer(hello, |answer| answer.arg(":1.7")).await;
            client
        });
        (bus.unwrap(), client)
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Client {
    async fn fill(&mut self) {
        let mut some = [0; 4096];
        loop {
            self.stream.readable().await.unwrap();
            if let Ok(count) = self.stream.try_read(&mut some) {
                assert_ne!(count, 0, "the other side closed the connection");
                self.bytes.extend_from_slice(&some[..count]);
                return;
            }
        }
    }

    pub async fn line(&mut self) -> String {
        loop {
            if let Some(end) = self.bytes.windows(2).position(|two| two == b"\r\n") {
                let line: Vec<u8> = self.bytes.drain(..end + 2).take(end).collect();
                return String::from_utf8(line).unwrap();
            }
            self.fill().await;
        }
    }

    pub async fn read(&mut self) -> Message {
        loop {
            if let Some((message, size)) =
                Message::read(&self.bytes, Limits::SPECIFICATION).unwrap()
            {
                self.bytes.drain(..size);
                return message;
            }
            self.fill().await;
        }
    }

    pub async fn write(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while !rest.is_empty() {
            self.stream.writable().await.unwrap();
            if let Ok(count) = self.stream.try_write(rest) {
                rest = &rest[count..];
            }
        }
    }

    /// The bytes of `message` as the bus itself would send it, in the byte
    /// order this computer does not have.
    pub fn bytes(&mut self, mut message: Message) -> Vec<u8> {
        self.serial += 1;
        message.serial = self.serial;
        if message.sender.is_none() {
            message.sender = Some("org.freedesktop.DBus".into());
        }
        let other = if Order::NATIVE == Order::Little {
            Order::Big
        } else {
            Order::Little
        };
        let mut bytes = Vec::new();
        message.write(other, &mut bytes).unwrap();
        bytes
    }

    pub async fn send(&mut self, message: Message) {
        let bytes = self.bytes(message);
        self.write(&bytes).await;
    }

    /// Answers `call` with what `fill` makes of an empty answer.
    pub async fn answer(&mut self, call: Message, fill: impl FnOnce(Message) -> Message) {
        assert_eq!(call.kind, Kind::Call);
        self.send(fill(call.into_answer())).await;
    }

    /// Returns once the other side has closed the connection.
    pub async fn closed(&mut self) {
        let mut some = [0; 4096];
        loop {
            self.stream.readable().await.unwrap();
            match self.stream.try_read(&mut some) {
                Ok(0) => return,
                Err(why) if why.kind() != std::io::ErrorKind::WouldBlock => return,
                _ => {}
            }
        }
    }
}
