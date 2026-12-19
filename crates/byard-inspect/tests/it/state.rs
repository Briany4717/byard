//! RFC-0077 §5 over the wire, against a real program: a view instance's
//! bindings and their values, sent again when they change; a client's write
//! to a `var`; a value that cannot be written; and the pages of a long list.

use std::sync::Arc;

use byard_core::inspect::InspectChannel;
use byard_inspect::{InspectServer, ServerConfig};
use byard_inspect_protocol::{
    ClientMessage, Feature, ServerMessage, StateInfo, Watch, discovery, state::page_of,
};
use serde_json::json;

use crate::common::{TempDir, hello, recv, set_timeout};
use crate::program::{Logic, project};

fn main_byd() -> String {
    let items: Vec<String> = (0..250).map(|n| n.to_string()).collect();
    format!(
        "View Main() {{
    var count = 0
    var items = [{}]
    let double = count * 2
    Text(\"count {{count}}\")
}}
",
        items.join(", ")
    )
}

/// Dropped in this order: the program, its server, then its folder.
struct Session {
    client: byard_inspect_protocol::Client,
    _logic: Logic,
    _server: InspectServer,
    _dir: TempDir,
}

fn session(name: &str, features: Vec<Feature>) -> Session {
    let dir = TempDir::new(name);
    let root = dir.path().join("demo");
    project(&root, &main_byd());
    let channel = Arc::new(InspectChannel::detached());
    let server = InspectServer::start(
        ServerConfig::new("demo", &root, "src/main.byd").in_dir(dir.run()),
        Arc::clone(&channel),
    )
    .unwrap();
    let logic = Logic::start(&root, &channel);
    let found = discovery::list(&dir.run());
    let client =
        byard_inspect_protocol::Client::attach(&found[0].discovery, &hello(features)).unwrap();
    set_timeout(&client);
    Session {
        client,
        _logic: logic,
        _server: server,
        _dir: dir,
    }
}

impl Session {
    fn send(&mut self, message: &ClientMessage) {
        self.client.send(message).unwrap();
    }

    fn state(&mut self) -> StateInfo {
        match recv(&mut self.client) {
            ServerMessage::State(state) => state,
            other => panic!("not a state: {other:?}"),
        }
    }
}

fn binding<'a>(state: &'a StateInfo, name: &str) -> (&'a serde_json::Value, &'a str) {
    state.bindings.iter().find(|b| b.name == name).map_or_else(
        || panic!("no {name}: {state:?}"),
        |b| (&b.value, b.kind.as_str()),
    )
}

#[test]
fn a_watched_instance_is_sent_and_a_write_changes_it() {
    let mut s = session("state", vec![Feature::State, Feature::Write]);
    s.send(&ClientMessage::Watch {
        id: 4,
        what: Watch::State,
        key: Some(0),
    });
    let first = s.state();
    assert_eq!(first.id, Some(4));
    assert_eq!(binding(&first, "count"), (&json!(0), "var"));
    assert_eq!(binding(&first, "double"), (&json!(0), "let"));
    let (items, _) = binding(&first, "items");
    assert_eq!(items["len"], json!(250));
    assert_eq!(items["list"].as_array().map(Vec::len), Some(200));

    s.send(&ClientMessage::WriteVar {
        id: 5,
        instance: 0,
        name: "count".into(),
        value: json!(21),
    });
    let mut wrote = false;
    let mut changed = None;
    while !(wrote && changed.is_some()) {
        match recv(&mut s.client) {
            ServerMessage::Wrote(w) => {
                assert_eq!((w.id, w.refused), (5, None));
                wrote = true;
            }
            ServerMessage::State(state) => changed = Some(state),
            other => panic!("{other:?}"),
        }
    }
    let changed = changed.unwrap();
    assert_eq!(changed.id, None);
    assert_eq!(binding(&changed, "count").0, &json!(21));
    assert_eq!(binding(&changed, "double").0, &json!(42));
}

#[test]
fn a_write_the_app_cannot_take_is_answered_with_why() {
    let mut s = session("refuse", vec![Feature::State, Feature::Write]);
    s.send(&ClientMessage::WriteVar {
        id: 1,
        instance: 0,
        name: "double".into(),
        value: json!(3),
    });
    let ServerMessage::Wrote(w) = recv(&mut s.client) else {
        panic!("wrote");
    };
    assert_eq!(w.id, 1);
    assert_eq!(
        w.refused.as_deref(),
        Some("`double` is a let: only a `var` can be written")
    );
    // A function is not a value a `var` takes: refused by the server.
    s.send(&ClientMessage::WriteVar {
        id: 2,
        instance: 0,
        name: "count".into(),
        value: json!({"fn": "f"}),
    });
    let ServerMessage::Wrote(w) = recv(&mut s.client) else {
        panic!("wrote");
    };
    assert_eq!(w.id, 2);
    assert!(w.refused.is_some());
}

#[test]
fn a_long_list_is_paged() {
    let mut s = session("pages", vec![Feature::State]);
    s.send(&ClientMessage::More {
        id: 8,
        of: page_of(0, "items"),
        from: 200,
    });
    let ServerMessage::Page(page) = recv(&mut s.client) else {
        panic!("page");
    };
    assert_eq!((page.id, page.from), (8, 200));
    assert_eq!(page.value["len"], json!(250));
    assert_eq!(page.value["list"][0], json!(200));
    assert_eq!(page.value["list"].as_array().map(Vec::len), Some(50));
}

#[test]
fn state_needs_its_feature_and_writing_needs_write() {
    let mut s = session("feats", vec![Feature::Tree]);
    s.send(&ClientMessage::Watch {
        id: 1,
        what: Watch::State,
        key: Some(0),
    });
    let ServerMessage::Refused(refused) = recv(&mut s.client) else {
        panic!("refused");
    };
    assert_eq!(refused.feature, Some(Feature::State));
    s.send(&ClientMessage::WriteVar {
        id: 2,
        instance: 0,
        name: "count".into(),
        value: json!(1),
    });
    let ServerMessage::Refused(refused) = recv(&mut s.client) else {
        panic!("refused");
    };
    assert_eq!(refused.feature, Some(Feature::Write));
}
