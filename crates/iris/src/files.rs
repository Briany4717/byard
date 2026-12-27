//! What a person does to the files of a project from its tree: a new one, a
//! new folder, another name, and the system's trash.

use std::fmt::Write;
use std::io;
use std::path::Path;

use crate::controller::{Failure, inside};
use crate::tree::{self, Listed};
use crate::words::{self, Arg, Language};

mod trash;

/// What the tree calls `name` in the folder `within`: a name with `/` goes
/// through folders of its own.
fn id_of(lang: Language, within: &str, name: &str) -> Result<String, Failure> {
    let parts: Vec<&str> = name.split('/').map(str::trim).collect();
    if parts.iter().any(|part| part.is_empty()) {
        return Err(Failure::io(words::tr(lang, "Give it a name.")));
    }
    let name = parts.join("/");
    Ok(if within.is_empty() {
        name
    } else {
        format!("{within}/{name}")
    })
}

/// Whether there is something at `path` that is not the file at `own`: on a
/// disk where `Card.byd` and `card.byd` are one file, only its letters change.
fn taken(path: &Path, own: Option<&Path>) -> bool {
    let same = || match own.map(Path::canonicalize) {
        Some(Ok(own)) => path.canonicalize().is_ok_and(|path| path == own),
        _ => false,
    };
    path.symlink_metadata().is_ok() && !same()
}

fn there_already(lang: Language, id: &str) -> Failure {
    Failure::io(words::say(
        lang,
        "There is a {id} already.",
        &[("id", Arg::from(id))],
    ))
}

/// Makes the file `name` in the folder `within` of the project at `root`, and
/// gives its id. One with no ending is a `.byd` file, and those begin with a
/// view called as they are.
///
/// # Errors
///
/// [`Failure`] when the name cannot be one, is taken, or cannot be written.
pub fn make(root: &Path, within: &str, name: &str) -> Result<String, Failure> {
    make_in(Language::En, root, within, name)
}

/// As [`make`], with user-facing errors spoken in `lang`.
///
/// # Errors
///
/// [`Failure`] when the name cannot be one, is taken, or cannot be written.
pub fn make_in(lang: Language, root: &Path, within: &str, name: &str) -> Result<String, Failure> {
    let mut id = id_of(lang, within, name)?;
    let last = id.rsplit('/').next().unwrap_or(&id);
    if !last.contains('.') {
        id.push_str(".byd");
    }
    let path = inside(root, &id)?;
    if taken(&path, None) {
        return Err(there_already(lang, &id));
    }
    let text = if path.extension().is_some_and(|e| e == "byd") {
        begun(root, &path)
    } else {
        String::new()
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, text));
    written.map_err(|e| {
        let error = e.to_string();
        Failure::io(words::say(
            lang,
            "cannot make {id}: {error}",
            &[
                ("id", Arg::from(id.as_str())),
                ("error", Arg::from(error.as_str())),
            ],
        ))
    })?;
    Ok(id)
}

/// Makes the folder `name` in the folder `within`, and gives its id.
///
/// # Errors
///
/// As [`make`]'s.
pub fn make_folder(root: &Path, within: &str, name: &str) -> Result<String, Failure> {
    make_folder_in(Language::En, root, within, name)
}

/// As [`make_folder`], with user-facing errors spoken in `lang`.
///
/// # Errors
///
/// As [`make`]'s.
pub fn make_folder_in(
    lang: Language,
    root: &Path,
    within: &str,
    name: &str,
) -> Result<String, Failure> {
    let id = id_of(lang, within, name)?;
    let path = inside(root, &id)?;
    if taken(&path, None) {
        return Err(there_already(lang, &id));
    }
    std::fs::create_dir_all(&path).map_err(|e| {
        let error = e.to_string();
        Failure::io(words::say(
            lang,
            "cannot make {id}: {error}",
            &[
                ("id", Arg::from(id.as_str())),
                ("error", Arg::from(error.as_str())),
            ],
        ))
    })?;
    Ok(id)
}

/// What the `.byd` file at `path` begins with: a view called as the file is, or
/// with a number after when the project has one with that name, since all its
/// files share their names.
fn begun(root: &Path, path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut name = String::with_capacity(stem.len());
    for word in stem.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut letters = word.chars();
        name.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        name.push_str(letters.as_str());
    }
    if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
        name.insert_str(0, "View");
    }
    let rows = tree::walk(root, "", None, &Listed::default()).map_or_else(|_| Vec::new(), |t| t.0);
    let has = |name: &str| rows.iter().any(|r| r.kind == "view" && r.name == name);
    let (len, mut n) = (name.len(), 1);
    while has(&name) {
        n += 1;
        name.truncate(len);
        let _ = write!(name, "{n}");
    }
    format!("View {name}() {{\n    Text(\"{name}\")\n}}\n")
}

