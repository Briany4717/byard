//! Code mode's editor driven as a person drives it: a click in the code,
//! keys and letters typed, the save shortcut, and what follows the text as
//! it is typed (the tab's mark, the Structure window, the canvas).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use byard_compiler::code::{Buffer, Pos, Severity};
use byld_channel::methods::{self, EditorInfo};
use byld_channel::testing::FakeServer;
use byld_channel::text::uri_of;
use iris::editor_link::EditorLink;
use serde_json::json;

use iris::Start;
use iris::layout::{Layout, Shelf};

use crate::canvas::project;
use crate::common::{Glow, run_dir, scratch};

const WAIT: Duration = Duration::from_secs(20);

const MAIN: &str = "View Main() {\n    Text(\"hello\")\n}\n\npreview \"plain\" #[size: (200, 60)] {\n    Main()\n}\n";

/// Iris on `root` with `file` open in `mode`.
fn open(name: &str, root: &Path, file: &str, mode: &str) -> Glow {
    open_linked(name, root, file, mode, None)
}

/// [`open`], in step with a language server through `link`.
fn open_linked(
    name: &str,
    root: &Path,
    file: &str,
    mode: &str,
    link: Option<Arc<EditorLink>>,
) -> Glow {
    open_in(&scratch(name).join("data"), name, root, file, mode, link)
}

/// [`open_linked`], with what it keeps between runs in `data`.
pub fn open_in(
    data: &Path,
    name: &str,
    root: &Path,
    file: &str,
    mode: &str,
    link: Option<Arc<EditorLink>>,
) -> Glow {
    Shelf::at(data)
        .save_layout(
            root,
            &Layout {
                mode: mode.to_string(),
                tabs: vec![file.to_string()],
                active: file.to_string(),
                expanded: vec![String::new(), "src".to_string()],
                ..Layout::default()
            },
        )
        .unwrap();
    let start = Start {
        project: Some(root.to_path_buf()),
        attach: None,
    };
    let mut glow = Glow::start_linked(data, &run_dir(name), start, (1440.0, 900.0), link);
    glow.answer_all();
    glow.wait_until("the file", WAIT, |g| {
        g.document_text(&root.join(file)).is_some()
    });
    glow
}

/// Types `text` a letter at a time, as keys give it.
pub fn type_keys(glow: &mut Glow, text: &str) {
    for c in text.chars() {
        if c == '\n' {
            glow.press_key("enter");
        } else {
            glow.type_text(&c.to_string());
        }
    }
    glow.apply();
}

/// Clicks in the code, on the text `label`, to give the editor the focus.
pub fn click_on(glow: &mut Glow, label: &str) {
    let at = glow.place_of(label);
    glow.tap_at(at);
}

fn main_project(name: &str) -> PathBuf {
    project(name, &[("main.byd", MAIN)]).canonicalize().unwrap()
}

#[test]
fn typing_marks_the_tab_and_the_save_shortcut_writes_the_file() {
    let root = main_project("code-save");
    let file = root.join("src/main.byd");
    let mut glow = open("code-save", &root, "src/main.byd", "code");
    assert!(glow.shows("main.byd") && !glow.has("main.byd, modified"));
    // The status bar's crumbs name the view the caret is in.
    glow.wait_until("the caret's view in the crumbs", WAIT, |g| {
        g.frame
            .texts()
            .iter()
            .any(|t| t.text == "Main" && t.y > g.height - 30.0)
    });
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    // A bracket typed brings its closer, which the closer typed steps over.
    type_keys(&mut glow, "\nText(\"bye\")");
    let typed = glow.document_text(&file).unwrap();
    assert_eq!(
        typed,
        MAIN.replace(
            "    Text(\"hello\")\n",
            "    Text(\"hello\")\n    Text(\"bye\")\n"
        ),
    );
    glow.wait_until("the tab is marked", WAIT, |g| g.has("main.byd, modified"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), MAIN);
    glow.key("mod+s");
    glow.wait_until("the file is written", WAIT, |g| {
        std::fs::read_to_string(&file).unwrap() == typed && !g.has("main.byd, modified")
    });
    // Undo goes back to before the typing, a word at a time, which differs
    // from the disk now; redo comes back to what was saved.
    let undos = undo_until(&mut glow, &file, MAIN);
    assert!(undos > 1, "{undos}");
    glow.wait_until("the tab is marked again", WAIT, |g| {
        g.has("main.byd, modified")
    });
    for _ in 0..undos {
        glow.key("mod+shift+z");
    }
    glow.wait_until("and made again", WAIT, |g| {
        g.document_text(&file).as_deref() == Some(typed.as_str()) && !g.has("main.byd, modified")
    });
}

