//! `byard build [file]`, the AOT vector-atlas bake (RFC-0009 §4).
//!
//! Resolves the whole module graph, statically closes the set of icons the app
//! instantiates (tree-shaking dormant assets, guarding non-literal handles),
//! generates + dedups + MaxRects-packs them into one immutable atlas, and emits
//! a coordinate table plus the packed texels under `.byard/generated/`.
//!
//! Native modes emit Rust or compile a standalone window executable.

use std::fmt::Write as _;
use std::path::Path;

use byard_compiler::vector::{BakedVectorAtlas, bake_atlas, collect_static_vector_refs};

use crate::deps::resolve_project;
use crate::manifest::Manifest;
use crate::style;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Atlas,
    Module,
    Window,
    Executable,
}

#[cfg(test)]
pub fn run(file: Option<&Path>, output: Output) -> Result<(), String> {
    run_native(file, output, None, None)
}

pub fn run_native(
    file: Option<&Path>,
    output: Output,
    destination: Option<&Path>,
    source_map: Option<&Path>,
) -> Result<(), String> {
    // Large views such as Iris outgrow the Windows executable's default
    // stack during lowering. Keep the extra reservation on the build worker.
    #[cfg(windows)]
    if output != Output::Atlas {
        return std::thread::scope(|scope| {
            let worker = std::thread::Builder::new()
                .name("byard-aot".into())
                .stack_size(16 << 20)
                .spawn_scoped(scope, || {
                    build_native(file, output, destination, source_map)
                })
                .map_err(|error| format!("cannot start the AOT compiler: {error}"))?;
            worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
    }
    build_native(file, output, destination, source_map)
}

fn build_native(
    file: Option<&Path>,
    output: Output,
    destination: Option<&Path>,
    source_map: Option<&Path>,
) -> Result<(), String> {
    if source_map.is_some() && output == Output::Atlas {
        return Err("--source-map requires --aot, --emit-rust or --emit-window".into());
    }
    let manifest = Manifest::discover(file).map_err(|e| e.to_string())?;
    manifest.require_app("build").map_err(|e| e.to_string())?;
    if let (Some(output), Some(map)) = (destination, source_map) {
        if resolved_path(output)? == resolved_path(map)? {
            return Err("--output and --source-map must name different files".into());
        }
    }
    for path in destination.into_iter().chain(source_map) {
        let resolved = resolved_path(path)?;
        if resolved == resolved_path(&manifest.entry)?
            || resolved == resolved_path(&manifest.project_root.join("byard.toml"))?
            || resolved == resolved_path(&manifest.project_root.join("byard.lock"))?
            || (path.exists() && resolved.extension().is_some_and(|ext| ext == "byd"))
        {
            return Err(format!(
                "refusing to overwrite project input {}",
                path.display()
            ));
        }
    }
    if output == Output::Atlas {
        style::fact(
            "Byard",
            &format!("{}, build (AOT vector atlas)", env!("CARGO_PKG_VERSION")),
        );
        style::fact("Entry", &manifest.entry.display().to_string());
    }
    let (program, _provider) = resolve_project(&manifest).map_err(|e| e.to_string())?;
    if output != Output::Atlas {
        let view = byard_compiler::aot::compile_project_with_includes(
            &program,
            &manifest.theme,
            &manifest.project_root,
            &manifest.vector_includes,
        )?;
        return write_native(&manifest, &view, output, destination, source_map);
    }

    let errors = program.errors.iter().filter(|e| !e.is_warning()).count();
    if errors > 0 {
        crate::commands::check::print_diagnostics(&program.errors, &program.source_map, false);
        return Err(format!("{errors} error(s), fix them before building"));
    }

    // `byard build` bakes assets and does not compile the app, so it cannot turn
    // the shell backend on for it: it says what the app's own build needs.
    if byard_compiler::surfaces::surface_shape(&program.views).has_panel {
        style::fact(
            "Panels",
            "this program has a `Panel`: build the app with the `wayland-shell` feature of \
             `byard` (byard = { version = \"0.1\", features = [\"wayland-shell\"] })",
        );
    }

    // Stage 1: close the icon set (tree-shake) with the RFC-0009 §4 guard.
    let (refs, errors) = collect_static_vector_refs(&program.views, &manifest.vector_includes);
    if !errors.is_empty() {
        crate::commands::check::print_diagnostics(&errors, &program.source_map, false);
        return Err(format!(
            "{} vector asset error(s), a partial atlas is never shipped",
            errors.len()
        ));
    }

    // Stages 2 and 3: generate + dedup + pack. Fields are read through the
    // shared on-disk cache (RFC-0009 §5), so an unchanged icon is not regenerated
    // on a rebuild.
    let cache_dir = manifest
        .project_root
        .join(".byard")
        .join("cache")
        .join("vectors");
    let baked = bake_atlas(refs, &manifest.project_root, Some(&cache_dir)).map_err(|errs| {
        crate::commands::check::print_diagnostics(&errs, &program.source_map, false);
        format!("{} vector bake error(s)", errs.len())
    })?;

    let out_dir = manifest.project_root.join(".byard").join("generated");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let bin = out_dir.join("vector_atlas.bin");
    let table = out_dir.join("vector_atlas.rs");
    std::fs::write(&bin, &baked.atlas).map_err(|e| format!("{}: {e}", bin.display()))?;
    std::fs::write(&table, emit_table(&baked)).map_err(|e| format!("{}: {e}", table.display()))?;

    println!(
        "  Baked {} icon(s) into {} layer(s) of {}², {}",
        baked.table.len(),
        baked.layers,
        baked.size,
        out_dir.display()
    );
    Ok(())
}

fn write_native(
    manifest: &Manifest,
    view: &byard_compiler::aot::CompiledView<'_>,
    output: Output,
    destination: Option<&Path>,
    source_map: Option<&Path>,
) -> Result<(), String> {
    use std::io::Write as _;
    let icon = byard_project::native::icon(manifest).map_err(|e| e.to_string())?;
    let app = byard_project::native::app(manifest, &icon);
    let source = if output == Output::Module {
        view.module()
    } else if output == Output::Executable {
        view.executable(&app)?
    } else {
        view.window(&app)
    };
    let map = source_map.map(|_| view.source_map());
    if output == Output::Executable {
        let name: String = manifest
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let name = if name.is_empty() { "app" } else { &name };
        let default = manifest
            .project_root
            .join(".byard")
            .join("bin")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        let destination = destination.unwrap_or(&default);
        if let Some(map) = source_map
            && resolved_path(destination)? == resolved_path(map)?
        {
            return Err("--output and --source-map must name different files".into());
        }
        compile_window(&source, destination, view.uses_code_editor())?;
        if let (Some(path), Some(map)) = (source_map, map) {
            write_file(path, map.as_bytes())?;
        }
        style::fact("Executable", &destination.display().to_string());
        return Ok(());
    }
    if let (Some(path), Some(map)) = (source_map, map) {
        write_file(path, map.as_bytes())?;
    }

    std::io::stdout()
        .lock()
        .write_all(source.as_bytes())
        .map_err(|e| e.to_string())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn resolved_path(path: &Path) -> Result<std::path::PathBuf, String> {
    if path.exists() {
        return path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()));
    }
    let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
    let parent = absolute.parent().ok_or("output path has no parent")?;
    let name = absolute.file_name().ok_or("output path has no file name")?;
    Ok(resolved_path(parent)?.join(name))
}

/// Build only the compiler's emitted entry point against the checked-out host.
/// The manifest is constructed here and never read from the Byld project.
pub(super) fn compile_window(
    source: &str,
    destination: &Path,
    code_editor: bool,
) -> Result<(), String> {
    use sha2::{Digest as _, Sha256};

    let cli_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = cli_dir
        .parent()
        .and_then(Path::parent)
        .ok_or("cannot locate the Byard workspace")?;
    let platform = workspace.join("crates/byard-platform");
    if !platform.join("Cargo.toml").is_file() {
        return Err(format!(
            "Byard checkout not found at {}; --aot requires the checkout used to build the CLI",
            workspace.display()
        ));
    }
    let platform = platform
        .to_str()
        .ok_or("Byard checkout path must be UTF-8")?;
    // TOML serialization quotes paths correctly on all supported platforms.
    let mut dependency = toml::map::Map::new();
    dependency.insert("path".into(), toml::Value::String(platform.into()));
    let mut features = vec![toml::Value::String("a11y".into())];
    if code_editor {
        features.push(toml::Value::String("code-editor".into()));
    }
    dependency.insert("features".into(), toml::Value::Array(features));
    let dependency = toml::to_string(&dependency).map_err(|e| e.to_string())?;
    // A package outside the workspace has no profile of it, so it names the same.
    let manifest = format!(
        "[package]\nname = \"byard-aot-app\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
         [profile.release]\nlto = \"fat\"\ncodegen-units = 1\n\n[dependencies.byard-platform]\n{dependency}"
    );
    let mut hash = Sha256::new();
    hash.update(manifest.as_bytes());
    hash.update(source.as_bytes());
    let id = format!("{:x}", hash.finalize());
    let package = TemporaryPackage::new()?;
    let bin_name = format!("byard-aot-{id}");
    let manifest = manifest.replace("byard-aot-app", &bin_name);
    let src = package.0.join("src");
    std::fs::create_dir_all(&src).map_err(|e| format!("{}: {e}", src.display()))?;
    write_file(&package.0.join("Cargo.toml"), manifest.as_bytes())?;
    write_file(&src.join("main.rs"), source.as_bytes())?;
    // Start with the checkout's dependency versions when available.
    let lock = package.0.join("Cargo.lock");
    if !lock.exists() && workspace.join("Cargo.lock").is_file() {
        std::fs::copy(workspace.join("Cargo.lock"), &lock)
            .map_err(|e| format!("{}: {e}", lock.display()))?;
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| workspace.join("target"), std::path::PathBuf::from);
    let target = if target.is_absolute() {
        target
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(target)
    };
    let status = std::process::Command::new("cargo")
        .current_dir(workspace)
        .arg("build")
        .arg("--release")
        .arg("--manifest-path")
        .arg(package.0.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .map_err(|e| format!("could not run Cargo: {e}"))?;
    if !status.success() {
        return Err(format!("native compilation failed ({status})"));
    }
    let executable = target
        .join("release")
        .join(format!("{bin_name}{}", std::env::consts::EXE_SUFFIX));
    if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::copy(&executable, destination)
        .map_err(|e| format!("{}: {e}", destination.display()))?;
    Ok(())
}

/// A private directory prevents project files from supplying Cargo manifests,
/// configuration or build scripts to the compilation step.
struct TemporaryPackage(std::path::PathBuf);

impl TemporaryPackage {
    fn new() -> Result<Self, String> {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        for attempt in 0..100 {
            let path = std::env::temp_dir().join(format!(
                "byard-window-{}-{timestamp}-{attempt}",
                std::process::id()
            ));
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
        Err("could not create a private build directory".into())
    }
}

impl Drop for TemporaryPackage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Emits the coordinate table as a standalone, `@generated` Rust source file:
/// a `[BakedGlyph; N]` the runtime (or the future transpiler) indexes with no
/// parsing or coordinate math. `f32` values use their shortest round-tripping
/// decimal form (`{:?}`), so the emitted UVs are byte-exact.
fn emit_table(baked: &BakedVectorAtlas) -> String {
    let mut s = String::new();
    s.push_str(
        "// @generated by `byard build`, RFC-0009 §4 AOT vector atlas. Do not edit.\n\
         //\n\
         // Pairs with `vector_atlas.bin`: RGBA8 texels, `size*size*layers*4` bytes,\n\
         // layer-major then row-major (top row first).\n\n\
         /// One baked MSDF glyph's coordinate-table entry.\n\
         pub struct BakedGlyph {\n\
         \x20   /// Source asset handle (the runtime lookup key).\n\
         \x20   pub handle: &'static str,\n\
         \x20   /// Normalized UV corners `(u0, v0, u1, v1)` within the atlas.\n\
         \x20   pub uv_rect: [f32; 4],\n\
         \x20   /// Array-texture layer.\n\
         \x20   pub layer: u32,\n\
         \x20   /// Baked distance range (RFC-0009 §2-E).\n\
         \x20   pub px_range: f32,\n\
         }\n\n",
    );
    let _ = writeln!(s, "pub const VECTOR_ATLAS_SIZE: u32 = {};", baked.size);
    let _ = writeln!(s, "pub const VECTOR_ATLAS_LAYERS: u32 = {};", baked.layers);
    let _ = writeln!(
        s,
        "pub static VECTOR_ATLAS: [BakedGlyph; {}] = [",
        baked.table.len()
    );
    for g in &baked.table {
        let _ = writeln!(
            s,
            "    BakedGlyph {{ handle: {:?}, uv_rect: [{:?}, {:?}, {:?}, {:?}], layer: {}, px_range: {:?} }},",
            g.handle, g.uv_rect[0], g.uv_rect[1], g.uv_rect[2], g.uv_rect[3], g.layer, g.px_range
        );
    }
    s.push_str("];\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path d="M4 4 L20 4 L20 20 L4 20 Z" fill="#000000"/></svg>"##;

    #[test]
    fn build_bakes_the_atlas_artifact_for_a_project() {
        let dir = std::env::temp_dir().join(format!("byard_build_it_{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"t\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(
            src.join("main.byd"),
            "View Main() { VectorIcon(\"src/icon.svg\") #[size: 24] }",
        )
        .unwrap();
        std::fs::write(src.join("icon.svg"), SQUARE).unwrap();

        run(Some(&dir), Output::Atlas).expect("build must succeed on a well-formed project");

        let table = std::fs::read_to_string(dir.join(".byard/generated/vector_atlas.rs")).unwrap();
        assert!(
            table.contains("VECTOR_ATLAS: [BakedGlyph; 1]"),
            "one icon must be baked:\n{table}"
        );
        assert!(
            table.contains("src/icon.svg"),
            "the handle must be in the table"
        );
        assert!(
            dir.join(".byard/generated/vector_atlas.bin").exists(),
            "the packed texels must be written"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_fails_on_a_dynamic_asset_without_an_include_list() {
        let dir = std::env::temp_dir().join(format!("byard_build_dyn_{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"t\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(
            src.join("main.byd"),
            "View Main() { var p = \"src/icon.svg\" VectorIcon(p) #[size: 24] }",
        )
        .unwrap();

        let err = run(Some(&dir), Output::Atlas).expect_err("a dynamic asset must fail the build");
        assert!(err.contains("vector asset error"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
