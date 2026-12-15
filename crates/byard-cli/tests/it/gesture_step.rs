//! `{ pinch = … }`, `{ rotate = … }`, `{ swipe = … }` and `{ smart_zoom = … }`
//! in `byard test`, and their `byard shot` flags: each scripted gesture runs
//! through the real binary and reaches a handler (RFC-0073 §3).

use std::path::PathBuf;
use std::process::Command;

fn project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-gesture-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"t\"\nentry = \"main.byd\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    var scale = 1.0\n    var angle = 0.0\n    var direction = \"none\"\n    \
         var progress = 0.0\n    var at = \"none\"\n    Column #[grow: 1] {\n        \
         Box #[grow: 1, bg: 0x336699, \
         pinch(e) => scale = scale * e.scale, \
         rotate(e) => angle = angle + e.angle, \
         swipe(e) => { direction = e.direction progress = e.progress }, \
         smart_zoom(e) => at = \"{e.at.x},{e.at.y}\"] {}\n        \
         Text(\"scale {scale} angle {angle} {direction} {progress} at {at}\")\n    }\n}\n",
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

/// The text every gesture leaves behind, in the order the flags are written.
const AFTER_ALL: &str = "scale 2 angle 30 right 0.6 at 12,34";

#[test]
fn gesture_steps_run_in_a_scenario() {
    let dir = project("test");
    std::fs::write(
        dir.join("tests/gestures.toml"),
        format!(
            "[[test]]\nname = \"every gesture\"\nsteps = [\n  {{ pinch = 2.0 }},\n  \
             {{ rotate = 30 }},\n  {{ swipe = \"right\" }},\n  {{ smart_zoom = [12, 34] }},\n  \
             {{ expect = \"{AFTER_ALL}\" }},\n]\n"
        ),
    )
    .unwrap();
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
    assert!(text.contains("passed"), "{text}");
}

#[test]
fn shot_flags_reach_the_tree() {
    let dir = project("shot");
    let tree = dir.join("tree.txt");
    let (ok, text) = run(
        &dir,
        &[
            "shot",
            "--pinch",
            "2",
            "--rotate",
            "30",
            "--swipe",
            "right",
            "--smart-zoom",
            "12,34",
            "--a11y",
            tree.to_str().unwrap(),
        ],
    );
    assert!(ok, "{text}");
    let tree = std::fs::read_to_string(tree).unwrap();
    assert!(tree.contains(AFTER_ALL), "{tree}");
}

/// A gesture happens where the pointer is, as under a real cursor: a pinch
/// after a hover reaches the element under it and not the one at the origin.
#[test]
fn a_scripted_gesture_happens_under_the_pointer() {
    let dir = project("pointer");
    std::fs::write(
        dir.join("main.byd"),
        "View Main() {\n    var top = 1.0\n    var bottom = 1.0\n    \
         Column #[grow: 1] {\n        \
         Box #[height: 100, bg: 0x336699, pinch(e) => top = top * e.scale] {}\n        \
         Box #[grow: 1, bg: 0x993366, pinch(e) => bottom = bottom * e.scale] {}\n        \
         Text(\"top {top} bottom {bottom}\")\n    }\n}\n",
    )
    .unwrap();
    let tree = dir.join("tree.txt");
    let (ok, text) = run(
        &dir,
        &[
            "shot",
            "--size",
            "200x400",
            "--hover",
            "100,300",
            "--pinch",
            "2",
            "--hover",
            "100,50",
            "--pinch",
            "3",
            "--a11y",
            tree.to_str().unwrap(),
        ],
    );
    assert!(ok, "{text}");
    let tree = std::fs::read_to_string(tree).unwrap();
    assert!(tree.contains("top 3 bottom 2"), "{tree}");
}

#[test]
fn an_unknown_swipe_direction_is_refused() {
    let dir = project("bad");
    let (ok, text) = run(&dir, &["shot", "--swipe", "sideways"]);
    assert!(!ok);
    assert!(text.contains("left, right, up or down"), "{text}");
}
