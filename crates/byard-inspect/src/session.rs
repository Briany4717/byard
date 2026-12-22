//! One client connection (RFC-0077 §1): admission, the handshake, then a
//! reader that answers the client's requests and a writer that sends its
//! outbox.

use std::rc::Rc;
use std::time::Duration;

use byard_inspect_protocol::codec;
use byard_inspect_protocol::message::{ClientHello, ServerHello};
use byard_inspect_protocol::{
    ClientMessage, DecodeError, Feature, Incoming, JSON, LineBuffer, MAX_LINE, Reason, Refused,
    ServerMessage, Watch, decode_client, encode_line, negotiate,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};

use crate::hub::Hub;
use crate::outbox::Outbox;

/// What every session of one server shares.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) hub: Rc<Hub>,
    pub(crate) hello: ServerHello,
    pub(crate) max_clients: usize,
    pub(crate) client_buffer: usize,
    pub(crate) stalled_after: Duration,
}

/// How many bytes one read asks the connection for.
const READ_CHUNK: usize = 16 * 1024;

/// How long a refusal may take to write before the connection is dropped.
const REFUSAL_WRITE: Duration = Duration::from_secs(1);

fn as_limit(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Writes `message` straight to `stream`, before the connection has an
/// outbox. Returns whether the client took it within `limit`.
async fn write_now<S: AsyncWrite + Unpin>(
    stream: &mut S,
    message: &ServerMessage,
    limit: Duration,
) -> bool {
    let mut line = Vec::new();
    if encode_line(message, &mut line).is_err() {
        return false;
    }
    matches!(
        tokio::time::timeout(limit, stream.write_all(&line)).await,
        Ok(Ok(()))
    )
}

/// Reads the client's first line, its `hello`, within `limit`.
async fn read_hello<S: AsyncRead + Unpin>(
    stream: &mut S,
    lines: &mut LineBuffer,
    limit: Duration,
) -> Result<ClientHello, Refused> {
    let read = async {
        let mut chunk = vec![0u8; READ_CHUNK];
        loop {
            match lines.next_line() {
                Err(_) => return Err(Refused::limit(Reason::Line, as_limit(MAX_LINE))),
                Ok(Some(line)) => {
                    return match decode_client(line) {
                        Ok(Incoming::Message(ClientMessage::Hello(hello))) => Ok(hello),
                        _ => Err(Refused::new(Reason::Handshake)),
                    };
                }
                Ok(None) => {}
            }
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return Err(Refused::new(Reason::Handshake)),
                Ok(n) => lines.extend(&chunk[..n]),
            }
        }
    };
    tokio::time::timeout(limit, read)
        .await
        .unwrap_or_else(|_| Err(Refused::new(Reason::Handshake)))
}

/// What a session may use, from the two `hello`s: the features both list.
/// Refuses a client of another major version, and one that reads no
/// encoding the server writes.
fn agree(server: &ServerHello, client: &ClientHello) -> Result<Vec<Feature>, Refused> {
    if negotiate(server.protocol, client.protocol).is_none() {
        return Err(Refused::protocol(server.protocol, client.protocol));
    }
    if !client.encodings.iter().any(|e| e == JSON) {
        return Err(Refused::new(Reason::Encoding));
    }
    Ok(server
        .features
        .iter()
        .filter(|f| client.features.contains(f))
        .cloned()
        .collect())
}

/// How long a closing connection waits for the client to close its side,
/// reading what it still sends, so the client reads everything it was sent
/// rather than a reset.
const LINGER: Duration = Duration::from_millis(100);

/// Closes the server's side of `stream` and reads what the client still
/// sends until it closes its own, for at most [`LINGER`]. A socket closed
/// with unread bytes in it resets the connection, and the client would lose
/// the last lines it was sent (a refusal, `bye`).
async fn linger<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S) {
    let drain = async {
        let _ = stream.shutdown().await;
        let mut chunk = [0u8; 1024];
        while matches!(stream.read(&mut chunk).await, Ok(n) if n > 0) {}
    };
    let _ = tokio::time::timeout(LINGER, drain).await;
}

/// Runs one connection from accept to close.
pub(crate) async fn run<S>(stream: S, id: u64, session: Rc<Session>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    session.hub.session_started();
    serve(stream, id, &session).await;
    session.hub.session_ended();
}

async fn serve<S>(mut stream: S, id: u64, session: &Session)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let outbox = Rc::new(Outbox::new(session.client_buffer));
    // Counted from the moment it connects, so a burst of connections cannot
    // pass the limit while their handshakes run.
    if session.hub.admit(id, &outbox).is_err() {
        let refused = Refused::limit(Reason::Clients, as_limit(session.max_clients));
        write_now(&mut stream, &ServerMessage::Refused(refused), REFUSAL_WRITE).await;
        linger(&mut stream).await;
        return;
    }
    let mut lines = LineBuffer::new();
    // The app may close during the handshake: the client is still told.
    let agreed = tokio::select! {
        features = handshake(&mut stream, &mut lines, session) => features,
        () = outbox.closed() => None,
    };
    let Some(features) = agreed else {
        if outbox.is_closing() {
            write_now(&mut stream, &ServerMessage::Bye, REFUSAL_WRITE).await;
        }
        session.hub.remove(id);
        linger(&mut stream).await;
        return;
    };
    let (mut reader, mut writer) = tokio::io::split(stream);
    tokio::join!(write_loop(&mut writer, &outbox, session, id), async {
        read_loop(&mut reader, lines, &outbox, session, id, &features).await;
        session.hub.remove(id);
    });
    let mut stream = reader.unsplit(writer);
    linger(&mut stream).await;
}

