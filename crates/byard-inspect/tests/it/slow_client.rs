//! RFC-0077 §1, "A client that stops reading": the app is never slowed. The
//! server stops sending to that client, tells it once how many frames it
//! missed with a fresh tree, and closes a client that does not read at all.

use std::time::{Duration, Instant};

use byard_inspect::Limits;
use byard_inspect_protocol::{Feature, Mirror, ServerMessage};

use crate::common::{App, Node, dictionary, node, record, recv, wait_until, watch_tree};

/// A screen of `rows` texts, each long, all of which change every frame.
fn busy_frame(frame: u64, rows: u64) -> Vec<Node> {
    let mut nodes = vec![node(1, 0, "")];
    let filler = "x".repeat(200);
    nodes.extend((0..rows).map(|r| node(10 + r, 1, &format!("{frame} {r} {filler}"))));
    nodes
}

/// Reads until a `tree`, applying what comes; returns the mirror and how
/// many `dropped` came before it, with their frame counts.
fn read_to_fresh_tree(client: &mut byard_inspect_protocol::Client) -> (Mirror, Vec<u64>) {
    let mut dropped = Vec::new();
    loop {
        match recv(client) {
            ServerMessage::Ops(_) | ServerMessage::Files { .. } => {}
            ServerMessage::Dropped { frames } => dropped.push(frames),
            ServerMessage::Tree(tree) => {
                let mut mirror = Mirror::new();
                mirror.set_tree(tree).unwrap();
                return (mirror, dropped);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_client_that_stops_reading_is_skipped_then_told_once_and_sent_the_tree() {
    let app = App::with_limits(
        "slow",
        Limits {
            client_buffer: 64 * 1024,
            ..Limits::default()
        },
    );
    let mut slow = app.connect(vec![Feature::Tree]);
    let mut fast = app.connect(vec![Feature::Tree]);
    watch_tree(&mut slow, 1);
    watch_tree(&mut fast, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    let dict = dictionary();
    app.draw(record(0, &dict, &busy_frame(0, 40)));
    let _ = read_to_fresh_tree(&mut slow);

    // The fast client reads everything on a thread of its own.
    let last = 600;
    let reader = std::thread::spawn(move || {
        let (mut mirror, _) = read_to_fresh_tree(&mut fast);
        while mirror.frame() < last {
            match recv(&mut fast) {
                ServerMessage::Ops(ops) => mirror.apply(ops).unwrap(),
                // On a loaded machine even this client can fall behind; it
                // is then brought back like any other.
                ServerMessage::Dropped { .. } => mirror = read_to_fresh_tree(&mut fast).0,
                other => panic!("{other:?}"),
            }
        }
        mirror
    });

    // The app draws as fast as it can; the slow client reads nothing.
    let start = Instant::now();
    for frame in 1..=last {
        app.draw(record(frame, &dict, &busy_frame(frame, 40)));
        // Paced like a display, so the server sends every frame.
        std::thread::sleep(Duration::from_micros(500));
    }
    let drawing = start.elapsed();
    let fast_mirror = reader.join().unwrap();
    assert_eq!(fast_mirror.frame(), last);
    assert!(
        fast_mirror
            .walk()
            .any(|e| e.text.starts_with(&format!("{last} 0 "))),
        "the fast client saw the last frame"
    );
    // Publishing never waits on a client: 600 frames take well under the
    // time a blocked write would.
    assert!(drawing < Duration::from_secs(5), "drawing took {drawing:?}");

    // Now the slow client reads: what fitted, then one `dropped`, then the
    // tree as it is now.
    let (mirror, dropped) = read_to_fresh_tree(&mut slow);
    assert_eq!(dropped.len(), 1, "told once: {dropped:?}");
    assert!(dropped[0] > 0);
    assert!(mirror.frame() > 0);
    // And from there it is sent changes again.
    app.draw(record(last + 1, &dict, &busy_frame(last + 1, 40)));
    let mut mirror = mirror;
    loop {
        match recv(&mut slow) {
            ServerMessage::Ops(ops) => {
                mirror.apply(ops).unwrap();
                if mirror.frame() == last + 1 {
                    break;
                }
            }
            // On a loaded machine the frame can come before the tree has
            // left the buffer, and be skipped in its turn.
            ServerMessage::Dropped { .. } => {
                mirror = read_to_fresh_tree(&mut slow).0;
                if mirror.frame() == last + 1 {
                    break;
                }
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_client_that_does_not_read_for_too_long_is_closed() {
    let app = App::with_limits(
        "stalled",
        Limits {
            max_clients: 1,
            client_buffer: 16 * 1024,
            stalled_after: Duration::from_millis(300),
        },
    );
    let mut stalled = app.connect(vec![Feature::Tree]);
    watch_tree(&mut stalled, 1);
    wait_until("recording to turn on", || app.channel.is_active());
    let dict = dictionary();
    let found = byard_inspect_protocol::discovery::read(app.server.discovery_file()).unwrap();
    // Fill the socket and the outbox, then keep drawing until the server
    // gives up on the client and its place is free.
    let mut frame = 0;
    wait_until("the stalled client to be closed", || {
        frame += 1;
        app.draw(record(frame, &dict, &busy_frame(frame, 40)));
        byard_inspect_protocol::Client::attach(&found, &crate::common::hello(vec![])).is_ok()
    });
    assert!(!app.channel.is_active(), "its watch ended with it");
    drop(stalled);
}
