//! Guards the RFC-0073 `custom_titlebar` example through the real `byard`
//! binary: it checks clean, its title bar is a drag region with working tabs,
//! and a headless shot reports the platform buttons' safe insets and draws
//! their placeholder.

use std::path::PathBuf;
use std::process::{Command, Output};

fn example_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/custom_titlebar")
}

fn run(args: &[&str]) -> (Output, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .output()
        .expect("run byard");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out, text)
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "byard-custom-titlebar-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_custom_titlebar_example_checks_clean() {
    let (out, text) = run(&["check", example_dir().to_str().unwrap()]);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("0 errors"), "{text}");
}

#[test]
fn its_scenarios_pass() {
    let (out, text) = run(&["test", example_dir().to_str().unwrap()]);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("3 passed"), "{text}");
}

#[test]
fn a_shot_reports_the_safe_insets_and_draws_the_buttons_placeholder() {
    let dir = scratch("shot");
    let png = dir.join("titlebar.png");
    let tree = dir.join("tree.txt");
    let (out, text) = run(&[
        "shot",
        example_dir().to_str().unwrap(),
        "--at",
        "0",
        "--scale",
        "1",
        "--a11y",
        tree.to_str().unwrap(),
        "-o",
        png.to_str().unwrap(),
    ]);
    if text.contains("no GPU adapter") {
        eprintln!("no GPU adapter, skipping byard shot");
        return;
    }
    assert!(out.status.success(), "{text}");

    let tree = std::fs::read_to_string(&tree).expect("the accessibility dump");
    // The seam: macOS places the traffic lights left, the others the caption
    // buttons right.
    if cfg!(target_os = "macos") {
        assert!(tree.contains("Safe insets: 74 left, 0 right"), "{tree}");
    } else {
        assert!(tree.contains("Safe insets: 0 left, 138 right"), "{tree}");
    }

    // The first traffic light is a red circle at (20, 19), drawn over the
    // window's own background.
    let img = image::open(&png).expect("a PNG").to_rgb8();
    let pixel = img.get_pixel(20, 19).0;
    assert!(
        pixel[0] > 200 && pixel[1] < 200 && pixel[2] < 200,
        "the placeholder is not drawn there: {pixel:?}"
    );
}
