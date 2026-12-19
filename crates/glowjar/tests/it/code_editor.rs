//! Code mode's editor driven as a person drives it: a click in the code,
//! keys and letters typed, the save shortcut, and what follows the text as
//! it is typed (the tab's mark, the Structure window, the canvas).

use std::path::{Path, PathBuf};
use std::time::Duration;

use glowjar::Start;
use glowjar::layout::{Layout, Shelf};

use crate::canvas::project;
use crate::common::{Glow, run_dir, scratch};

const WAIT: Duration = Duration::from_secs(20);

const MAIN: &str = "View Main() {\n    Text(\"hello\")\n}\n\npreview \"plain\" #[size: (200, 60)] {\n    Main()\n}\n";

/// Glowjar on `root` with `file` open in `mode`.
fn open(name: &str, root: &Path, file: &str, mode: &str) -> Glow {
    let data = scratch(name).join("data");
    Shelf::at(&data)
        .save_layout(
            root,
            &Layout {
                mode: mode.to_string(),
                tabs: vec![file.to_string()],
                active: file.to_string(),
                structure_open: true,
                expanded: vec![String::new(), "src".to_string()],
                ..Layout::default()
            },
        )
        .unwrap();
    let start = Start {
        project: Some(root.to_path_buf()),
        attach: None,
    };
    let mut glow = Glow::start_in(&data, &run_dir(name), start, 1440.0, 900.0);
    glow.answer_all();
    glow.wait_until("the file", WAIT, |g| {
        g.document_text(&root.join(file)).is_some()
    });
    glow
}

/// Types `text` a letter at a time, as keys give it.
fn type_keys(glow: &mut Glow, text: &str) {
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
fn click_on(glow: &mut Glow, label: &str) {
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
    assert!(glow.shows("main.byd") && !glow.shows("*main.byd"));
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
    glow.wait_until("the tab is marked", WAIT, |g| g.shows("*main.byd"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), MAIN);
    glow.key("mod+s");
    glow.wait_until("the file is written", WAIT, |g| {
        std::fs::read_to_string(&file).unwrap() == typed && !g.shows("*main.byd")
    });
    // Undo goes back to before the typing, a word at a time, which differs
    // from the disk now; redo comes back to what was saved.
    let undos = undo_until(&mut glow, &file, MAIN);
    assert!(undos > 1, "{undos}");
    glow.wait_until("the tab is marked again", WAIT, |g| g.shows("*main.byd"));
    for _ in 0..undos {
        glow.key("mod+shift+z");
    }
    glow.wait_until("and made again", WAIT, |g| {
        g.document_text(&file).as_deref() == Some(typed.as_str()) && !g.shows("*main.byd")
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
        g.shows_containing("2 previews")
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
    glowjar_canvas_edit(&glow, &root, "\"hello\"", "\"hi\"");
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
fn glowjar_canvas_edit(glow: &Glow, root: &Path, from: &str, to: &str) {
    use glowjar::canvas::edits::Sink;
    let sink = glowjar::buffers::sink::BufferSink::new(
        root,
        std::sync::Arc::clone(&glow.buffers),
        Box::new(glowjar::canvas::edits::DiskSink::new(root)),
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
