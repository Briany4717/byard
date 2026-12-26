//! Wire framing, encoders, and decoders for process controllers (RFC-0080 §14).
//!
//! Messages are UTF-8 JSON objects, one per line, terminated by `\n`. Lines
//! longer than [`MAX_LINE_BYTES`] are rejected without unbounded allocation.

use std::io::{self, BufRead, Write};

use serde_json::{Map, Value};

use crate::bridge::HostValue;

/// The protocol version spoken by this app: `[major, minor]`.
pub const PROTOCOL_VERSION: [u16; 2] = [1, 0];

/// Maximum length of a single JSON line (excluding the trailing newline).
pub const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// Negotiates a protocol version between app and peer (RFC-0080 §14 / RFC-0077 §1).
///
/// Majors must match; otherwise returns `None`. When they match, returns the
/// lower minor version.
#[must_use]
pub const fn negotiate_version(app: [u16; 2], peer: [u16; 2]) -> Option<[u16; 2]> {
    if app[0] != peer[0] {
        return None;
    }
    let minor = if app[1] < peer[1] { app[1] } else { peer[1] };
    Some([app[0], minor])
}

/// Outcome of reading a single bounded line from a peer stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadLine {
    /// A complete line terminated by `\n` (trailing `\r` stripped).
    Line,
    /// The line exceeded `limit` bytes before a newline was found.
    TooLong,
    /// EOF was reached after reading some bytes with no trailing `\n`.
    Truncated,
    /// EOF was reached cleanly with no bytes read.
    Eof,
}

/// Reads one `\n`-terminated line into `buf`, rejecting lines longer than
/// `limit` bytes excluding the optional `\r` and final newline.
///
/// Strips a single trailing `\r` when present (`\r\n`). Leaves `buf` cleared on
/// [`ReadLine::Eof`].
pub fn read_line_limited<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    limit: usize,
) -> io::Result<ReadLine> {
    buf.clear();
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return if buf.is_empty() {
                Ok(ReadLine::Eof)
            } else {
                Ok(ReadLine::Truncated)
            };
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            let payload = buf.len().saturating_add(pos);
            let crlf = if pos == 0 {
                buf.last()
            } else {
                chunk.get(pos - 1)
            } == Some(&b'\r');
            if payload.saturating_sub(usize::from(crlf)) > limit {
                reader.consume(pos + 1);
                buf.clear();
                return Ok(ReadLine::TooLong);
            }
            buf.extend_from_slice(&chunk[..pos]);
            reader.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(ReadLine::Line);
        }
        let len = chunk.len();
        let payload = buf.len().saturating_add(len);
        if payload.saturating_sub(usize::from(chunk.last() == Some(&b'\r'))) > limit {
            reader.consume(len);
            buf.clear();
            return Ok(ReadLine::TooLong);
        }
        buf.extend_from_slice(chunk);
        reader.consume(len);
    }
}

/// Decoded `hello` handshake reply from a process controller.
#[derive(Debug, PartialEq, Eq)]
pub struct PeerHello {
    /// The peer's protocol version `[major, minor]`.
    pub protocol: [u16; 2],
    /// Optional SDK identification string.
    pub sdk: Option<String>,
    /// The serialized JSON object for the controller's descriptor.
    pub descriptor_json: String,
}

/// Decoded runtime message from a process controller.
#[derive(Debug, PartialEq)]
pub enum PeerMessage {
    /// One-shot call succeeded.
    Ok {
        /// Call wire id.
        id: u64,
        /// Raw JSON return value (validated against the descriptor before delivery).
        value: Value,
    },
    /// Stream produced one item.
    Item {
        /// Stream wire id.
        id: u64,
        /// Raw JSON item value (validated against the descriptor before delivery).
        value: Value,
    },
    /// Stream ended normally.
    Done {
        /// Stream wire id.
        id: u64,
    },
    /// Call or stream failed.
    Err {
        /// Call or stream wire id.
        id: u64,
        /// Error record with `kind`, `message`, and any extra fields preserved.
        error: HostValue,
    },
    /// Peer reported that it did not recognize a message tag we sent.
    Unknown {
        /// The unrecognized tag.
        of: String,
    },
    /// A valid JSON message whose string `t` tag this app does not know.
    ///
    /// The app replies with `unknown { of: tag }` and keeps the connection open.
    Unrecognized {
        /// The unrecognized tag.
        tag: String,
    },
}

