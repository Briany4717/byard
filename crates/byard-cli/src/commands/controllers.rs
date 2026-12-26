//! `byard controllers [--check] [--bin <name>] [path]`, write or check
//! `controllers/<Name>.json` descriptor files for the project's controllers
//! (RFC-0080 §2 and §3).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use byard_core::bridge::process::{DEFAULT_HANDSHAKE_TIMEOUT, DescriptorParser, describe_process};

use crate::manifest::Manifest;
use crate::style;

/// Collects descriptors from the project's Rust binary (when a `Cargo.toml` is
/// present, run with `BYARD_DESCRIBE`) and any process controllers declared in
/// `byard.toml` `[controllers]`, then writes (or with `check`, verifies) each
/// generated `controllers/<Name>.json` file under the project root.
pub fn run(path: Option<&Path>, bin: Option<&str>, check: bool) -> Result<(), String> {
    let started = Instant::now();
    let manifest = Manifest::discover(path).map_err(|e| e.to_string())?;
    let project_root = manifest.project_root;
    let has_cargo = project_root.join("Cargo.toml").is_file();

    if !has_cargo && manifest.controllers.is_empty() {
        return Err(format!(
            "`byard controllers` runs the project's Rust binary, but no `Cargo.toml` was found in {}",
            project_root.display()
        ));
    }

    let temp = TempDir::new()?;
    collect_descriptors(&project_root, bin, &manifest.controllers, temp.path())?;

    let generated = read_generated(temp.path())?;
    let target_dir = project_root.join(byard_project::controllers::DIR);
    let plural = |n: usize| if n == 1 { "" } else { "s" };

    if check {
        let mut stale = 0usize;
        for (file_name, expected) in &generated {
            let dest = target_dir.join(file_name);
            match std::fs::read(&dest) {
                Ok(existing) if existing == *expected => {}
                Ok(_) => {
                    println!(
                        "{}/{} (out of date)",
                        byard_project::controllers::DIR,
                        file_name.to_string_lossy()
                    );
                    stale += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    println!(
                        "{}/{} (missing)",
                        byard_project::controllers::DIR,
                        file_name.to_string_lossy()
                    );
                    stale += 1;
                }
                Err(e) => return Err(format!("{}: {e}", dest.display())),
            }
        }
        if stale > 0 {
            crate::statusline::log_stderr("run `byard controllers` to update");
            return Err(String::new());
        }
        let n = generated.len();
        let summary = if n == 0 {
            "no described controllers found".into()
        } else {
            format!("{n} controller descriptor{} up to date", plural(n))
        };
        style::ok(&summary, Some(started.elapsed()));
        return Ok(());
    }

    if !generated.is_empty() {
        std::fs::create_dir_all(&target_dir)
            .map_err(|e| format!("{}: {e}", target_dir.display()))?;
    }
    let (mut written, mut unchanged) = (0usize, 0usize);
    for (file_name, bytes) in &generated {
        let dest = target_dir.join(file_name);
        let matches = match std::fs::read(&dest) {
            Ok(existing) => existing == *bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(format!("{}: {e}", dest.display())),
        };
        if matches {
            unchanged += 1;
        } else {
            std::fs::write(&dest, bytes).map_err(|e| format!("{}: {e}", dest.display()))?;
            written += 1;
        }
    }

    let summary = if generated.is_empty() {
        "no described controllers found".into()
    } else if written == 0 {
        format!(
            "{unchanged} controller descriptor{} unchanged",
            plural(unchanged)
        )
    } else if unchanged == 0 {
        format!("wrote {written} controller descriptor{}", plural(written))
    } else {
        format!(
            "wrote {written} controller descriptor{}, {unchanged} unchanged",
            plural(written)
        )
    };
    style::ok(&summary, Some(started.elapsed()));
    Ok(())
}

/// Runs the project's Rust binary (when `Cargo.toml` exists) and describes any
/// process controllers declared in `byard.toml` `[controllers]`, writing each
/// `<Name>.json` into `out_dir`.
fn collect_descriptors(
    project_root: &Path,
    bin: Option<&str>,
    controllers: &[byard_project::manifest::ProcessControllerConfig],
    out_dir: &Path,
) -> Result<(), String> {
    if project_root.join("Cargo.toml").is_file() {
        let mut cmd = std::process::Command::new("cargo");
        cmd.arg("run").arg("--quiet");
        if let Some(bin) = bin {
            cmd.arg("--bin").arg(bin);
        }
        let status = cmd
            .current_dir(project_root)
            .env("BYARD_DESCRIBE", out_dir)
            .status()
            .map_err(|e| format!("could not run cargo: {e}"))?;
        if !status.success() {
            return Err("failed to run the project to collect controller descriptors".into());
        }
    }

    if !controllers.is_empty() {
        let parse_descriptor: DescriptorParser = Arc::new(byard_project::controllers::parse_json);
        for cfg in controllers {
            if out_dir.join(format!("{}.json", cfg.name)).exists() {
                return Err(format!(
                    "controller `{}` is declared both in `byard.toml` `[controllers]` and provided by Rust",
                    cfg.name
                ));
            }
            let interface = describe_process(
                &cfg.name,
                &cfg.run,
                project_root,
                DEFAULT_HANDSHAKE_TIMEOUT,
                Arc::clone(&parse_descriptor),
            )
            .map_err(|e| format!("controller `{}`: {e}", cfg.name))?;
            byard_project::controllers::write(out_dir, &interface).map_err(|e| format!("{e}"))?;
        }
    }
    Ok(())
}

/// Reads every `.json` file directly under `dir`, sorted by file name.
fn read_generated(dir: &Path) -> Result<Vec<(OsString, Vec<u8>)>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json") && path.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            files.push((entry.file_name(), bytes));
        }
    }
    files.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(files)
}

/// A unique temporary directory removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, String> {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let pid = std::process::id();
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        for _ in 0..100 {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("byard-controllers-{pid}-{timestamp}-{seq}"));
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt as _;
                std::fs::DirBuilder::new().mode(0o700).create(&path)
            };
            #[cfg(not(unix))]
            let created = std::fs::create_dir(&path);
            match created {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        Err("could not create a temporary directory for controller descriptors".into())
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
