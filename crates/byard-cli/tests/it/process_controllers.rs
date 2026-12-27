//! Integration tests for external process controllers declared in `byard.toml`
//! (RFC-0080 §14).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

fn test_controller_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let exe_name = format!("byard-test-controller{}", std::env::consts::EXE_SUFFIX);
        let cli_bin = Path::new(env!("CARGO_BIN_EXE_byard-cli"));
        if let Some(dir) = cli_bin.parent() {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return candidate;
            }
        }
        let status = match Command::new("cargo")
            .args(["build", "--locked", "--bin", "byard-test-controller"])
            .status()
        {
            Ok(s) => s,
            Err(e) => panic!("failed to run cargo build for byard-test-controller: {e}"),
        };
        assert!(
            status.success(),
            "cargo build --locked --bin byard-test-controller failed with {status}"
        );
        if let Some(dir) = cli_bin.parent() {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return candidate;
            }
        }
        panic!("built byard-test-controller but could not find it beside byard-cli");
    })
    .as_path()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "byard-proc-ctrl-it-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        if let Err(e) = std::fs::create_dir_all(&path) {
            panic!("failed to create temp dir {}: {e}", path.display());
        }
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        panic!("failed to create parent dir {}: {e}", parent.display());
    }
    if let Err(e) = std::fs::write(path, content) {
        panic!("failed to write {}: {e}", path.display());
    }
}

/// Escapes a filesystem path for inclusion inside a TOML basic string.
fn toml_path(path: &Path) -> String {
    let raw = format!("{}", path.display());
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push('/'),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out
}

fn byard(cwd: &Path, args: &[&str]) -> Output {
    match Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .current_dir(cwd)
        .output()
    {
        Ok(out) => out,
        Err(e) => panic!("failed to run byard-cli {args:?}: {e}"),
    }
}

fn output_text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn byard_controllers_writes_and_checks_process_descriptor_without_cargo_toml() {
    let dir = TempDir::new("write-check");
    let bin = toml_path(test_controller_bin());
    write_file(
        &dir.path().join("byard.toml"),
        &format!(
            "[project]\nname = \"proc-app\"\nentry = \"main.byd\"\n\n\
             [controllers.TestCtrl]\nrun = [\"{bin}\"]\n"
        ),
    );
    write_file(
        &dir.path().join("main.byd"),
        "View Main() { Text(\"hello\") }\n",
    );
    assert!(!dir.path().join("Cargo.toml").exists());

    // Missing descriptor: --check fails and names the missing file.
    let out = byard(dir.path(), &["controllers", "--check"]);
    assert!(!out.status.success(), "{}", output_text(&out));
    assert!(
        output_text(&out).contains("(missing)"),
        "expected `(missing)` in output: {}",
        output_text(&out)
    );

    // Write descriptor: succeeds and creates valid JSON naming `TestCtrl`.
    let out = byard(dir.path(), &["controllers"]);
    assert!(out.status.success(), "{}", output_text(&out));
    let descriptor_path = dir.path().join("controllers/TestCtrl.json");
    let descriptor_text = match std::fs::read_to_string(&descriptor_path) {
        Ok(text) => text,
        Err(e) => panic!("failed to read {}: {e}", descriptor_path.display()),
    };
    assert!(
        descriptor_text.contains("\"name\": \"TestCtrl\""),
        "expected descriptor JSON to contain TestCtrl name, got:\n{descriptor_text}"
    );
    assert!(
        descriptor_text.trim_start().starts_with('{') && descriptor_text.trim_end().ends_with('}'),
        "expected valid JSON object, got:\n{descriptor_text}"
    );

    // Up-to-date check passes.
    let out = byard(dir.path(), &["controllers", "--check"]);
    assert!(out.status.success(), "{}", output_text(&out));
    assert!(
        output_text(&out).contains("up to date"),
        "expected `up to date` in output: {}",
        output_text(&out)
    );

    // Editing the descriptor makes --check fail with `(out of date)`.
    write_file(
        &descriptor_path,
        "{\n  \"format\": [1, 0],\n  \"name\": \"TestCtrl\",\n  \"version\": 999\n}\n",
    );
    let out = byard(dir.path(), &["controllers", "--check"]);
    assert!(!out.status.success(), "{}", output_text(&out));
    assert!(
        output_text(&out).contains("(out of date)"),
        "expected `(out of date)` in output: {}",
        output_text(&out)
    );
}

#[test]
fn preview_never_starts_process_controller() {
    let dir = TempDir::new("preview-no-start");
    let marker = dir.path().join("controller-started.marker");
    let bin = toml_path(test_controller_bin());
    let marker_toml = toml_path(&marker);
    write_file(
        &dir.path().join("byard.toml"),
        &format!(
            "[project]\nname = \"preview-app\"\nentry = \"main.byd\"\n\n\
             [controllers.TestCtrl]\nrun = [\"{bin}\", \"--touch-marker\", \"{marker_toml}\"]\n"
        ),
    );
    write_file(
        &dir.path().join("main.byd"),
        "View Main() { Box #[bg: 0xE8543F, width: 60, height: 30] { Text(\"hi\") } }\n\
         preview \"default\" #[size: (120, 60)] { Main() }\n",
    );

    let png = dir.path().join("preview.png");
    let out = match Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("shot")
        .arg(dir.path())
        .args([
            "--preview",
            "Main/default",
            "--size",
            "120x60",
            "--scale",
            "1",
        ])
        .arg("-o")
        .arg(&png)
        .output()
    {
        Ok(o) => o,
        Err(e) => panic!("failed to run byard shot --preview: {e}"),
    };
    let text = output_text(&out);
    assert!(
        !marker.exists(),
        "preview started the process controller (marker exists); output:\n{text}"
    );
    if !text.contains("no GPU adapter") {
        assert!(out.status.success(), "byard shot --preview failed:\n{text}");
        assert!(png.is_file(), "expected preview PNG at {}", png.display());
    }
}

#[test]
fn edition_2026_view_calls_process_controller() {
    let dir = TempDir::new("edition-2026");
    let bin = toml_path(test_controller_bin());
    write_file(
        &dir.path().join("byard.toml"),
        &format!(
            "[project]\nname = \"ed26-proc\"\nentry = \"main.byd\"\nedition = \"2026\"\n\n\
             [controllers.TestCtrl]\nrun = [\"{bin}\"]\n"
        ),
    );
    write_file(
        &dir.path().join("main.byd"),
        "View Main() {\n\
             inject TestCtrl as ctrl\n\
             var out: Int = 0\n\
             on mount => {\n\
                 out = ctrl.add(2, 40)\n\
             }\n\
             Text(\"{out}\")\n\
         }\n",
    );

    let out = byard(dir.path(), &["controllers"]);
    assert!(out.status.success(), "{}", output_text(&out));
    let out = byard(dir.path(), &["check"]);
    assert!(out.status.success(), "{}", output_text(&out));
}