#[test]
fn what_is_typed_shows_in_the_structure_and_on_the_canvas_before_it_is_saved() {
    let root = main_project("code-follow");
    let file = root.join("src/main.byd");
    let mut glow = open("code-follow", &root, "src/main.byd", "code");
    glow.wait_until("the structure", WAIT, |g| g.shows("Main"));
    click_on(&mut glow, "\"hello\"");
    glow.key("mod+end");
    // Each opener brings its closer, which the closer typed steps over, and
    // Enter between braces opens the block, indented.
    type_keys(&mut glow, "\nView Extra() {\nText(\"extra\")");
    glow.key("mod+end");
    type_keys(
        &mut glow,
        "\n\npreview \"extra\" #[size: (200, 60)] {\nExtra()",
    );
    let text = glow.document_text(&file).unwrap();
    assert_eq!(
        text,
        format!(
            "{MAIN}\nView Extra() {{\n    Text(\"extra\")\n}}\n\npreview \"extra\" #[size: (200, 60)] {{\n    Extra()\n}}"
        )
    );
    glow.wait_until("the new view in the structure", WAIT, |g| g.shows("Extra"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), MAIN);
    // The canvas draws the document as typed: two previews.
    glow.tap_control("Design");
    glow.wait_until("the canvas lists both previews", WAIT, |g| {
        g.shows("plain") && g.shows("extra")
    });
}

#[test]
fn an_edit_from_the_canvas_is_undone_in_the_code() {
    let root = main_project("code-canvas");
    let file = root.join("src/main.byd");
    let mut glow = open("code-canvas", &root, "src/main.byd", "code");
    // An edit the canvas makes, as a drag in the panel makes it: through
    // the canvas's own editor, into the open document.
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, " // a");
    let typed = glow.document_text(&file).unwrap();
    iris_canvas_edit(&glow, &root, "\"hello\"", "\"hi\"");
    glow.wait_until("the canvas's edit is in the code", WAIT, |g| {
        g.document_text(&file)
            .is_some_and(|t| t.contains("Text(\"hi\") // a"))
    });
    // One history: Ctrl+Z in the code takes back the canvas's edit first,
    // then the typing.
    glow.key("mod+z");
    glow.wait_until("the canvas's edit undone", WAIT, |g| {
        g.document_text(&file).as_deref() == Some(typed.as_str())
    });
    undo_until(&mut glow, &file, MAIN);
}

/// Presses Ctrl+Z until `file`'s document is `text`, at most ten times.
/// Gives how many it took.
fn undo_until(glow: &mut Glow, file: &Path, text: &str) -> usize {
    for undos in 1..=10 {
        glow.key("mod+z");
        if glow.document_text(file).as_deref() == Some(text) {
            return undos;
        }
    }
    panic!(
        "undo never gave back {text:?}: {:?}",
        glow.document_text(file)
    );
}

/// Makes the canvas's edit replacing `from` with `to` in `src/main.byd`,
/// through the sink the canvas writes with.
fn iris_canvas_edit(glow: &Glow, root: &Path, from: &str, to: &str) {
    use iris::canvas::edits::Sink;
    let sink = iris::buffers::sink::BufferSink::new(
        root,
        std::sync::Arc::clone(&glow.buffers),
        Box::new(iris::canvas::edits::DiskSink::new(root)),
    );
    let before = sink.read("src/main.byd").unwrap();
    let at = before.find(from).unwrap();
    let edit = byard_compiler::fmt::Edit {
        start: at,
        end: at + from.len(),
        text: to.to_string(),
    };
    let after = before.replacen(from, to, 1);
    sink.write("src/main.byd", &before, &[edit], &after)
        .unwrap();
}

