//! Guards the modal dialog example: it checks clean, its button opens a dialog
//! that has the focus, and each of its ways out leaves nothing of it.

use std::process::Command;

/// The accessibility tree after `inputs`, from a real `byard shot`.
fn dump(name: &str, inputs: &[&str]) -> String {
    let tree = std::env::temp_dir().join(format!("byard-modal-{name}-{}.txt", std::process::id()));
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("shot")
        .arg(crate::example::dir("modal_dialog"))
        .args(["--size", "440x720", "--at", "0", "--a11y"])
        .arg(&tree)
        .args(inputs)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&tree).unwrap();
    let _ = std::fs::remove_file(&tree);
    text
}

#[test]
fn modal_dialog_example_checks_clean() {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(crate::example::dir("modal_dialog"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("0 errors"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_dialog_opens_from_its_button_and_goes_back_into_it() {
    let open = ["--tap", "345,247", "--wait", "2000"];
    let tree = dump("open", &open);
    assert!(tree.contains("Button \"Not yet\""), "{tree}");
    assert!(tree.contains("Button \"Ship it\""), "{tree}");

    let after = |name: &str, way_out: [&str; 2]| {
        let tree = dump(name, &[&open[..], &way_out, &["--wait", "2000"]].concat());
        assert!(!tree.contains("Ship it"), "{name}: {tree}");
        assert!(
            tree.contains("Button \"Ship\" [focusable focused]"),
            "{name}: the focus is where it was: {tree}"
        );
        tree
    };
    assert!(after("shipped", ["--tap", "288,495"]).contains("2 items, on the way"));
    assert!(after("refused", ["--tap", "150,495"]).contains("2 items, packed"));
    assert!(after("escape", ["--key", "Escape"]).contains("2 items, packed"));
}
