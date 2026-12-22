//! RFC-0077 §1: who speaks first, who is refused and why, and what a session
//! does with a message it does not know.

use std::time::Duration;

use byard_inspect::Limits;
use byard_inspect_protocol::{
    Client, ClientError, ClientHello, ClientMessage, Feature, Incoming, PROTOCOL, Reason,
    ServerMessage, Version, discovery,
};

use crate::common::{App, hello, recv, set_timeout};

#[test]
fn the_server_says_who_it_is_before_anything() {
    let app = App::start("hello");
    let client = app.connect(vec![Feature::Tree]);
    let server = client.server();
    assert_eq!(server.protocol, PROTOCOL);
    assert_eq!(server.app, "tester");
    assert_eq!(server.pid, std::process::id());
    assert_eq!(server.project, "/home/ana/stockroom");
    assert_eq!(server.entry, "src/main.byd");
    assert_eq!(server.encodings, ["json"]);
    assert_eq!(
        server.features,
        [
            Feature::Tree,
            Feature::State,
            Feature::Calls,
            Feature::Telemetry,
            Feature::Write,
            Feature::Pick
        ]
    );
    assert_eq!(server.byard, env!("CARGO_PKG_VERSION"));
}

#[test]
fn the_discovery_file_names_the_endpoint() {
    let app = App::start("discovery");
    let found = discovery::list(&app.dir.run());
    assert_eq!(found.len(), 1);
    let file = &found[0].discovery;
    assert_eq!(file.endpoint, app.server.endpoint());
    assert_eq!(file.pid, std::process::id());
    assert_eq!(file.protocol, PROTOCOL);
    assert_eq!(found[0].path, app.server.discovery_file());
}

