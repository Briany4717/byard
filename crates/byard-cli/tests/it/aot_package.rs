//! CLI validation and source-map output for native builds.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_PROJECT: AtomicUsize = AtomicUsize::new(0);

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "byard-package-test-{}-{}-{}",
            std::process::id(),
            NEXT_PROJECT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"counter\"\nentry = \"main.byd\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("main.byd"),
            "View Main() { Column { Text(\"Hello\") } }",
        )
        .unwrap();
        Self(dir)
    }

    fn build(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_byard-cli"));
        command.arg("build").arg(&self.0);
        command
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn native_modes_write_a_separate_source_map() {
    let project = Project::new();
    let map = project.0.join("locations.tsv");
    let output = project
        .build()
        .arg("--emit-window")
        .arg("--source-map")
        .arg(&map)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("fn main()"));
    let locations = fs::read_to_string(map).unwrap();
    assert!(locations.starts_with("byard-aot\t"));
    assert!(locations.contains("main.byd"));
}

#[test]
fn a_native_window_has_what_the_manifest_says_and_the_services_it_asks_for() {
    let project = Project::new();
    fs::write(
        project.0.join("byard.toml"),
        r#"
[project]
name = "counter"
entry = "main.byd"
edition = "2027"

[bundle]
name = "Counter of things"
id = "org.example.counter"

[http]
base_url = "https://example.org"

[http.hosts]
air = "https://air.example.org"
"#,
    )
    .unwrap();
    let window = |view: &str| {
        fs::write(project.0.join("main.byd"), view).unwrap();
        let output = project.build().arg("--emit-window").output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{error}");
        String::from_utf8(output.stdout).unwrap()
    };
    let bare = window("View Main() { Column { Text(\"Hello\") } }");
    assert!(
        bare.contains(
            r#"title: "Counter of things", id: "org.example.counter", size: (1280, 720)"#
        )
    );
    assert!(!bare.contains("registry.insert"));
    let asks = window(
        r#"
View Main() {
    inject Http as http
    inject Store as store
    var said = ""
    Column {
        Text(said)
        on mount => store.get("said", "") ok v => { said = v as Str }
        Button("Go") => http.get("air:/") ok r => { said = r.body }
    }
}
"#,
    );
    assert!(asks.contains("services::Store::for_app(&APP.data_name())"));
    assert!(asks.contains(
        r#"services::Http::with_base_url("https://example.org").with_host("air", "https://air.example.org")"#
    ));
    assert!(!asks.contains("services::Json"));
    assert!(asks.contains("fn main()"));
}

#[test]
fn an_app_with_a_controller_of_its_own_is_told_to_compile_its_view_itself() {
    let project = Project::new();
    let manifest = "[project]\nname = \"counter\"\nentry = \"main.byd\"\nedition = \"2027\"\n";
    fs::write(project.0.join("byard.toml"), manifest).unwrap();
    fs::write(
        project.0.join("main.byd"),
        "View Main() {\n    inject Till as till\n    var n = 0\n    Button(\"{n}\") => till.count() ok v => { n = v }\n}\n",
    )
    .unwrap();
    fs::create_dir(project.0.join("controllers")).unwrap();
    fs::write(
        project.0.join("controllers/Till.json"),
        r#"{ "format": [1, 0], "name": "Till", "methods": { "count": { "params": [], "ok": "Int" } } }"#,
    )
    .unwrap();
    let output = project.build().arg("--aot").output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("native::build_script"), "{error}");
    let output = project.build().arg("--emit-window").output().unwrap();
    let source = String::from_utf8(output.stdout).unwrap();
    assert!(source.contains("pub fn services()") && !source.contains("fn main()"));
}

#[test]
fn conflicting_native_modes_and_invalid_output_flags_fail() {
    let project = Project::new();
    for flags in [
        vec!["--aot", "--emit-window"],
        vec!["--aot", "--emit-rust"],
        vec!["--output", "counter"],
        vec!["--source-map", "locations.tsv"],
    ] {
        let output = project.build().args(flags).output().unwrap();
        assert!(!output.status.success());
        assert_eq!(output.stdout, b"");
    }
}

#[test]
fn unsupported_aot_fails_before_starting_cargo() {
    let project = Project::new();
    fs::write(
        project.0.join("main.byd"),
        "View Main() { inject Http as http Button(\"Go\") => http.get(\"/\") ok r => {} err e => {} }",
    )
    .unwrap();
    let exe = project.0.join("counter");
    let output = project
        .build()
        .arg("--aot")
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!exe.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("error[aot]"));
}

#[test]
fn native_outputs_cannot_overwrite_inputs_or_each_other() {
    let project = Project::new();
    let source = project.0.join("main.byd");
    let output = project
        .build()
        .arg("--emit-rust")
        .arg("--source-map")
        .arg(&source)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(fs::read_to_string(source).unwrap().contains("View Main"));

    let path = project.0.join("counter");
    let output = project
        .build()
        .arg("--aot")
        .arg("-o")
        .arg(&path)
        .arg("--source-map")
        .arg(&path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!path.exists());
}
