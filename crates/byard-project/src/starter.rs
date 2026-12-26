//! The programs a new project begins with (RFC-0006 §4), which `byard new` and
//! Iris write.

use crate::ProjectError;
use byard_compiler::edition::Edition;
use std::path::{Path, PathBuf};

/// A program to begin with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Starter {
    /// A view of one's own in the window, with two previews.
    #[default]
    Screen,
    /// A list that is kept between one run and the next.
    List,
    /// The window and a word in it.
    Blank,
}

impl Starter {
    /// Every one, the first the one to have when none is asked for.
    pub const ALL: [Self; 3] = [Self::Screen, Self::List, Self::Blank];

    /// What it is called by whoever asks for it.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Screen => "screen",
            Self::List => "list",
            Self::Blank => "blank",
        }
    }

    /// The one called `key`.
    #[must_use]
    pub fn named(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|starter| starter.key() == key)
    }

    const fn source(self) -> &'static str {
        match self {
            Self::Screen => include_str!("starters/screen.byd"),
            Self::List => include_str!("starters/list.byd"),
            Self::Blank => include_str!("starters/blank.byd"),
        }
    }
}

/// The name of the folder of a project called `title`: its letters and digits in
/// lower case, with a `-` where there was anything else between them. `None` when
/// there are none.
#[must_use]
pub fn folder_name(title: &str) -> Option<String> {
    let mut name = String::with_capacity(title.len());
    for word in title.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.is_empty() {
            continue;
        }
        if !name.is_empty() {
            name.push('-');
        }
        name.extend(word.chars().flat_map(char::to_lowercase));
    }
    (!name.is_empty()).then_some(name)
}

/// Makes the folder `dir` with a project called `title` in it that begins as
/// `starter`, and gives the files written. What was written is taken away again
/// when one of them cannot be.
///
/// # Errors
/// There is something at `dir` already, or it cannot be written.
pub fn create(dir: &Path, title: &str, starter: Starter) -> Result<Vec<PathBuf>, ProjectError> {
    let failed = |path: &Path, source| ProjectError::Io {
        path: path.to_path_buf(),
        source,
    };
    std::fs::create_dir(dir).map_err(|e| failed(dir, e))?;
    let files = [
        ("byard.toml", manifest(dir, title)),
        ("main.byd", starter.source().to_owned()),
        (".gitignore", "/target\n".to_owned()),
    ];
    let mut written = Vec::with_capacity(files.len());
    for (name, text) in files {
        let path = dir.join(name);
        if let Err(e) = std::fs::write(&path, text) {
            for path in &written {
                let _ = std::fs::remove_file(path);
            }
            let _ = std::fs::remove_dir(dir);
            return Err(failed(&path, e));
        }
        written.push(path);
    }
    Ok(written)
}

/// A new project is written in the newest edition: it has no program yet whose
/// meaning an older one would keep, and a manifest that named none would hold it
/// to the baseline for good.
fn manifest(dir: &Path, title: &str) -> String {
    let folder = dir.file_name().unwrap_or_default().to_string_lossy();
    let text = |text: &str| toml::Value::from(text).to_string();
    let mut manifest = format!(
        "[project]\nname    = {}\nentry   = \"main.byd\"\nedition = \"{}\"\n",
        text(&folder),
        Edition::LATEST
    );
    if *folder != *title {
        manifest.push_str("\n[bundle]\nname = ");
        manifest.push_str(&text(title));
        manifest.push('\n');
    }
    manifest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;

    fn scratch(what: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("byard-starter-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn each_begins_in_the_newest_edition_with_nothing_to_be_told() {
        let within = scratch("clean");
        for starter in Starter::ALL {
            assert_eq!(Starter::named(starter.key()), Some(starter));
            let dir = within.join(starter.key());
            create(&dir, "Tea \"list\"", starter).unwrap();
            let manifest = Manifest::discover(Some(&dir)).unwrap();
            assert_eq!(manifest.edition, Edition::LATEST);
            assert_eq!(manifest.bundle.name.as_deref(), Some("Tea \"list\""));
            let (program, _) = crate::deps::resolve_project(&manifest).unwrap();
            let theme = byard_compiler::interp::theme::Theme::byard_base();
            let found = crate::check::check_program(&program, theme);
            assert!(found.is_empty(), "{starter:?}: {found:?}");
            let kept = byard_compiler::fmt::format(starter.source()).unwrap();
            assert_eq!(kept, starter.source(), "{starter:?} is not formatted");
        }
        let _ = std::fs::remove_dir_all(&within);
    }

    #[test]
    fn a_folder_that_is_there_is_left_as_it_is() {
        let within = scratch("there");
        let dir = within.join("tea");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("main.byd"), "mine").unwrap();
        assert!(create(&dir, "tea", Starter::Blank).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join("main.byd")).unwrap(),
            "mine"
        );
        let _ = std::fs::remove_dir_all(&within);
    }

    #[test]
    fn a_folder_is_named_for_the_words_of_the_title() {
        assert_eq!(
            folder_name("  My first App! ").as_deref(),
            Some("my-first-app")
        );
        assert_eq!(folder_name("Árbol/../2").as_deref(), Some("árbol-2"));
        assert_eq!(folder_name("to_do").as_deref(), Some("to_do"));
        assert_eq!(folder_name(" ../ "), None);
    }
}
