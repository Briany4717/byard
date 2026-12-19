//! A blocking client, for tests, scripts and a client that runs the protocol
//! on a thread of its own.
//!
//! ```no_run
//! use byard_inspect_protocol::{Client, ClientHello, ClientMessage, Feature, Watch, discovery};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let dir = discovery::discovery_dir().ok_or("no discovery directory here")?;
//! let app = discovery::list(&dir).into_iter().next().ok_or("no app is running")?;
//! let hello = ClientHello::new("my-script", "0.1.0", vec![Feature::Tree]);
//! let mut client = Client::attach(&app.discovery, &hello)?;
//! client.send(&ClientMessage::Watch { id: 1, what: Watch::Tree, key: None })?;
//! let first = client.recv()?; // `files`, then the `tree`, then `ops`
//! # let _ = first;
//! # Ok(())
//! # }
//! ```

use std::io::{self, Read, Write};

use crate::codec::{self, DecodeError, EncodeError, Incoming, LineBuffer, LineTooLong};
use crate::discovery::Discovery;
use crate::message::{ClientHello, ClientMessage, Refused, ServerHello, ServerMessage};

/// The stream [`Client::attach`] opens: a Unix socket.
#[cfg(unix)]
pub type LocalStream = std::os::unix::net::UnixStream;
/// The stream [`Client::attach`] opens: a named pipe.
#[cfg(windows)]
pub type LocalStream = std::fs::File;

/// Why a client stopped.
#[derive(Debug)]
pub enum ClientError {
    /// The connection failed.
    Io(io::Error),
    /// A message could not be written.
    Encode(EncodeError),
    /// A line from the server did not read.
    Decode(DecodeError),
    /// The server sent a line longer than the protocol allows.
    LineTooLong,
    /// The server closed the connection.
    Closed,
    /// The server's first line was neither its `hello` nor a refusal.
    NoHello,
    /// The server refused the connection before the handshake (it has as
    /// many clients as it takes).
    Refused(Refused),
    /// The pipe is served by another process than the one the discovery file
    /// names: something else took the name.
    WrongServer {
        /// The process the discovery file names.
        expected: u32,
        /// The process that serves the pipe.
        found: u32,
    },
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "the connection failed: {e}"),
            Self::Encode(e) => e.fmt(f),
            Self::Decode(e) => e.fmt(f),
            Self::LineTooLong => LineTooLong.fmt(f),
            Self::Closed => f.write_str("the app closed the connection"),
            Self::NoHello => f.write_str("the app did not start with its hello"),
            Self::Refused(r) => write!(f, "the app refused the connection: {r}"),
            Self::WrongServer { expected, found } => write!(
                f,
                "the endpoint is served by process {found}, not by the app's process {expected}"
            ),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Encode(e) => Some(e),
            Self::Decode(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// How many bytes one read asks the stream for.
const READ_CHUNK: usize = 16 * 1024;

/// One connection to an app, after the server's `hello` and the client's.
#[derive(Debug)]
pub struct Client<S = LocalStream> {
    stream: S,
    lines: LineBuffer,
    out: Vec<u8>,
    server: ServerHello,
}

#[cfg(any(unix, windows))]
impl Client<LocalStream> {
    /// Connects to the app `app` describes, reads the server's `hello` and
    /// sends `hello`. On Windows it first checks that the pipe is served by
    /// the app's own process.
    ///
    /// The server may still refuse the session after reading `hello`
    /// (another major version): that arrives as the first message
    /// [`recv`](Self::recv) returns, a [`ServerMessage::Refused`].
    ///
    /// # Errors
    ///
    /// [`ClientError`] when the endpoint cannot be opened, is not served by
    /// the app, or the server does not start with its `hello`.
    pub fn attach(app: &Discovery, hello: &ClientHello) -> Result<Self, ClientError> {
        let stream = open(&app.endpoint)?;
        #[cfg(windows)]
        {
            let found = crate::sys::pipe_server_pid(&stream)?;
            if found != app.pid {
                return Err(ClientError::WrongServer {
                    expected: app.pid,
                    found,
                });
            }
        }
        Self::over(stream, hello)
    }
}

#[cfg(unix)]
fn open(endpoint: &str) -> io::Result<LocalStream> {
    std::os::unix::net::UnixStream::connect(endpoint)
}

/// How long [`open`] waits for a pipe instance while every instance is
/// busy: the server makes the next one as soon as a client takes one.
#[cfg(windows)]
const PIPE_BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(windows)]
fn open(endpoint: &str) -> io::Result<LocalStream> {
    /// `ERROR_PIPE_BUSY`.
    const PIPE_BUSY: i32 = 231;
    let start = std::time::Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint)
        {
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) && start.elapsed() < PIPE_BUSY_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            opened => return opened,
        }
    }
}

