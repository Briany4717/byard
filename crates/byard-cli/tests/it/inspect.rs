//! RFC-0077 §1: `byard dev` is always inspectable. Run on `examples/inventory`,
//! it lists itself where clients look, and a client that connects completes
//! the handshake and is sent the first tree, every element of it written in
//! a file of the project or of its `kit` package. With a client attached, a
//! person's press and typing, sent through the X server, pick a row and show
//! in a view's state (G14).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use byard_inspect_protocol::{
    Client, ClientHello, ClientMessage, Feature, Incoming, Mirror, Origin, ServerMessage, Watch,
    discovery,
};
#[cfg(all(unix, not(target_os = "macos")))]
use byard_test_attach::{Inspected, Tool};

/// One test's window at a time: another's could open over it between the
/// moment it is raised and the press meant for it.
static SCREEN: Mutex<()> = Mutex::new(());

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
    let _screen = SCREEN.lock().unwrap_or_else(PoisonError::into_inner);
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

/// G14's acceptance, with a person's input: `byard dev` on
/// `examples/inventory` with a client attached. A real press through the X
/// server, with picking on, picks a product row without opening it, and
/// typing in the search box shows `query` changing in `ProductList`'s state.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
#[ignore = "opens a window: run it under a display, as CI's inspect step does with xvfb-run"]
fn a_pressed_row_is_picked_and_typing_shows_in_product_lists_state() {
    let _screen = SCREEN.lock().unwrap_or_else(PoisonError::into_inner);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/inventory");
    let mut dev = Command::new(env!("CARGO_BIN_EXE_byard-cli"));
    dev.arg("dev").arg(&root);
    let app = Inspected::spawn(dev, "byard-cli-attached").unwrap();
    let window = app.window().unwrap();
    let client = app
        .attach(
            "byard-cli-tests",
            vec![Feature::Tree, Feature::Pick, Feature::State],
        )
        .unwrap();
    let mut tool = Tool::new(client);
    tool.send(&ClientMessage::Watch {
        id: 1,
        what: Watch::Tree,
        key: None,
    })
    .unwrap();

    // The dashboard opens first; the top bar's tab opens the products.
    let tab = tool
        .until("the products tab", |t, _| {
            t.find(|t, e| e.text == "Products" && t.view_of(e.handle) != Some("ProductList"))
        })
        .unwrap();
    let (x, y) = tool.centre(tab).unwrap();
    window.press(x, y).unwrap();
    let row = tool
        .until("a product row", |t, _| {
            t.find(|t, e| {
                t.view_of(e.handle) == Some("ProductRow")
                    && t.kind_of(e.handle) == Some("Row")
                    && e.rect[3] > 40.0
            })
        })
        .unwrap();
    let sku = tool
        .mirror
        .children(row)
        .first()
        .and_then(|&c| tool.mirror.get(c))
        .map(|e| e.text.to_string())
        .unwrap();
    assert!(!sku.is_empty(), "the row draws its product's SKU first");

    // Picking on, a press on the row picks what is under it.
    tool.send(&ClientMessage::Pick { id: 2, on: true }).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let (x, y) = tool.centre(row).unwrap();
    window.press(x, y).unwrap();
    let picked = tool
        .until("the press to pick", |_, m| match m {
            Some(ServerMessage::Picked(p)) if p.press => Some(p.handle),
            _ => None,
        })
        .unwrap();
    assert_eq!(tool.view_of(picked), Some("ProductRow"));
    assert!(
        tool.is_within(picked, row),
        "the pick is in the pressed row"
    );
    // The press picked and did not reach the app: the list is still open.
    let list = tool.instance("ProductList").expect("the product list");

    // ProductList's state, then typing in its search box.
    tool.send(&ClientMessage::Watch {
        id: 3,
        what: Watch::State,
        key: Some(list),
    })
    .unwrap();
    let query = |m: Option<&ServerMessage>| match m {
        Some(ServerMessage::State(s)) if s.inst == list => s
            .bindings
            .iter()
            .find(|b| b.name == "query" && b.kind == "var")
            .and_then(|b| b.value.as_str().map(str::to_owned)),
        _ => None,
    };
    assert_eq!(
        tool.until("ProductList's state", |_, m| query(m)).unwrap(),
        ""
    );
    let search = tool
        .find(|t, e| {
            t.view_of(e.handle) == Some("ProductList") && t.kind_of(e.handle) == Some("TextField")
        })
        .expect("ProductList's search box");
    let (x, y) = tool.centre(search).unwrap();
    window.press(x, y).unwrap();
    // The first key right after the press gives the window the focus: it
    // must be typed once.
    window.type_text("cab").unwrap();
    let mut seen = Vec::new();
    tool.until("query to read cab", |_, m| {
        let q = query(m)?;
        seen.push(q.clone());
        (q == "cab").then_some(())
    })
    .unwrap();
    // Each state sent is what had been typed so far.
    assert!(
        seen.iter().all(|q| "cab".starts_with(q.as_str())),
        "{seen:?}"
    );
}
