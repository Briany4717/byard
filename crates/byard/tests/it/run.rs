//! `byard run`, up to where it would open a window.

use std::path::PathBuf;
use std::process::{Command, Output};

use byard_desktop::Instance;

/// A project on disk, gone with the test.
pub(crate) struct Project {
    pub(crate) dir: PathBuf,
    name: String,
}

impl Project {
    pub(crate) fn new(name: &str, view: &str) -> Self {
        let name = format!("byard-run-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = format!("[project]\nname = \"{name}\"\nentry = \"main.byd\"\n");
        std::fs::write(dir.join("byard.toml"), toml).unwrap();
        std::fs::write(dir.join("main.byd"), view).unwrap();
        Self { dir, name }
    }

    fn run(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_byard"))
            .arg("run")
            .arg(&self.dir)
            .output()
            .unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Two of them are two bars on the screen (RFC-0083 §12).
#[test]
fn a_second_instance_says_so_and_ends() {
    let project = Project::new("second", "View Main() { Text(\"bar\") }");
    let first = Instance::claim(&project.name).unwrap();
    assert!(first.is_ok());
    let second = project.run();
    let said = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(1), "{said}");
    assert!(said.contains(&project.name), "{said}");
    assert!(said.contains("is running already"), "{said}");
    assert!(said.contains("--replace"), "{said}");
}

#[test]
fn a_program_that_does_not_check_is_not_run() {
    let project = Project::new("broken", "View Main() { Txt(\"bar\") }");
    let run = project.run();
    let said = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(1), "{said}");
    assert!(said.contains("Txt"), "{said}");
    assert!(said.contains("main.byd:1"), "{said}");
}
