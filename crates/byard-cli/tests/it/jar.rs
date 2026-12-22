//! `byard jar` (RFC-0077 §10): it starts the Glowjar it finds, with the
//! project, and refuses one that is missing or speaks another protocol
//! major, saying the one command that installs the right one.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("byard-jar-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A stand-in for Glowjar that says `version` and writes how it was started
/// into `started`.
fn stand_in(dir: &Path, version: &str, started: &Path) -> PathBuf {
    let path = dir.join("glowjar");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version}'; exit 0; fi\necho \"$@\" > '{}'\n",
            started.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn byard(args: &[&str], glowjar: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .env("BYARD_GLOWJAR", glowjar)
        .output()
        .unwrap()
}

/// All the command said, on either stream.
fn said(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

fn install() -> String {
    format!(
        "cargo install glowjar --version {}",
        env!("CARGO_PKG_VERSION")
    )
}

#[test]
fn byard_jar_starts_glowjar_on_the_project() {
    let dir = Folder::new("start");
    let started = dir.0.join("started.txt");
    let protocol = byard_inspect_protocol::PROTOCOL;
    let glowjar = stand_in(
        &dir.0,
        &format!(
            "glowjar {} (inspect protocol {protocol}, channel 1.0)",
            env!("CARGO_PKG_VERSION")
        ),
        &started,
    );
    let out = byard(&["jar", "shop", "--attach", "4242"], &glowjar);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let said =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("started Glowjar"), "{said}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(Instant::now() < deadline, "the stand-in was not started");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        std::fs::read_to_string(&started).unwrap().trim(),
        "shop --attach 4242"
    );
    // `byard glowjar` is the same command.
    let out = byard(&["glowjar", "--help"], &glowjar);
    assert!(out.status.success());
}

#[test]
fn a_missing_glowjar_is_refused_with_the_command_that_installs_it() {
    let dir = Folder::new("missing");
    let out = byard(&["jar"], &dir.0.join("no-glowjar"));
    assert_eq!(out.status.code(), Some(1));
    let said = said(&out);
    assert!(said.contains(&install()), "{said}");
}

#[test]
fn a_glowjar_of_another_protocol_major_is_refused_naming_both() {
    let dir = Folder::new("major");
    let started = dir.0.join("started.txt");
    let glowjar = stand_in(
        &dir.0,
        "glowjar 9.0.0 (inspect protocol 9.1, channel 2.0)",
        &started,
    );
    let out = byard(&["jar"], &glowjar);
    assert_eq!(out.status.code(), Some(1));
    let said = said(&out);
    let ours = byard_inspect_protocol::PROTOCOL;
    assert!(
        said.contains("inspect protocol 9.1") && said.contains(&format!("speak {ours}")),
        "{said}"
    );
    assert!(said.contains(&install()), "{said}");
    std::thread::sleep(Duration::from_millis(100));
    assert!(!started.exists(), "it was started");
}

/// What the release ships for Linux (RFC-0045): Glowjar as a prefix, its
/// program in `bin/`, its views beside it in `share/`, and a launcher entry
/// with its icon.
#[test]
fn glowjar_bundles_as_a_linux_prefix_with_its_launcher_entry_and_icon() {
    let dir = Folder::new("bundle");
    let glowjar = Path::new(env!("CARGO_MANIFEST_DIR")).join("../glowjar");
    // `bundle` copies the program and runs nothing of it.
    let bin = dir.0.join("glowjar");
    std::fs::write(&bin, b"not run").unwrap();
    let out = dir.0.join("out");
    let done = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .arg("bundle")
        .arg(&glowjar)
        .arg("--bin")
        .arg(&bin)
        .args(["--layout", "linux", "--archive", "--out"])
        .arg(&out)
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", said(&done));
    let prefix = out.join("glowjar");
    assert!(prefix.join("bin/glowjar").is_file());
    assert!(prefix.join("share/glowjar/project/src/main.byd").is_file());
    let entry =
        std::fs::read_to_string(prefix.join("share/applications/dev.byard.glowjar.desktop"))
            .unwrap();
    for line in [
        "Name=Glowjar",
        "Exec=glowjar",
        "Icon=dev.byard.glowjar",
        "Categories=Development;",
        "StartupWMClass=dev.byard.glowjar",
    ] {
        assert!(entry.lines().any(|l| l == line), "no `{line}` in:\n{entry}");
    }
    assert!(
        prefix
            .join("share/icons/hicolor/512x512/apps/dev.byard.glowjar.png")
            .is_file()
    );
    let archives = std::fs::read_dir(&out)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tar.gz"))
        .count();
    assert_eq!(archives, 1);
}
