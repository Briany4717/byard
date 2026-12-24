//! A platform view with no window: `byard shot` and `byard test` draw its
//! placeholder, name it in the accessibility tree, and script its events and
//! commands (RFC-0069 §11).
//!
//! The Rust half of an OS view cannot exist without a window, so the tools
//! link a stand-in declared in `byard.toml`. Before this, a project that used
//! one drew nothing where it was and had no way to drive it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A project with `WebView` declared, `main` as its view and `tests` as its
/// one scenario file.
fn project(name: &str, main: &str, tests: Option<&str>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-headless-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        format!(
            "[project]\nname = \"{name}\"\nentry = \"src/main.byd\"\n\n\
             [platform_views.WebView]\nurl = \"str\"\nevents = [\"title\"]\n\n\
             [platform_views.WebView.commands]\ngoBack = {{}}\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/main.byd"), main).unwrap();
    if let Some(tests) = tests {
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("tests/scenario.toml"), tests).unwrap();
    }
    dir
}

fn run(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .arg(dir)
        .output()
        .expect("run byard");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

const VIEW: &str = "View Main() {\n    WebView #[url: \"https://example.com\", width: 120, height: 60] as web\n}\n";

/// The placeholder is drawn where the element is: a faint panel over the
/// window's background, nothing outside it. Skipped where there is no GPU.
#[test]
fn a_platform_view_shots_headless_at_its_rect() {
    let dir = project("shot", VIEW, None);
    let png = dir.join("shot.png");
    let (ok, text) = run(
        &dir,
        &["shot", "-o", png.to_str().unwrap(), "--size", "220x120"],
    );
    if !ok && text.contains("no GPU") {
        return;
    }
    assert!(ok, "{text}");
    let image = image::open(&png).unwrap().to_rgba8();
    // 2 device pixels per logical pixel: the view is 120x60 at the top left.
    let inside = image.get_pixel(100, 50).0;
    let outside = image.get_pixel(380, 200).0;
    assert_ne!(inside, outside, "the placeholder panel is drawn");
    assert_eq!(outside, [255; 4], "outside it is the window's background");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--a11y` names the placeholder, so a reader (and a test) can find it.
#[test]
fn the_accessibility_tree_names_the_placeholder() {
    let dir = project("a11y", VIEW, None);
    let tree = dir.join("tree.txt");
    let (ok, text) = run(&dir, &["shot", "--a11y", tree.to_str().unwrap()]);
    assert!(ok, "{text}");
    let tree = std::fs::read_to_string(&tree).unwrap();
    // The tree quotes and escapes a node's name: WebView, named `web`.
    assert!(
        tree.contains("platform view WebView") && tree.contains("web"),
        "{tree}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const DRIVEN: &str = "View Main() {\n    var t = \"\"\n    Column {\n        \
                     WebView #[url: \"https://x\", width: 120, height: 60, \
                     title(v) => { t = v }] as web\n        Text(t)\n        \
                     Button(\"Back\") => web.goBack()\n    }\n}\n";

/// `byard test` raises the view's event and reads the command the program sent
/// it, in order (RFC-0070 §4).
#[test]
fn a_test_emits_events_and_expects_commands() {
    let dir = project(
        "drive",
        DRIVEN,
        Some(
            "[[test]]\nname = \"driven\"\nsteps = [\n  \
             { emit = { view = \"web\", event = \"title\", value = \"Docs\" } },\n  \
             { expect = \"Docs\" },\n  \
             { tap = \"Back\" },\n  \
             { expect_commands = { view = \"web\", calls = [\"goBack()\"] } },\n]\n",
        ),
    );
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The assertion fails, saying what was expected and what was sent, when the
/// program sent something else.
#[test]
fn an_expect_commands_step_that_does_not_hold_fails_the_test() {
    let dir = project(
        "drive-wrong",
        DRIVEN,
        Some(
            "[[test]]\nname = \"wrong\"\nsteps = [\n  \
             { tap = \"Back\" },\n  \
             { expect_commands = { view = \"web\", calls = [\"goForward()\"] } },\n]\n",
        ),
    );
    let (ok, text) = run(&dir, &["test"]);
    assert!(!ok, "the test must fail: {text}");
    assert!(
        text.contains("goForward()") && text.contains("goBack()"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