/// Sends the server's `hello`, reads the client's and agrees on the
/// session's features. A client that cannot have a session is told why.
async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    lines: &mut LineBuffer,
    session: &Session,
) -> Option<Vec<Feature>> {
    let mut hello = Vec::new();
    if codec::write_hello(&session.hello, &mut hello).is_err() {
        return None;
    }
    let sent = tokio::time::timeout(session.stalled_after, stream.write_all(&hello)).await;
    if !matches!(sent, Ok(Ok(()))) {
        return None;
    }
    let agreed = read_hello(stream, lines, session.stalled_after)
        .await
        .and_then(|client| agree(&session.hello, &client));
    match agreed {
        Ok(features) => Some(features),
        Err(refused) => {
            write_now(stream, &ServerMessage::Refused(refused), REFUSAL_WRITE).await;
            None
        }
    }
}

/// Writes the outbox until it closes or the client stops reading for
/// `stalled_after`.
async fn write_loop<S: AsyncWrite>(
    writer: &mut WriteHalf<S>,
    outbox: &Outbox,
    session: &Session,
    id: u64,
) {
    let mut batch = Vec::new();
    while outbox.next_batch(&mut batch).await {
        let wrote = tokio::time::timeout(session.stalled_after, writer.write_all(&batch)).await;
        if !matches!(wrote, Ok(Ok(()))) {
            // An error, or a client that has not read for too long.
            outbox.close();
            return;
        }
        outbox.written();
        if outbox.is_empty() {
            session.hub.drained(id);
        }
    }
}

/// Reads the client's requests until it closes the connection, the line is
/// too long to read on, or the outbox closes.
async fn read_loop<S: AsyncRead>(
    reader: &mut ReadHalf<S>,
    mut lines: LineBuffer,
    outbox: &Outbox,
    session: &Session,
    id: u64,
    features: &[Feature],
) {
    let mut chunk = vec![0u8; READ_CHUNK];
    let mut answer = Vec::new();
    loop {
        loop {
            let line = match lines.next_line() {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(_) => {
                    answer.clear();
                    let refused = Refused::limit(Reason::Line, as_limit(MAX_LINE));
                    if encode_line(&ServerMessage::Refused(refused), &mut answer).is_ok() {
                        outbox.try_push(&answer);
                    }
                    return;
                }
            };
            answer.clear();
            let next = respond(line, session, id, features, &mut answer);
            if !answer.is_empty() && !outbox.try_push(&answer) {
                // The client is far behind on what it was sent and still
                // asking: it is not reading.
                return;
            }
            if next == Next::Leave {
                return;
            }
        }
        tokio::select! {
            read = reader.read(&mut chunk) => match read {
                Ok(0) | Err(_) => return,
                Ok(n) => lines.extend(&chunk[..n]),
            },
            () = outbox.closed() => return,
        }
    }
}

/// What the reader does after a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// Reads the next one.
    Read,
    /// Ends the connection: the client said `bye`.
    Leave,
}

/// Handles one line the client sent, writing the answer, if any, to
/// `answer`.
fn respond(
    line: &[u8],
    session: &Session,
    id: u64,
    features: &[Feature],
    answer: &mut Vec<u8>,
) -> Next {
    let message = match decode_client(line) {
        Ok(Incoming::Message(ClientMessage::Bye)) => {
            let _ = encode_line(&ServerMessage::Bye, answer);
            return Next::Leave;
        }
        Ok(Incoming::Message(message)) => message,
        Ok(Incoming::Unknown(of)) => {
            let _ = encode_line(&ServerMessage::Unknown { of }, answer);
            return Next::Read;
        }
        Err(e) => {
            let of = match &e {
                DecodeError::Malformed { tag, .. } => Some(tag.as_str()),
                DecodeError::NoTag(_) => None,
            };
            let _ = encode_line(&ServerMessage::Refused(Refused::malformed(of)), answer);
            return Next::Read;
        }
    };
    let (request, tag) = (message.id(), message.tag());
    let refused = match message {
        ClientMessage::Hello(_) => Some(Refused::new(Reason::Handshake)),
        message => match message.feature() {
            // A `watch` of something this version does not know.
            None => Some(Refused::new(Reason::Unsupported)),
            Some(feature) if !features.contains(&feature) => {
                Some(Refused::feature(request, tag, feature))
            }
            Some(_) => route(message, session, id, answer),
        },
    };
    if let Some(mut refused) = refused {
        refused.id = refused.id.or(request);
        refused.of = refused.of.or_else(|| Some(tag.to_owned()));
        let _ = encode_line(&ServerMessage::Refused(refused), answer);
    }
    Next::Read
}

