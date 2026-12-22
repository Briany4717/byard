//! RFC-0077 §1: an app built with `inspect` and run with `.inspect(true)`
//! lists itself where tools look, and a client that connects completes the
//! handshake and is sent the first tree.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use byard_inspect_protocol::{
    Client, ClientHello, ClientMessage, Feature, Incoming, Mirror, Origin, ServerMessage, Watch,
    discovery,
};

/// The demo, killed when the test ends however it ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn recv(client: &mut Client) -> ServerMessage {
    match client.recv().unwrap() {
        Incoming::Message(m) => m,
        Incoming::Unknown(t) => panic!("a message this version does not know: {t}"),
    }
}

#[test]
#[ignore = "opens a window: run it under a display, as CI's inspect step does with xvfb-run"]
fn the_running_demo_can_be_inspected() {
    // A runtime directory of the test's own, so it neither sees nor shows
    // apps of a session that is running.
    let runtime =
        std::env::temp_dir().join(format!("controller-demo-inspect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&runtime);
    std::fs::create_dir_all(&runtime).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(
        &runtime,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let mut demo = Running(
        Command::new(env!("CARGO_BIN_EXE_controller-demo"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("TMPDIR", &runtime)
            .env("LOCALAPPDATA", &runtime)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    // Where the server lists itself under those variables.
    let dir: PathBuf = if cfg!(windows) {
        runtime.join("byard").join("run")
    } else {
        runtime.join("byard")
    };
    let start = Instant::now();
    let found = loop {
        if let Some(found) = discovery::find(&dir, demo.0.id()) {
            break found;
        }
        assert!(
            demo.0.try_wait().unwrap().is_none(),
            "the demo exited before it listed itself"
        );
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "the demo did not list itself"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(found.discovery.app, "controller_demo");
    assert_eq!(found.discovery.entry, "src/main.byd");

    let hello = ClientHello::new("controller-demo-tests", "0.0.0", vec![Feature::Tree]);
    let mut client = Client::attach(&found.discovery, &hello).unwrap();
    #[cfg(unix)]
    client
        .stream()
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    client
        .send(&ClientMessage::Watch {
            id: 1,
            what: Watch::Tree,
            key: None,
        })
        .unwrap();
    let ServerMessage::Files { files } = recv(&mut client) else {
        panic!("files first");
    };
    assert!(
        files
            .iter()
            .any(|f| f.path == "src/main.byd" && f.origin == Origin::Project),
        "{files:?}"
    );
    let ServerMessage::Tree(tree) = recv(&mut client) else {
        panic!("then the tree");
    };
    assert_eq!(tree.id, Some(1));
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();
    assert!(mirror.len() > 5, "only {} elements", mirror.len());
    assert!(mirror.walk().all(|e| e.span.is_some()));
}
