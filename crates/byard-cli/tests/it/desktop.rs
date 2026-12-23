//! A project that declares the desktop's services, as the command sees it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A project on disk, gone with the test.
struct Project(PathBuf);

impl Project {
    fn new(name: &str, desktop: &str, view: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("byard-cli-desk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = Self(dir);
        project.write(
            "byard.toml",
            &format!(
                "[project]\nname = \"desk-{name}\"\nentry = \"main.byd\"\nedition = \"2027\"\n\
                 {desktop}"
            ),
        );
        project.write("main.byd", view);
        project
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn byard(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

/// What the command wrote, wherever it did.
fn said(output: &Output) -> String {
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    said
}

const READS: &str = r#"View Main() {
    inject Files as files
    var said = ""
    on mount => files.text("desk.txt") each text => said = text ?? ""
    Text(said)
}
"#;

#[test]
fn a_service_the_project_declares_is_checked_like_a_controller_of_its_own() {
    let right = r#"View Main() {
    inject Clock as clock
    var time = ""
    on mount => clock.minute() each at => time = at
    Text(time)
}
"#;
    let project = Project::new("right", "[desktop]\nservices = [\"Clock\"]\n", right);
    let checked = byard(&["check"], &project.0);
    assert!(checked.status.success(), "{}", said(&checked));

    project.write("main.byd", &right.replace("minute()", "minuet()"));
    let checked = byard(&["check"], &project.0);
    let said = said(&checked);
    assert!(!checked.status.success(), "{said}");
    assert!(said.contains("minute"), "{said}");
}

#[test]
fn a_service_that_is_not_declared_is_an_error_with_the_line_to_add() {
    let project = Project::new("undeclared", "", READS);
    let checked = byard(&["check"], &project.0);
    let said = said(&checked);
    assert!(!checked.status.success(), "{said}");
    assert!(said.contains("ServiceNotDeclared"), "{said}");
    assert!(said.contains("main.byd:2"), "{said}");
    assert!(said.contains("services = [\"Files\"]"), "{said}");
}

#[test]
fn a_call_to_an_app_that_is_not_running_says_so() {
    let nowhere = std::env::temp_dir();
    let called = byard(&["call", "byard-not-running", "volume", "0.05"], &nowhere);
    let said = said(&called);
    if cfg!(unix) {
        assert_eq!(called.status.code(), Some(2), "{said}");
    }
    assert!(said.contains("byard-not-running"), "{said}");
}
