//! `byard controllers`: writes and checks `controllers/<Name>.json` descriptor files.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn byard(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "byard-controllers-it-{name}-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

const SAMPLE_JSON: &str =
    "{\n  \"format\": [1, 0],\n  \"name\": \"Greeter\",\n  \"version\": 1\n}\n";

#[test]
fn fails_clearly_when_cargo_toml_is_missing() {
    let dir = scratch("no-cargo");
    write(
        &dir.join("byard.toml"),
        "[project]\nname = \"app\"\nentry = \"src/main.byd\"\n",
    );
    write(&dir.join("src/main.byd"), "View Main() { Text(\"hi\") }\n");

    let out = byard(&dir, &["controllers"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("Cargo.toml"),
        "expected Cargo.toml in error: {}",
        text(&out)
    );

    let out = byard(&dir, &["controllers", "--check"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("Cargo.toml"),
        "expected Cargo.toml in error: {}",
        text(&out)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn writes_and_checks_controller_descriptors() {
    let dir = scratch("write-check");
    write(
        &dir.join("byard.toml"),
        "[project]\nname = \"app\"\nentry = \"src/main.byd\"\n",
    );
    write(&dir.join("src/main.byd"), "View Main() { Text(\"hi\") }\n");
    write(
        &dir.join("Cargo.toml"),
        "[package]\nname = \"desc-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    );
    write(
        &dir.join("src/main.rs"),
        r#"fn main() {
    let dir = std::env::var_os("BYARD_DESCRIBE").unwrap();
    let path = std::path::Path::new(&dir).join("Greeter.json");
    std::fs::write(path, "{\n  \"format\": [1, 0],\n  \"name\": \"Greeter\",\n  \"version\": 1\n}\n").unwrap();
}
"#,
    );

    // Missing descriptor: --check fails without creating `controllers/`.
    let out = byard(&dir, &["controllers", "--check"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("controllers/Greeter.json (missing)"),
        "{}",
        text(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("run `byard controllers` to update"),
        "{}",
        text(&out)
    );
    assert!(!dir.join("controllers").exists());

    // Write descriptors.
    let out = byard(&dir, &["controllers"]);
    assert!(out.status.success(), "{}", text(&out));
    let descriptor = dir.join("controllers/Greeter.json");
    assert_eq!(std::fs::read_to_string(&descriptor).unwrap(), SAMPLE_JSON);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("wrote 1 controller descriptor"),
        "{}",
        text(&out)
    );

    // --check passes when up to date.
    let out = byard(&dir, &["controllers", "--check"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("1 controller descriptor up to date"),
        "{}",
        text(&out)
    );

    // Running again reports unchanged and preserves exact bytes.
    let out = byard(&dir, &["controllers"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("1 controller descriptor unchanged"),
        "{}",
        text(&out)
    );
    assert_eq!(std::fs::read_to_string(&descriptor).unwrap(), SAMPLE_JSON);

    // Out-of-date descriptor: --check fails without overwriting it.
    let stale = "{\n  \"format\": [1, 0],\n  \"name\": \"Greeter\",\n  \"version\": 0\n}\n";
    write(&descriptor, stale);
    let out = byard(&dir, &["controllers", "--check"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("controllers/Greeter.json (out of date)"),
        "{}",
        text(&out)
    );
    assert_eq!(std::fs::read_to_string(&descriptor).unwrap(), stale);

    // Re-running updates it back to the generated content.
    let out = byard(&dir, &["controllers"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(std::fs::read_to_string(&descriptor).unwrap(), SAMPLE_JSON);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bin_flag_selects_the_binary_to_run() {
    let dir = scratch("bin-flag");
    write(
        &dir.join("byard.toml"),
        "[project]\nname = \"app\"\nentry = \"src/main.byd\"\n",
    );
    write(&dir.join("src/main.byd"), "View Main() { Text(\"hi\") }\n");
    write(
        &dir.join("Cargo.toml"),
        "[package]\nname = \"multi-bin-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    );
    write(
        &dir.join("src/bin/first.rs"),
        r#"fn main() {
    let dir = std::env::var_os("BYARD_DESCRIBE").unwrap();
    std::fs::write(std::path::Path::new(&dir).join("First.json"), "{}\n").unwrap();
}
"#,
    );
    write(
        &dir.join("src/bin/second.rs"),
        r#"fn main() {
    let dir = std::env::var_os("BYARD_DESCRIBE").unwrap();
    std::fs::write(std::path::Path::new(&dir).join("Second.json"), "{}\n").unwrap();
}
"#,
    );

    let out = byard(&dir, &["controllers", "--bin", "second"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!dir.join("controllers/First.json").exists());
    assert!(dir.join("controllers/Second.json").exists());

    let _ = std::fs::remove_dir_all(&dir);
}
