use super::*;
use crate::settings::Prefs;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iris-ctl-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn controller(data: &Path) -> Iris {
    Iris::with_source(
        data,
        Arc::new(DiscoverySource::at(data.join("run"))),
        Start::default(),
    )
}

#[test]
fn a_project_opens_with_its_tree_entry_and_layout() {
    let dir = scratch("open");
    let project = dir.join("shop");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join("byard.toml"),
        "[project]\nname = \"shop\"\nentry = \"src/main.byd\"\n",
    )
    .unwrap();
    std::fs::write(project.join("src/main.byd"), "View Main() {}\n").unwrap();
    let iris = controller(&dir.join("data"));

    let opened = iris
        .open_project(project.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(opened.name, "shop");
    assert_eq!(opened.entry, "src/main.byd");
    assert_eq!(opened.problem, "");
    assert!(opened.rows.iter().any(|r| r.id == "src/main.byd#Main"));
    assert_eq!(opened.layout, Layout::default());

    // The layout kept for it comes back with it, and it is a recent project.
    let layout = Layout {
        side: "live".to_string(),
        ..Layout::default()
    };
    iris.save_layout(opened.root.clone(), layout.clone())
        .unwrap();
    let again = iris
        .open_project(project.join("byard.toml").to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(again.layout, layout);
    assert_eq!(iris.launch().recent[0].name, "shop");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_folder_without_a_manifest_opens_as_a_folder() {
    let dir = scratch("plain");
    let folder = dir.join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "hello").unwrap();
    let opened = controller(&dir.join("data"))
        .open_project(folder.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(opened.name, "notes");
    assert_eq!(opened.entry, "");
    assert_eq!(opened.problem, "");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_broken_manifest_still_opens_the_folder_and_says_why() {
    let dir = scratch("broken");
    let folder = dir.join("odd");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("byard.toml"), "[project\n").unwrap();
    let opened = controller(&dir.join("data"))
        .open_project(folder.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(opened.name, "odd");
    assert_ne!(opened.problem, "");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_path_that_does_not_exist_is_not_found() {
    let dir = scratch("missing");
    let err = controller(&dir)
        .open_project(dir.join("nowhere").to_string_lossy().into_owned())
        .unwrap_err();
    assert!(matches!(err, Failure::NotFound { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_is_read_by_its_tree_id_and_never_outside_the_project() {
    let dir = scratch("source");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.byd"), "View A() {}\n").unwrap();
    let iris = controller(&dir.join("data"));
    let root = dir.to_string_lossy().into_owned();
    let source = iris
        .source(root.clone(), "src/a.byd#A".to_string())
        .unwrap();
    assert_eq!(source.lines.len(), 1);
    for id in [
        "../etc/passwd",
        "/etc/passwd",
        "src/../../x",
        "",
        "a\\b",
        "C:/x",
    ] {
        let err = iris.source(root.clone(), id.to_string()).unwrap_err();
        assert!(matches!(err, Failure::NotFound { .. }), "{id}");
    }
    let err = iris
        .source(root, "src/missing.byd".to_string())
        .unwrap_err();
    assert!(matches!(err, Failure::Io { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_editor_command_is_filled_in_and_split_without_a_shell() {
    let file = Path::new("/p/src/main.byd");
    assert_eq!(
        editor_argv("code --goto {file}:{line}:{column}", file, 12, 5),
        ["code", "--goto", "/p/src/main.byd:12:5"]
    );
    assert_eq!(
        editor_argv("idea --line {line} {file}", file, 3, 1),
        ["idea", "--line", "3", "/p/src/main.byd"]
    );
    let opener = editor_argv("  ", file, 1, 1);
    assert_eq!(opener.last().map(String::as_str), Some("/p/src/main.byd"));
    assert_eq!(opener.len(), 2);
    // A `;` is a character of an argument, not a second command.
    assert_eq!(
        editor_argv("vi;rm {file}", file, 1, 1),
        ["vi;rm", "/p/src/main.byd"]
    );
    // A program in a folder with a space in its name is given in quotes.
    assert_eq!(
        editor_argv(r#""/My Apps/ed" -g "{file}:{line}" """#, file, 7, 1),
        ["/My Apps/ed", "-g", "/p/src/main.byd:7", ""]
    );
}

/// What a canonical path starts with on Windows is for the system's calls: few
/// editors open one written so.
#[cfg(windows)]
#[test]
fn an_editor_is_given_a_path_as_a_person_writes_it() {
    assert_eq!(
        editor_argv("code {file}", Path::new(r"\\?\C:\p\src\main.byd"), 1, 1),
        ["code", r"C:\p\src\main.byd"]
    );
}

#[test]
fn the_branch_is_read_from_head() {
    let dir = scratch("git");
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("app/src")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature/islands\n").unwrap();
    assert_eq!(branch(&repo.join("app")), "feature/islands");
    std::fs::write(repo.join(".git/HEAD"), "4f2c9d18e5a7b3c\n").unwrap();
    assert_eq!(branch(&repo), "4f2c9d1");

    // A worktree: `.git` is a file naming the real directory.
    let real = dir.join("real-git");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("HEAD"), "ref: refs/heads/iris\n").unwrap();
    let tree = dir.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join(".git"), format!("gitdir: {}\n", real.display())).unwrap();
    assert_eq!(branch(&tree), "iris");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn launch_reports_how_iris_was_started() {
    let dir = scratch("launch");
    let iris = Iris::with_source(
        &dir,
        Arc::new(DiscoverySource::at(dir.join("run"))),
        Start {
            project: Some(PathBuf::from("/p")),
            attach: Some(48211),
        },
    );
    let launch = iris.launch();
    assert_eq!(launch.project, "/p");
    assert_eq!(launch.attach, 48211);
    assert_eq!(
        launch.protocol,
        byard_inspect_protocol::PROTOCOL.to_string()
    );
    assert_eq!(launch.now.prefs, Prefs::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_run_is_byard_dev_on_the_project_with_its_trace_when_asked() {
    let root = Path::new("/home/ana/shop");
    assert_eq!(dev_argv(root, None), ["byard", "dev", "/home/ana/shop"]);
    assert_eq!(
        dev_argv(root, Some(Path::new("/data/traces/shop-1.json"))),
        [
            "byard",
            "dev",
            "--trace",
            "/data/traces/shop-1.json",
            "/home/ana/shop"
        ]
    );
}

#[test]
fn only_a_listed_app_can_be_stopped() {
    let dir = scratch("stop");
    let iris = controller(&dir);
    // Nothing is listed, so even this test's own process is refused.
    let own = i64::from(std::process::id());
    let refused = iris.stop_app(own).unwrap_err();
    assert!(matches!(&refused, Failure::Stop { says } if says.contains(&own.to_string())));
    assert!(matches!(iris.stop_app(-4), Err(Failure::Stop { .. })));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_problems_of_a_project_come_from_the_checker() {
    let dir = scratch("problems");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"p\"\nentry = \"src/main.byd\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.byd"), "View Main() {\n    Txt()\n}\n").unwrap();
    let iris = controller(&dir.join("data"));
    let found = iris.problems(dir.to_string_lossy().into_owned()).unwrap();
    assert!(
        found
            .iter()
            .any(|p| p.file == "src/main.byd" && p.in_project && p.line == 2),
        "{found:?}"
    );
    let none = iris.problems(dir.join("nowhere").to_string_lossy().into_owned());
    assert!(matches!(none, Err(Failure::Check { .. })));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_call_that_changes_something_outlives_the_field_that_made_it() {
    use byard::bridge::Controller as _;
    // A dialog or a field closes as it makes its call, which would cancel it
    // before the pool started it (RFC-0070 §2).
    let dir = scratch("complete");
    let iris = controller(&dir.join("data"));
    for method in [
        "saveLayout",
        "chooseSettings",
        "forgetRecent",
        "runApp",
        "stopApp",
        "writeVar",
        "saveDocument",
        "replaceEvery",
    ] {
        assert!(iris.completes_on_unmount(method), "{method}");
    }
    assert!(!iris.completes_on_unmount("problems"));
}
