//! A native or platform view's accessibility node reaches the tools
//! (RFC-0069 §8): the tree `byard shot --a11y` writes holds it, and
//! `byard test` can `expect` it.
//!
//! The Rust views are not linked into the command line, exactly as they are
//! not for `byard check`: the manifest declares them and the tools read the
//! declaration. What a linked view itself describes is tested in
//! `byard-compiler` and in `examples/sparkline_view`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A project with one declared native view, `Chart`, and one platform view,
/// `Page`, both drawn in its view. `expect` is checked beside the platform
/// view's own line.
fn project(name: &str, expect: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-native-a11y-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        format!(
            "[project]\nname = \"{name}\"\nentry = \"src/main.byd\"\n\n\
             [native_views.Chart]\nvalue = \"float\"\n\n\
             [platform_views.Page]\nurl = \"str\"\n"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.byd"),
        "View Main() {\n\
             Column #[p: 10] {\n\
                 Chart #[value: 3.0, a11y_label: \"Bars\", width: 120, height: 40]\n\
                 Page #[url: \"https://example.com\", a11y_label: \"Page\", width: 200, height: 100]\n\
             }\n\
         }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("tests/chart.toml"),
        format!(
            "[[test]]\nname = \"the views are in the tree\"\n\
             expect = ['{expect}', 'platform view Group \"Page\"']\n"
        ),
    )
    .unwrap();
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

#[test]
fn the_views_nodes_are_in_the_dump_and_a_test_can_expect_them() {
    let dir = project("shot", "Group \"Bars\"");
    let tree = dir.join("tree.txt");
    let (ok, text) = run(&dir, &["shot", "--a11y", tree.to_str().expect("a path")]);
    assert!(ok, "{text}");
    let dump = std::fs::read_to_string(&tree).unwrap();
    assert!(dump.contains("Group \"Bars\""), "{dump}");
    assert!(dump.contains("platform view Group \"Page\""), "{dump}");

    let dir = project("test", "Group \"Bars\"");
    let (ok, text) = run(&dir, &["test"]);
    assert!(ok, "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

/// A test that expects what the views do not say fails, so the pass above is
/// a real check and not a matcher that accepts anything.
#[test]
fn an_expectation_the_tree_does_not_hold_fails_the_test() {
    let dir = project("miss", "Group \"Not there\"");
    let (ok, text) = run(&dir, &["test"]);
    assert!(!ok, "{text}");
    assert!(text.contains("expected a line containing"), "{text}");
    assert!(text.contains("Not there"), "{text}");
}
