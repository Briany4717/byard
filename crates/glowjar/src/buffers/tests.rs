use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_compiler::code::{Buffer, Pos};

use super::*;
use crate::canvas::edits::{DiskSink, Sink};

fn project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("glowjar-buffers-{name}-{}", std::process::id()));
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
    doc.update(|b| {
        b.edit(
            &[(Pos::new(1, 4), Pos::new(1, 4), "// x\n    ".into())],
            None,
        )
    });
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
    doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), "// a\n".into())], None));
    assert!(buffers.save(&info.key).unwrap());
    let file = root.join("src/main.byd");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .starts_with("// a\n")
    );
    assert!(!doc.read(Buffer::modified));
    doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), "// b\n".into())], None));
    buffers.close(&info.key).unwrap();
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .starts_with("// b\n// a\n")
    );
    assert!(buffers.documents().get(&info.key).is_none());
}

#[test]
fn a_change_is_read_again_once_typing_pauses() {
    let root = project("settle");
    let buffers = Buffers::new(None);
    let info = buffers.info();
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
        b.edit(
            &[(end, end, "\npreview \"two\" {\n    Main()\n}\n".into())],
            None,
        )
    });
    until("the change is read", || {
        info.has_changed().unwrap_or(false) && info.borrow().previews.len() == 2
    });
    assert_eq!(info.borrow().key, opened.key);
    until("the listener hears", || !heard.lock().unwrap().is_empty());
    // The semantic colours were given: `Main` in the preview is a class.
    let mut runs = Vec::new();
    doc.update(|b| b.line_runs(5, &mut runs));
    assert!(runs.iter().any(|r| r.2 == 10), "{runs:?}");
    assert_eq!(buffers.place(&opened.key, 2).view, "Main");
    assert_eq!(buffers.place(&opened.key, 2).element, "Text");
}

#[test]
fn the_canvas_edits_an_open_file_in_its_document_as_one_undo_step() {
    let root = project("sink");
    let buffers = Arc::new(Buffers::new(None));
    let info = buffers
        .open(root.to_str().unwrap(), "src/main.byd", 1, 1)
        .unwrap();
    let doc = buffers.documents().get(&info.key).unwrap();
    doc.update(|b| {
        b.edit(
            &[(Pos::new(0, 0), Pos::new(0, 0), "// typed\n".into())],
            None,
        )
    });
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
