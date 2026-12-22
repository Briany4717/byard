//! One message of the language server's base protocol: `Content-Length`
//! and the other headers, a blank line, then a JSON-RPC body.
//!
//! The editor's side of `byld-lsp` reads and writes these through
//! `lsp_server::Message::read` and `write`, which block. The channel's
//! endpoint is read and written on a runtime instead (see [`transport`]),
//! so this is the same framing over tokio's streams, with the same
//! [`Message`] type.
//!
//! [`transport`]: crate::transport

use std::io;

use lsp_server::Message;
use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The largest body read. A message carries at most a document's text and
/// an edit of it; one larger than this is not a message of the channel, and
/// is not read into memory.
pub const MAX_BODY: usize = 32 * 1024 * 1024;

/// The longest header line read.
const MAX_HEADER: u64 = 1024;

/// The most header lines before the blank one.
const MAX_HEADERS: usize = 8;

fn invalid(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// Reads the next message from `from`. `None` when the stream ended between
/// two messages.
///
/// # Errors
///
/// The stream's own error, or [`io::ErrorKind::InvalidData`] for headers
/// without a length, a body over [`MAX_BODY`], a stream that ends inside a
/// message, or a body that is not a JSON-RPC message.
pub async fn read<R: AsyncBufRead + Unpin>(from: &mut R) -> io::Result<Option<Message>> {
    let mut length = None;
    let mut line = String::new();
    let mut lines = 0;
    loop {
        line.clear();
        let n = (&mut *from).take(MAX_HEADER).read_line(&mut line).await?;
        if n == 0 {
            return if lines == 0 {
                Ok(None)
            } else {
                Err(invalid("the stream ended inside a message's headers"))
            };
        }
        if !line.ends_with('\n') {
            return Err(invalid("a header line is longer than 1 KiB"));
        }
        lines += 1;
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if lines > MAX_HEADERS {
            return Err(invalid("a message has too many headers"));
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let value = value.trim();
                length = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| invalid(format!("`{value}` is not a length")))?,
                );
            }
        }
    }
    let length = length.ok_or_else(|| invalid("a message has no Content-Length"))?;
    if length > MAX_BODY {
        return Err(invalid(format!(
            "a message of {length} bytes is over the {MAX_BODY} the channel reads"
        )));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body).await.map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            invalid("the stream ended inside a message's body")
        } else {
            e
        }
    })?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| invalid(format!("a body is not a JSON-RPC message: {e}")))
}

/// What goes on the wire: the message with `"jsonrpc": "2.0"`, which
/// [`Message`] leaves to whoever writes it.
#[derive(Serialize)]
struct Wire<'a> {
    jsonrpc: &'static str,
    #[serde(flatten)]
    message: &'a Message,
}

/// `message` framed: its headers and its body.
///
/// # Errors
///
/// When the message does not serialize (a parameter that is not JSON).
pub fn encode(message: &Message) -> io::Result<Vec<u8>> {
    let body = serde_json::to_vec(&Wire {
        jsonrpc: "2.0",
        message,
    })
    .map_err(io::Error::other)?;
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    Ok(out)
}

/// Writes `message` to `to` and flushes it.
///
/// # Errors
///
/// As [`encode`], or the stream's own error.
pub async fn write<W: AsyncWrite + Unpin>(to: &mut W, message: &Message) -> io::Result<()> {
    to.write_all(&encode(message)?).await?;
    to.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_server::{Notification, Request, RequestId};
    use tokio::io::BufReader;

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn a_message_reads_back_as_written() {
        let request = Message::Request(Request::new(
            RequestId::from(7),
            "byld/hello".into(),
            serde_json::json!({ "channel": [1, 0] }),
        ));
        let note = Message::Notification(Notification::new(
            "byld/didClose".into(),
            serde_json::json!({ "uri": "file:///a.byd" }),
        ));
        let mut bytes = encode(&request).unwrap();
        bytes.extend(encode(&note).unwrap());
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("Content-Length: "), "{text}");
        assert!(text.contains(r#""jsonrpc":"2.0""#), "{text}");
        run(async {
            let mut from = BufReader::new(bytes.as_slice());
            match read(&mut from).await.unwrap() {
                Some(Message::Request(r)) => {
                    assert_eq!(r.method, "byld/hello");
                    assert_eq!(r.id, RequestId::from(7));
                }
                other => panic!("{other:?}"),
            }
            match read(&mut from).await.unwrap() {
                Some(Message::Notification(n)) => assert_eq!(n.method, "byld/didClose"),
                other => panic!("{other:?}"),
            }
            assert!(read(&mut from).await.unwrap().is_none());
        });
    }

    #[test]
    fn what_is_not_a_message_is_refused_without_reading_it() {
        let cases: [&[u8]; 5] = [
            b"Content-Type: x\r\n\r\n{}",
            b"Content-Length: 99999999999\r\n\r\n",
            b"Content-Length: 10\r\n\r\n{}",
            b"Content-Length: 2\r\n\r\n[]",
            b"Content-Length: 2\r\n",
        ];
        run(async {
            for case in cases {
                let mut from = BufReader::new(case);
                let error = read(&mut from).await.unwrap_err();
                assert_eq!(
                    error.kind(),
                    io::ErrorKind::InvalidData,
                    "{}",
                    String::from_utf8_lossy(case)
                );
            }
            let long = vec![b'x'; 2000];
            let mut from = BufReader::new(long.as_slice());
            assert!(read(&mut from).await.is_err());
        });
    }
}
