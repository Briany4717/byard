//! `{ answer_dialog = [...] }` in `byard test`: a scripted panel answer reaches
//! the view's `ok` arm, through the real binary (RFC-0073 §5).

use std::path::PathBuf;
use std::process::Command;

fn project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-dialog-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"t\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    inject System as system\n    var picked = \"none\"\n    Column {\n        \
         Text(\"picked {picked}\")\n        Button(\"open\") #[width: 120, height: 40] => {\n            \
         system.openFile({ multiple: true })\n                \
         ok paths => { picked = paths.join(\",\") }\n                \
         err e => { picked = e.kind }\n        }\n        \
         Button(\"save\") #[width: 120, height: 40] => {\n            \
         system.saveFile({ name: \"note.txt\" })\n                \
         ok path => { picked = path ?? \"cancelled\" }\n        }\n    }\n}\n",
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
fn an_answered_open_panel_fills_the_view() {
    let dir = project("open");
    std::fs::write(
        dir.join("tests/dialog.toml"),
        "[[test]]\nname = \"paths reach the ok arm\"\nsteps = [\n  \
         { answer_dialog = [\"/tmp/a.txt\", \"/tmp/b.txt\"] },\n  \
         { tap = 'Button \"open\"' },\n  { wait = 10 },\n]\n\
         expect = \"picked /tmp/a.txt,/tmp/b.txt\"\n",
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
}

#[test]
fn an_answered_save_panel_gives_one_path_and_an_empty_answer_cancels() {
    let dir = project("save");
    std::fs::write(
        dir.join("tests/dialog.toml"),
        "[[test]]\nname = \"a save path\"\nsteps = [\n  \
         { answer_dialog = [\"/tmp/note.txt\"] },\n  { tap = 'Button \"save\"' },\n  \
         { wait = 10 },\n]\n\
         expect = \"picked /tmp/note.txt\"\n\n\
         [[test]]\nname = \"a cancel\"\nsteps = [\n  { answer_dialog = [] },\n  \
         { tap = 'Button \"save\"' },\n  { wait = 10 },\n]\n\
         expect = \"picked cancelled\"\n",
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
}

#[test]
fn answer_dialog_takes_paths_not_other_values() {
    let dir = project("bad");
    std::fs::write(
        dir.join("tests/dialog.toml"),
        "[[test]]\nname = \"bad\"\nsteps = [{ answer_dialog = 3 }]\nexpect = \"x\"\n",
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(!ok);
    assert!(text.contains("answer_dialog"), "{text}");
}
