//! A project as a native program: its view compiled, with what `byard.toml` says of
//! the app round it.
use crate::error::ProjectError;
use crate::manifest::Manifest;
use byard_compiler::aot::{self, App};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// The picture of the project's window: the one it names, or Byard's.
///
/// # Errors
/// The file it names cannot be read, or is no picture.
pub fn icon(manifest: &Manifest) -> Result<Cow<'static, [u8]>, ProjectError> {
    let Some(path) = &manifest.icon else {
        return Ok(Cow::Borrowed(crate::icon::WINDOW));
    };
    let picture = std::fs::read(path).map_err(|e| ProjectError::io(path, e))?;
    // Its header says whether it is one: its pixels are the window's to make.
    image::ImageReader::new(std::io::Cursor::new(&picture))
        .with_guessed_format()
        .map_err(image::ImageError::IoError)
        .and_then(image::ImageReader::into_dimensions)
        .map_err(|e| ProjectError::Manifest {
            path: manifest.project_root.join("byard.toml"),
            line: None,
            message: format!(
                "byard.toml: [project] `icon` {} could not be read as an image: {e}",
                path.display()
            ),
        })?;
    Ok(Cow::Owned(picture))
}

/// What the manifest says of the app, with its `icon`.
#[must_use]
pub fn app<'a>(manifest: &'a Manifest, icon: &'a [u8]) -> App<'a> {
    let bundle = &manifest.bundle;
    App {
        title: bundle.name.as_deref().unwrap_or(&manifest.name),
        id: bundle.id.as_deref().unwrap_or_default(),
        icon,
        base_url: manifest.http.base_url.as_deref(),
        hosts: &manifest.http.hosts,
        open_schemes: &manifest.system.open_schemes,
    }
}

/// Compiles the project beside a Cargo build script into `$OUT_DIR/window.rs`, and has
/// Cargo run the script again when the project changes. It is all such a script does:
///
/// ```no_run
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     byard_project::native::build_script()
/// }
/// ```
///
/// The program includes that file, which has the view, as `View`, `APP` and
/// `services()`, and gives them its controllers. The rest of what was compiled is in
/// the module `native`.
///
/// # Errors
/// The project cannot be read, or has something native views do not have.
pub fn build_script() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = Manifest::discover(Some(Path::new("byard.toml")))?;
    let (program, packages) = crate::deps::resolve_project(&manifest)?;
    let roots = packages.resolved_roots().values().map(PathBuf::as_path);
    for root in std::iter::once(&*manifest.project_root).chain(roots) {
        for part in ["byard.toml", "src", crate::controllers::DIR] {
            let part = root.join(part);
            if part.exists() {
                println!("cargo:rerun-if-changed={}", part.display());
            }
        }
    }
    let icon = icon(&manifest)?;
    let view = aot::compile_project_with_includes(
        &program,
        &manifest.theme,
        &manifest.project_root,
        &manifest.vector_includes,
    )?;
    for path in view.vector_paths() {
        println!(
            "cargo:rerun-if-changed={}",
            manifest.project_root.join(path).display()
        );
    }
    // Its lints are not those of the package it is in.
    let module = format!(
        "#[allow(clippy::all, clippy::pedantic, dead_code)]\nmod native {{\n{}}}\nuse native::{{APP, View, services}};\n",
        view.window(&app(&manifest, &icon))
    );
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(out.join("window.rs"), module)?;
    Ok(())
}