#[test]
fn a_client_of_another_major_version_is_refused_naming_both() {
    let app = App::start("major");
    let found = discovery::read(app.server.discovery_file()).unwrap();
    let mut newer = hello(vec![Feature::Tree]);
    newer.protocol = Version::new(PROTOCOL.major + 1, 0);
    let mut client = Client::attach(&found, &newer).unwrap();
    set_timeout(&client);
    match recv(&mut client) {
        ServerMessage::Refused(refused) => {
            assert_eq!(refused.reason, Reason::Protocol);
            assert_eq!(refused.server, Some(PROTOCOL));
            assert_eq!(refused.client, Some(newer.protocol));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(client.recv(), Err(ClientError::Closed)));
}

#[test]
fn a_newer_minor_is_served_at_the_older_one() {
    let app = App::start("minor");
    let found = discovery::read(app.server.discovery_file()).unwrap();
    let mut newer = hello(vec![Feature::Tree]);
    newer.protocol = Version::new(PROTOCOL.major, PROTOCOL.minor + 3);
    let mut client = Client::attach(&found, &newer).unwrap();
    set_timeout(&client);
    client.send_raw(b"{\"t\":\"ping\"}\n").unwrap();
    assert_eq!(
        recv(&mut client),
        ServerMessage::Unknown { of: "ping".into() }
    );
}

#[test]
fn a_client_that_reads_no_json_is_refused() {
    let app = App::start("encoding");
    let found = discovery::read(app.server.discovery_file()).unwrap();
    let binary = ClientHello {
        encodings: vec!["binary".into()],
        ..hello(vec![])
    };
    let mut client = Client::attach(&found, &binary).unwrap();
    set_timeout(&client);
    assert!(matches!(
        recv(&mut client),
        ServerMessage::Refused(r) if r.reason == Reason::Encoding
    ));
}

#[test]
fn a_message_this_version_does_not_know_is_answered_unknown() {
    let app = App::start("unknown");
    let mut client = app.connect(vec![Feature::Tree]);
    client
        .send_raw(b"{\"t\":\"teleport\",\"to\":\"mars\"}\n")
        .unwrap();
    assert_eq!(
        recv(&mut client),
        ServerMessage::Unknown {
            of: "teleport".into()
        }
    );
}

#[test]
fn a_malformed_message_is_refused_and_the_session_goes_on() {
    let app = App::start("malformed");
    let mut client = app.connect(vec![Feature::Tree]);
    client.send_raw(b"{\"t\":\"watch\"}\n").unwrap();
    assert!(matches!(
        recv(&mut client),
        ServerMessage::Refused(r) if r.reason == Reason::Malformed && r.of.as_deref() == Some("watch")
    ));
    client.send_raw(b"not json at all\n").unwrap();
    assert!(matches!(
        recv(&mut client),
        ServerMessage::Refused(r) if r.reason == Reason::Malformed && r.of.is_none()
    ));
    client.send_raw(b"{\"t\":\"ping\"}\n").unwrap();
    assert_eq!(
        recv(&mut client),
        ServerMessage::Unknown { of: "ping".into() }
    );
}

#[test]
fn a_request_needs_a_feature_the_session_has() {
    let app = App::start("feature");
    // The client did not ask for `write`, so the session does not have it.
    let mut client = app.connect(vec![Feature::Tree]);
    client
        .send(&ClientMessage::WriteVar {
            id: 5,
            instance: 1,
            name: "count".into(),
            value: serde_json::Value::from(3),
        })
        .unwrap();
    match recv(&mut client) {
        ServerMessage::Refused(r) => {
            assert_eq!(r.reason, Reason::Feature);
            assert_eq!(r.feature, Some(Feature::Write));
            assert_eq!(r.id, Some(5));
            assert_eq!(r.of.as_deref(), Some("write_var"));
        }
        other => panic!("{other:?}"),
    }
    // A client that did not ask for the tree cannot watch it.
    let mut reader = app.connect(vec![]);
    crate::common::watch_tree(&mut reader, 9);
    assert!(matches!(
        recv(&mut reader),
        ServerMessage::Refused(r) if r.feature == Some(Feature::Tree) && r.id == Some(9)
    ));
}

#[test]
fn one_client_more_than_the_limit_is_refused_naming_it() {
    let app = App::with_limits(
        "limit",
        Limits {
            max_clients: 2,
            ..Limits::default()
        },
    );
    let first = app.connect(vec![]);
    let _second = app.connect(vec![]);
    let found = discovery::read(app.server.discovery_file()).unwrap();
    match Client::attach(&found, &hello(vec![])) {
        Err(ClientError::Refused(r)) => {
            assert_eq!(r.reason, Reason::Clients);
            assert_eq!(r.limit, Some(2));
        }
        other => panic!("{other:?}"),
    }
    // A client that leaves frees its place.
    drop(first);
    crate::common::wait_until("a place to free", || {
        Client::attach(&found, &hello(vec![])).is_ok()
    });
}

#[test]
fn a_line_longer_than_the_limit_closes_the_connection() {
    let app = App::start("line");
    let mut client = app.connect(vec![]);
    let long = vec![b'x'; byard_inspect_protocol::MAX_LINE + 1];
    client.send_raw(&long).unwrap();
    match recv(&mut client) {
        ServerMessage::Refused(r) => {
            assert_eq!(r.reason, Reason::Line);
            assert_eq!(
                r.limit,
                Some(u64::try_from(byard_inspect_protocol::MAX_LINE).unwrap())
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(client.recv(), Err(ClientError::Closed)));
}

#[test]
fn a_closing_app_says_bye_and_leaves_nothing_behind() {
    let app = App::start("bye");
    let mut client = app.connect(vec![Feature::Tree]);
    let discovery_file = app.server.discovery_file().to_path_buf();
    let endpoint = app.server.endpoint().to_owned();
    let crate::common::App {
        server,
        channel,
        dir,
        ..
    } = app;
    drop(server);
    assert_eq!(recv(&mut client), ServerMessage::Bye);
    assert!(matches!(client.recv(), Err(ClientError::Closed)));
    assert!(!discovery_file.exists());
    if cfg!(unix) {
        assert!(!std::path::Path::new(&endpoint).exists());
    }
    assert!(!channel.is_active());
    drop(dir);
}

#[cfg(unix)]
#[test]
fn a_client_that_never_says_hello_is_closed() {
    use byard_inspect_protocol::Incoming;
    use std::io::{BufRead, BufReader};
    let app = App::with_limits(
        "silent",
        Limits {
            stalled_after: std::time::Duration::from_millis(200),
            ..Limits::default()
        },
    );
    let stream = std::os::unix::net::UnixStream::connect(app.server.endpoint()).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let mut lines = BufReader::new(stream);
    let mut line = String::new();
    lines.read_line(&mut line).unwrap();
    assert!(line.starts_with("{\"t\":\"hello\""), "{line}");
    line.clear();
    lines.read_line(&mut line).unwrap();
    let refused = byard_inspect_protocol::decode_server(line.trim_end().as_bytes()).unwrap();
    assert!(matches!(
        refused,
        Incoming::Message(ServerMessage::Refused(r)) if r.reason == Reason::Handshake
    ));
    line.clear();
    assert_eq!(lines.read_line(&mut line).unwrap(), 0, "then closed");
}

#[test]
fn a_client_that_says_bye_is_answered_and_closed() {
    let app = App::start("bye");
    let mut client = app.connect(vec![Feature::Tree]);
    client.send(&ClientMessage::Bye).unwrap();
    assert_eq!(recv(&mut client), ServerMessage::Bye);
    assert!(matches!(client.recv(), Err(ClientError::Closed)));
}

#[test]
fn a_split_client_sends_while_its_reader_waits() {
    let app = App::start("split");
    let (mut reader, mut writer) = app.connect(vec![Feature::Telemetry]).split().unwrap();
    let (waiting_tx, waiting) = std::sync::mpsc::channel();
    let (said_tx, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        waiting_tx.send(()).unwrap();
        let _ = said_tx.send(reader.recv().map_err(|e| e.to_string()));
    });
    waiting.recv().unwrap();
    // Long enough for the reader to be inside its read.
    std::thread::sleep(Duration::from_millis(100));

    let (sent_tx, sent) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent_tx.send(writer.send(&ClientMessage::Bye).map_err(|e| e.to_string()));
    });
    assert_eq!(
        sent.recv_timeout(Duration::from_secs(5)),
        Ok(Ok(())),
        "a request waits for no message from the app"
    );
    assert_eq!(
        said.recv_timeout(Duration::from_secs(5)),
        Ok(Ok(Incoming::Message(ServerMessage::Bye)))
    );
}