/// The server reads byld and nothing else: a Rust file of the project is not
/// given to it, which would mark every line of it.
#[test]
fn the_language_server_is_given_only_byld() {
    let root = main_project("code-rust");
    std::fs::write(root.join("src/lib.rs"), "use std::path::Path;\n").unwrap();
    let lsp = scratch("code-rust").join("r").join("l");
    let mut server = FakeServer::start(&lsp, &[root.as_path()], editor(), Vec::new()).unwrap();
    let link = Arc::new(EditorLink::start_in(Some(lsp)).unwrap());
    let mut glow = open_linked("code-rust", &root, "src/lib.rs", "code", Some(link));
    server.hello();
    glow.wait_until("the server", WAIT, |g| g.buffers.has_language());
    let rust = iris::buffers::Buffers::key_of(&root.join("src/lib.rs"));
    assert_eq!(glow.buffers.hover(&rust, 1, 5), "");
    assert_eq!(glow.buffers.completions(&rust), Vec::new());
    click_on(&mut glow, "main.byd");
    let opened = server.notification(methods::IRIS_OPEN);
    let main = uri_of(&root.join("src/main.byd")).unwrap();
    assert_eq!(opened["uri"], json!(main), "the first it is given");
}

/// An entry put in place closes the list, and asks for no other: the next one
/// asked for is of the next word typed.
#[test]
fn an_accepted_completion_does_not_open_the_list_again() {
    let root = main_project("code-accepted");
    let file = root.join("src/main.byd");
    let lsp = scratch("code-accepted").join("r").join("l");
    let mut server = FakeServer::start(&lsp, &[root.as_path()], editor(), Vec::new()).unwrap();
    let link = Arc::new(EditorLink::start_in(Some(lsp)).unwrap());
    let mut glow = open_linked("code-accepted", &root, "src/main.byd", "code", Some(link));
    server.hello();
    server.notification(methods::IRIS_OPEN);
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, "\nT");
    let (id, _) = server.request("textDocument/completion");
    server.respond(
        id,
        json!([{ "label": "Text", "kind": 7, "detail": "a line of text" }]),
    );
    glow.wait_until("the popup", WAIT, |g| g.shows("a line of text"));
    glow.press_key("enter");
    glow.wait_until("the completion", WAIT, |g| {
        g.document_text(&file)
            .is_some_and(|t| t.contains("\n    Text\n}"))
    });
    glow.wait_until("the popup closed", WAIT, |g| !g.shows("a line of text"));
    type_keys(&mut glow, "\nR");
    let (_, params) = server.request("textDocument/completion");
    assert_eq!(params["position"]["line"], 3);
}

