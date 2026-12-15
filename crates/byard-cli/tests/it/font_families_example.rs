//! Guards the committed RFC-0034 example through the real `byard` binary.
//!
//! The `check` is not a formality here: it is the only gate that reads the
//! example's `byard.toml`, so it is what proves the declared families are
//! files that exist and parse. A font path that rotted would otherwise surface
//! as text quietly set in the system font, which is exactly the failure the
//! whole feature was built to stop.

use std::path::PathBuf;
use std::process::Command;

fn example_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/font_families")
}

fn check(dir: &PathBuf) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("check")
        .arg(dir)
        .output()
        .expect("run `byard check`");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// `byard check <project-dir>` on the font-families example reports no errors.
#[test]
fn font_families_example_checks_clean() {
    let (ok, text) = check(&example_dir());
    assert!(ok, "check failed:\n{text}");
    assert!(
        text.contains("0 errors"),
        "expected a clean check, got:\n{text}"
    );
}

/// A misspelt family in that same project is a compile error naming the
/// nearest declared one.
///
/// Written against a copy of the shipped example rather than a fixture, so the
/// claim is about the project a reader can actually run, and so the hint is
/// checked against the families that project really declares.
#[test]
fn a_misspelt_family_in_the_example_is_a_diagnostic() {
    // The scratch project mirrors the example's layout, so the manifest is
    // copied **unmodified**: `<root>/a/b/examples/font_families` beside the
    // `kit` package in `<root>/a/b/examples/assets` (whose fonts the manifest
    // also names), with the icon at `<root>/logo.png`, four levels up as in
    // the repository. An earlier version rewrote the font paths to absolute
    // ones, which on Windows put `\\?\D:\…` inside a TOML basic string and
    // failed as an invalid escape: the test was exercising the path splice,
    // not the diagnostic.
    let root = std::env::temp_dir().join("byard_font_families_typo");
    let _ = std::fs::remove_dir_all(&root);
    let examples = root.join("a").join("b").join("examples");
    let tmp = examples.join("font_families");
    std::fs::create_dir_all(tmp.join("src")).expect("scratch project");
    copy_dir(&example_dir().join("../assets"), &examples.join("assets"));
    std::fs::copy(
        example_dir().join("../../../../logo.png"),
        root.join("logo.png"),
    )
    .unwrap();
    std::fs::copy(example_dir().join("byard.toml"), tmp.join("byard.toml")).unwrap();
    let src = std::fs::read_to_string(example_dir().join("src/main.byd")).unwrap();
    std::fs::write(
        tmp.join("src/main.byd"),
        // Targeted at an attribute rather than the first textual match: the
        // example's own comments talk about `font: display`, and a typo
        // planted in a comment proves nothing.
        src.replacen("#[font: display, size: 34", "#[font: dispaly, size: 34", 1),
    )
    .unwrap();

    let (ok, text) = check(&tmp);
    assert!(!ok, "a misspelt family must not check clean:\n{text}");
    assert!(text.contains("UnknownFontFamily"), "{text}");
    assert!(text.contains("dispaly"), "{text}");
    assert!(
        text.contains("did you mean `display`"),
        "the nearest declared family must be offered:\n{text}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Copies the directory `from` into `to`, the files under it at any depth.
fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
