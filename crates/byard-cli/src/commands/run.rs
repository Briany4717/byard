//! `byard run [path]`: the program of a project with no Rust of its own
//! (RFC-0083 §2).

use std::path::Path;

use crate::manifest::Manifest;
use crate::{Run, Runner};

/// Finds the project and has `runner` run it.
pub fn run(path: Option<&Path>, replace: bool, runner: Runner) -> Result<(), String> {
    let manifest = Manifest::discover(path).map_err(|e| e.to_string())?;
    manifest.require_app("run").map_err(|e| e.to_string())?;
    runner(Run {
        entry: if manifest.single_file {
            manifest.entry
        } else {
            manifest.project_root.join("byard.toml")
        },
        name: manifest.name,
        replace,
    })
}
