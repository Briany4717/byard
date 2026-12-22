//! Glowjar and the editor in step (G16), against a stand-in for the
//! language server's side of the channel: the canvas draws the editor's
//! unsaved text, follows its cursor, shows its own selection there and
//! makes its edits in the editor's buffer; the window says which editor is
//! connected, opens what the editor asks for, and the attached app
//! outlines what the cursor is in.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_core::inspect::ElementKey;
use byld_channel::methods::{self, Changed, Document, EditorInfo};
use byld_channel::testing::FakeServer;
use byld_channel::text::uri_of;
use glowjar::Start;
use glowjar::canvas::edits::Editor;
use glowjar::canvas::inspector::{Input, Inspector};
use glowjar::canvas::selection::Selection;
use glowjar::canvas::{PreviewHost, pick};
use glowjar::editor_link::canvas::{Shown, follow_editor, show_selections};
use glowjar::editor_link::{EditorLink, LinkedSink};
use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use serde_json::json;

use crate::canvas::{drawn, project, show, texts, wait};
use crate::common::{Glow, InspectedApp, SHOP, W, run_dir, scratch};

const MAIN: &str = "View Main() {
    Column #[p: 8, gap: 4, width: 240, height: 120] {
        Text(\"Products\")
        Text(\"In stock\")
    }
}

preview \"plain\" #[size: (240, 120)] { Main() }
";

fn editor_info() -> EditorInfo {
    EditorInfo {
        name: "Test Editor".into(),
        version: "1".into(),
        apply_edit: true,
        show_document: true,
        cursor: true,
        reveal: true,
    }
}

/// A server for `root` with `main` open at version 1, in a folder of its own.
fn server_for(name: &str, root: &Path, main: &str) -> (FakeServer, PathBuf) {
    let lsp = scratch(name).join("r").join("l");
    let doc = Document {
        uri: uri_of(&root.join("src/main.byd")).unwrap(),
        version: 1,
        text: main.into(),
    };
    let server = FakeServer::start(&lsp, &[root], editor_info(), vec![doc]).unwrap();
    (server, lsp)
}

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{what} did not happen"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn at(text: &str, needle: &str) -> Position {
    let offset = text.find(needle).unwrap_or_else(|| panic!("{needle:?}"));
    byld_channel::text::position(text, offset)
}

fn replace(text: &str, from: &str, to: &str) -> TextDocumentContentChangeEvent {
    let start = text.find(from).unwrap();
    TextDocumentContentChangeEvent {
        range: Some(byld_channel::text::range(text, start, start + from.len())),
        range_length: None,
        text: to.into(),
    }
}

/// The key of the element of `cell` written at `needle` in `text`.
fn key_at(host: &PreviewHost, cell: &str, text: &str, needle: &str) -> ElementKey {
    let offset = u32::try_from(text.find(needle).unwrap()).unwrap();
    host.read_record(cell, |record| {
        record
            .elements
            .iter()
            .find(|e| e.span.start == offset && pick::file_of(record, e).is_some())
            .map(|e| e.key)
    })
    .flatten()
    .unwrap_or_else(|| panic!("nothing is written at {needle:?}"))
}

#[test]
fn the_canvas_draws_follows_and_edits_the_editors_buffer() {
    let root = project("link-canvas", &[("main.byd", MAIN)])
        .canonicalize()
        .unwrap();
    let main = root.join("src/main.byd");
    let (mut server, lsp) = server_for("link-canvas", &root, MAIN);
    let link = Arc::new(EditorLink::start_in(Some(lsp)).unwrap());
    link.follow(&root);
    server.hello();
    until("the link connected", || link.status().connected);

    let host = Arc::new(PreviewHost::start().unwrap());
    let selection = Arc::new(Selection::new());
    let shown: Shown = Arc::new(std::sync::Mutex::new(Some(Arc::from(root.as_path()))));
    let _following = follow_editor(&link, &host, &selection, Arc::clone(&shown));
    link.spawn(show_selections(
        Arc::downgrade(&link),
        Arc::downgrade(&host),
        Arc::clone(&selection),
        shown,
    ));
    host.show(show(&root, "src/main.byd"));
    let state = wait(&host, "the preview drew", drawn);
    let cell = state.cells[0].id.clone();

    // Typing in the editor redraws the preview before anything is saved.
    let version = host.version_of(&cell);
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&main).unwrap(),
            version: 2,
            content_changes: vec![replace(MAIN, "Products", "Stock")],
        },
    );
    let typed = MAIN.replace("Products", "Stock");
    wait(&host, "the preview drew the unsaved text", |_| {
        host.version_of(&cell) > version && texts(&host, &cell).contains(&"Stock".to_string())
    });
    assert_eq!(std::fs::read_to_string(&main).unwrap(), MAIN);

    // The cursor on a line selects the element written there.
    let text_key = key_at(&host, &cell, &typed, "Text(\"In stock\")");
    let moved = selection.get().version;
    server.notify(
        methods::CURSOR,
        json!({
            "textDocument": { "uri": uri_of(&main).unwrap() },
            "position": at(&typed, "stock\")"),
        }),
    );
    until("the cursor selected the text", || {
        selection.get().primary() == Some(text_key)
    });
    let now = selection.get();
    assert!(now.by_editor);
    assert_eq!(now.cell, cell);
    // One change of the selection: the next frame of the canvas draws it.
    assert_eq!(now.version, moved + 1);
    // ...and is not shown back in the editor.
    assert!(!server.asked_within(methods::REVEAL, Duration::from_millis(200)));

    // A selection made on the canvas is shown in the editor, without the
    // focus.
    let column = key_at(&host, &cell, &typed, "Column");
    selection.select(&cell, Some(column), false);
    let (id, params) = server.request(methods::REVEAL);
    assert_eq!(params["takeFocus"], false);
    assert_eq!(params["uri"], json!(uri_of(&main).unwrap()));
    assert_eq!(params["range"]["start"], json!(at(&typed, "Column")));
    server.respond(id, "showDocument");

    // A property change is made in the editor's buffer, as one edit there.
    let inspector = Inspector::new(Arc::clone(&host), Arc::clone(&selection));
    let editor = Arc::new(Editor::with_sink(
        &root,
        Box::new(LinkedSink::new(&root, Arc::clone(&link))),
    ));
    let writing = Arc::clone(&editor);
    let set = std::thread::spawn(move || writing_set(&inspector, &writing));
    let (id, params) = server.request(methods::APPLY_EDIT);
    let doc = &params["edit"]["documentChanges"][0];
    assert_eq!(doc["textDocument"]["version"], 2);
    let edit = &doc["edits"][0];
    assert_eq!(edit["newText"], "12");
    let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
    assert_eq!(range.start, at(&typed, "8, gap"));
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&main).unwrap(),
            version: 3,
            content_changes: vec![TextDocumentContentChangeEvent {
                range: Some(range),
                range_length: None,
                text: "12".into(),
            }],
        },
    );
    server.respond(id, json!({ "applied": true }));
    set.join().unwrap().unwrap();
    // The editor saves it; the file is as it was until then.
    assert_eq!(std::fs::read_to_string(&main).unwrap(), MAIN);
    assert!(link.buffer(&main).unwrap().1.contains("p: 12"));
}

