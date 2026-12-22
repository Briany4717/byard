//! The link against a stand-in for `byld-lsp`'s side of the channel:
//! finding the server, the buffers, edits, reveals, the cursor and leaving.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use byld_channel::methods::{self, Changed, Document, EditorInfo};
use byld_channel::testing::FakeServer;
use byld_channel::text::uri_of;
use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use serde_json::json;

use super::*;
use crate::canvas::edits::Sink;

const MAIN: &str = "View Main() {\n    Column #[p: 8] {\n        Text(\"rows\")\n    }\n}\n";

struct Scene {
    root: PathBuf,
    /// Where the server listens. Not under `root`: a Unix socket's path holds
    /// about a hundred bytes, and macOS's temporary folder takes half of them.
    lsp: PathBuf,
}

impl Scene {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!("glowjar-link-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("shop/src")).unwrap();
        std::fs::write(
            base.join("shop/byard.toml"),
            "[project]\nname = \"shop\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(base.join("shop/src/main.byd"), MAIN).unwrap();
        let base = base.canonicalize().unwrap();
        Self {
            root: base.join("shop"),
            lsp: std::env::temp_dir()
                .join(format!("gj-{tag}-{}", std::process::id()))
                .join("l"),
        }
    }

    fn main(&self) -> PathBuf {
        self.root.join("src/main.byd")
    }

    fn server(&self, roots: &[&Path], open: bool) -> FakeServer {
        let documents = if open {
            vec![Document {
                uri: uri_of(&self.main()).unwrap(),
                version: 1,
                text: MAIN.into(),
            }]
        } else {
            Vec::new()
        };
        let editor = EditorInfo {
            name: "Test Editor".into(),
            version: "1".into(),
            apply_edit: true,
            show_document: true,
            cursor: true,
            reveal: true,
        };
        FakeServer::start(&self.lsp, roots, editor, documents).unwrap()
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        if let Some(base) = self.root.parent() {
            let _ = std::fs::remove_dir_all(base);
        }
        if let Some(run) = self.lsp.parent() {
            let _ = std::fs::remove_dir_all(run);
        }
    }
}

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{what} did not happen"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn listen(link: &EditorLink) -> (Subscription, Receiver<Heard>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let sub = link.subscribe(Arc::new(move |h: &Heard| {
        let _ = tx.send(h.clone());
    }));
    (sub, rx)
}

fn heard(rx: &Receiver<Heard>, wanted: impl Fn(&Heard) -> bool) -> Heard {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let h = rx.recv_timeout(left).expect("the link said nothing");
        if wanted(&h) {
            return h;
        }
    }
}

fn change(range: ((u32, u32), (u32, u32)), text: &str) -> TextDocumentContentChangeEvent {
    TextDocumentContentChangeEvent {
        range: Some(Range::new(
            Position::new(range.0.0, range.0.1),
            Position::new(range.1.0, range.1.1),
        )),
        range_length: None,
        text: text.into(),
    }
}

// One session, followed from the hello to an edit the editor refused.
#[test]
#[allow(clippy::too_many_lines)]
fn the_link_keeps_the_editors_buffers_and_edits_them_there() {
    let scene = Scene::new("buffers");
    let main = scene.main();
    let mut server = scene.server(&[&scene.root], true);
    let link = Arc::new(EditorLink::start_in(Some(scene.lsp.clone())).unwrap());
    let (_sub, rx) = listen(&link);
    link.follow(&scene.root);

    // It says hello for its project, and has the editor's buffers.
    assert_eq!(server.hello().project, scene.root.to_string_lossy());
    until("the link connected", || link.status().connected);
    let status = link.status();
    assert_eq!(status.editor, "Test Editor");
    assert_eq!(status.documents, 1);
    assert!(status.edits && status.cursor);
    assert_eq!(link.buffer(&main), Some((1, Arc::new(MAIN.to_string()))));
    heard(&rx, |h| matches!(h, Heard::Buffer { text: Some(_), .. }));

    // The editor's typing reaches the copy, and the canvas hears of it.
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&main).unwrap(),
            version: 2,
            content_changes: vec![change(((2, 14), (2, 18)), "items")],
        },
    );
    let typed = MAIN.replace("rows", "items");
    until("the change arrived", || {
        link.buffer(&main) == Some((2, Arc::new(typed.clone())))
    });
    let h = heard(
        &rx,
        |h| matches!(h, Heard::Buffer { text: Some(t), .. } if t.contains("items")),
    );
    assert_eq!(
        h,
        Heard::Buffer {
            path: Arc::from(main.as_path()),
            text: Some(Arc::new(typed.clone()))
        }
    );

    // A change that skips a version makes the link ask for the whole text.
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&main).unwrap(),
            version: 5,
            content_changes: vec![change(((0, 0), (0, 0)), "// lost\n")],
        },
    );
    let (id, params) = server.request(methods::DOCUMENT_TEXT);
    assert_eq!(params["uri"], json!(uri_of(&main).unwrap()));
    let whole = format!("// kept\n{typed}");
    server.respond(
        id,
        Document {
            uri: uri_of(&main).unwrap(),
            version: 5,
            text: whole.clone(),
        },
    );
    until("the whole text arrived", || {
        link.buffer(&main) == Some((5, Arc::new(whole.clone())))
    });

    // An edit goes to the editor, and is made once its change is back.
    let at = whole.find('8').unwrap();
    let editing = Arc::clone(&link);
    let path = main.clone();
    let before = whole.clone();
    let edit =
        std::thread::spawn(move || editing.apply(&path, &before, &[(at, at + 1, "16")], "Set p"));
    let (id, params) = server.request(methods::APPLY_EDIT);
    assert_eq!(params["label"], "Set p");
    let doc = &params["edit"]["documentChanges"][0];
    assert_eq!(doc["textDocument"]["version"], 5);
    assert_eq!(doc["edits"][0]["newText"], "16");
    assert_eq!(
        doc["edits"][0]["range"]["start"],
        json!({ "line": 2, "character": 16 })
    );
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&main).unwrap(),
            version: 6,
            content_changes: vec![change(((2, 16), (2, 17)), "16")],
        },
    );
    server.respond(id, json!({ "applied": true }));
    edit.join().unwrap().unwrap();
    let after = whole.replace("p: 8", "p: 16");
    assert_eq!(link.buffer(&main), Some((6, Arc::new(after.clone()))));

    // The editor's refusal is the edit's.
    let editing = Arc::clone(&link);
    let path = main.clone();
    let before = after.clone();
    let edit = std::thread::spawn(move || editing.apply(&path, &before, &[(0, 2, "")], "Cut"));
    let (id, _) = server.request(methods::APPLY_EDIT);
    server.respond(
        id,
        json!({ "applied": false, "failureReason": "the file changed" }),
    );
    let refused = edit.join().unwrap().unwrap_err();
    assert!(refused.contains("the file changed"), "{refused}");
    // An edit computed on another text is refused before it is sent.
    let stale = link
        .apply(&main, MAIN, &[(0, 1, "x")], "Stale")
        .unwrap_err();
    assert!(stale.contains("changed in the editor"), "{stale}");
}

