//! What a running program needs to follow its project while it is edited:
//! which paths to watch, and the program re-read from them.
//!
//! Shared by `byard dev` and by an app built on `byard::App` that asks for
//! hot reload, so the two reload the same thing the same way.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard_compiler::CompileError;
use byard_compiler::interp::reload::ParsedFile;
use byard_compiler::interp::theme::Theme;
use byard_compiler::resolve::ResolvedProgram;

use crate::check::check_program_at;
use crate::deps::{FsProvider, cache_dir, resolve_project};
use crate::desktop::DesktopConfig;
use crate::error::ProjectError;
use crate::extension::ReadAgain;
use crate::manifest::Manifest;
use crate::words::Words;

/// The directories to watch for a project: the project itself (its
/// sources, its manifest, the images beside them) and every `path`
/// dependency it resolved. Package cache checkouts are pinned and are not
/// watched. A lone `.byd` is not a project: only its directory.
#[must_use]
pub fn watch_paths(manifest: &Manifest, provider: &FsProvider) -> Vec<PathBuf> {
    let project_dir = if manifest.single_file {
        manifest
            .entry
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf()
    } else {
        manifest.project_root.clone()
    };
    let cache = cache_dir();
    let mut paths = vec![project_dir];
    for root in provider.resolved_roots().values() {
        if !root.starts_with(&cache) {
            paths.push(root.clone());
        }
    }
    paths
}

/// What finds the errors of a program that was read: [`errors`], as `byard
/// check` does. A pointer, so that an app that asks for no such thing does not
/// link the checker.
pub type Check = fn(&ResolvedProgram, &Manifest) -> Vec<CompileError>;

/// The project of a program that is running, for its files to be read again.
#[derive(Clone, Default)]
pub struct Reader {
    entry: Option<PathBuf>,
    /// The `[desktop]` table the program began with.
    desktop: Option<Arc<DesktopConfig>>,
    check: Option<Check>,
    /// A file read beside the project, and what reads it.
    beside: Option<(PathBuf, ReadAgain)>,
    /// The language it is read in.
    words: Option<Arc<Words>>,
}

impl Reader {
    /// What `entry` leads to (see [`Manifest::discover`]).
    #[must_use]
    pub fn new(entry: Option<&Path>) -> Self {
        Self {
            entry: entry.map(PathBuf::from),
            ..Self::default()
        }
    }

    /// The project of `manifest`, which the program began with. What a service
    /// may reach is settled then, so a change to `[desktop]` is said to need a
    /// new start, and is told once.
    #[must_use]
    pub fn since(mut self, manifest: &Manifest) -> Self {
        self.desktop = manifest.desktop.as_ref().map(Arc::clone);
        self
    }

    /// With all that `check` finds for errors, and not only what keeps the
    /// program from being read: for a program that has nothing to show an error
    /// with once it draws.
    #[must_use]
    pub const fn checked(mut self, check: Option<Check>) -> Self {
        self.check = check;
        self
    }

    /// In the language `words` says when it is read.
    #[must_use]
    pub fn in_words(mut self, words: Option<&Arc<Words>>) -> Self {
        self.words = words.map(Arc::clone);
        self
    }

    /// With `file` watched too, and read by `read_again` before the project is.
    #[must_use]
    pub fn beside(mut self, file: Option<&Path>, read_again: &ReadAgain) -> Self {
        self.beside = file.map(|file| (file.into(), Arc::clone(read_again)));
        self
    }

    /// The whole program read again: the manifest discovered afresh (so a
    /// `byard.toml` edit applies, its theme included), the module resolver run
    /// again, and a project-level failure folded into the program's errors.
    pub fn read(&mut self) -> ParsedFile {
        if let Some((_, read_again)) = &self.beside {
            read_again();
        }
        match self.program() {
            Ok(file) => file,
            Err(message) => ParsedFile {
                views: Vec::new(),
                source_map: byard_compiler::resolve::SourceMap::default(),
                errors: vec![CompileError::Project {
                    span: byard_compiler::Span::new(0, 0),
                    message: message.to_string(),
                }],
                theme: None,
                watch_files: Vec::new(),
            },
        }
    }

    fn program(&mut self) -> Result<ParsedFile, ProjectError> {
        let mut manifest = Manifest::discover(self.entry.as_deref())?;
        manifest.words = self.words.as_ref().and_then(|words| words.catalog());
        if manifest.desktop != self.desktop {
            eprintln!(
                "byard: `[desktop]` changed in byard.toml: start the program again for its \
                 services to follow"
            );
            self.desktop = manifest.desktop.as_ref().map(Arc::clone);
        }
        let (mut program, _) = resolve_project(&manifest)?;
        if let Some(check) = self.check {
            program.errors = check(&program, &manifest);
        }
        let mut watch_files = manifest.watch_files;
        watch_files.extend(self.beside.as_ref().map(|(file, _)| file.into()));
        Ok(ParsedFile {
            views: program.views,
            errors: program.errors,
            source_map: program.source_map,
            theme: Some(manifest.theme),
            watch_files,
        })
    }
}

/// The errors `byard check` finds in `program`, without its warnings.
#[must_use]
pub fn errors(program: &ResolvedProgram, manifest: &Manifest) -> Vec<CompileError> {
    let theme = Theme::clone(&manifest.theme);
    let mut found = check_program_at(program, theme, &manifest.project_root);
    found.retain(|error| !error.is_warning());
    found
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn a_checked_program_has_the_errors_that_are_only_found_by_drawing_it() {
        let dir = std::env::temp_dir().join(format!("byard-live-checked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let toml = "[project]\nname = \"p\"\nentry = \"main.byd\"\n";
        std::fs::write(dir.join("byard.toml"), toml).unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Txt(\"a\") }").unwrap();
        let read = |check| Reader::new(Some(&dir)).checked(check).read().errors;
        assert_eq!(read(None).len(), 0);
        let errors = read(Some(super::errors));
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind(), "UnknownView");

        // What is only advice does not keep an edit away.
        let advice = "View Main() { inject Feed as feed  Text(\"a\") }";
        std::fs::write(dir.join("main.byd"), advice).unwrap();
        assert_eq!(read(Some(super::errors)).len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_beside_the_project_is_read_with_it_and_stays_watched() {
        let dir = std::env::temp_dir().join(format!("byard-live-beside-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let toml = "[project]\nname = \"p\"\nentry = \"main.byd\"\n";
        std::fs::write(dir.join("byard.toml"), toml).unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Text(\"a\") }").unwrap();
        let day = Path::new("/elsewhere/day.json");
        let times = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&times);
        let read_again: ReadAgain = Arc::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        });
        let mut reader = Reader::new(Some(&dir)).beside(Some(day), &read_again);
        assert!(reader.read().watch_files.iter().any(|file| file == day));
        // A project that cannot be read names no files, so all of them are
        // followed as they were.
        std::fs::write(dir.join("byard.toml"), "[project").unwrap();
        assert_eq!(reader.read().watch_files.len(), 0);
        assert_eq!(times.load(Ordering::Relaxed), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
