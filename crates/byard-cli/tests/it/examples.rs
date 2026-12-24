//! Every example is held to the same thing: it checks with nothing to say, it
//! passes the scenarios beside it, and it draws in both schemes. What one example
//! is worth beyond that has a file of its own.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::example::{byard, picture};

/// Its package comes from a registry that has to be running: `registry_http`
/// starts one and checks it.
const NEEDS_A_SERVER: &str = "over_http";

/// How many `byard` run at once.
const AT_ONCE: usize = 8;

/// Every project under `dir`, and under its folders that are none themselves.
fn projects_in(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir() && !p.ends_with(NEEDS_A_SERVER))
        .collect();
    folders.sort();
    for folder in folders {
        if folder.join("byard.toml").is_file() {
            out.push(folder);
        } else {
            projects_in(&folder, out);
        }
    }
}

/// The examples of the language, with no Rust in them.
fn examples() -> Vec<PathBuf> {
    let mut out = Vec::new();
    projects_in(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples"),
        &mut out,
    );
    assert!(out.len() > 25, "found the examples: {}", out.len());
    out
}

/// The apps with a Rust half, whose views are run here without it.
fn apps() -> Vec<PathBuf> {
    let mut out = Vec::new();
    projects_in(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples"),
        &mut out,
    );
    out
}

/// Whether `project` is a package, which has nothing to draw.
fn is_package(project: &Path) -> bool {
    std::fs::read_to_string(project.join("byard.toml"))
        .unwrap()
        .contains("[package]")
}

/// Runs `look` on every project, a few at once, and fails with all it found wrong.
fn each(projects: &[PathBuf], look: impl Fn(&Path) -> Result<(), String> + Sync) {
    let next = AtomicUsize::new(0);
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..AT_ONCE)
            .map(|_| {
                scope.spawn(|| {
                    let mut wrong = Vec::new();
                    while let Some(project) = projects.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if let Err(said) = look(project) {
                            wrong.push(format!("{}\n{said}", project.display()));
                        }
                    }
                    wrong
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn every_example_checks_with_nothing_to_say() {
    each(&examples(), |project| {
        let (ok, said) = byard(&["check".as_ref(), project.as_os_str()]);
        if ok && said.contains("0 errors") && !said.contains("warning") {
            Ok(())
        } else {
            Err(said)
        }
    });
}

#[test]
fn every_scenario_passes() {
    let mut with_scenarios = examples();
    with_scenarios.extend(apps());
    with_scenarios.retain(|project| {
        std::fs::read_dir(project.join("tests")).is_ok_and(|mut files| {
            files.any(|f| f.is_ok_and(|f| f.path().extension().is_some_and(|x| x == "toml")))
        })
    });
    assert!(with_scenarios.len() > 25, "{}", with_scenarios.len());
    each(&with_scenarios, |project| {
        let (ok, said) = byard(&["test".as_ref(), project.as_os_str()]);
        if ok && said.contains("; 0 failed") {
            Ok(())
        } else {
            Err(said)
        }
    });
}

/// At the size a window opens at, in the scheme it is drawn for and in the other.
#[test]
fn every_example_draws_in_both_schemes() {
    let mut drawn = examples();
    drawn.retain(|project| !is_package(project));
    each(&drawn, |project| {
        for scheme in ["--dark", "--light"] {
            let Some(img) = picture(project, &[scheme, "--scale", "1", "--at", "0"]) else {
                return Ok(());
            };
            let first = img.get_pixel(0, 0);
            if img.pixels().all(|p| p == first) {
                return Err(format!("{scheme}: nothing was drawn"));
            }
        }
        Ok(())
    });
}