#[test]
fn the_cursor_a_show_and_a_reveal_cross_the_link() {
    let scene = Scene::new("cursor");
    let main = scene.main();
    let mut server = scene.server(&[&scene.root], true);
    let link = Arc::new(EditorLink::start_in(Some(scene.lsp.clone())).unwrap());
    let (_sub, rx) = listen(&link);
    link.follow(&scene.root);
    server.hello();
    until("the link connected", || link.status().connected);

    server.notify(
        methods::CURSOR,
        json!({
            "textDocument": { "uri": uri_of(&main).unwrap() },
            "position": { "line": 2, "character": 10 }
        }),
    );
    let h = heard(&rx, |h| matches!(h, Heard::Cursor { .. }));
    let offset = MAIN.find("Text").unwrap() + 2;
    assert_eq!(
        h,
        Heard::Cursor {
            path: Arc::from(main.as_path()),
            offset,
            line: 3,
            column: 11
        }
    );

    server.notify(
        methods::SHOW,
        json!({ "uri": uri_of(&main).unwrap(), "preview": "Main/plain", "line": 6 }),
    );
    let h = heard(&rx, |h| matches!(h, Heard::Show { .. }));
    assert_eq!(
        h,
        Heard::Show {
            path: main.clone(),
            line: 7
        }
    );

    // A selection is shown without the focus; an editor that cannot show it
    // leaves the place to the fallback.
    let start = MAIN.find("Column").unwrap();
    link.reveal(&main, start, start + 6, false, None).unwrap();
    let (id, params) = server.request(methods::REVEAL);
    assert_eq!(params["takeFocus"], false);
    assert_eq!(
        params["range"]["start"],
        json!({ "line": 1, "character": 4 })
    );
    server.respond(id, "showDocument");
    let (fell_back, fallen) = std::sync::mpsc::channel();
    link.reveal(
        &main,
        0,
        0,
        true,
        Some(Box::new(move || {
            let _ = fell_back.send(());
        })),
    )
    .unwrap();
    let (id, _) = server.request(methods::REVEAL);
    server.respond(id, "unsupported");
    fallen.recv_timeout(Duration::from_secs(30)).unwrap();
}

