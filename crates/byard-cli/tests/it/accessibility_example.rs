//! The tree `byard shot --a11y` writes for the `accessibility` example is the
//! committed `tree.txt`, byte for byte.
//!
//! The dump needs no GPU, no screen reader and no window, which is what lets a
//! test compare a whole window's accessibility tree. Its bounds depend on how
//! wide text is, so the example sets its text in a declared font and the file
//! comes out the same on every machine.

use std::process::Command;

use crate::example::{Scratch, dir, tree};

fn dump() -> String {
    tree(&dir("accessibility"), &[])
}

/// If a change here is on purpose, regenerate it with
/// `cargo run -p byard-cli -- shot crates/byard-cli/examples/accessibility --a11y crates/byard-cli/examples/accessibility/tree.txt`
/// and read the diff: it is the change in what a screen reader is told.
#[test]
fn the_example_tree_is_the_committed_golden_file() {
    // A Windows checkout with `core.autocrlf` gives the golden file CRLF
    // endings; the dump has LF ones on every platform.
    let golden = std::fs::read_to_string(dir("accessibility").join("tree.txt"))
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(dump(), golden);
}

/// The example has exactly one control a screen reader could not name, and
/// the dump says which: that is its whole use as a check.
#[test]
fn the_dump_marks_the_one_control_it_cannot_name() {
    let text = dump();
    let unnamed: Vec<&str> = text.lines().filter(|l| l.contains("(unnamed)")).collect();
    assert_eq!(unnamed.len(), 1, "{text}");
    assert!(unnamed[0].starts_with("Button (unnamed)"), "{text}");
    // The mark over the controls and what is inside the buttons is decoration.
    assert!(!text.contains("Image"), "{text}");
}

/// `--a11y` alone draws no picture: it works where there is no GPU. Run from
/// elsewhere, the project's icons are still the project's.
#[test]
fn asking_only_for_the_tree_writes_no_picture() {
    let at = Scratch::new();
    let run = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .current_dir(&*at)
        .arg("shot")
        .arg(dir("accessibility"))
        .args(["--a11y", "tree.txt"])
        .output()
        .unwrap();
    assert!(run.status.success());
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(!said.contains("failed to"), "{said}");
    assert!(at.join("tree.txt").exists());
    assert!(!at.join("shot.png").exists(), "no picture was asked for");
}

/// Whatever the example offers to press, the keyboard reaches: a `Box` that
/// taps and says no role is read as a button that Tab never stops on.
#[test]
fn every_button_of_the_example_is_in_the_tab_order() {
    let shown = dump();
    let mut buttons = shown
        .lines()
        .filter(|l| l.trim_start().starts_with("Button "))
        .peekable();
    assert!(buttons.peek().is_some(), "{shown}");
    for button in buttons {
        assert!(button.contains("[focusable]"), "{button}");
    }
}