/// Calls the file or folder `id` of the project at `root` `name`, in the folder
/// it is in, and gives its new id. The entry of the project's manifest follows.
///
/// # Errors
///
/// As [`make`]'s.
pub fn rename(root: &Path, id: &str, name: &str) -> Result<String, Failure> {
    rename_in(Language::En, root, id, name)
}

/// As [`rename`], with user-facing errors spoken in `lang`.
///
/// # Errors
///
/// As [`make`]'s.
pub fn rename_in(lang: Language, root: &Path, id: &str, name: &str) -> Result<String, Failure> {
    let within = id.rsplit_once('/').map_or("", |(within, _)| within);
    let new = id_of(lang, within, name)?;
    if new == id {
        return Ok(new);
    }
    let (from, to) = (inside(root, id)?, inside(root, &new)?);
    if taken(&to, Some(&from)) {
        return Err(there_already(lang, &new));
    }
    let failed = |e: io::Error| {
        let error = e.to_string();
        Failure::io(words::say(
            lang,
            "cannot call {id} {name}: {error}",
            &[
                ("id", Arg::from(id)),
                ("name", Arg::from(name)),
                ("error", Arg::from(error.as_str())),
            ],
        ))
    };
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    std::fs::rename(&from, &to).map_err(failed)?;
    follow_entry(root, id, &new);
    Ok(new)
}

/// Writes in the manifest of the project at `root` that its entry is where it
/// is now, when it was `from` or in it. One that cannot be written says so when
/// the project is read.
fn follow_entry(root: &Path, from: &str, to: &str) {
    let path = root.join("byard.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let moved = |entry: &str| {
        let rest = entry.strip_prefix(from)?;
        (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
    };
    if let Some(text) = byard_project::manifest::with_entry(&text, moved) {
        let _ = std::fs::write(path, text);
    }
}

/// Puts the file or folder `id` of the project at `root` in the system's trash.
///
/// # Errors
///
/// [`Failure`] when there is no such file, or the system has no trash for it.
pub fn discard(root: &Path, id: &str) -> Result<(), Failure> {
    discard_in(Language::En, root, id)
}

/// As [`discard`], with user-facing errors spoken in `lang`.
///
/// # Errors
///
/// [`Failure`] when there is no such file, or the system has no trash for it.
pub fn discard_in(lang: Language, root: &Path, id: &str) -> Result<(), Failure> {
    let path = inside(root, id)?;
    trash::take_in(lang, &path).map_err(|e| {
        let error = e.to_string();
        Failure::io(words::say(
            lang,
            "cannot put {id} in the trash: {error}",
            &[("id", Arg::from(id)), ("error", Arg::from(error.as_str()))],
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn project(what: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("iris-files-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let manifest = "[project]\nname = \"p\"\nentry = \"src/main.byd\" # the first\n";
        std::fs::write(root.join("byard.toml"), manifest).unwrap();
        std::fs::write(root.join("src/main.byd"), "View Main() {}\n").unwrap();
        root
    }

    #[test]
    fn a_new_file_has_a_view_no_other_file_has() {
        let root = project("make");
        assert_eq!(make(&root, "src", "main-bar").unwrap(), "src/main-bar.byd");
        let text = |id: &str| std::fs::read_to_string(root.join(id)).unwrap();
        assert!(text("src/main-bar.byd").starts_with("View MainBar() {"));
        assert_eq!(make(&root, "", "parts/main").unwrap(), "parts/main.byd");
        assert!(text("parts/main.byd").starts_with("View Main2() {"));
        assert_eq!(make(&root, "", "notes.md").unwrap(), "notes.md");
        assert_eq!(text("notes.md"), "");
        assert_eq!(make(&root, "", "2 up").unwrap(), "2 up.byd");
        assert!(text("2 up.byd").starts_with("View View2Up() {"));
        for refused in ["", "a//b", "../out", "src/main.byd"] {
            assert!(make(&root, "", refused).is_err(), "{refused:?}");
        }
        assert_eq!(text("src/main.byd"), "View Main() {}\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_entry_follows_a_new_name_of_its_file_or_its_folder() {
        let root = project("rename");
        let manifest = || std::fs::read_to_string(root.join("byard.toml")).unwrap();
        assert_eq!(
            rename(&root, "src/main.byd", "Main.byd").unwrap(),
            "src/Main.byd"
        );
        assert!(manifest().contains("entry = \"src/Main.byd\" # the first\n"));
        assert_eq!(rename(&root, "src", "views").unwrap(), "views");
        assert!(manifest().contains("entry = \"views/Main.byd\" # the first\n"));
        std::fs::write(root.join("views/other.byd"), "").unwrap();
        assert!(rename(&root, "views/other.byd", "Main.byd").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
