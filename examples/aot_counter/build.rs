//! Resolve the example at build time. The executable only links the window host.
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=byard.toml");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=controllers");
    let manifest = byard_project::manifest::Manifest::discover(Some(Path::new("byard.toml")))?;
    let (program, _) = byard_project::deps::resolve_project(&manifest)?;
    let source = byard_compiler::aot::emit_window(&program, &manifest.theme)?;
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(out.join("window.rs"), source)?;
    Ok(())
}
