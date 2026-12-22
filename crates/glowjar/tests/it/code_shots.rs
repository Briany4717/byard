//! Code mode drawn by `App::shot`, through the same encoder a window uses:
//! a selection, a problem's squiggle and its tip, and the completion list,
//! with a stand-in language server answering. Where there is no GPU the
//! shot cannot be taken and the test says so and passes. With
//! `GLOWJAR_SHOTS` set, the pictures are written there to be looked at.

use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard::{ByardError, Shot};
use byard_compiler::code::{Pos, Selection};
use byld_channel::methods::{self, EditorInfo};
use byld_channel::testing::FakeServer;
use byld_channel::text::uri_of;
use glowjar::buffers::Buffers;
use glowjar::editor_link::EditorLink;
use glowjar::layout::{Layout, Shelf};
use glowjar::running::DiscoverySource;
use glowjar::{Glowjar, Start};
use serde_json::json;

use crate::canvas_shots::{near, patiently, picture};
use crate::common::{run_dir, scratch};

/// Glowjar on `root` with `file` open in Code mode, linked through `lsp`,
/// drawn after `ms` into `png`. `meanwhile` runs on a thread of its own
/// with the open files, while the app runs. False when there is no GPU.
fn shoot(
    name: &str,
    root: &Path,
    file: &str,
    lsp: &Path,
    png: &Path,
    ms: u32,
    meanwhile: impl FnOnce(Arc<Buffers>) + Send + 'static,
) -> bool {
    let data = scratch(name).join("data");
    Shelf::at(&data)
        .save_layout(
            root,
            &Layout {
                mode: "code".to_string(),
                tabs: vec![file.to_string()],
                active: file.to_string(),
                structure_open: true,
                expanded: vec![String::new(), "src".to_string()],
                ..Layout::default()
            },
        )
        .unwrap();
    let link = Arc::new(EditorLink::start_in(Some(lsp.to_path_buf())).unwrap());
    let jar = Glowjar::with_source_and_link(
        data,
        Arc::new(DiscoverySource::at(run_dir(name))),
        Start {
            project: Some(root.to_path_buf()),
            attach: None,
        },
        Some(Arc::clone(&link)),
    );
    let buffers = jar.buffers();
    std::thread::spawn(move || meanwhile(buffers));
    let res = glowjar::with_designer(jar, glowjar::Designer::linked(link))
        .size(1440, 900)
        .shot(png, &Shot::after(ms).scale(1.0));
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return false;
        }
    }
    res.unwrap();
    true
}

/// Waits for `path` to be open, then gives its document's key.
fn opened(buffers: &Buffers, path: &Path) -> String {
    let key = Buffers::key_of(&path.canonicalize().unwrap());
    let deadline = Instant::now() + Duration::from_secs(30);
    while buffers.documents().get(&key).is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    key
}

fn editor() -> EditorInfo {
    EditorInfo {
        name: "Test Editor".into(),
        version: "1".into(),
        apply_edit: true,
        show_document: true,
        cursor: true,
        reveal: true,
    }
}

/// Draws into `png`, after `ms`, a file with a selection, a problem and the
/// completion list open. False when there is no GPU. `asked` says whether
/// Glowjar asked for the completions before the picture was taken.
fn completing(png: &Path, ms: u32, asked: &Cell<bool>) -> bool {
    let name = "code-shot";
    let root = crate::canvas::inventory_copy(name).canonicalize().unwrap();
    let file = root.join("src/products.byd");
    let lsp = scratch(name).join("r").join("l");
    let mut server = FakeServer::start(&lsp, &[root.as_path()], editor(), Vec::new()).unwrap();
    let main = file.clone();
    // The stand-in server: a problem on line 18 once the file is given to
    // it, and the completions of `Te`.
    let serving = std::thread::spawn(move || {
        server.hello();
        let opened = server.notification(methods::GLOWJAR_OPEN);
        server.notify(
            methods::DIAGNOSTICS,
            json!({
                "uri": uri_of(&main).unwrap(),
                "version": opened["version"],
                "diagnostics": [{
                    "range": { "start": { "line": 17, "character": 8 }, "end": { "line": 17, "character": 18 } },
                    "severity": 1,
                    "message": "`sortDesc` is never read"
                }]
            }),
        );
        let (id, _) = server.request("textDocument/completion");
        server.respond(
            id,
            json!([
                { "label": "Text", "kind": 7, "detail": "Text(value: Str)" },
                { "label": "TextField", "kind": 7, "detail": "TextField(bind: var Str)" },
                { "label": "TextArea", "kind": 7, "detail": "TextArea(bind: var Str)" }
            ]),
        );
        server
    });
    let file_in = file.clone();
    let drew = shoot(
        name,
        &root,
        "src/products.byd",
        &lsp,
        png,
        ms,
        move |buffers| {
            let key = opened(&buffers, &file_in);
            std::thread::sleep(Duration::from_millis(600));
            let doc = buffers.documents().get(&key).unwrap();
            // `Te` typed on a new line 13, the selection from line 5 to it: the
            // completion list opens under the caret.
            doc.update(|b| {
                let end = b.text().line(11).len();
                b.edit(
                    &[(Pos::new(11, end), Pos::new(11, end), "\n    Te".to_string())],
                    Some(Selection::new(Pos::new(4, 4), Pos::new(12, 6))),
                );
            });
        },
    );
    asked.set(serving.join().is_ok());
    drew
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_code_shows_a_selection_a_problem_and_the_completion_list() {
    let _gpu = crate::common::shot_turn();
    let png = picture("code-editor");
    // The selection's blue, IntelliJ's dark theme #214283, is drawn behind
    // the selected lines.
    let asked = Cell::new(false);
    let selection = || {
        if asked.get() {
            near(&png, [0x21, 0x42, 0x83], 10)
        } else {
            0
        }
    };
    let Some(selected) = patiently(2000, |ms| completing(&png, ms, &asked), selection) else {
        return;
    };
    assert!(asked.get(), "Glowjar never asked for the completions");
    assert!(selected > 2000, "no selection ({selected} pixels)");
    // The problem's squiggle, in the theme's `bad`.
    let squiggle = near(&png, [0xE0, 0x6C, 0x75], 30);
    assert!(squiggle > 20, "no squiggle ({squiggle} pixels)");
}
