//! `[platform_views]`: an OS view an app hosts, declared in the manifest so
//! the command line knows it (RFC-0069 §2, §Q8).
//!
//! `byard check` cannot link an app's Rust, so a project that used one of its
//! own platform views failed there with "unknown view". A declared element is
//! checked like any other: a property it does not take, a value of the wrong
//! type and a misspelt name are errors, and an attribute the OS view cannot
//! follow is the `PlatformViewApproximated` warning.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A project with one declared element, `WebView`, and `body` as its view.
fn project(name: &str, manifest_tail: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byard-platform-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        format!("[project]\nname = \"{name}\"\nentry = \"src/main.byd\"\n\n{manifest_tail}"),
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.byd"),
        format!("View Main() {{\n    {body}\n}}\n"),
    )
    .unwrap();
    dir
}

const WEBVIEW: &str = "[platform_views.WebView]\nurl = \"str\"\nzoom = \"float\"\n";

const WEBVIEW_COMMANDS: &str = "[platform_views.WebView]\nurl = \"str\"\n\n\
     [platform_views.WebView.commands]\n\
     goBack = {}\n\
     find = { args = [\"str\"] }\n";

fn check(dir: &Path) -> (bool, String) {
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

#[test]
fn a_declared_platform_view_checks_clean() {
    let dir = project(
        "clean",
        WEBVIEW,
        "WebView #[url: \"https://example.com\", zoom: 1.5, width: 320, height: 200]",
    );
    let (ok, text) = check(&dir);
    assert!(ok && text.contains("0 errors"), "{text}");
}

#[test]
fn an_element_nobody_declared_is_still_unknown() {
    let dir = project(
        "undeclared",
        "",
        "WebView #[url: \"https://example.com\", width: 320, height: 200]",
    );
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("WebView"), "{text}");
}

#[test]
fn a_property_it_does_not_take_is_an_error() {
    let dir = project(
        "wrong-name",
        WEBVIEW,
        "WebView #[uri: \"x\", width: 320, height: 200]",
    );
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("uri"), "{text}");
}

#[test]
fn a_property_of_the_wrong_type_is_an_error() {
    let dir = project(
        "wrong-type",
        WEBVIEW,
        "WebView #[url: 3, width: 320, height: 200]",
    );
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("AttributeTypeMismatch"), "{text}");
}

/// An attribute the OS view cannot follow exactly is a warning, with a span,
/// and the program still checks.
#[test]
fn an_approximated_attribute_warns_but_does_not_fail() {
    let dir = project(
        "approximated",
        WEBVIEW,
        "Box #[scale: 2] { WebView #[url: \"x\", width: 320, height: 200] }",
    );
    let (ok, text) = check(&dir);
    assert!(ok, "a warning is not an error: {text}");
    assert!(
        text.contains("PlatformViewApproximated") && text.contains("scale"),
        "{text}"
    );
}

#[test]
fn a_declared_platform_command_checks_by_its_name_and_types() {
    let dir = project(
        "commands-clean",
        WEBVIEW_COMMANDS,
        "WebView #[url: \"https://example.com\", width: 320, height: 200] as web\n    \
         Button(\"Back\") => web.goBack()\n    \
         Button(\"Find\") => web.find(\"rust\")",
    );
    let (ok, text) = check(&dir);
    assert!(ok && text.contains("0 errors"), "{text}");
}

#[test]
fn an_unknown_platform_command_is_an_error_with_the_nearest_one() {
    let dir = project(
        "commands-unknown",
        WEBVIEW_COMMANDS,
        "WebView #[url: \"x\", width: 320, height: 200] as web\n    \
         Button(\"Back\") => web.goBak()",
    );
    let (ok, text) = check(&dir);
    assert!(
        !ok && text.contains("UnknownCommand") && text.contains("goBack"),
        "{text}"
    );
}

#[test]
fn a_platform_command_with_the_wrong_argument_count_is_an_error() {
    let dir = project(
        "commands-arity",
        WEBVIEW_COMMANDS,
        "WebView #[url: \"x\", width: 320, height: 200] as web\n    \
         Button(\"Find\") => web.find()",
    );
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("ArityMismatch"), "{text}");
}

#[test]
fn a_platform_command_with_the_wrong_argument_type_is_an_error() {
    let dir = project(
        "commands-type",
        WEBVIEW_COMMANDS,
        "WebView #[url: \"x\", width: 320, height: 200] as web\n    \
         Button(\"Find\") => web.find(42)",
    );
    let (ok, text) = check(&dir);
    assert!(
        !ok && text.contains("CommandArgumentTypeMismatch"),
        "{text}"
    );
}

#[test]
fn a_platform_command_with_result_arms_is_an_error() {
    for (suffix, action) in [
        ("ok", "web.goBack() ok x => {}"),
        ("err", "web.goBack() err e => {}"),
    ] {
        let dir = project(
            &format!("commands-arm-{suffix}"),
            WEBVIEW_COMMANDS,
            &format!(
                "WebView #[url: \"x\", width: 320, height: 200] as web\n    \
                 Button(\"Back\") => {action}"
            ),
        );
        let (ok, text) = check(&dir);
        assert!(
            !ok && text.contains("PlatformCommandHasNoReply"),
            "{suffix}: {text}"
        );
    }
}

#[test]
fn a_platform_command_through_a_non_view_is_an_error() {
    let dir = project(
        "commands-not-a-view",
        WEBVIEW_COMMANDS,
        "Box #[width: 20, height: 20] as web\n    \
         Button(\"Back\") => web.goBack()",
    );
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("NotACommandTarget"), "{text}");
}

#[test]
fn a_platform_command_manifest_with_a_return_type_is_refused() {
    let dir = project(
        "commands-bad-manifest",
        "[platform_views.WebView]\nurl = \"str\"\n\
         [platform_views.WebView.commands]\ngoBack = { returns = \"bool\" }\n",
        "WebView #[url: \"x\", width: 320, height: 200]",
    );
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("answers nothing"), "{text}");
}
