//! An example as the runner starts it: the project read from its
//! `byard.toml`, its packages resolved (the examples' `kit` among them), its
//! theme set, and its root view lowered. A test that only parsed `main.byd`
//! would not know a view or a token that comes from a package.

use std::path::PathBuf;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::ast::root_view;
use byard_project::deps::resolve_project;
use byard_project::manifest::Manifest;

/// The directory of the example called `name`, under `crates/byard-cli/examples`.
pub fn dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

/// Starts the example called `name` and returns the interpreter and the tree
/// of its root view, before the first tick.
pub fn start(name: &str) -> (Interpreter, Vec<RenderNode>) {
    let manifest = Manifest::discover(Some(&dir(name))).expect("the example's byard.toml");
    let (program, _) = resolve_project(&manifest).expect("the example resolves");
    let mut interp = Interpreter::new();
    interp.set_theme(manifest.theme.clone());
    interp.set_asset_root(&manifest.project_root);
    interp.load_views(&program.views);
    let root = root_view(&program.views).expect("a root view").clone();
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&root, &known);
    (interp, tree)
}