fn finish_bytes(mut out: Vec<u8>) -> Result<Vec<u8>, String> {
    if out.len() > MAX_LINE_BYTES {
        return Err(format!(
            "encoded message is {} bytes, exceeding limit of {MAX_LINE_BYTES} bytes",
            out.len()
        ));
    }
    out.push(b'\n');
    Ok(out)
}

/// Encodes the app's opening `hello` message.
pub fn encode_hello(
    byard_version: &str,
    controller: &str,
    digest: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(br#"{"t":"hello","protocol":["#);
    let _ = write!(out, "{},{}", PROTOCOL_VERSION[0], PROTOCOL_VERSION[1]);
    out.extend_from_slice(br#"],"byard":"#);
    serde_json::to_writer(&mut out, byard_version)
        .map_err(|e| format!("failed to encode JSON: {e}"))?;
    out.extend_from_slice(br#","controller":"#);
    serde_json::to_writer(&mut out, controller)
        .map_err(|e| format!("failed to encode JSON: {e}"))?;
    if let Some(d) = digest {
        out.extend_from_slice(br#","digest":"#);
        serde_json::to_writer(&mut out, d).map_err(|e| format!("failed to encode JSON: {e}"))?;
    }
    out.push(b'}');
    finish_bytes(out)
}

/// Encodes a `start` message for a call (`credit: None`) or stream (`credit: Some(n)`).
pub fn encode_start(
    id: u64,
    method: &str,
    args: &[Value],
    credit: Option<u32>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(br#"{"t":"start","id":"#);
    let _ = write!(out, "{id}");
    out.extend_from_slice(br#","method":"#);
    serde_json::to_writer(&mut out, method).map_err(|e| format!("failed to encode JSON: {e}"))?;
    out.extend_from_slice(br#","args":"#);
    serde_json::to_writer(&mut out, args).map_err(|e| format!("failed to encode JSON: {e}"))?;
    if let Some(n) = credit {
        let _ = write!(out, r#","credit":{n}"#);
    }
    out.push(b'}');
    finish_bytes(out)
}

/// Encodes a `credit` replenishment message for a stream.
pub fn encode_credit(id: u64, n: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(48);
    let _ = write!(out, r#"{{"t":"credit","id":{id},"n":{n}}}"#);
    finish_bytes(out)
}

/// Encodes a `cancel` message for an in-flight call or stream.
pub fn encode_cancel(id: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(32);
    let _ = write!(out, r#"{{"t":"cancel","id":{id}}}"#);
    finish_bytes(out)
}

/// Encodes the graceful shutdown `bye` message.
pub fn encode_bye() -> Result<Vec<u8>, String> {
    finish_bytes(br#"{"t":"bye"}"#.to_vec())
}

/// Encodes an `unknown` response for an unrecognized message tag.
pub fn encode_unknown(of: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(br#"{"t":"unknown","of":"#);
    serde_json::to_writer(&mut out, of).map_err(|e| format!("failed to encode JSON: {e}"))?;
    out.push(b'}');
    finish_bytes(out)
}

fn parse_object(line: &[u8]) -> Result<Map<String, Value>, String> {
    let text = std::str::from_utf8(line).map_err(|e| format!("invalid UTF-8: {e}"))?;
    let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("expected JSON object".to_owned()),
    }
}

fn take_string(map: &mut Map<String, Value>, key: &str, msg: &str) -> Result<String, String> {
    match map.remove(key) {
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(format!("`{msg}` field `{key}` must be a string")),
        None => Err(format!("`{msg}` missing required field `{key}`")),
    }
}

fn take_u64(map: &mut Map<String, Value>, key: &str, msg: &str) -> Result<u64, String> {
    match map.remove(key) {
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| format!("`{msg}` field `{key}` must be a non-negative integer")),
        Some(_) => Err(format!("`{msg}` field `{key}` must be an integer")),
        None => Err(format!("`{msg}` missing required field `{key}`")),
    }
}

fn parse_version(value: Option<Value>) -> Result<[u16; 2], String> {
    let Some(Value::Array(items)) = value else {
        return Err("`hello` field `protocol` must be a two-element integer array".to_owned());
    };
    if items.len() != 2 {
        return Err("`hello` field `protocol` must have exactly two elements".to_owned());
    }
    let major = items[0]
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .ok_or_else(|| "`hello` protocol major must be a u16".to_owned())?;
    let minor = items[1]
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .ok_or_else(|| "`hello` protocol minor must be a u16".to_owned())?;
    Ok([major, minor])
}

/// Decodes a peer's `hello` handshake line.
pub fn decode_hello(line: &[u8]) -> Result<PeerHello, String> {
    let mut map = parse_object(line)?;
    let tag = take_string(&mut map, "t", "hello")?;
    if tag != "hello" {
        return Err(format!("expected `hello`, got `{tag}`"));
    }
    let protocol = parse_version(map.remove("protocol"))?;
    let sdk = match map.remove("sdk") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(_) => return Err("`hello` field `sdk` must be a string".to_owned()),
    };
    let descriptor_json = match map.remove("descriptor") {
        Some(obj @ Value::Object(_)) => serde_json::to_string(&obj)
            .map_err(|e| format!("failed to serialize descriptor: {e}"))?,
        Some(_) => return Err("`hello` field `descriptor` must be a JSON object".to_owned()),
        None => return Err("`hello` missing required field `descriptor`".to_owned()),
    };
    Ok(PeerHello {
        protocol,
        sdk,
        descriptor_json,
    })
}

/// Decodes a runtime message line from a peer.
///
/// Extra unknown fields on known messages are ignored. Unknown string `t` tags
/// decode to [`PeerMessage::Unrecognized`] so the caller can reply with
/// `unknown` without closing the connection.
pub fn decode_peer_message(line: &[u8]) -> Result<PeerMessage, String> {
    let mut map = parse_object(line)?;
    let tag = take_string(&mut map, "t", "message")?;
    match tag.as_str() {
        "ok" => {
            let id = take_u64(&mut map, "id", "ok")?;
            let value = map
                .remove("value")
                .ok_or_else(|| "`ok` missing required field `value`".to_owned())?;
            Ok(PeerMessage::Ok { id, value })
        }
        "item" => {
            let id = take_u64(&mut map, "id", "item")?;
            let value = map
                .remove("value")
                .ok_or_else(|| "`item` missing required field `value`".to_owned())?;
            Ok(PeerMessage::Item { id, value })
        }
        "done" => {
            let id = take_u64(&mut map, "id", "done")?;
            Ok(PeerMessage::Done { id })
        }
        "err" => {
            let id = take_u64(&mut map, "id", "err")?;
            let Some(Value::Object(mut err_map)) = map.remove("error") else {
                return Err("`err` field `error` must be an object".to_owned());
            };
            let kind = take_string(&mut err_map, "kind", "err.error")?;
            let message = take_string(&mut err_map, "message", "err.error")?;
            let mut fields = Vec::with_capacity(err_map.len() + 2);
            fields.push(("kind".to_owned(), HostValue::Str(kind)));
            fields.push(("message".to_owned(), HostValue::Str(message)));
            for (k, v) in err_map {
                fields.push((k, super::value::json_to_host_raw(v)));
            }
            Ok(PeerMessage::Err {
                id,
                error: HostValue::Record(fields),
            })
        }
        "unknown" => {
            let of = take_string(&mut map, "of", "unknown")?;
            Ok(PeerMessage::Unknown { of })
        }
        _ => Ok(PeerMessage::Unrecognized { tag }),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn version_negotiation() {
        assert_eq!(negotiate_version([1, 0], [1, 0]), Some([1, 0]));
        assert_eq!(negotiate_version([1, 2], [1, 0]), Some([1, 0]));
        assert_eq!(negotiate_version([1, 0], [1, 5]), Some([1, 0]));
        assert_eq!(negotiate_version([1, 0], [2, 0]), None);
        assert_eq!(negotiate_version([2, 0], [1, 9]), None);
    }

    #[test]
    fn read_line_handles_lf_crlf_eof_truncated_and_too_long() {
        let mut cursor = Cursor::new(b"one\ntwo\r\nthree".as_slice());
        let mut buf = Vec::new();

        assert_eq!(
            read_line_limited(&mut cursor, &mut buf, 16).ok(),
            Some(ReadLine::Line)
        );
        assert_eq!(buf, b"one");

        assert_eq!(
            read_line_limited(&mut cursor, &mut buf, 16).ok(),
            Some(ReadLine::Line)
        );
        assert_eq!(buf, b"two");

        assert_eq!(
            read_line_limited(&mut cursor, &mut buf, 16).ok(),
            Some(ReadLine::Truncated)
        );
        assert_eq!(buf, b"three");

        assert_eq!(
            read_line_limited(&mut cursor, &mut buf, 16).ok(),
            Some(ReadLine::Eof)
        );
        assert_eq!(buf, [] as [u8; 0]);

        for capacity in [1, 3, 4, 5] {
            let mut reader = std::io::BufReader::with_capacity(capacity, &b"abc\r\n"[..]);
            assert_eq!(
                read_line_limited(&mut reader, &mut buf, 3).unwrap(),
                ReadLine::Line
            );
            assert_eq!(buf, b"abc");
        }
        let mut too_long = Cursor::new(b"0123456789\nok\n".as_slice());
        assert_eq!(
            read_line_limited(&mut too_long, &mut buf, 5).ok(),
            Some(ReadLine::TooLong)
        );
        assert_eq!(buf, [] as [u8; 0]);
    }

    #[test]
    fn encode_and_decode_messages() {
        let hello = encode_hello("0.3.0", "Stock", Some("abc")).ok();
        let Some(bytes) = hello else {
            panic!("encode_hello failed");
        };
        assert_eq!(bytes.last(), Some(&b'\n'));
        let parsed: Value = serde_json::from_slice(&bytes[..bytes.len() - 1])
            .unwrap_or_else(|e| panic!("bad json: {e}"));
        assert_eq!(parsed["t"], "hello");
        assert_eq!(parsed["controller"], "Stock");
        assert_eq!(parsed["digest"], "abc");

        let start = encode_start(7, "lowStock", &[], Some(1))
            .unwrap_or_else(|e| panic!("encode_start: {e}"));
        let start_val: Value = serde_json::from_slice(&start[..start.len() - 1])
            .unwrap_or_else(|e| panic!("bad json: {e}"));
        assert_eq!(start_val["id"], 7);
        assert_eq!(start_val["credit"], 1);

        let peer_hello = decode_hello(
            br#"{"t":"hello","protocol":[1,3],"sdk":"py 0.1","extra":true,"descriptor":{"format":[1,0],"name":"Stock","version":1,"methods":{}}}"#,
        )
        .unwrap_or_else(|e| panic!("decode_hello: {e}"));
        assert_eq!(peer_hello.protocol, [1, 3]);
        assert_eq!(peer_hello.sdk.as_deref(), Some("py 0.1"));
        assert!(peer_hello.descriptor_json.contains("\"Stock\""));

        let ok = decode_peer_message(br#"{"t":"ok","id":4,"value":42,"extra":"ignored"}"#)
            .unwrap_or_else(|e| panic!("decode ok: {e}"));
        assert_eq!(
            ok,
            PeerMessage::Ok {
                id: 4,
                value: Value::from(42)
            }
        );

        let err = decode_peer_message(
            br#"{"t":"err","id":5,"error":{"kind":"short","message":"only 1 left","left":1}}"#,
        )
        .unwrap_or_else(|e| panic!("decode err: {e}"));
        assert_eq!(
            err,
            PeerMessage::Err {
                id: 5,
                error: HostValue::Record(vec![
                    ("kind".to_owned(), HostValue::Str("short".to_owned())),
                    (
                        "message".to_owned(),
                        HostValue::Str("only 1 left".to_owned())
                    ),
                    ("left".to_owned(), HostValue::Int(1)),
                ]),
            }
        );

        let unknown = decode_peer_message(br#"{"t":"future_event","payload":123}"#)
            .unwrap_or_else(|e| panic!("decode unrecognized: {e}"));
        assert_eq!(
            unknown,
            PeerMessage::Unrecognized {
                tag: "future_event".to_owned()
            }
        );

        assert!(decode_peer_message(b"not json").is_err());
        assert!(decode_peer_message(b"[]").is_err());
        assert!(decode_peer_message(br#"{"id":1}"#).is_err());
    }
}
