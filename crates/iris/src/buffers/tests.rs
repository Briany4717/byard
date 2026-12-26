use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_compiler::code::{Buffer, Pos};

use super::*;
use crate::canvas::edits::{DiskSink, Sink};

fn project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iris-buffers-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/main.byd"),
        "View Main() {\n    Text(\"hi\")\n}\n\npreview \"plain\" {\n    Main()\n}\n",
    )
    .unwrap();
    dir.canonicalize().unwrap()
}

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_file_opens_once_and_keeps_what_was_typed() {
    let root = project("open");
    let buffers = Buffers::new(None);
    let info = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 2, 5)
        .unwrap();
    assert_eq!(info.lines, 8);
    assert_eq!(info.language, "byld");
    assert_eq!(info.previews.len(), 1);
    assert!(info.outline.iter().any(|r| r.name == "Main"));
    let doc = buffers.documents().get(&info.key).unwrap();
    assert_eq!(doc.read(Buffer::selection).head, Pos::new(1, 4));
    doc.update(|b| b.edit(&[(Pos::new(1, 4), Pos::new(1, 4), "// x\n    ")], None));
    let again = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    assert_eq!(again.key, info.key);
    assert!(doc.read(Buffer::modified));
    assert!(doc.snapshot().text.contains("// x"));
}

#[test]
fn saving_writes_the_file_and_closing_saves_what_is_modified() {
    let root = project("save");
    let buffers = Buffers::new(None);
    let info = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    let doc = buffers.documents().get(&info.key).unwrap();
    doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), "// a\n")], None));
    assert!(buffers.save(&info.key).unwrap());
    let file = root.join("src/main.byd");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .starts_with("// a\n")
    );
    assert!(!doc.read(Buffer::modified));
    doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), "// b\n")], None));
    buffers.close(&info.key).unwrap();
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .starts_with("// b\n// a\n")
    );
    assert!(buffers.documents().get(&info.key).is_none());
}

#[test]
fn saving_an_already_analysed_edit_clears_the_tab_and_the_preview_buffer() {
    let root = project("saved-info");
    let buffers = Buffers::new(None);
    // Drive each pass ourselves, with the save strictly after the edit.
    buffers.documents().stop();
    buffers
        .worker
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .join()
        .unwrap();
    let opened = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    let key = Arc::from(opened.key);
    let doc = buffers.documents().get(&key).unwrap();
    let mut info = buffers.info();
    let (sent, heard) = std::sync::mpsc::channel();
    let _listener = buffers.listen(Arc::new(move |_, text| sent.send(text.is_some()).unwrap()));
    doc.update(|b| b.edit(&[(Pos::default(), Pos::default(), "// edit\n")], None));
    settle(&buffers.shared, &key);
    let edited = info.try_recv().unwrap();
    assert!(edited.modified);
    assert!(heard.try_recv().unwrap());
    assert!(buffers.save(&key).unwrap());
    settle(&buffers.shared, &key);
    let saved = info.try_recv().unwrap();
    assert_eq!(saved.version, edited.version);
    assert!(!saved.modified);
    assert!(!heard.try_recv().unwrap());
}

#[test]
fn a_change_is_read_again_once_typing_pauses() {
    let root = project("settle");
    let buffers = Buffers::new(None);
    let mut info = buffers.info();
    let heard = Arc::new(Mutex::new(Vec::<Option<usize>>::new()));
    let _listening = buffers.listen({
        let heard = Arc::clone(&heard);
        Arc::new(move |_, text| {
            heard.lock().unwrap().push(text.map(|t| t.len()));
        })
    });
    let opened = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    let doc = buffers.documents().get(&opened.key).unwrap();
    doc.update(|b| {
        let end = b.text().end();
        b.edit(&[(end, end, "\npreview \"two\" {\n    Main()\n}\n")], None)
    });
    let read = info.blocking_recv().unwrap();
    assert_eq!((read.previews.len(), &read.key), (2, &opened.key));
    until("the listener hears", || !heard.lock().unwrap().is_empty());
    // The semantic colours were given: `Main` in the preview is a class.
    let mut runs = Vec::new();
    doc.update(|b| b.line_runs(5, &mut runs));
    assert!(runs.iter().any(|r| r.2 == 10), "{runs:?}");
}