/// Reads from `stream` into `lines` until a whole message is there.
fn read_message<S: Read>(
    stream: &mut S,
    lines: &mut LineBuffer,
) -> Result<Incoming<ServerMessage>, ClientError> {
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        if let Some(line) = lines.next_line().map_err(|_| ClientError::LineTooLong)? {
            return codec::decode_server(line).map_err(ClientError::Decode);
        }
        let n = match stream.read(&mut chunk) {
            // A pipe whose server closed reads as a broken pipe, not as the
            // end of the stream a socket gives.
            Ok(0) => return Err(ClientError::Closed),
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Err(ClientError::Closed),
            read => read?,
        };
        lines.extend(&chunk[..n]);
    }
}

impl<S: Read + Write> Client<S> {
    /// Runs the handshake over a stream that is already open.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] when the server refuses the connection before
    /// the handshake, [`ClientError::NoHello`] when it starts with anything
    /// else than its `hello`, or why the stream failed.
    pub fn over(mut stream: S, hello: &ClientHello) -> Result<Self, ClientError> {
        let mut lines = LineBuffer::new();
        let server = match read_message(&mut stream, &mut lines)? {
            Incoming::Message(ServerMessage::Hello(server)) => server,
            Incoming::Message(ServerMessage::Refused(refused)) => {
                return Err(ClientError::Refused(refused));
            }
            _ => return Err(ClientError::NoHello),
        };
        let mut client = Self {
            stream,
            lines,
            out: Vec::new(),
            server,
        };
        codec::write_client_hello(hello, &mut client.out).map_err(ClientError::Encode)?;
        client.stream.write_all(&client.out)?;
        client.stream.flush()?;
        Ok(client)
    }

    /// The server's `hello`.
    #[must_use]
    pub const fn server(&self) -> &ServerHello {
        &self.server
    }

    /// The stream, to set a timeout on it.
    #[must_use]
    pub const fn stream(&self) -> &S {
        &self.stream
    }

    /// Sends one message.
    ///
    /// # Errors
    ///
    /// [`ClientError`] when it cannot be written.
    pub fn send(&mut self, message: &ClientMessage) -> Result<(), ClientError> {
        self.out.clear();
        codec::encode_line(message, &mut self.out).map_err(ClientError::Encode)?;
        self.stream.write_all(&self.out)?;
        self.stream.flush()?;
        Ok(())
    }

    /// Sends raw bytes, for a test that sends what a well-behaved client
    /// would not.
    ///
    /// # Errors
    ///
    /// [`ClientError::Io`] when they cannot be written.
    pub fn send_raw(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
        self.stream.write_all(bytes)?;
        self.stream.flush()?;
        Ok(())
    }

    /// Waits for the next message.
    ///
    /// # Errors
    ///
    /// [`ClientError::Closed`] when the server closed the connection, or why
    /// a line could not be read.
    pub fn recv(&mut self) -> Result<Incoming<ServerMessage>, ClientError> {
        read_message(&mut self.stream, &mut self.lines)
    }
}

/// A stream that can be opened twice, so one thread reads it while another
/// writes it: a Unix socket or a named pipe.
pub trait Duplicate: Sized {
    /// A second handle on the same stream.
    ///
    /// # Errors
    ///
    /// The I/O error of duplicating it.
    fn duplicate(&self) -> io::Result<Self>;
}

#[cfg(unix)]
impl Duplicate for std::os::unix::net::UnixStream {
    fn duplicate(&self) -> io::Result<Self> {
        self.try_clone()
    }
}

impl Duplicate for std::fs::File {
    fn duplicate(&self) -> io::Result<Self> {
        self.try_clone()
    }
}

impl<S: Read + Write + Duplicate> Client<S> {
    /// Splits the client into a half that waits for messages and a half that
    /// sends them, for a client that reads on one thread and sends from
    /// others.
    ///
    /// To end a session, send [`ClientMessage::Bye`] from the writer: the
    /// server answers `bye` and closes, which ends the reader's wait.
    ///
    /// # Errors
    ///
    /// [`ClientError::Io`] when the stream cannot be opened a second time.
    pub fn split(self) -> Result<(ClientReader<S>, ClientWriter<S>), ClientError> {
        let writer = self.stream.duplicate()?;
        Ok((
            ClientReader {
                stream: self.stream,
                lines: self.lines,
                server: self.server,
            },
            ClientWriter {
                stream: writer,
                out: self.out,
            },
        ))
    }
}

/// The half of a [`Client`] that waits for the server's messages.
#[derive(Debug)]
pub struct ClientReader<S = LocalStream> {
    stream: S,
    lines: LineBuffer,
    server: ServerHello,
}

impl<S: Read> ClientReader<S> {
    /// The server's `hello`.
    #[must_use]
    pub const fn server(&self) -> &ServerHello {
        &self.server
    }

