//! Set `IRIS_AOT_CLI` to the absolute path of a matching byard-cli binary
//! to compile the shipping view with its own Rust controllers.
use std::path::PathBuf;
use std::process::Command;

fn main() -> std::io::Result<()> {
    println!("cargo::rustc-check-cfg=cfg(iris_aot)");
    println!("cargo::rerun-if-env-changed=IRIS_AOT_CLI");
    let Some(cli) = std::env::var_os("IRIS_AOT_CLI") else {
        return Ok(());
    };
    let cli = PathBuf::from(cli).canonicalize()?;
    println!("cargo::rerun-if-changed={}", cli.display());
    for path in ["byard.toml", "src", "controllers", "assets"] {
        println!("cargo::rerun-if-changed={path}");
    }
    let dir = std::env::var_os("OUT_DIR")
        .ok_or_else(|| std::io::Error::other("Cargo did not supply OUT_DIR"))?;
    let file = std::fs::File::create(PathBuf::from(dir).join("iris_window.rs"))?;
    let status = Command::new(cli)
        .args(["build", "--emit-window", "."])
        .stdout(file)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "Iris AOT emission failed with {status}"
        )));
    }
    println!("cargo::rustc-cfg=iris_aot");
    Ok(())
}
