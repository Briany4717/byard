//! `{ drop = { files = [...], at = [x, y] } }` in `byard test` (RFC-0073 §2):
//! a drop of files, URLs or text at a point, through the real binary.

use std::path::PathBuf;
use std::process::Command;

fn project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-drop-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"t\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    var got = \"none\"\n    Column {\n        \
         Box #[width: 200, height: 200, bg: 0x336699, \
         drop_accept: [.files, .urls, .text], \
         drop(d) => got = d.files[0] ?? d.urls[0] ?? d.text ?? \"none\"] {}\n        \
         Text(\"{got}\")\n    }\n}\n",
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
fn a_drop_step_delivers_files_urls_and_text() {
    let dir = project("test");
    std::fs::write(
        dir.join("tests/drop.toml"),
        "[[test]]\nname = \"files\"\nsteps = [{ drop = { files = [\"a.txt\"], at = [20, 20] } }]\n\
         expect = \"a.txt\"\n\n\
         [[test]]\nname = \"urls\"\nsteps = [{ drop = { urls = [\"https://byard.dev\"], at = [20, 20] } }]\n\
         expect = \"https://byard.dev\"\n\n\
         [[test]]\nname = \"text\"\nsteps = [{ drop = { text = \"hello\", at = [20, 20] } }]\n\
         expect = \"hello\"\n",
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
    assert!(text.contains("3 passed"), "{text}");
}

#[test]
fn a_drop_outside_the_target_delivers_nothing() {
    let dir = project("outside");
    std::fs::write(
        dir.join("tests/drop.toml"),
        "[[test]]\nname = \"outside\"\nsteps = [{ drop = { files = [\"a.txt\"], at = [300, 300] } }]\n\
         expect = \"none\"\n",
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
}

#[test]
fn a_drop_step_reports_an_unknown_key_with_the_nearest_one() {
    let dir = project("bad");
    std::fs::write(
        dir.join("tests/drop.toml"),
        "[[test]]\nname = \"typo\"\nsteps = [{ drop = { file = [\"a.txt\"], at = [20, 20] } }]\n",
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(!ok);
    assert!(
        text.contains("unknown key `file` in `drop`; did you mean `files`?"),
        "{text}"
    );
}

#[test]
fn shot_drop_reaches_the_tree() {
    let dir = project("shot");
    let tree = dir.join("tree.txt");
    let (ok, text) = run(
        &dir,
        &[
            "shot",
            "--drop",
            "files:a.txt@20,20",
            "--a11y",
            tree.to_str().unwrap(),
        ],
    );
    assert!(ok, "{text}");
    let tree = std::fs::read_to_string(tree).unwrap();
    assert!(tree.contains("a.txt"), "{tree}");
}
