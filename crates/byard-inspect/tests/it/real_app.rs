//! A real program, run by the interpreter on a logic thread of its own as
//! `byard dev` runs it, with the server attached: the first tree a client
//! is sent names where each element is written, and a reload that changes
//! one text is sent as that one change, to the element it was.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use byard_core::inspect::InspectChannel;
use byard_inspect::{InspectServer, ServerConfig};
use byard_inspect_protocol::{Feature, Mirror, Op, ServerMessage, discovery};

use crate::common::{TempDir, hello, recv, set_timeout, watch_tree};
use crate::program::{Logic, project};

const MAIN: &str = "View Main() {
    Column #[p: 10] {
        Text(\"Stock\")
        Text(\"58 of 60\")
    }
}
";

#[test]
fn a_running_program_sends_its_tree_and_each_change() {
    let dir = TempDir::new("real-app");
    let root = dir.path().join("demo");
    project(&root, MAIN);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    let channel = Arc::new(InspectChannel::new(Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    })));
    let server = InspectServer::start(
        ServerConfig::new("demo", &root, "src/main.byd").in_dir(dir.run()),
        Arc::clone(&channel),
    )
    .unwrap();
    let logic = Logic::start(&root, &channel);

    let found = discovery::list(&dir.run());
    assert_eq!(found.len(), 1);
    let mut client =
        byard_inspect_protocol::Client::attach(&found[0].discovery, &hello(vec![Feature::Tree]))
            .unwrap();
    set_timeout(&client);
    watch_tree(&mut client, 1);
    let ServerMessage::Files { files } = recv(&mut client) else {
        panic!("files");
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "src/main.byd");
    let ServerMessage::Tree(tree) = recv(&mut client) else {
        panic!("tree");
    };
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();

    // Every element names where it is written, and it is written as what it
    // is.
    let source = std::fs::read_to_string(root.join("src/main.byd")).unwrap();
    assert_eq!(mirror.len(), 3);
    for element in mirror.walk() {
        let span = element.span.expect("every element is written somewhere");
        let written = &source[span.start as usize..span.end as usize];
        let kind = mirror.name(element.kind).unwrap();
        assert!(written.starts_with(kind), "a {kind} written as {written:?}");
    }
    let count = mirror.walk().find(|e| e.text == "58 of 60").unwrap().handle;

    // A save that changes one text is one `text` operation, on the element
    // it was.
    std::fs::write(
        root.join("src/main.byd"),
        MAIN.replace("58 of 60", "57 of 60"),
    )
    .unwrap();
    logic.reload.store(true, Ordering::Relaxed);
    loop {
        let ServerMessage::Ops(ops) = recv(&mut client) else {
            panic!("ops");
        };
        let changed = ops
            .ops
            .iter()
            .any(|op| matches!(op, Op::Text(h, t) if *h == count && t == "57 of 60"));
        mirror.apply(ops).unwrap();
        if changed {
            break;
        }
    }
    assert_eq!(
        mirror
            .walk()
            .filter(|e| !e.text.is_empty())
            .map(|e| e.text.as_ref())
            .collect::<Vec<_>>(),
        ["Stock", "57 of 60"]
    );
    drop(client);
    drop(logic);
    drop(server);
    assert!(!channel.is_active());
}
