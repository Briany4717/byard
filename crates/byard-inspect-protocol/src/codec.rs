//! JSON lines (RFC-0077 §1): one object per line, `\n` terminated, no line
//! longer than [`MAX_LINE`] bytes.
//!
//! [`encode_line`] writes any message. The server writes the two messages it
//! sends every frame, `tree` and `ops`, with [`write_tree`] and [`write_ops`]
//! instead: they take what the server keeps as iterators and write it
//! directly, so a frame's changes are never gathered into a message first.
//! What they write reads back as [`ServerMessage::Tree`] and
//! [`ServerMessage::Ops`], byte for byte what [`encode_line`] writes for them.

use serde::de::DeserializeOwned;
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

use crate::message::{ClientHello, ClientMessage, ServerHello, ServerMessage};
use crate::tree::{Element, FileEntry, Instance, Op};

/// The longest line either side sends or reads, without its `\n`.
pub const MAX_LINE: usize = 1 << 20;

/// A message that could not be written as a line.
#[derive(Debug)]
pub enum EncodeError {
    /// It did not serialize.
    Json(serde_json::Error),
    /// It came to more than [`MAX_LINE`] bytes.
    TooLong {
        /// Its length.
        len: usize,
    },
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(e) => write!(f, "the message did not serialize: {e}"),
            Self::TooLong { len } => write!(
                f,
                "the message is {len} bytes, over the {MAX_LINE} a line may have"
            ),
        }
    }
}

impl std::error::Error for EncodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(e) => Some(e),
            Self::TooLong { .. } => None,
        }
    }
}

/// Appends `message` to `out` as one line. On an error `out` is left as it
/// was.
///
/// # Errors
///
/// [`EncodeError`] when it does not serialize or is longer than
/// [`MAX_LINE`].
pub fn encode_line<T: Serialize + ?Sized>(
    message: &T,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let start = out.len();
    if let Err(e) = serde_json::to_writer(&mut *out, message) {
        out.truncate(start);
        return Err(EncodeError::Json(e));
    }
    let len = out.len() - start;
    if len > MAX_LINE {
        out.truncate(start);
        return Err(EncodeError::TooLong { len });
    }
    out.push(b'\n');
    Ok(())
}

/// Serializes an iterator as a sequence. Serializing takes `&self`, so the
/// iterator is cloned for it: the iterators passed here walk what the server
/// keeps and are cheap to clone.
struct Seq<I>(I);

impl<I> Serialize for Seq<I>
where
    I: Iterator + Clone,
    I::Item: Serialize,
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.clone())
    }
}

/// The fields of a `tree` message, as [`write_tree`] takes them.
struct TreeOut<'i, N, E> {
    id: Option<u64>,
    frame: u64,
    window: Option<[f32; 2]>,
    names: Seq<N>,
    instances: &'i [Instance],
    elements: Seq<E>,
}

impl<'n, 'e, N, E> Serialize for TreeOut<'_, N, E>
where
    N: Iterator<Item = &'n str> + Clone,
    E: Iterator<Item = Element<'e>> + Clone,
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("Tree", 7)?;
        s.serialize_field("t", "tree")?;
        if let Some(id) = self.id {
            s.serialize_field("id", &id)?;
        }
        s.serialize_field("frame", &self.frame)?;
        if let Some(window) = &self.window {
            s.serialize_field("window", window)?;
        }
        s.serialize_field("names", &self.names)?;
        s.serialize_field("instances", self.instances)?;
        s.serialize_field("elements", &self.elements)?;
        s.end()
    }
}

