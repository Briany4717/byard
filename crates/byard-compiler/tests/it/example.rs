//! A shipped example as `byard dev` reads it: its `byard.toml`, its packages
//! (the examples' `kit` among them) and its theme. Reading `main.byd` alone
//! would miss every view and token the example takes from a package.

use std::path::PathBuf;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::ast::root_view;
use byard_compiler::resolve::ResolvedProgram;
use byard_project::deps::resolve_project;
use byard_project::manifest::Manifest;

/// The project at `path`, relative to the repository's root.
pub fn load(path: &str) -> (Manifest, ResolvedProgram) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    let manifest = Manifest::discover(Some(&dir)).expect("the example's byard.toml");
    let (program, _) = resolve_project(&manifest).expect("the example resolves");
    (manifest, program)
}

/// An interpreter with the example's theme and every view it can call, and
/// the tree of its root view, before the first tick.
pub fn start(path: &str) -> (Interpreter, Vec<RenderNode>) {
    let (manifest, program) = load(path);
    let mut interp = Interpreter::new();
    prepare(&mut interp, &manifest, &program);
    let root = root_view(&program.views).expect("a root view").clone();
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&root, &known);
    (interp, tree)
}

/// Gives `interp` what the runner gives it before the first frame.
pub fn prepare(interp: &mut Interpreter, manifest: &Manifest, program: &ResolvedProgram) {
    interp.set_theme(manifest.theme.clone());
    interp.set_asset_root(&manifest.project_root);
    interp.load_views(&program.views);
}
