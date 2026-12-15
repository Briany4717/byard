//! `examples/web_shell` passes its own `byard test` scenarios.
//!
//! The example's chrome (tabs, the address field, its suggestions and the
//! menus) is byld, so the scenario runner can drive it with no window and no
//! Rust half. This runs that runner over the example the way a person would,
//! so a change that breaks one of its screens fails `cargo test`, not only a
//! manual run.

use std::path::Path;
use std::process::Command;

#[test]
fn the_web_shell_example_passes_its_scenarios() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("test")
        .arg(root.join("examples/web_shell"))
        .output()
        .expect("run `byard test`");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(text.contains("17 passed"), "the scenarios changed: {text}");
}
