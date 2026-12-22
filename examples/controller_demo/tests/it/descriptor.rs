//! The committed `controllers/` files match what `BYARD_DESCRIBE` writes.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{id}", std::process::id()));
        assert!(
            std::fs::create_dir_all(&path).is_ok(),
            "failed to create temp directory {}",
            path.display()
        );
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

fn json_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => panic!("failed to read {}: {e}", dir.display()),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => panic!("failed to read directory entry in {}: {e}", dir.display()),
        };
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => panic!("failed to read {}: {e}", path.display()),
        };
        files.push((name, bytes));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

#[test]
fn committed_descriptors_match_describe_output() {
    let temp = TempDir::new("controller-demo-describe");
    let output = match Command::new(env!("CARGO_BIN_EXE_controller-demo"))
        .env("BYARD_DESCRIBE", temp.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
    {
        Ok(output) => output,
        Err(e) => panic!("failed to run controller-demo: {e}"),
    };
    assert!(
        output.status.success(),
        "controller-demo failed with {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let generated = json_files(temp.path());
    let committed_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("controllers");
    let committed = json_files(&committed_dir);

    let gen_names: Vec<&str> = generated.iter().map(|(n, _)| n.as_str()).collect();
    let com_names: Vec<&str> = committed.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        gen_names,
        vec!["Greeter.json", "Notes.json"],
        "unexpected generated descriptor files"
    );
    assert_eq!(
        com_names, gen_names,
        "committed descriptor files differ from generated set"
    );

    for ((name, gen_bytes), (_, com_bytes)) in generated.iter().zip(committed.iter()) {
        assert_eq!(
            gen_bytes, com_bytes,
            "controllers/{name} is out of date: run `byard controllers examples/controller_demo`"
        );
    }
}