#[test]
fn the_canvas_edits_an_open_file_in_its_document_as_one_undo_step() {
    let root = project("sink");
    let buffers = Arc::new(Buffers::new(None));
    let info = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    let doc = buffers.documents().get(&info.key).unwrap();
    doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), "// typed\n")], None));
    let sink = sink::BufferSink::new(&root, Arc::clone(&buffers), Box::new(DiskSink::new(&root)));
    let before = sink.read("src/main.byd").unwrap();
    assert!(before.starts_with("// typed\n"), "read from the document");
    let at = before.find("\"hi\"").unwrap();
    let edit = byard_compiler::fmt::Edit {
        start: at,
        end: at + 4,
        text: "\"hello\"".into(),
    };
    let after = before.replacen("\"hi\"", "\"hello\"", 1);
    sink.write("src/main.byd", &before, &[edit], &after)
        .unwrap();
    assert!(sink.owns_undo("src/main.byd"));
    assert_eq!(doc.snapshot().text, after);
    // The disk is as it was: nothing is saved until the user saves.
    assert!(
        !std::fs::read_to_string(root.join("src/main.byd"))
            .unwrap()
            .contains("hello")
    );
    // Undo takes back the canvas's edit, then the typing.
    doc.update(Buffer::undo);
    assert_eq!(doc.snapshot().text, before);
    doc.update(Buffer::undo);
    assert!(!doc.snapshot().text.contains("typed"));
    // A file not open goes to the disk.
    std::fs::write(root.join("src/other.byd"), "View B() {}\n").unwrap();
    assert!(!sink.owns_undo("src/other.byd"));
    assert_eq!(sink.read("src/other.byd").unwrap(), "View B() {}\n");
}

#[test]
fn a_file_the_editor_has_open_is_its_to_change_and_to_save() {
    use byld_channel::methods::{self, Changed, Document as Open, EditorInfo};
    use byld_channel::testing::FakeServer;
    use byld_channel::text::uri_of;

    let root = project("linked");
    let main = root.join("src/main.byd");
    let disk = std::fs::read_to_string(&main).unwrap();
    // The editor's buffer differs from the disk: it is unsaved there.
    let editors = disk.replace("\"hi\"", "\"typed in the editor\"");
    // A short path: a Unix socket's holds about a hundred bytes.
    let lsp = std::env::temp_dir()
        .join(format!("gj-text-{}", std::process::id()))
        .join("l");
    let mut server = FakeServer::start(
        &lsp,
        &[root.as_path()],
        EditorInfo {
            name: "Test Editor".into(),
            version: "1".into(),
            apply_edit: true,
            show_document: true,
            cursor: true,
            reveal: true,
        },
        vec![Open {
            uri: uri_of(&main).unwrap(),
            version: 1,
            text: editors.clone(),
        }],
    )
    .unwrap();
    let link = Arc::new(EditorLink::start_in(Some(lsp)).unwrap());
    link.follow(&root);
    server.hello();
    until("the link connected", || link.status().connected);
    let buffers = Buffers::new(Some(Arc::clone(&link)));

    // It opens from the editor's text, not the disk's.
    let info = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    assert!(!buffers.owns(&info.key));
    let doc = buffers.documents().get(&info.key).unwrap();
    assert_eq!(doc.snapshot().text, editors);

    // What is typed in Iris goes to the editor's buffer as an edit.
    doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), "// g\n")], None));
    let (id, params) = server.request(methods::APPLY_EDIT);
    let edits = &params["edit"]["documentChanges"][0]["edits"];
    assert_eq!(edits[0]["newText"], "// g\n");
    server.respond(id, serde_json::json!({ "applied": true }));
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&main).unwrap(),
            version: 2,
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                range: Some(lsp_types::Range::new(
                    lsp_types::Position::new(0, 0),
                    lsp_types::Position::new(0, 0),
                )),
                range_length: None,
                text: "// g\n".into(),
            }],
        },
    );
    // Its buffer holds it now: saving is the editor's, and the disk is
    // untouched.
    until("the document saved in the editor", || {
        !doc.read(Buffer::modified)
    });
    assert!(!buffers.save(&info.key).unwrap());
    assert_eq!(std::fs::read_to_string(&main).unwrap(), disk);

    // The editor's own typing comes back to the document.
    server.notify(
        methods::DID_CHANGE,
        Changed {
            uri: uri_of(&main).unwrap(),
            version: 3,
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                range: Some(lsp_types::Range::new(
                    lsp_types::Position::new(0, 0),
                    lsp_types::Position::new(0, 0),
                )),
                range_length: None,
                text: "// e\n".into(),
            }],
        },
    );
    until("the editor's change in the document", || {
        doc.snapshot().text.starts_with("// e\n// g\n")
    });

    // Closed there, the file is Iris's again.
    server.notify(
        methods::DID_CLOSE,
        serde_json::json!({ "uri": uri_of(&main).unwrap() }),
    );
    until("Iris owns it", || buffers.owns(&info.key));
}