#[test]
fn a_file_the_editor_has_open_is_edited_in_its_buffer_and_any_other_on_disk() {
    let scene = Scene::new("sink");
    std::fs::write(scene.root.join("src/parts.byd"), "View Part() {}\n").unwrap();
    let mut server = scene.server(&[&scene.root], true);
    let link = Arc::new(EditorLink::start_in(Some(scene.lsp.clone())).unwrap());
    link.follow(&scene.root);
    server.hello();
    until("the link connected", || link.status().connected);
    let sink = LinkedSink::new(&scene.root, Arc::clone(&link));

    // Not open: the disk, as without a link.
    assert_eq!(sink.read("src/parts.byd").unwrap(), "View Part() {}\n");
    let edit = byard_compiler::fmt::Edit {
        start: 5,
        end: 9,
        text: "Piece".into(),
    };
    sink.write(
        "src/parts.byd",
        "View Part() {}\n",
        std::slice::from_ref(&edit),
        "View Piece() {}\n",
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(scene.root.join("src/parts.byd")).unwrap(),
        "View Piece() {}\n"
    );
    assert!(!server.asked_within(methods::APPLY_EDIT, Duration::from_millis(100)));

    // Open: the buffer, and the edit is the editor's.
    let typed = format!("{MAIN}// unsaved\n");
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&scene.main()).unwrap(),
            version: 2,
            content_changes: vec![change(((5, 0), (5, 0)), "// unsaved\n")],
        },
    );
    until("the change arrived", || {
        link.buffer(&scene.main()).is_some_and(|b| b.0 == 2)
    });
    assert_eq!(sink.read("src/main.byd").unwrap(), typed);
    let sink = Arc::new(sink);
    let writing = Arc::clone(&sink);
    let before = typed.clone();
    let write = std::thread::spawn(move || {
        let edit = byard_compiler::fmt::Edit {
            start: 5,
            end: 9,
            text: "Home".into(),
        };
        writing.write("src/main.byd", &before, &[edit], "")
    });
    let (id, params) = server.request(methods::APPLY_EDIT);
    assert_eq!(
        params["edit"]["documentChanges"][0]["edits"][0]["newText"],
        "Home"
    );
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&scene.main()).unwrap(),
            version: 3,
            content_changes: vec![change(((0, 5), (0, 9)), "Home")],
        },
    );
    server.respond(id, json!({ "applied": true }));
    write.join().unwrap().unwrap();
    // The file on disk is the editor's to save.
    assert_eq!(std::fs::read_to_string(scene.main()).unwrap(), MAIN);
    assert!(
        sink.read("src/main.byd")
            .unwrap()
            .starts_with("View Home()")
    );
}

#[test]
fn the_link_finds_its_server_when_it_starts_and_lets_go_when_it_stops() {
    let scene = Scene::new("discovery");
    let elsewhere = scene.root.parent().unwrap().join("other");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let other = scene.server(&[&elsewhere], false);
    let link = EditorLink::start_in(Some(scene.lsp.clone())).unwrap();
    let (_sub, rx) = listen(&link);
    link.follow(&scene.root);
    // A server of another workspace is not connected to.
    std::thread::sleep(Duration::from_millis(200));
    assert!(!link.status().connected);
    drop(other);

    // One that serves the project is, as soon as it writes its file.
    let mut server = scene.server(&[scene.root.parent().unwrap()], true);
    server.hello();
    until("the link connected", || link.status().connected);
    assert!(link.buffer(&scene.main()).is_some());

    // The editor closes: the buffers speak for the disk again.
    drop(server);
    until("the link let go", || !link.status().connected);
    assert_eq!(link.buffer(&scene.main()), None);
    let h = heard(&rx, |h| matches!(h, Heard::Buffer { text: None, .. }));
    assert_eq!(
        h,
        Heard::Buffer {
            path: Arc::from(scene.main()),
            text: None
        }
    );
}

/// `byld-lsp` as the workspace's build left it beside this test, if it did.
fn built_server() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.parent()?;
    let server = dir.join(format!("byld-lsp{}", std::env::consts::EXE_SUFFIX));
    server.is_file().then_some(server)
}

#[test]
fn with_no_editors_server_glowjar_starts_its_own_and_gives_way_to_one() {
    let Some(program) = built_server() else {
        println!("skipped: byld-lsp is not built beside this test (cargo build -p byld-lsp)");
        return;
    };
    let mut scene = Scene::new("own");
    // The server writes its file in `byard/lsp` under its runtime folder.
    scene.lsp = scene.root.parent().unwrap().join("byard").join("lsp");
    let link = EditorLink::start_in(Some(scene.lsp.clone())).unwrap();
    link.serve_language_with(program);
    link.follow(&scene.root);
    until("its own server", || {
        let s = link.status();
        s.connected && s.own && s.language
    });
    assert_eq!(link.status().editor, "Glowjar");
    let own_pid = std::fs::read_dir(&scene.lsp)
        .unwrap()
        .filter_map(Result::ok)
        .find(|e| e.path().extension().is_some_and(|x| x == "json"))
        .and_then(|e| e.file_name().to_str().map(str::to_string))
        .unwrap();

    // It answers the language features of a file Glowjar edits.
    let uri = uri_of(&scene.main()).unwrap();
    link.notify(
        methods::GLOWJAR_OPEN,
        json!({ "uri": uri, "version": 1, "text": MAIN }),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    link.ask(
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 1, "character": 6 } }),
        move |answer| {
            let _ = tx.send(answer);
        },
    );
    let hover = rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
    assert!(hover.to_string().contains("Column"), "{hover}");

    // An editor's server for the project is preferred: Glowjar's stops.
    let _editors = scene.server(&[&scene.root], false);
    until("the editor's server", || {
        let s = link.status();
        s.connected && !s.own && s.editor == "Test Editor"
    });
    until("its own server gone", || !scene.lsp.join(&own_pid).exists());
}