#[test]
fn the_language_server_marks_completes_and_reformats_the_code() {
    let root = main_project("code-language");
    let file = root.join("src/main.byd");
    std::fs::write(
        root.join("src/parts.byd"),
        "View Part() {\n    Text(\"part\")\n}\n",
    )
    .unwrap();
    // A server for the project whose editor has nothing open: the file is
    // Iris's to edit, and its text goes to the server.
    let lsp = scratch("code-language").join("r").join("l");
    let mut server = FakeServer::start(&lsp, &[root.as_path()], editor(), Vec::new()).unwrap();
    let link = Arc::new(EditorLink::start_in(Some(lsp)).unwrap());
    let mut glow = open_linked("code-language", &root, "src/main.byd", "code", Some(link));
    server.hello();
    let opened = server.notification(methods::IRIS_OPEN);
    assert_eq!(opened["uri"], json!(uri_of(&file).unwrap()));
    assert_eq!(opened["text"], MAIN);
    let version = opened["version"].clone();

    // Its diagnostics are drawn under the code, and their message is the
    // tip over it.
    server.notify(
        methods::DIAGNOSTICS,
        json!({
            "uri": uri_of(&file).unwrap(),
            "version": version,
            "diagnostics": [{
                "range": { "start": { "line": 1, "character": 4 }, "end": { "line": 1, "character": 8 } },
                "severity": 1,
                "message": "Text wants a value"
            }]
        }),
    );
    let doc = glow
        .buffers
        .documents()
        .get(&iris::buffers::Buffers::key_of(&file))
        .unwrap();
    glow.wait_until("the mark", WAIT, |_| !doc.read(|b| b.marks().is_empty()));
    let mark = doc.read(|b| b.marks()[0].clone());
    assert_eq!((mark.start, mark.end), (Pos::new(1, 4), Pos::new(1, 8)));
    assert_eq!(mark.severity, Severity::Error);

    // A word typed asks for completions; the popup lists them, and Enter
    // puts the picked one in place of the word.
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    type_keys(&mut glow, "\nTe");
    let (id, params) = server.request("textDocument/completion");
    assert_eq!(params["position"], json!({ "line": 2, "character": 6 }));
    server.respond(
        id,
        json!([
            { "label": "Toggle", "kind": 7, "detail": "a switch" },
            { "label": "Text", "kind": 7, "detail": "a line of text", "insertText": "Text" },
            { "label": "TextField", "kind": 7, "insertText": "TextField(${1:value})",
              "insertTextFormat": 2 }
        ]),
    );
    glow.wait_until("the popup", WAIT, |g| g.shows("a line of text"));
    assert!(
        !g_shows_toggle(&glow),
        "entries that do not start with the word are left out"
    );
    glow.press_key("down");
    glow.press_key("enter");
    glow.wait_until("the completion", WAIT, |g| {
        g.document_text(&file)
            .is_some_and(|t| t.contains("    TextField(value)\n}"))
    });
    glow.wait_until("the popup closed", WAIT, |g| !g.shows("a line of text"));

    // Ctrl+B goes to the declaration the server names, in another file.
    glow.press_key("mod+b");
    let (id, _) = server.request("textDocument/definition");
    server.respond(
        id,
        json!({ "uri": uri_of(&root.join("src/parts.byd")).unwrap(),
            "range": { "start": { "line": 0, "character": 5 }, "end": { "line": 0, "character": 9 } } }),
    );
    glow.wait_until("the other file at its line", WAIT, |g| {
        g.document_text(&root.join("src/parts.byd")).is_some() && g.caret() == Some((1, 6))
    });

    // Reformat code, from the main menu, makes the server's edits as one
    // step.
    glow.tap_control("canvas-test, main menu");
    let at = glow.place_of("Reformat the code");
    tap_now(&mut glow, at);
    let (id, _) = server.request("textDocument/formatting");
    server.respond(
        id,
        json!([{ "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 4 } }, "newText": "  " }]),
    );
    let parts = root.join("src/parts.byd");
    glow.wait_until("the file reformatted", WAIT, |g| {
        g.document_text(&parts).as_deref() == Some("View Part() {\n  Text(\"part\")\n}\n")
    });
    let doc = glow
        .buffers
        .documents()
        .get(&iris::buffers::Buffers::key_of(&parts))
        .unwrap();
    doc.update(Buffer::undo);
    assert_eq!(
        doc.snapshot().text,
        "View Part() {\n    Text(\"part\")\n}\n"
    );
}

/// An editor that can do everything, with nothing open.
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

/// Presses and lets go at `pos`, without waiting for what it asks: the
/// test answers it as the server.
fn tap_now(glow: &mut Glow, pos: (f32, f32)) {
    let surface = glow.window();
    let event = |kind| byard_core::InputEvent {
        surface,
        kind,
        pos,
        ..byard_core::InputEvent::default()
    };
    glow.step(&[
        event(byard_core::EventKind::PointerDown),
        event(byard_core::EventKind::PointerUp),
    ]);
    glow.apply();
}

/// Whether the popup lists `Toggle`, which the word typed rules out.
fn g_shows_toggle(glow: &Glow) -> bool {
    glow.shows("a switch")
}

#[test]
fn the_find_bar_finds_and_replaces_and_go_to_line_moves_the_caret() {
    let root = main_project("code-find");
    let file = root.join("src/main.byd");
    let mut glow = open("code-find", &root, "src/main.byd", "code");
    click_on(&mut glow, "\"hello\"");
    glow.key("mod+f");
    glow.wait_until("the find bar", WAIT, |g| g.shows("Aa"));
    glow.type_text("Main");
    // The caret is on line 2: the first match after it is the preview's.
    glow.wait_until("the match after the caret", WAIT, |g| g.shows("2/2"));
    glow.key("f3");
    glow.wait_until("round to the first", WAIT, |g| g.shows("1/2"));
    let doc = glow
        .buffers
        .documents()
        .get(&iris::buffers::Buffers::key_of(&file))
        .unwrap();
    assert_eq!(doc.read(Buffer::selected_text), "Main");
    assert_eq!(doc.read(|b| b.found().len()), 2);
    glow.tap_control("Previous match");
    glow.wait_until("back to the last", WAIT, |g| g.shows("2/2"));
    glow.key("enter");
    glow.wait_until("Enter goes to the next", WAIT, |g| g.shows("1/2"));

    // Replace All, in the replace row, is one undo step.
    glow.tap_control("Show replace");
    glow.tap_control("Replace with");
    glow.type_text("Home");
    glow.tap_control("Replace All");
    glow.wait_until("every match replaced", WAIT, |g| {
        g.document_text(&file)
            .is_some_and(|t| t == MAIN.replace("Main", "Home"))
    });
    glow.wait_until("nothing left to find", WAIT, |g| g.shows("0 results"));
    doc.update(Buffer::undo);
    assert_eq!(doc.snapshot().text, MAIN);
    glow.key("escape");
    glow.wait_until("the find bar closed", WAIT, |g| !g.shows("Aa"));
    assert!(doc.read(|b| b.found().is_empty()));

    // Ctrl+G goes to a line and column.
    glow.key("ctrl+g");
    glow.wait_until("go to line", WAIT, |g| g.has("Line and column"));
    glow.type_text("6:5");
    glow.key("enter");
    glow.wait_until("the caret at the line", WAIT, |g| g.caret() == Some((6, 5)));
    assert_eq!(doc.read(Buffer::selection).head, Pos::new(5, 4));
}

/// What something else writes in the project's folder is shown: an open file's
/// new text, a new file in the tree, and which of two texts to keep.
#[test]
fn a_change_made_behind_iris_is_shown() {
    let root = main_project("code-outside");
    let file = root.join("src/main.byd");
    let mut glow = open("code-outside", &root, "src/main.byd", "code");
    std::fs::write(root.join("src/other.byd"), "View Other() {}\n").unwrap();
    glow.wait_until("the new file in the tree", WAIT, |g| g.shows("other.byd"));

    let theirs = MAIN.replace("hello", "goodbye");
    std::fs::write(&file, &theirs).unwrap();
    glow.wait_until("the new text", WAIT, |g| {
        g.document_text(&file).as_deref() == Some(&theirs)
    });

    // Changed here too, the file is not written over until it is asked.
    click_on(&mut glow, "\"goodbye\"");
    glow.key("end");
    glow.type_text(" // mine");
    std::fs::write(&file, MAIN).unwrap();
    glow.wait_until("word of the change", WAIT, |g| {
        g.shows_containing("main.byd changed on disk, and has changes here")
    });
    glow.key("mod+s");
    glow.wait_until("the question", WAIT, |g| g.shows("Keep mine"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), MAIN);
    glow.tap_control("Keep mine");
    glow.wait_until("the file with both", WAIT, |_| {
        std::fs::read_to_string(&file).is_ok_and(|t| t.contains("goodbye\") // mine"))
    });
    glow.wait_until("the question gone", WAIT, |g| !g.shows("Keep mine"));
}

#[test]
fn external_sibling_edit_preserves_active_buffer_and_loads_changed_sibling() {
    let root = main_project("code-sibling-disk");
    let main_file = root.join("src/main.byd");
    let sibling_file = root.join("src/badge.byd");
    std::fs::write(&sibling_file, "View Badge() { Text(\"v1\") }\n").unwrap();

    let mut glow = open("code-sibling-disk", &root, "src/main.byd", "code");
    glow.wait_until("sibling listed in tree", WAIT, |g| g.shows("badge.byd"));

    // Edit the active buffer without saving yet.
    click_on(&mut glow, "\"hello\"");
    glow.key("end");
    glow.type_text(" // draft");
    glow.wait_until("draft stays in buffer", WAIT, |g| {
        g.document_text(&main_file)
            .is_some_and(|t| t.contains("// draft"))
    });

    // Write an external edit to the sibling file on disk while the draft is unsaved.
    std::fs::write(
        &sibling_file,
        "View Badge() { Text(\"v2\") }\nView Extra() {}\n",
    )
    .unwrap();
    glow.tap_control("badge.byd");
    glow.wait_until("tree reflects sibling update", WAIT, |g| {
        g.shows("Extra")
            && g.document_text(&sibling_file)
                .is_some_and(|t| t.contains("v2") && t.contains("Extra"))
    });
    assert!(
        glow.document_text(&main_file)
            .is_some_and(|t| t.contains("// draft")),
        "active draft in main.byd must survive external sibling edit and tab switch"
    );

    // Switch back, save the active buffer, and verify neither the draft nor the sibling edit was lost.
    glow.tap_control("main.byd");
    glow.key("mod+s");
    glow.wait_until("saved main keeps draft", WAIT, |_| {
        std::fs::read_to_string(&main_file).is_ok_and(|t| t.contains("// draft"))
    });
    assert!(
        std::fs::read_to_string(&sibling_file)
            .is_ok_and(|t| t.contains("v2") && t.contains("Extra"))
    );
}
