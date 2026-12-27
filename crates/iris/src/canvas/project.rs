//! The program the canvas draws from: a project's files as the resolver is
//! given them, with the text of any file Iris holds in place of what is on
//! disk.
//!
//! `byard check` and `byard dev` read every file from disk. The canvas
//! resolves the same files, in the same order, but takes some texts from
//! Iris instead: the focused file with made-up previews added for the
//! views that have none, and later (G16) the editor's unsaved buffers.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard_compiler::interp::theme::Theme;
use byard_compiler::parser::ast::ViewDecl;
use byard_compiler::resolve::{Resolution, ResolvedProgram, SourceFile, SourceMap};
use byard_project::manifest::Manifest;

use crate::words::{self, Arg, Language};

/// A project, read once, whose program is resolved again for each change.
pub struct ProjectFiles {
    manifest: Manifest,
    /// The root files as the resolver names them, entry first, each with
    /// its path and its id in the project's tree (`src/parts.byd`).
    files: Vec<ProjectFile>,
}

impl std::fmt::Debug for ProjectFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectFiles")
            .field("root", &self.manifest.project_root)
            .field("files", &self.files)
            .finish()
    }
}

/// One `.byd` file of the project.
#[derive(Debug)]
struct ProjectFile {
    /// The resolver's name for it, from the entry's folder (`parts.byd`).
    name: String,
    /// Its path on disk.
    path: PathBuf,
    /// Its id from the project root (`src/parts.byd`).
    id: String,
}

/// Texts that stand in for files on disk, by the file's id.
pub type Overlay = HashMap<String, Arc<String>>;

/// A program resolved from a project, and the theme its previews draw with.
pub struct Resolved {
    /// The program, with its previews and any errors. Its views are in
    /// [`views`](Self::views).
    pub program: ResolvedProgram,
    /// The program's views, shared by every preview that runs them.
    pub views: Arc<Vec<ViewDecl>>,
    /// The project's theme.
    pub theme: Theme,
    /// Where the project's pictures are read from.
    pub assets: PathBuf,
    /// The folder of the entry, from the root (`src`), which a project
    /// file's resolver name is under.
    pub source_dir: String,
}

impl std::fmt::Debug for Resolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolved")
            .field("views", &self.views.len())
            .field("previews", &self.program.previews.len())
            .field("errors", &self.program.errors.len())
            .finish_non_exhaustive()
    }
}

impl ProjectFile {
    fn text<'a>(
        &self,
        lang: Language,
        overlay: &'a Overlay,
    ) -> Result<Option<Cow<'a, str>>, String> {
        if let Some(text) = overlay.get(&self.id) {
            return Ok(Some(Cow::Borrowed(text.as_str())));
        }
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(Cow::Owned(text))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => {
                let err = e.to_string();
                Err(words::say(
                    lang,
                    "cannot read {path}: {error}",
                    &[
                        ("path", Arg::from(self.id.as_str())),
                        ("error", Arg::from(err.as_str())),
                    ],
                ))
            }
        }
    }
}

impl ProjectFiles {
    /// The project whose root is `root`.
    ///
    /// # Errors
    ///
    /// The manifest's message, when `root` has no `byard.toml` that reads,
    /// or the project's files cannot be listed.
    pub fn open(root: &Path) -> Result<Self, String> {
        byard_desktop::link();
        let manifest = Manifest::discover(Some(root)).map_err(|e| e.to_string())?;
        let listed =
            byard_project::deps::project_source_paths(&manifest).map_err(|e| e.to_string())?;
        let files = listed
            .into_iter()
            .map(|(name, path)| {
                let id = tree_id(&manifest.project_root, &path);
                ProjectFile { name, path, id }
            })
            .collect();
        // A tool that cannot link the app's Rust still knows the elements it
        // declares, so a program that uses them means what it says.
        Ok(Self { manifest, files })
    }