/// Appends a `tree` message to `out` as one line: the answer to the `watch`
/// `id`, when it answers one, the window's size when it is known, with the
/// whole names table, every instance and every element, a parent before its
/// children.
///
/// # Errors
///
/// As [`encode_line`].
pub fn write_tree<'n, 'e, N, E>(
    id: Option<u64>,
    frame: u64,
    window: Option<[f32; 2]>,
    names: N,
    instances: &[Instance],
    elements: E,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError>
where
    N: IntoIterator<Item = &'n str>,
    N::IntoIter: Clone,
    E: IntoIterator<Item = Element<'e>>,
    E::IntoIter: Clone,
{
    encode_line(
        &TreeOut {
            id,
            frame,
            window,
            names: Seq(names.into_iter()),
            instances,
            elements: Seq(elements.into_iter()),
        },
        out,
    )
}

/// The fields of an `ops` message, as [`write_ops`] takes them.
struct OpsOut<'i, N, O> {
    frame: u64,
    window: Option<[f32; 2]>,
    names: Option<Seq<N>>,
    instances: Option<&'i [Instance]>,
    ops: Seq<O>,
}

impl<'n, 'o, N, O> Serialize for OpsOut<'_, N, O>
where
    N: Iterator<Item = &'n str> + Clone,
    O: Iterator<Item = Op<'o>> + Clone,
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("Ops", 6)?;
        s.serialize_field("t", "ops")?;
        s.serialize_field("frame", &self.frame)?;
        if let Some(window) = &self.window {
            s.serialize_field("window", window)?;
        }
        if let Some(names) = &self.names {
            s.serialize_field("names", names)?;
        }
        if let Some(instances) = self.instances {
            s.serialize_field("instances", instances)?;
        }
        s.serialize_field("ops", &self.ops)?;
        s.end()
    }
}

/// Appends an `ops` message to `out` as one line: the window's size when it
/// changed, the names appended to the table (left out when there are none), every instance when they changed,
/// and the operations in the order [`Op`] gives.
///
/// # Errors
///
/// As [`encode_line`].
pub fn write_ops<'n, 'o, N, O>(
    frame: u64,
    window: Option<[f32; 2]>,
    names: N,
    instances: Option<&[Instance]>,
    ops: O,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError>
where
    N: IntoIterator<Item = &'n str>,
    N::IntoIter: ExactSizeIterator + Clone,
    O: IntoIterator<Item = Op<'o>>,
    O::IntoIter: Clone,
{
    let names = names.into_iter();
    encode_line(
        &OpsOut {
            frame,
            window,
            names: (names.len() > 0).then_some(Seq(names)),
            instances,
            ops: Seq(ops.into_iter()),
        },
        out,
    )
}

/// The fields of a `files` message, as [`write_files`] takes them.
struct FilesOut<F>(Seq<F>);

impl<'f, F> Serialize for FilesOut<F>
where
    F: Iterator<Item = FileEntry<'f>> + Clone,
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("Files", 2)?;
        s.serialize_field("t", "files")?;
        s.serialize_field("files", &self.0)?;
        s.end()
    }
}

/// Appends a `files` message to `out` as one line.
///
/// # Errors
///
/// As [`encode_line`].
pub fn write_files<'f, F>(files: F, out: &mut Vec<u8>) -> Result<(), EncodeError>
where
    F: IntoIterator<Item = FileEntry<'f>>,
    F::IntoIter: Clone,
{
    encode_line(&FilesOut(Seq(files.into_iter())), out)
}

/// The server's `hello`, written from a borrow: what [`write_hello`]
/// writes is byte for byte [`ServerMessage::Hello`].
#[derive(Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum HelloOut<'h> {
    Hello(&'h ServerHello),
}

/// Appends the server's `hello` to `out` as one line.
///
/// # Errors
///
/// As [`encode_line`].
pub fn write_hello(hello: &ServerHello, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    encode_line(&HelloOut::Hello(hello), out)
}

/// The client's `hello`, written from a borrow: byte for byte
/// [`ClientMessage::Hello`].
#[derive(Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum ClientHelloOut<'h> {
    Hello(&'h ClientHello),
}

/// Appends a client's `hello` to `out` as one line.
///
/// # Errors
///
/// As [`encode_line`].
pub fn write_client_hello(hello: &ClientHello, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    encode_line(&ClientHelloOut::Hello(hello), out)
}