/// What something else writes in a file is what its document says, as a step
/// undo takes back, and saving after it writes no older text over it.
#[test]
fn a_document_takes_what_its_file_says_now() {
    let root = project("disk");
    let buffers = Buffers::new(None);
    let file = root.join("src/main.byd");
    let open = |line| buffers.open(root.to_str().unwrap(), "src/main.byd", line, 1);
    let info = open(6).unwrap();
    let doc = buffers.documents().get(&info.key).unwrap();
    let was = doc.snapshot().text;
    assert_eq!(buffers.follow_disk(&file), Followed::Same);

    let now = format!("// first\n{was}");
    std::fs::write(&file, &now).unwrap();
    assert_eq!(buffers.follow_disk(&file), Followed::Taken);
    assert_eq!(doc.snapshot().text, now);
    assert!(!doc.read(Buffer::modified));
    assert_eq!(doc.read(Buffer::selection).head.line, 6);
    assert_eq!(buffers.follow_disk(&file), Followed::Same);

    // Undone, the document has changes of its own, and saving them is what
    // was asked.
    doc.update(Buffer::undo);
    assert!(doc.read(Buffer::modified));
    assert!(buffers.save(&info.key).unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), was);
    // Gone, it is as it was left, and can be saved.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(buffers.follow_disk(&file), Followed::Same);
    assert!(buffers.save(&info.key).unwrap());
    assert_eq!(
        buffers.follow_disk(&root.join("other.byd")),
        Followed::NotOpen
    );
}

/// Neither text is lost when both changed: saving says so, and one of the two
/// is chosen.
#[test]
fn a_file_and_a_document_that_both_changed_are_told_apart() {
    let root = project("clash");
    let buffers = Buffers::new(None);
    let file = root.join("src/main.byd");
    let info = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    let doc = buffers.documents().get(&info.key).unwrap();
    let typed = |text: &str| {
        doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), text)], None));
        doc.snapshot().text
    };
    let mine = typed("// mine\n");
    std::fs::write(&file, "// theirs\n").unwrap();
    assert_eq!(buffers.follow_disk(&file), Followed::Kept);
    assert_eq!(doc.snapshot().text, mine);
    assert!(matches!(
        buffers.save(&info.key),
        Err(Failure::Changed { .. })
    ));
    assert!(matches!(
        buffers.close(&info.key),
        Err(Failure::Changed { .. })
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "// theirs\n");

    assert!(buffers.overwrite(&info.key).unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), mine);
    assert!(buffers.save(&info.key).unwrap());

    typed("// more\n");
    std::fs::write(&file, "// theirs\n").unwrap();
    buffers.reload(&info.key).unwrap();
    assert_eq!(doc.snapshot().text, "// theirs\n");
    assert!(!doc.read(Buffer::modified));
    doc.update(Buffer::undo);
    assert!(doc.snapshot().text.starts_with("// more\n// mine\n"));
}

/// What a server changes: `text` put at the start of `file`.
#[cfg(unix)]
fn at_the_start(file: &Path, text: &str) -> lsp_types::WorkspaceEdit {
    let uri = format!("file://{}", file.to_str().unwrap());
    let start = serde_json::json!({ "line": 0, "character": 0 });
    let edit = serde_json::json!({ "range": { "start": start, "end": start }, "newText": text });
    serde_json::from_value(serde_json::json!({ "changes": { uri: [edit] } })).unwrap()
}

#[cfg(unix)]
#[test]
fn a_change_over_files_stays_in_the_project() {
    let root = project("changes");
    let other = root.join("src/other.rs");
    std::fs::write(&other, "fn a() {}\n").unwrap();
    let buffers = Buffers::new(None);
    let info = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    let make = |edit| super::changes::make(&buffers.shared, edit);

    // One that is not open is changed on disk, and one that is, in its
    // document, whose undo takes it back.
    assert_eq!(make(at_the_start(&other, "// x\n")), Ok(1));
    assert!(
        std::fs::read_to_string(&other)
            .unwrap()
            .starts_with("// x\nfn")
    );
    let main = root.join("src/main.byd");
    assert_eq!(make(at_the_start(&main, "// y\n")), Ok(1));
    let doc = buffers.documents().get(&info.key).unwrap();
    assert!(doc.snapshot().text.starts_with("// y\nView"));
    assert!(
        std::fs::read_to_string(&main)
            .unwrap()
            .starts_with("// y\n")
    );
    doc.update(Buffer::undo);
    assert!(doc.snapshot().text.starts_with("View"));

    // Nothing outside is, however it is said.
    let outside = root.with_extension("outside");
    std::fs::write(&outside, "mine\n").unwrap();
    let said = make(at_the_start(&outside, "no")).unwrap_err();
    assert!(said.contains("is not a file of the project"), "{said}");
    let around = root.join("not-there/../../around.rs");
    let uri = format!("file://{}", around.to_str().unwrap());
    let create = serde_json::json!({ "documentChanges": [{ "kind": "create", "uri": uri }] });
    let said = make(serde_json::from_value(create).unwrap()).unwrap_err();
    assert!(said.contains("is not a file of the project"), "{said}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "mine\n");
    std::fs::remove_file(&outside).unwrap();

    // Nor is a file deleted.
    let uri = format!("file://{}", other.to_str().unwrap());
    let delete = serde_json::json!({ "documentChanges": [{ "kind": "delete", "uri": uri }] });
    assert!(make(serde_json::from_value(delete).unwrap()).is_err());
    assert!(other.is_file());
}
