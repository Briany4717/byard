//! `shortcut` members through the real binary: `byard shot --key` and
//! `byard test`'s `{ key = … }` press the same chord the app declared
//! (RFC-0071 §2).

use std::path::PathBuf;
use std::process::Command;

/// A project whose only command is a shortcut, writing what it ran.
fn project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-shortcut-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"t\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    var pressed = \"none\"\n    \
         shortcut \"mod+t\" => pressed = \"tab\"\n    Text(pressed)\n}\n",
    )
    .unwrap();
    dir
}

fn run(dir: &PathBuf, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run byard");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn shot_key_presses_a_declared_shortcut() {
    let dir = project("shot");
    let tree = dir.join("tree.txt");
    let (ok, text) = run(
        &dir,
        &[
            "shot",
            "--size",
            "200x100",
            "--key",
            "mod+t",
            "--a11y",
            tree.to_str().unwrap(),
        ],
    );
    assert!(ok, "{text}");
    let tree = std::fs::read_to_string(&tree).expect("the tree");
    assert!(tree.contains("tab"), "the shortcut ran:\n{tree}");
}

#[test]
fn test_key_presses_a_declared_shortcut() {
    let dir = project("test");
    std::fs::write(
        dir.join("tests/shortcut.toml"),
        "[[test]]\nname = \"a key runs the shortcut\"\nsteps = [\n  { key = \"mod+t\" },\n  { expect = \"tab\" },\n]\n",
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
    assert!(text.contains("passed"), "{text}");
}