fn writing_set(inspector: &Inspector, editor: &Editor) -> Result<(), String> {
    inspector
        .set(editor, "p", Input::Typed("12".into()))
        .map_err(|e| e.to_string())
}

#[test]
fn the_window_names_the_editor_opens_what_it_asks_for_and_outlines_its_cursor_in_the_app() {
    let run = run_dir("link-window");
    let app = InspectedApp::start(&run, "shop", SHOP, 400.0, 300.0);
    let main = app.root.join("src/main.byd").canonicalize().unwrap();
    let root = app.root.canonicalize().unwrap();
    let (mut server, lsp) = server_for("link-window", &root, SHOP);
    let link = Arc::new(EditorLink::start_in(Some(lsp)).unwrap());
    let data = scratch("link-window").join("data");
    let start = Start {
        project: Some(root.clone()),
        attach: None,
    };
    let mut glow = Glow::start_linked(&data, &run, start, (W, 1400.0), Some(Arc::clone(&link)));

    // Glowjar says hello once its view has opened the project, which takes
    // frames: they are drawn here, before the hello is read.
    glow.wait_until(
        "the editor in the status bar",
        Duration::from_secs(20),
        |g| g.shows("Test Editor"),
    );
    server.hello();

    // "Open in Glowjar" on a line opens the file there, beside its canvas.
    server.notify(
        methods::SHOW,
        json!({ "uri": uri_of(&main).unwrap(), "view": "ProductRow", "line": 15 }),
    );
    glow.wait_until("the file at the line", Duration::from_secs(10), |g| {
        g.shows("16:1")
    });
    assert!(glow.named("Split").contains(&"Split".to_string()));

    // The editor's cursor moves the caret of the same file.
    server.notify(
        methods::CURSOR,
        json!({
            "textDocument": { "uri": uri_of(&main).unwrap() },
            "position": at(SHOP, "\"Products\""),
        }),
    );
    glow.wait_until("the caret followed", Duration::from_secs(10), |g| {
        g.shows("3:14")
    });

    // Attached, the cursor outlines the element under it in the app.
    glow.tap_control("Live");
    glow.wait_until("the Live tool window", Duration::from_secs(10), |g| {
        g.shows("Attach")
    });
    glow.streams += 1;
    glow.tap("Attach");
    glow.wait_until("the tree", Duration::from_secs(10), |g| g.shows("Attached"));
    server.notify(
        methods::CURSOR,
        json!({
            "textDocument": { "uri": uri_of(&main).unwrap() },
            "position": at(SHOP, "Products"),
        }),
    );
    let products = app.place_of("Products");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // Apply what the session sent, so the index of where each element
        // is written is up to date.
        glow.apply();
        let outlined = app.drawn().boxes.iter().any(|(rect, border)| {
            border.to_bits() == 2.0_f32.to_bits()
                && rect[0] <= products.0
                && products.0 <= rect[0] + rect[2]
                && rect[1] <= products.1
                && products.1 <= rect[1] + rect[3]
        });
        if outlined {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the app outlined nothing: {:?}",
            app.drawn().boxes
        );
        std::thread::sleep(Duration::from_millis(10));
        // The cursor is sent again, as a plugin sends it while it moves, in
        // case the tree arrived after the first.
        server.notify(
            methods::CURSOR,
            json!({
                "textDocument": { "uri": uri_of(&main).unwrap() },
                "position": at(SHOP, "Products"),
            }),
        );
    }
}