    /// The project's folder.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.manifest.project_root
    }

    /// Whether `id` names one of the project's `.byd` files.
    #[must_use]
    pub fn has(&self, id: &str) -> bool {
        self.files.iter().any(|f| f.id == id)
    }

    /// The id of the file the resolver names `name`, if it is the
    /// project's.
    #[must_use]
    pub fn id_of(&self, name: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.id.as_str())
    }

    /// The text of file `id`: the overlay's, or what is on disk. `None` for
    /// one that is not of the project, or not any more: it may have gone since
    /// the files were listed.
    ///
    /// # Errors
    ///
    /// Why the file cannot be read.
    pub fn text<'a>(&self, id: &str, overlay: &'a Overlay) -> Result<Option<Cow<'a, str>>, String> {
        self.text_in(Language::En, id, overlay)
    }

    /// [`text`](Self::text) with errors written in `lang`.
    ///
    /// # Errors
    ///
    /// Why the file cannot be read.
    pub fn text_in<'a>(
        &self,
        lang: Language,
        id: &str,
        overlay: &'a Overlay,
    ) -> Result<Option<Cow<'a, str>>, String> {
        let Some(file) = self.files.iter().find(|f| f.id == id) else {
            return Ok(None);
        };
        file.text(lang, overlay)
    }

    /// The program, with `overlay`'s texts in place of their files. A file
    /// that has gone since they were listed is not in it.
    ///
    /// # Errors
    ///
    /// Why a file cannot be read.
    pub fn resolve(&self, overlay: &Overlay) -> Result<Resolved, String> {
        self.resolve_in(Language::En, overlay)
    }

    /// [`resolve`](Self::resolve) with errors written in `lang`.
    ///
    /// # Errors
    ///
    /// Why a file cannot be read.
    pub fn resolve_in(&self, lang: Language, overlay: &Overlay) -> Result<Resolved, String> {
        let mut sources = Vec::with_capacity(self.files.len());
        for file in &self.files {
            let Some(text) = file.text(lang, overlay)? else {
                continue;
            };
            sources.push(SourceFile {
                name: file.name.clone(),
                // The resolver keeps its own copy of each file's text.
                source: text.into_owned(),
            });
        }
        let lock = byard_project::deps::Lockfile::read(&self.manifest.project_root)
            .map_err(|e| e.to_string())?;
        let mut provider = byard_project::deps::FsProvider::new(&self.manifest, lock);
        let edition = self.manifest.edition;
        let resolution = if self.manifest.library {
            Resolution::library(&self.manifest.name, edition)
        } else {
            Resolution::program(edition)
        };
        // The canvas runs the program; it shows no lints, so it does not
        // look for them on every save.
        let mut program = resolution.without_lints().resolve(sources, &mut provider);
        let views = Arc::new(std::mem::take(&mut program.views));
        Ok(Resolved {
            program,
            views,
            theme: self.manifest.theme.clone(),
            assets: self.manifest.project_root.clone(),
            source_dir: self.manifest.source_dir(),
        })
    }
}

impl Resolved {
    /// The project file id and the byte range in it of the program-wide
    /// `span`, when it is in a project file.
    #[must_use]
    pub fn locate(
        &self,
        files: &ProjectFiles,
        span: byard_compiler::diagnostics::Span,
    ) -> Option<(String, u32, u32)> {
        locate(&self.program.source_map, files, span)
    }

    /// The text of the project file a frame record names `path`
    /// (`src/parts.byd`), as this program was resolved from it: what the
    /// record's spans in that file are offsets into.
    #[must_use]
    pub fn text_of(&self, path: &str) -> Option<&str> {
        self.entry_of(path).map(|e| e.source.as_str())
    }

    /// Where the project file `path` (`src/parts.byd`) starts in the
    /// program: what its offsets are added to in a span of the program.
    #[must_use]
    pub fn base_of(&self, path: &str) -> Option<u32> {
        self.entry_of(path).map(|e| e.base)
    }