    /// Waits for the next message.
    ///
    /// # Errors
    ///
    /// [`ClientError::Closed`] when the server closed the connection, or why
    /// a line could not be read.
    pub fn recv(&mut self) -> Result<Incoming<ServerMessage>, ClientError> {
        read_message(&mut self.stream, &mut self.lines)
    }
}

/// The half of a [`Client`] that sends.
#[derive(Debug)]
pub struct ClientWriter<S = LocalStream> {
    stream: S,
    out: Vec<u8>,
}

impl<S: Write> ClientWriter<S> {
    /// Sends one message.
    ///
    /// # Errors
    ///
    /// [`ClientError`] when it cannot be written.
    pub fn send(&mut self, message: &ClientMessage) -> Result<(), ClientError> {
        self.out.clear();
        codec::encode_line(message, &mut self.out).map_err(ClientError::Encode)?;
        self.stream.write_all(&self.out)?;
        self.stream.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Feature, Reason, Watch};
    use crate::version::Version;

    /// A stream that reads from a script and keeps what is written.
    #[derive(Debug)]
    struct Script {
        input: io::Cursor<Vec<u8>>,
        written: Vec<u8>,
    }

    impl Script {
        fn new(lines: &[&ServerMessage]) -> Self {
            let mut input = Vec::new();
            for line in lines {
                codec::encode_line(line, &mut input).unwrap();
            }
            Self {
                input: io::Cursor::new(input),
                written: Vec::new(),
            }
        }
    }

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            // One byte at a time, so every line arrives split.
            let n = buf.len().min(1);
            self.input.read(&mut buf[..n])
        }
    }

    impl Write for Script {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn server_hello() -> ServerHello {
        ServerHello {
            protocol: Version::new(1, 1),
            byard: "0.2.0".into(),
            app: "a".into(),
            pid: 1,
            project: "/p".into(),
            entry: "src/main.byd".into(),
            encodings: vec!["json".into()],
            features: vec![Feature::Tree],
        }
    }

    #[test]
    fn the_handshake_reads_the_servers_hello_and_answers() {
        let script = Script::new(&[&ServerMessage::Hello(server_hello()), &ServerMessage::Bye]);
        let hello = ClientHello::new("test", "1", vec![Feature::Tree]);
        let mut client = Client::over(script, &hello).unwrap();
        assert_eq!(client.server().app, "a");
        client
            .send(&ClientMessage::Watch {
                id: 1,
                what: Watch::Tree,
                key: None,
            })
            .unwrap();
        assert_eq!(
            client.recv().unwrap(),
            Incoming::Message(ServerMessage::Bye)
        );
        assert!(matches!(client.recv(), Err(ClientError::Closed)));
        let written = String::from_utf8(client.stream.written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert!(lines[0].starts_with(r#"{"t":"hello","protocol":[1,3],"client":"test""#));
        assert_eq!(lines[1], r#"{"t":"watch","id":1,"what":"tree"}"#);
    }

    #[test]
    fn a_refusal_before_the_handshake_is_an_error() {
        let refused = Refused::limit(Reason::Clients, 4);
        let script = Script::new(&[&ServerMessage::Refused(refused.clone())]);
        let hello = ClientHello::new("test", "1", vec![]);
        match Client::over(script, &hello) {
            Err(ClientError::Refused(r)) => assert_eq!(r, refused),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn anything_else_first_is_no_hello() {
        let script = Script::new(&[&ServerMessage::Bye]);
        let hello = ClientHello::new("test", "1", vec![]);
        assert!(matches!(
            Client::over(script, &hello),
            Err(ClientError::NoHello)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_split_client_reads_on_one_thread_and_leaves_with_bye() {
        use std::io::BufRead;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let mut stream = theirs;
            let mut line = Vec::new();
            codec::encode_line(&ServerMessage::Hello(server_hello()), &mut line).unwrap();
            stream.write_all(&line).unwrap();
            let mut reader = io::BufReader::new(stream.try_clone().unwrap());
            let mut got = Vec::new();
            for _ in 0..2 {
                let mut text = String::new();
                reader.read_line(&mut text).unwrap();
                got.push(text);
            }
            line.clear();
            codec::encode_line(&ServerMessage::Bye, &mut line).unwrap();
            stream.write_all(&line).unwrap();
            got
        });
        let hello = ClientHello::new("test", "1", vec![Feature::Tree]);
        let client = Client::over(ours, &hello).unwrap();
        let (mut reader, mut writer) = client.split().unwrap();
        assert_eq!(reader.server().app, "a");
        writer.send(&ClientMessage::Bye).unwrap();
        assert!(matches!(
            reader.recv().unwrap(),
            Incoming::Message(ServerMessage::Bye)
        ));
        let got = server.join().unwrap();
        assert!(got[0].starts_with(r#"{"t":"hello""#), "{got:?}");
        assert_eq!(got[1], "{\"t\":\"bye\"}\n");
        assert!(matches!(reader.recv(), Err(ClientError::Closed)));
    }
}
