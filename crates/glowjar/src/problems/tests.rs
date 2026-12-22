use std::path::PathBuf;

use super::*;

/// A project under the system's temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn project(name: &str, main: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("glowjar-problems-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            format!("[project]\nname = \"{name}\"\nentry = \"src/main.byd\"\n"),
        )
        .unwrap();
        std::fs::write(dir.join("src/main.byd"), main).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_clean_project_has_no_problems() {
    let p = Scratch::project("clean", "View Main() {\n    Text(\"hi\")\n}\n");
    assert_eq!(check(&p.0).unwrap(), Vec::new());
}

#[test]
fn a_problem_names_its_file_line_and_column_as_the_tree_does() {
    let p = Scratch::project("bad", "View Main() {\n    Text(\"hi\") #[colour: 1]\n}\n");
    let problems = check(&p.0).unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let first = &problems[0];
    assert_eq!(first.severity, "error");
    assert_eq!(first.kind, "UnknownAttribute");
    assert_eq!(first.file, "src/main.byd");
    assert!(first.in_project);
    assert_eq!((first.line, first.column), (2, 18));
    assert!(first.message.contains("colour"), "{}", first.message);
}

#[test]
fn errors_come_before_warnings() {
    let problems = [("warning", "a", 1), ("error", "b", 9), ("error", "a", 4)];
    let mut list: Vec<Problem> = problems
        .iter()
        .map(|(severity, file, line)| Problem {
            severity: (*severity).to_string(),
            kind: String::new(),
            message: String::new(),
            file: (*file).to_string(),
            in_project: true,
            line: *line,
            column: 1,
        })
        .collect();
    order(&mut list);
    assert_eq!(list[0].line, 4);
    assert_eq!(list[1].line, 9);
    assert_eq!(list[2].severity, "warning");
}

#[test]
fn a_folder_with_no_manifest_cannot_be_checked() {
    let dir = std::env::temp_dir().join(format!("glowjar-problems-none-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(check(&dir).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_outside_the_project_has_no_tree_id() {
    // Absolute where the test runs: on Windows a path needs its drive.
    let home = Path::new(if cfg!(windows) {
        "C:/home/ana"
    } else {
        "/home/ana"
    });
    let root = &home.join("app");
    assert_eq!(
        tree_id(&home.join("app/src/a.byd"), root).as_deref(),
        Some("src/a.byd")
    );
    assert_eq!(
        tree_id(Path::new("src/a.byd"), root).as_deref(),
        Some("src/a.byd")
    );
    assert_eq!(tree_id(&home.join("lib/a.byd"), root), None);
    assert_eq!(tree_id(Path::new("../lib/a.byd"), root), None);
}