/// A line read: a message this version knows, or the `t` of one it does not.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming<T> {
    /// A message this version knows.
    Message(T),
    /// A message it does not, by its `t`. The server answers it with
    /// `unknown`; a client skips it.
    Unknown(String),
}

/// A line that did not read as a message.
#[derive(Debug)]
pub enum DecodeError {
    /// It is not a JSON object with a string `t`.
    NoTag(serde_json::Error),
    /// Its `t` names a message this version knows, and the rest of it does not
    /// read as that message.
    Malformed {
        /// The `t`.
        tag: String,
        /// What did not read.
        error: serde_json::Error,
    },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTag(e) => write!(f, "the line is not a message with a `t`: {e}"),
            Self::Malformed { tag, error } => {
                write!(f, "the `{tag}` message did not read: {error}")
            }
        }
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NoTag(e) | Self::Malformed { error: e, .. } => Some(e),
        }
    }
}

#[derive(serde::Deserialize)]
struct Tag {
    t: String,
}

/// Reads `line` as a `T`, parsing it once when it is one. Only a line that is
/// not is parsed again, for its `t`, to tell a message this version does not
/// know from one that is malformed.
fn decode<T: DeserializeOwned>(line: &[u8], known: &[&str]) -> Result<Incoming<T>, DecodeError> {
    let error = match serde_json::from_slice(line) {
        Ok(message) => return Ok(Incoming::Message(message)),
        Err(error) => error,
    };
    let Tag { t } = serde_json::from_slice(line).map_err(DecodeError::NoTag)?;
    if known.contains(&t.as_str()) {
        Err(DecodeError::Malformed { tag: t, error })
    } else {
        Ok(Incoming::Unknown(t))
    }
}

/// Reads one line a client sent, without its `\n`.
///
/// # Errors
///
/// [`DecodeError`] when the line is not a message, or is a known message
/// that does not read.
pub fn decode_client(line: &[u8]) -> Result<Incoming<ClientMessage>, DecodeError> {
    decode(line, ClientMessage::TAGS)
}

/// Reads one line the server sent, without its `\n`.
///
/// # Errors
///
/// [`DecodeError`] when the line is not a message, or is a known message
/// that does not read.
pub fn decode_server(line: &[u8]) -> Result<Incoming<ServerMessage>, DecodeError> {
    decode(line, ServerMessage::TAGS)
}

/// More than [`MAX_LINE`] bytes arrived with no `\n` among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineTooLong;

impl std::fmt::Display for LineTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a line is longer than {MAX_LINE} bytes")
    }
}

impl std::error::Error for LineTooLong {}

/// Splits the bytes a connection delivers into lines, whatever the chunks
/// they arrive in. It does no reading itself, so it serves a blocking client
/// and the server's async one alike.
#[derive(Debug, Default)]
pub struct LineBuffer {
    buf: Vec<u8>,
    /// Where the next line starts.
    start: usize,
    /// How far a `\n` has been looked for.
    scanned: usize,
}

