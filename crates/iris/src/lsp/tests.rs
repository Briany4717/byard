use super::*;

/// A project of Rust, and the settings with `server` for its language server.
fn servers(name: &str, server: &Value) -> (Servers, PathBuf) {
    let folder = std::env::temp_dir().join(format!("iris-lsp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let project = folder.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("Cargo.toml"), "[workspace]\n").unwrap();
    let settings = json!({ "lsp": { "rust-analyzer": server } }).to_string();
    std::fs::write(folder.join("settings.json"), settings).unwrap();
    let settings = Arc::new(Settings::at(&folder));
    let servers = Servers::new(settings, Trust::at(&folder));
    servers.heard_by(Arc::new(|_, _| {}));
    servers.open_project(Some(&project));
    (servers, project)
}

fn state_of(servers: &Servers) -> (String, String) {
    let now = servers.now();
    (now.state, now.says)
}

#[test]
fn nothing_starts_before_the_project_is_trusted() {
    let missing = json!({ "binary": { "path": "/nowhere/rust-analyzer" } });
    let (servers, _) = servers("trust", &missing);
    assert_eq!(state_of(&servers).0, "", "no file of Rust was opened");
    assert!(servers.of("Rust").is_none());
    assert_eq!(state_of(&servers).0, "asks");
    assert!(!servers.is_trusted());

    servers.trust().unwrap();
    assert!(servers.is_trusted());
    let client = servers.of("Rust").unwrap();
    assert!(servers.runs(&client));
    let start = std::time::Instant::now();
    while state_of(&servers).0 == "starting" {
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let (state, says) = state_of(&servers);
    assert_eq!(state, "gone");
    assert!(
        says.contains("rustup component add rust-analyzer"),
        "{says}"
    );
}

#[test]
fn a_language_with_no_server_and_a_folder_with_no_package_have_none() {
    let (servers, project) = servers("none", &Value::Null);
    servers.trust().unwrap();
    assert!(servers.of("byld").is_none() && servers.of("TOML").is_none());
    std::fs::remove_file(project.join("Cargo.toml")).unwrap();
    assert!(servers.of("Rust").is_none());
    assert_eq!(state_of(&servers).0, "");
}

#[test]
fn what_the_person_says_goes_over_what_iris_tells_the_server() {
    let own = json!({
        "binary": { "path": "/opt/ra", "arguments": ["--log", 3, "x"] },
        "initialization_options": { "cargo": { "features": "all" }, "checkOnSave": false },
    });
    let (servers, _) = servers("options", &own);
    let how = servers.how(&KNOWN[0]);
    assert_eq!(how.program, PathBuf::from("/opt/ra"));
    assert_eq!(how.words, ["--log", "x"]);
    assert_eq!(how.options["checkOnSave"], false);
    assert_eq!(how.options["cargo"]["features"], "all");
    // What it does not name is as it was.
    assert_eq!(how.options["cargo"]["targetDir"], true);
}