    /// The project file a span of the program is in, as a record names it
    /// (`src/parts.byd`), and the span in that file.
    #[must_use]
    pub fn path_of(
        &self,
        span: byard_compiler::diagnostics::Span,
    ) -> Option<(String, byard_compiler::diagnostics::Span)> {
        let (entry, local) = self.program.source_map.locate(span)?;
        if !entry.is_project() {
            return None;
        }
        let path = if self.source_dir.is_empty() {
            entry.file.clone()
        } else {
            format!("{}/{}", self.source_dir, entry.file)
        };
        Some((path, local))
    }

    /// The source map's entry of the project file `path`.
    fn entry_of(&self, path: &str) -> Option<&byard_compiler::resolve::MapEntry> {
        let name = if self.source_dir.is_empty() {
            path
        } else {
            path.strip_prefix(self.source_dir.as_str())?
                .strip_prefix('/')?
        };
        self.program
            .source_map
            .entries()
            .iter()
            .find(|e| e.is_project() && e.file == name)
    }
}

/// [`Resolved::locate`] on a source map.
#[must_use]
pub fn locate(
    map: &SourceMap,
    files: &ProjectFiles,
    span: byard_compiler::diagnostics::Span,
) -> Option<(String, u32, u32)> {
    let (entry, local) = map.locate(span)?;
    if !entry.is_project() {
        return None;
    }
    let id = files.id_of(&entry.file)?;
    Some((id.to_string(), local.start, local.end))
}

/// The id of `path` from `root`: its parts joined with `/`.
fn tree_id(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/inventory")
            .canonicalize()
            .unwrap()
    }

    #[test]
    fn the_files_are_named_from_the_root_and_an_overlay_stands_in_for_one() {
        let files = ProjectFiles::open(&inventory()).unwrap();
        assert!(files.has("src/parts.byd"));
        assert_eq!(files.id_of("parts.byd"), Some("src/parts.byd"));
        let resolved = files.resolve(&Overlay::new()).unwrap();
        assert!(
            resolved
                .program
                .errors
                .iter()
                .all(byard_compiler::CompileError::is_warning)
        );
        let before = resolved.program.previews.len();

        let mut overlay = Overlay::new();
        let parts = files.text("src/parts.byd", &overlay).unwrap().unwrap();
        let parts = parts.into_owned();
        overlay.insert(
            "src/parts.byd".to_string(),
            Arc::new(format!(
                "{parts}\npreview \"more\" {{ Pill(text: \"More\", tone: 0) }}\n"
            )),
        );
        let resolved = files.resolve(&overlay).unwrap();
        assert_eq!(resolved.program.previews.len(), before + 1);
        let more = resolved
            .program
            .previews
            .iter()
            .find(|p| p.address == "Pill/more")
            .unwrap();
        let (id, start, _) = resolved.locate(&files, more.span).unwrap();
        assert_eq!(id, "src/parts.byd");
        assert!(start as usize >= parts.len());
        assert_eq!(resolved.source_dir, "src");
    }

    #[test]
    fn a_file_that_went_away_since_they_were_listed_is_not_missed() {
        let name = format!("iris-files-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let manifest = "[project]\nname = \"gone\"\nentry = \"src/main.byd\"\n";
        std::fs::write(root.join("byard.toml"), manifest).unwrap();
        let main = "View Main() { Text(\"main\") }\n";
        std::fs::write(root.join("src/main.byd"), main).unwrap();
        let other = root.join("src/other.byd");
        std::fs::write(&other, "View Other() { Text(\"other\") }\n").unwrap();
        let files = ProjectFiles::open(&root).unwrap();
        assert!(files.has("src/other.byd"));

        std::fs::remove_file(other).unwrap();
        assert_eq!(files.text("src/other.byd", &Overlay::new()), Ok(None));
        let resolved = files.resolve(&Overlay::new()).unwrap();
        assert_eq!(resolved.program.errors.len(), 0);
        assert_eq!(resolved.views.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
