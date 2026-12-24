//! What the tests of the examples share: an example as the runner starts it, and
//! the real `byard` binary run on one, or on a project written for the test.

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_project::deps::resolve_project;
use byard_project::manifest::Manifest;

/// The directory of the example called `name`, under `crates/byard-cli/examples`.
pub fn dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

/// Starts the example called `name` and returns the interpreter and the tree of
/// its view called `view`, before the first tick: the project read from its
/// `byard.toml`, its packages resolved (the examples' `kit` among them) and its
/// theme set. A test that only parsed `main.byd` would not know a view or a token
/// that comes from a package.
pub fn start(name: &str, view: &str) -> (Interpreter, Vec<RenderNode>) {
    let manifest = Manifest::discover(Some(&dir(name))).unwrap();
    let (program, _) = resolve_project(&manifest).unwrap();
    let mut interp = Interpreter::new();
    interp.set_theme(manifest.theme);
    interp.set_asset_root(&manifest.project_root);
    interp.load_views(&program.views);
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let root = program.views.iter().find(|v| v.name.as_str() == view);
    let tree = interp.lower_view(root.unwrap_or_else(|| panic!("no view {view}")), &known);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    (interp, tree)
}

/// Runs `byard` with `args`: whether it went well, and all that it said.
pub fn byard<S: AsRef<OsStr>>(args: &[S]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_byard-cli"))
        .args(args)
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), said)
}

/// A directory of a test's own, gone when the test ends.
pub struct Scratch(PathBuf);

impl Scratch {
    /// An empty one. No two are the same, however many tests run side by side.
    pub fn new() -> Self {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let n = MADE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("byard-example-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// One with a project in it, of `main` alone.
    pub fn project(main: &str) -> Self {
        let dir = Self::new();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"scratch\"\nentry = \"main.byd\"\nedition = \"2027\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("main.byd"), main).unwrap();
        dir
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The accessibility tree of `project` after the `flags` of `byard shot`. It needs
/// no GPU.
pub fn tree(project: &Path, flags: &[&str]) -> String {
    let dir = Scratch::new();
    let file = dir.join("tree.txt");
    let mut args = vec![OsStr::new("shot"), project.as_os_str()];
    args.extend([OsStr::new("--a11y"), file.as_os_str()]);
    args.extend(flags.iter().map(OsStr::new));
    let (ok, said) = byard(&args);
    assert!(ok, "{said}");
    std::fs::read_to_string(&file).unwrap()
}

/// The picture of `project` after the `flags` of `byard shot`, or `None`, said
/// aloud, on a machine with no GPU to draw it.
pub fn picture(project: &Path, flags: &[&str]) -> Option<image::RgbaImage> {
    let dir = Scratch::new();
    let file = dir.join("out.png");
    let mut args = vec![OsStr::new("shot"), project.as_os_str()];
    args.extend([OsStr::new("-o"), file.as_os_str()]);
    args.extend(flags.iter().map(OsStr::new));
    let (ok, said) = byard(&args);
    if said.contains("no GPU adapter") {
        eprintln!("no GPU adapter, skipping byard shot");
        return None;
    }
    assert!(ok, "{said}");
    Some(image::open(&file).unwrap().to_rgba8())
}

/// The line of `tree` that `what` starts, wherever it is indented.
pub fn line<'a>(tree: &'a str, what: &str) -> &'a str {
    tree.lines()
        .find(|l| l.trim_start().starts_with(what))
        .unwrap_or_else(|| panic!("no line starts with {what}:\n{tree}"))
}
