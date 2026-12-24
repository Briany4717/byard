//! A shipped example as `byard dev` reads it: its `byard.toml`, its packages
//! (the examples' `kit` among them) and its theme. Reading `main.byd` alone
//! would miss every view and token the example takes from a package.

use std::path::PathBuf;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_project::deps::resolve_project;
use byard_project::manifest::Manifest;

/// An interpreter with the example's theme and every view it can call, and
/// the tree of its view called `view`, before the first tick. `name` is the
/// example's folder under `crates/byard-cli/examples`.
pub fn start(name: &str, view: &str) -> (Interpreter, Vec<RenderNode>) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../byard-cli/examples")
        .join(name);
    let manifest = Manifest::discover(Some(&dir)).unwrap();
    let (program, _) = resolve_project(&manifest).unwrap();
    let mut interp = Interpreter::new();
    interp.set_theme(manifest.theme);
    interp.set_asset_root(&manifest.project_root);
    interp.load_views(&program.views);
    let root = program.views.iter().find(|v| v.name.as_str() == view);
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(root.unwrap(), &known);
    (interp, tree)
}