impl LineBuffer {
    /// An empty buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes that arrived.
    pub fn extend(&mut self, bytes: &[u8]) {
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.scanned -= self.start;
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole line, without its `\n`, or `None` until more bytes
    /// arrive.
    ///
    /// # Errors
    ///
    /// [`LineTooLong`] when the line passes [`MAX_LINE`]; the connection
    /// should then be closed, since where the next line starts is unknown.
    pub fn next_line(&mut self) -> Result<Option<&[u8]>, LineTooLong> {
        let from = self.scanned.max(self.start);
        if let Some(at) = self.buf[from..].iter().position(|&b| b == b'\n') {
            let end = from + at;
            if end - self.start > MAX_LINE {
                return Err(LineTooLong);
            }
            let start = self.start;
            self.start = end + 1;
            self.scanned = self.start;
            Ok(Some(&self.buf[start..end]))
        } else {
            self.scanned = self.buf.len();
            if self.buf.len() - self.start > MAX_LINE {
                Err(LineTooLong)
            } else {
                Ok(None)
            }
        }
    }

    /// Bytes held that are not yet a whole line.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.buf.len() - self.start
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;
    use crate::message::Watch;
    use crate::tree::{Ops, Origin, Span, Tree};

    fn element(handle: u32, text: &'static str) -> Element<'static> {
        Element {
            handle,
            parent: 0,
            kind: 1,
            inst: 2,
            span: Some(Span {
                file: 0,
                start: 4,
                end: 9,
            }),
            rect: [1.0, 2.0, 3.0, 4.0],
            text: Cow::Borrowed(text),
            row: None,
        }
    }

    #[test]
    fn a_line_ends_in_a_newline() {
        let mut out = Vec::new();
        encode_line(&ServerMessage::Bye, &mut out).unwrap();
        assert_eq!(out, b"{\"t\":\"bye\"}\n");
    }

    #[test]
    fn a_message_over_the_limit_is_not_written() {
        let mut out = b"kept".to_vec();
        let big = ServerMessage::Unknown {
            of: "x".repeat(MAX_LINE),
        };
        assert!(matches!(
            encode_line(&big, &mut out),
            Err(EncodeError::TooLong { .. })
        ));
        assert_eq!(out, b"kept");
    }

    #[test]
    fn a_streamed_tree_is_the_tree_message() {
        let tree = Tree {
            id: Some(4),
            frame: 7,
            window: Some([1100.0, 720.5]),
            names: vec!["Column".into(), "Text".into()],
            instances: vec![Instance {
                id: 1,
                parent: 0,
                view: 0,
                call: None,
            }],
            elements: vec![
                element(1, ""),
                Element {
                    row: Some(crate::tree::Row { of: None, slot: 2 }),
                    ..element(2, "Low \"stock\"")
                },
            ],
        };
        let mut streamed = Vec::new();
        write_tree(
            tree.id,
            tree.frame,
            tree.window,
            tree.names.iter().map(String::as_str),
            &tree.instances,
            tree.elements.iter().cloned(),
            &mut streamed,
        )
        .unwrap();
        let mut whole = Vec::new();
        encode_line(&ServerMessage::Tree(tree.clone()), &mut whole).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&streamed),
            String::from_utf8_lossy(&whole)
        );
        let line = streamed.strip_suffix(b"\n").unwrap();
        assert_eq!(
            decode_server(line).unwrap(),
            Incoming::Message(ServerMessage::Tree(tree))
        );
    }

    #[test]
    fn streamed_ops_are_the_ops_message() {
        let cases = [
            Ops {
                frame: 3,
                window: Some([800.0, 600.0]),
                names: vec!["Image".into()],
                instances: Some(vec![]),
                ops: vec![Op::Add(element(5, "x")), Op::Remove(2)],
            },
            Ops {
                frame: 4,
                ops: vec![Op::Text(5, Cow::Borrowed("y"))],
                ..Ops::default()
            },
        ];
        for ops in cases {
            let mut streamed = Vec::new();
            write_ops(
                ops.frame,
                ops.window,
                ops.names.iter().map(String::as_str),
                ops.instances.as_deref(),
                ops.ops.iter().cloned(),
                &mut streamed,
            )
            .unwrap();
            let mut whole = Vec::new();
            encode_line(&ServerMessage::Ops(ops.clone()), &mut whole).unwrap();
            assert_eq!(
                String::from_utf8_lossy(&streamed),
                String::from_utf8_lossy(&whole)
            );
        }
    }