/// Does what an allowed request asks, or says why it is refused. A write
/// whose value cannot be written is answered in `answer` here.
fn route(
    message: ClientMessage,
    session: &Session,
    id: u64,
    answer: &mut Vec<u8>,
) -> Option<Refused> {
    match message {
        ClientMessage::Watch {
            id: request,
            what: Watch::Tree,
            ..
        } => {
            session.hub.watch_tree(id, request);
            None
        }
        ClientMessage::Unwatch {
            what: Watch::Tree, ..
        } => {
            session.hub.unwatch_tree(id);
            None
        }
        ClientMessage::Watch {
            id: request,
            what: Watch::Element,
            key: Some(handle),
        } => {
            session.hub.watch_element(id, request, handle);
            None
        }
        ClientMessage::Unwatch {
            what: Watch::Element,
            ..
        } => {
            session.hub.unwatch_element(id);
            None
        }
        ClientMessage::Pick { on, .. } => {
            session.hub.pick(id, on);
            None
        }
        ClientMessage::Highlight { keys, layout, .. } => {
            session.hub.highlight(id, keys, layout);
            None
        }
        ClientMessage::Watch {
            id: request,
            what: Watch::State,
            key: Some(inst),
        } => {
            session.hub.watch_state(id, request, inst);
            None
        }
        ClientMessage::Unwatch {
            what: Watch::State,
            key,
            ..
        } => {
            session.hub.unwatch_state(id, key);
            None
        }
        ClientMessage::Watch {
            what: Watch::Calls, ..
        } => {
            session.hub.watch_calls(id, true);
            None
        }
        ClientMessage::Unwatch {
            what: Watch::Calls, ..
        } => {
            session.hub.watch_calls(id, false);
            None
        }
        ClientMessage::WriteVar {
            id: request,
            instance,
            name,
            value,
        } => {
            // A value that cannot be written is answered as a write
            // the app refused, with why.
            if let Err(why) = session.hub.write_var(id, request, instance, name, &value) {
                let wrote = byard_inspect_protocol::Wrote {
                    id: request,
                    refused: Some(why),
                };
                let _ = encode_line(&ServerMessage::Wrote(wrote), answer);
            }
            None
        }
        ClientMessage::More {
            id: request,
            of,
            from,
        } => session
            .hub
            .more(id, request, &of, from)
            .err()
            .map(|_| Refused::new(Reason::NotFound)),
        message => route_telemetry(&message, session, id),
    }
}

/// Does what a request about telemetry or the trace asks (RFC-0077 §6), or
/// refuses what this server knows and does not answer.
fn route_telemetry(message: &ClientMessage, session: &Session, id: u64) -> Option<Refused> {
    match *message {
        ClientMessage::Watch {
            what: Watch::Telemetry,
            ..
        } => {
            session.hub.watch_telemetry(id, true);
            None
        }
        ClientMessage::Unwatch {
            what: Watch::Telemetry,
            ..
        } => {
            session.hub.watch_telemetry(id, false);
            None
        }
        ClientMessage::Trace { id: request, on } => {
            session.hub.trace(id, request, on);
            None
        }
        // A `watch` of an element or a state that names none.
        _ => Some(Refused::new(Reason::Unsupported)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_inspect_protocol::Version;

    fn server() -> ServerHello {
        ServerHello {
            protocol: Version::new(1, 2),
            byard: "0".into(),
            app: "a".into(),
            pid: 1,
            project: "/p".into(),
            entry: "src/main.byd".into(),
            encodings: vec![JSON.into()],
            features: vec![Feature::Tree, Feature::Pick],
        }
    }

    fn client(major: u16, encodings: &[&str], features: Vec<Feature>) -> ClientHello {
        ClientHello {
            protocol: Version::new(major, 0),
            client: "t".into(),
            version: "0".into(),
            encodings: encodings.iter().map(|&e| e.to_owned()).collect(),
            features,
        }
    }

    #[test]
    fn a_session_has_the_features_both_sides_list() {
        let agreed = agree(
            &server(),
            &client(1, &["json"], vec![Feature::Tree, Feature::Write]),
        );
        assert_eq!(agreed, Ok(vec![Feature::Tree]));
    }

    #[test]
    fn another_major_is_refused_naming_both_versions() {
        let refused = agree(&server(), &client(2, &["json"], vec![])).unwrap_err();
        assert_eq!(refused.reason, Reason::Protocol);
        assert_eq!(refused.server, Some(Version::new(1, 2)));
        assert_eq!(refused.client, Some(Version::new(2, 0)));
    }

    #[test]
    fn a_client_that_reads_no_json_is_refused() {
        let refused = agree(&server(), &client(1, &["binary"], vec![])).unwrap_err();
        assert_eq!(refused.reason, Reason::Encoding);
    }
}
