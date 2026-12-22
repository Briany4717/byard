//! RFC-0077 §1: `byard dev` is always inspectable. Run on `examples/inventory`,
//! it lists itself where clients look, and a client that connects completes
//! the handshake and is sent the first tree, every element of it written in
//! a file of the project or of its `kit` package.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use byard_inspect_protocol::{
    Client, ClientHello, ClientMessage, Feature, Incoming, Mirror, Origin, ServerMessage, Watch,
    discovery,
};

/// The dev runner, killed when the test ends however it ends.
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

/// Applies changes to `mirror` until it holds more than the shell: the first
/// frame can come before the app has read its saved data, and the dashboard
/// follows as changes.
fn until_drawn(client: &mut Client, mirror: &mut Mirror) {
    let start = Instant::now();
    while mirror.len() <= 50 {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "only {} elements",
            mirror.len()
        );
        if let ServerMessage::Ops(ops) = recv(client) {
            mirror.apply(ops).unwrap();
        }
    }
}

#[test]
#[ignore = "opens a window: run it under a display, as CI's inspect step does with xvfb-run"]
fn byard_dev_can_be_inspected() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/inventory");
    // A runtime directory of the test's own, so it neither sees nor shows
    // apps of a session that is running.
    let runtime = std::env::temp_dir().join(format!("byard-cli-inspect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&runtime);
    std::fs::create_dir_all(&runtime).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(
        &runtime,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let mut dev = Running(
        Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .arg("dev")
            .arg(&root)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("TMPDIR", &runtime)
            .env("LOCALAPPDATA", &runtime)
            .stdout(Stdio::null())
            // Said in the test's log, so a run that stops says why.
            .stderr(Stdio::inherit())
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
        if let Some(found) = discovery::find(&dir, dev.0.id()) {
            break found;
        }
        assert!(
            dev.0.try_wait().unwrap().is_none(),
            "byard dev exited before it listed itself"
        );
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "byard dev did not list itself"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(found.discovery.app, "stockroom");
    assert_eq!(found.discovery.entry, "src/main.byd");

    let hello = ClientHello::new("byard-cli-tests", "0.0.0", vec![Feature::Tree]);
    let mut client = Client::attach(&found.discovery, &hello).unwrap();
    #[cfg(unix)]
    client
        .stream()
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    assert_eq!(client.server().pid, dev.0.id());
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
            .any(|f| f.path == "src/main.byd" && f.origin == Origin::Project)
    );
    assert!(
        files
            .iter()
            .any(|f| f.origin == Origin::Package("kit".into()))
    );
    let ServerMessage::Tree(tree) = recv(&mut client) else {
        panic!("then the tree");
    };
    assert_eq!(tree.id, Some(1));
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();
    until_drawn(&mut client, &mut mirror);
    for element in mirror.walk() {
        let span = element.span.expect("every element is written somewhere");
        let file = &files[span.file as usize];
        let path = match &file.origin {
            Origin::Project => root.join(file.path.as_ref()),
            Origin::Package(name) => {
                let rel = file.path.strip_prefix(&format!("{name}/")).unwrap();
                root.join("../../crates/byard-cli/examples/assets")
                    .join(rel)
            }
        };
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(
            (span.end as usize) <= source.len(),
            "{} has no bytes {}..{}",
            file.path,
            span.start,
            span.end
        );
    }
}
