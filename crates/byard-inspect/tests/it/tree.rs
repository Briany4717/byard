//! RFC-0077 §3, §9: the tree a watching client is sent, the changes that
//! follow it, and what the app pays while nobody watches.

use std::sync::atomic::Ordering;

use byard_inspect_protocol::{ClientMessage, Feature, Mirror, Op, Origin, ServerMessage, Watch};

use crate::common::{App, dictionary, node, record, recv, wait_until, watch_tree};

/// Reads `files` and then `tree`, and starts a mirror from them.
fn first_tree(client: &mut byard_inspect_protocol::Client, id: Option<u64>) -> Mirror {
    match recv(client) {
        ServerMessage::Files { files } => {
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].path, "src/main.byd");
            assert_eq!(files[0].origin, Origin::Project);
        }
        other => panic!("files first, not {other:?}"),
    }
    let ServerMessage::Tree(tree) = recv(client) else {
        panic!("then the tree");
    };
    assert_eq!(tree.id, id);
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();
    mirror
}

fn texts(mirror: &Mirror) -> Vec<&str> {
    mirror
        .walk()
        .map(|e| e.text.as_ref())
        .filter(|t| !t.is_empty())
        .collect()
}

#[test]
fn nothing_is_recorded_and_nothing_woken_until_a_client_watches() {
    let app = App::start("idle");
    let mut client = app.connect(vec![Feature::Tree]);
    // A client attached and not watching changes nothing for the app.
    client.send_raw(b"{\"t\":\"ping\"}\n").unwrap();
    assert_eq!(
        recv(&mut client),
        ServerMessage::Unknown { of: "ping".into() }
    );
    assert!(!app.channel.is_active());
    assert_eq!(app.logic_wakes.load(Ordering::Relaxed), 0);
    watch_tree(&mut client, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    assert_eq!(
        app.logic_wakes.load(Ordering::Relaxed),
        1,
        "watching wakes the logic thread once, to record"
    );
}

#[test]
fn a_watching_client_is_sent_the_files_then_the_tree() {
    let app = App::start("first");
    let mut client = app.connect(vec![Feature::Tree]);
    watch_tree(&mut client, 7);
    wait_until("recording to turn on", || app.channel.is_active());
    let dict = dictionary();
    app.draw(record(
        1,
        &dict,
        &[node(1, 0, ""), node(2, 1, "58 of 60"), node(3, 1, "Low")],
    ));
    let mirror = first_tree(&mut client, Some(7));
    assert_eq!(texts(&mirror), ["58 of 60", "Low"]);
    let column = mirror.walk().next().unwrap();
    assert_eq!(mirror.name(column.kind), Some("Column"));
    assert_eq!(mirror.instance(column.inst).map(|i| i.view), Some(2));
    assert_eq!(mirror.name(2), Some("Main"));
}

#[test]
fn changes_arrive_as_ops_that_bring_the_client_to_the_frame() {
    let app = App::start("ops");
    let mut client = app.connect(vec![Feature::Tree]);
    watch_tree(&mut client, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    let dict = dictionary();
    app.draw(record(
        1,
        &dict,
        &[node(1, 0, ""), node(2, 1, "58 of 60"), node(3, 1, "Low")],
    ));
    let mut mirror = first_tree(&mut client, Some(1));
    app.draw(record(
        2,
        &dict,
        &[
            node(1, 0, ""),
            node(3, 1, "Low"),
            node(2, 1, "57 of 60"),
            node(4, 1, "new"),
        ],
    ));
    let ServerMessage::Ops(ops) = recv(&mut client) else {
        panic!("ops");
    };
    assert_eq!(ops.frame, 2);
    assert!(
        ops.ops
            .iter()
            .any(|op| matches!(op, Op::Text(_, t) if t == "57 of 60"))
    );
    mirror.apply(ops).unwrap();
    assert_eq!(texts(&mirror), ["Low", "57 of 60", "new"]);
}

#[test]
fn a_frame_that_changes_nothing_sends_nothing() {
    let app = App::start("still");
    let mut client = app.connect(vec![Feature::Tree]);
    watch_tree(&mut client, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    let dict = dictionary();
    let nodes = [node(1, 0, ""), node(2, 1, "a")];
    app.draw(record(1, &dict, &nodes));
    let _ = first_tree(&mut client, Some(1));
    for frame in 2..20 {
        app.draw(record(frame, &dict, &nodes));
    }
    wait_until("the frames to be read", || app.channel.take().is_none());
    client.send_raw(b"{\"t\":\"ping\"}\n").unwrap();
    assert_eq!(
        recv(&mut client),
        ServerMessage::Unknown { of: "ping".into() }
    );
}

#[test]
fn changes_wait_for_a_frame_to_reach_the_screen() {
    let app = App::start("paced");
    let mut client = app.connect(vec![Feature::Tree]);
    watch_tree(&mut client, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    let dict = dictionary();
    // Owed its first tree, the client is sent it without waiting; no frame
    // has been presented yet.
    let _ = app.channel.publish(record(1, &dict, &[node(1, 0, "a")]));
    let _ = first_tree(&mut client, Some(1));
    // Recorded, not presented: held.
    let _ = app.channel.publish(record(2, &dict, &[node(1, 0, "b")]));
    client.send_raw(b"{\"t\":\"ping\"}\n").unwrap();
    assert_eq!(
        recv(&mut client),
        ServerMessage::Unknown { of: "ping".into() }
    );
    // Presented: sent, the latest record only.
    let _ = app.channel.publish(record(3, &dict, &[node(1, 0, "c")]));
    app.channel.note_presented();
    let ServerMessage::Ops(ops) = recv(&mut client) else {
        panic!("ops");
    };
    assert_eq!(ops.frame, 3);
    assert_eq!(ops.ops, [Op::Text(1, "c".into())]);
}

#[test]
fn a_second_watcher_is_sent_the_tree_at_once() {
    let app = App::start("second");
    let mut first = app.connect(vec![Feature::Tree]);
    watch_tree(&mut first, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    let dict = dictionary();
    app.draw(record(1, &dict, &[node(1, 0, ""), node(2, 1, "a")]));
    let _ = first_tree(&mut first, Some(1));
    let mut second = app.connect(vec![Feature::Tree]);
    watch_tree(&mut second, 4);
    let mirror = first_tree(&mut second, Some(4));
    assert_eq!(texts(&mirror), ["a"]);
}

#[test]
fn the_last_client_to_stop_watching_stops_the_recording() {
    let app = App::start("unwatch");
    let mut first = app.connect(vec![Feature::Tree]);
    let mut second = app.connect(vec![Feature::Tree]);
    watch_tree(&mut first, 1);
    watch_tree(&mut second, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    first
        .send(&ClientMessage::Unwatch {
            id: 2,
            what: Watch::Tree,
            key: None,
        })
        .unwrap();
    first.send_raw(b"{\"t\":\"ping\"}\n").unwrap();
    assert_eq!(
        recv(&mut first),
        ServerMessage::Unknown { of: "ping".into() }
    );
    assert!(app.channel.is_active(), "the second still watches");
    drop(second);
    wait_until("recording to turn off", || !app.channel.is_active());
}