    #[test]
    fn streamed_files_are_the_files_message() {
        let files = vec![
            FileEntry {
                path: "src/main.byd".into(),
                origin: Origin::Project,
            },
            FileEntry {
                path: "kit/src/mark.byd".into(),
                origin: Origin::Package("kit".into()),
            },
        ];
        let mut streamed = Vec::new();
        write_files(files.iter().cloned(), &mut streamed).unwrap();
        let mut whole = Vec::new();
        encode_line(&ServerMessage::Files { files }, &mut whole).unwrap();
        assert_eq!(streamed, whole);
    }

    #[test]
    fn hellos_written_from_a_borrow_are_the_hello_messages() {
        let server = crate::message::ServerHello {
            protocol: crate::PROTOCOL,
            byard: "0.2.0".into(),
            app: "a".into(),
            pid: 7,
            project: "/p".into(),
            entry: "src/main.byd".into(),
            encodings: vec!["json".into()],
            features: vec![crate::Feature::Tree],
        };
        let mut borrowed = Vec::new();
        write_hello(&server, &mut borrowed).unwrap();
        let mut whole = Vec::new();
        encode_line(&ServerMessage::Hello(server.clone()), &mut whole).unwrap();
        assert_eq!(borrowed, whole);

        let client = ClientHello::new("t", "1", vec![crate::Feature::Tree]);
        let mut borrowed = Vec::new();
        write_client_hello(&client, &mut borrowed).unwrap();
        let mut whole = Vec::new();
        encode_line(&ClientMessage::Hello(client.clone()), &mut whole).unwrap();
        assert_eq!(borrowed, whole);
    }

    #[test]
    fn an_unknown_message_is_named_not_failed() {
        assert_eq!(
            decode_client(br#"{"t":"teleport","to":"mars"}"#).unwrap(),
            Incoming::Unknown("teleport".into())
        );
    }

    #[test]
    fn a_known_message_with_extra_fields_still_reads() {
        let m = decode_client(br#"{"t":"watch","id":7,"what":"tree","since":"a later minor"}"#)
            .unwrap();
        assert_eq!(
            m,
            Incoming::Message(ClientMessage::Watch {
                id: 7,
                what: Watch::Tree,
                key: None
            })
        );
    }

    #[test]
    fn a_known_message_missing_a_field_is_malformed() {
        assert!(matches!(
            decode_client(br#"{"t":"watch","what":"tree"}"#),
            Err(DecodeError::Malformed { .. })
        ));
        assert!(matches!(
            decode_client(b"[1,2]"),
            Err(DecodeError::NoTag(_))
        ));
        assert!(matches!(
            decode_client(b"not json"),
            Err(DecodeError::NoTag(_))
        ));
    }

    #[test]
    fn lines_split_across_chunks_come_out_whole() {
        let mut lines = LineBuffer::new();
        lines.extend(b"{\"a\":1}\n{\"b\"");
        assert_eq!(lines.next_line().unwrap(), Some(&b"{\"a\":1}"[..]));
        assert_eq!(lines.next_line().unwrap(), None);
        lines.extend(b":2}\n\n");
        assert_eq!(lines.next_line().unwrap(), Some(&b"{\"b\":2}"[..]));
        assert_eq!(lines.next_line().unwrap(), Some(&b""[..]));
        assert_eq!(lines.next_line().unwrap(), None);
        assert_eq!(lines.pending(), 0);
    }

    #[test]
    fn a_line_over_the_limit_is_refused_before_it_ends() {
        let mut lines = LineBuffer::new();
        lines.extend(&vec![b'x'; MAX_LINE]);
        assert_eq!(lines.next_line(), Ok(None));
        lines.extend(b"x");
        assert_eq!(lines.next_line(), Err(LineTooLong));
    }

    #[test]
    fn a_line_at_the_limit_is_read() {
        let mut lines = LineBuffer::new();
        let mut bytes = vec![b'x'; MAX_LINE];
        bytes.push(b'\n');
        lines.extend(&bytes);
        assert_eq!(lines.next_line().unwrap().map(<[u8]>::len), Some(MAX_LINE));
    }
}
