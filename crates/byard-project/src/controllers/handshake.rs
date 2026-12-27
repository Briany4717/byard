//! The initial exchange with a controller in another process (RFC-0080 §14).
//! The caller owns the pipes, runs this on an I/O worker and enforces the
//! startup deadline. Discard the connection on any error.

use std::io::{self, BufRead, Read, Write};

use byard_core::bridge::contract::differences;

use super::{
    Interface, Node, Object, Wrong, digest, json, list_of, number_of, parse_descriptor, text_of,
    wrong,
};

const VERSION: [u16; 2] = [1, 0];
const MAX_LINE: u64 = 64 * 1024 * 1024;

/// A peer whose descriptor satisfies the methods the application uses.
#[derive(Debug)]
pub struct Peer {
    /// The common major and the lower of the two minors.
    pub protocol: [u16; 2],
    /// The SDK's optional identification string.
    pub sdk: Option<String>,
    /// What this instance offers, including any additional methods.
    pub descriptor: Interface,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn read_line(reader: &mut impl BufRead, limit: u64) -> io::Result<String> {
    // Allow both bytes of CRLF, even when reads split the terminator.
    let mut line = String::new();
    reader.take(limit + 2).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(if line.len() as u64 > limit {
            invalid("controller hello exceeds the line limit")
        } else {
            io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete controller hello")
        });
    }
    line.pop();
    if line.ends_with('\r') {
        line.pop();
    }
    if line.len() as u64 > limit {
        return Err(invalid("controller hello exceeds the line limit"));
    }
    Ok(line)
}

fn reply(node: Node<'_>) -> Result<Peer, Wrong> {
    let mut hello = Object::new(node, "controller hello")?;
    if text_of(hello.need("t")?, "message kind")? != "hello" {
        return wrong(0, "expected a controller hello");
    }
    let version = list_of(hello.need("protocol")?, "protocol")?;
    let [major, minor] = version.as_slice() else {
        return wrong(0, "expected a protocol major and minor");
    };
    if number_of(major, "protocol major")? != i64::from(VERSION[0]) {
        return wrong(major.at, "incompatible controller protocol major");
    }
    let Ok(minor) = u16::try_from(number_of(minor, "protocol minor")?) else {
        return wrong(minor.at, "invalid controller protocol minor");
    };
    let sdk = hello.take("sdk").map(|n| text_of(n, "sdk")).transpose()?;
    Ok(Peer {
        protocol: [VERSION[0], VERSION[1].min(minor)],
        sdk,
        descriptor: parse_descriptor(hello.need("descriptor")?)?,
    })
}

/// Send the application's hello, read exactly one reply and compare its
/// descriptor with the project's interface for the methods in `called`.
/// Use a buffered reader that survives this call for subsequent messages.
///
/// # Errors
///
/// Returns the pipe error or rejects a malformed or incompatible reply.
pub fn exchange<'a>(
    writer: &mut impl Write,
    reader: &mut impl BufRead,
    expected: &Interface,
    called: impl IntoIterator<Item = &'a str>,
) -> io::Result<Peer> {
    let hello = serde_json::json!({
        "t": "hello", "protocol": VERSION, "byard": env!("CARGO_PKG_VERSION"),
        "controller": expected.name, "digest": digest(expected),
    });
    serde_json::to_writer(&mut *writer, &hello)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    let line = read_line(reader, MAX_LINE)?;
    let node = json::read(&line).map_err(|(message, _, _)| invalid(message))?;
    let peer = reply(node).map_err(|e| invalid(e.message))?;
    if peer.descriptor.name != expected.name {
        return Err(invalid(format!(
            "expected controller `{}`, received `{}`",
            expected.name, peer.descriptor.name
        )));
    }
    let changes = differences(expected, &peer.descriptor, called, "the project descriptor");
    if let Some(change) = changes.first() {
        return Err(invalid(format!(
            "incompatible controller `{}` ({}): {}",
            expected.name,
            change.method.as_deref().unwrap_or("version"),
            change.what.join(", ")
        )));
    }
    Ok(peer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    const STOCK: &str = r#"{"format":[1,0],"name":"Stock","version":1,"methods":{}}"#;

    #[test]
    fn fragmented_lines_are_bounded_in_bytes() {
        for end in ["\n", "\r\n"] {
            let data = format!("é{end}next\n");
            let mut input = BufReader::with_capacity(1, data.as_bytes());
            assert_eq!(read_line(&mut input, 2).unwrap(), "é");
            assert_eq!(read_line(&mut input, 4).unwrap(), "next");
            assert_eq!(
                read_line(&mut data.as_bytes(), 1).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        for mut line in [b"".as_slice(), b"{}", b"{}\r"] {
            assert_eq!(
                read_line(&mut line, 10).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
    }

    #[test]
    fn hello_uses_the_project_digest_and_preserves_the_next_message() {
        let expected = super::super::parse(STOCK).map_err(|e| e.message).unwrap();
        let mut out = Vec::new();
        let data = format!(r#"{{"t":"hello","protocol":[1,9],"sdk":"test","descriptor":{STOCK}}}"#)
            + "\n{}\n";
        let mut input = BufReader::new(data.as_bytes());
        let peer = exchange(&mut out, &mut input, &expected, []).unwrap();
        assert_eq!(peer.protocol, [1, 0]);
        assert_eq!(peer.sdk.as_deref(), Some("test"));
        assert_eq!(out.last(), Some(&b'\n'));
        let sent: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(sent["controller"], "Stock");
        assert_eq!(sent["digest"], digest(&expected));
        assert_eq!(read_line(&mut input, 2).unwrap(), "{}");
    }

    #[test]
    fn only_methods_called_by_the_project_must_be_present() {
        let expected = super::super::parse(include_str!(
            "../../../../docs/language/controller-contract/controllers/Stock.json"
        ))
        .map_err(|e| e.message)
        .unwrap();
        let reply = format!(r#"{{"t":"hello","protocol":[1,0],"descriptor":{STOCK}}}"#) + "\n";
        exchange(&mut Vec::new(), &mut reply.as_bytes(), &expected, []).unwrap();
        let error =
            exchange(&mut Vec::new(), &mut reply.as_bytes(), &expected, ["list"]).unwrap_err();
        assert!(error.to_string().contains("list"));
    }

    #[test]
    fn rejects_bad_versions_duplicate_fields_and_mismatched_descriptors() {
        let expected = super::super::parse(STOCK).map_err(|e| e.message).unwrap();
        let valid = format!(r#"{{"t":"hello","protocol":[1,0],"descriptor":{STOCK}}}"#) + "\n";
        for data in [
            valid.replace("[1,0],\"descriptor\"", "[2,0],\"descriptor\""),
            valid.replace("[1,0],\"descriptor\"", "[1,-1],\"descriptor\""),
            valid.replace("\"t\":", "\"t\":\"hello\",\"t\":"),
            valid.replace("Stock", "Other"),
            valid.replace("\"version\":1", "\"version\":2"),
            "not JSON\n".to_owned(),
        ] {
            let error = exchange(&mut Vec::new(), &mut data.as_bytes(), &expected, []).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{data}");
        }
    }
}
