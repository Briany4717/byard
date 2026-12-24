//! The project's tree: the files of a project folder in the order they are
//! shown, with the views of each `.byd` file under it.
//!
//! The walk is done once when a project opens and handed to the view as a flat
//! list in display order. Each row names its ancestors, so the view shows a
//! row when every one of them is expanded, and expanding a folder costs a
//! filter, not a walk.

use std::path::{Path, PathBuf};

use byard_compiler::parser::parse;

/// Folders that hold what a build or a tool made, never what a person wrote,
/// and are left out of the tree. `.git` is a database, not a folder to read.
const SKIPPED: [&str; 5] = [".git", "target", "node_modules", ".byard", ".idea"];

/// The most rows a tree holds. A folder past it is cut short and the tree
/// says so: a project that large is a home directory opened by mistake, and
/// walking all of it would keep the window from opening.
pub const MAX_ROWS: usize = 20_000;

/// How deep the walk goes below the project folder.
const MAX_DEPTH: usize = 32;

/// Whether `path` is in a folder the tree leaves out, or is a file Iris is about
/// to put in place of another. A repository's `HEAD` is neither: it says the
/// branch.
pub(crate) fn is_made(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let skipped = |part: std::path::Component| {
        part.as_os_str()
            .to_str()
            .is_some_and(|part| SKIPPED.contains(&part))
    };
    name != "HEAD" && (path.components().any(skipped) || name.contains(crate::buffers::TEMPORARY))
}

/// One row of the project's tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash, byard::IntoHostValue)]
pub struct TreeRow {
    /// The row's identity: its path from the project folder, with `/`
    /// between names (`src/products.byd`), the empty text for the project
    /// folder itself, and `path#View` for a view inside a file.
    pub id: String,
    /// What the row shows.
    pub name: String,
    /// How many folders it is below the project folder's row.
    pub depth: i64,
    /// What it is, which picks its icon: `project`, `folder`, `byd`, `toml`,
    /// `rust`, `image`, `font`, `text`, `file` or `view`.
    pub kind: String,
    /// Whether it has rows under it.
    pub expandable: bool,
    /// The ids of every row above it, the project folder's first. The row is
    /// shown when all of them are expanded.
    pub ancestors: Vec<String>,
    /// Dimmed text after the name: the project folder's path, or the entry
    /// file's mark.
    pub hint: String,
    /// For a view, the line it is declared on, from 1; otherwise 0.
    pub line: i64,
}

/// The tree of the project at `root`, and whether it was cut short at
/// [`MAX_ROWS`].
///
/// `entry` is the project's entry file relative to `root`, marked in the
/// tree. A folder that cannot be read is shown empty; only `root` itself
/// must be readable.
///
/// # Errors
///
/// [`TreeError::NotAFolder`] when `root` is not a folder that can be read.
pub fn walk(
    root: &Path,
    name: &str,
    entry: Option<&Path>,
) -> Result<(Vec<TreeRow>, bool), TreeError> {
    let top = std::fs::read_dir(root).map_err(|e| TreeError::NotAFolder {
        path: root.to_path_buf(),
        reason: e.to_string(),
    })?;
    let mut walker = Walker {
        rows: vec![TreeRow {
            id: String::new(),
            name: name.to_string(),
            depth: 0,
            kind: "project".to_string(),
            expandable: true,
            ancestors: Vec::new(),
            hint: home_relative(root),
            line: 0,
        }],
        truncated: false,
        entry: entry.map(slashed),
    };
    walker.folder(top, "", &[String::new()]);
    Ok((walker.rows, walker.truncated))
}

/// Why a tree could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeError {
    /// The project's path is not a folder that can be read.
    NotAFolder {
        /// The path.
        path: PathBuf,
        /// What the system said.
        reason: String,
    },
}

impl std::fmt::Display for TreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAFolder { path, reason } => {
                write!(
                    f,
                    "{} is not a folder that can be read: {reason}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for TreeError {}

struct Walker {
    rows: Vec<TreeRow>,
    truncated: bool,
    entry: Option<String>,
}

/// A folder's entry, read once.
struct Entry {
    name: String,
    path: PathBuf,
    folder: bool,
}

impl Walker {
    /// Adds the rows of the folder read by `read`, whose id is `id` and which
    /// has the ancestors `above` (its own id last).
    fn folder(&mut self, read: std::fs::ReadDir, id: &str, above: &[String]) {
        let mut entries: Vec<Entry> = read
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                // A link is shown but never followed: a link back up the tree
                // would make the walk endless.
                let kind = e.file_type().ok()?;
                let folder = kind.is_dir() && !kind.is_symlink();
                (!(folder && SKIPPED.contains(&name.as_str()))).then(|| Entry {
                    name,
                    path: e.path(),
                    folder,
                })
            })
            .collect();
        entries.sort_by(|a, b| {
            b.folder
                .cmp(&a.folder)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        let depth = above.len();
        for entry in entries {
            if self.rows.len() >= MAX_ROWS {
                self.truncated = true;
                return;
            }
            let child = if id.is_empty() {
                entry.name.clone()
            } else {
                format!("{id}/{}", entry.name)
            };
            if entry.folder {
                let read = (depth < MAX_DEPTH)
                    .then(|| std::fs::read_dir(&entry.path).ok())
                    .flatten();
                let at = self.rows.len();
                self.rows.push(TreeRow {
                    id: child.clone(),
                    name: entry.name,
                    depth: count(depth),
                    kind: "folder".to_string(),
                    expandable: false,
                    ancestors: above.to_vec(),
                    hint: String::new(),
                    line: 0,
                });
                if let Some(read) = read {
                    let inner = with(above, child);
                    self.folder(read, inner.last().map_or("", String::as_str), &inner);
                }
                self.rows[at].expandable = self.rows.len() > at + 1;
            } else {
                let kind = file_kind(&entry.name);
                let views = if kind == "byd" {
                    views_of(&entry.path)
                } else {
                    Vec::new()
                };
                let hint = if self.entry.as_deref() == Some(child.as_str()) {
                    "entry".to_string()
                } else {
                    String::new()
                };
                self.rows.push(TreeRow {
                    id: child.clone(),
                    name: entry.name,
                    depth: count(depth),
                    kind: kind.to_string(),
                    expandable: !views.is_empty(),
                    ancestors: above.to_vec(),
                    hint,
                    line: 0,
                });
                let inner = with(above, child);
                let file = inner.last().map_or("", String::as_str);
                for (view, line) in views {
                    if self.rows.len() >= MAX_ROWS {
                        self.truncated = true;
                        return;
                    }
                    self.rows.push(TreeRow {
                        id: format!("{file}#{view}"),
                        name: view,
                        depth: count(depth + 1),
                        kind: "view".to_string(),
                        expandable: false,
                        ancestors: inner.clone(),
                        hint: String::new(),
                        line,
                    });
                }
            }
        }
    }
}

/// `above` with `id` after it: the ancestors of the rows under `id`.
fn with(above: &[String], id: String) -> Vec<String> {
    let mut out = Vec::with_capacity(above.len() + 1);
    out.extend_from_slice(above);
    out.push(id);
    out
}

/// The views a `.byd` file declares, with the line each starts on. A file
/// that cannot be read or parsed declares the ones the parser recovered.
fn views_of(path: &Path) -> Vec<(String, i64)> {
    let Ok(source) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let parsed = parse(&source);
    parsed
        .views
        .iter()
        .map(|v| {
            let start = usize::try_from(v.span.start).unwrap_or(usize::MAX);
            let line = source
                .get(..start)
                .map_or(0, |before| before.bytes().filter(|b| *b == b'\n').count());
            (v.name.as_str().to_string(), count(line + 1))
        })
        .collect()
}

/// What a file is, from its extension, as the tree's icons know it.
#[must_use]
pub fn file_kind(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "byd" => "byd",
        "toml" => "toml",
        "rs" => "rust",
        "png" | "jpg" | "jpeg" | "svg" | "webp" | "gif" => "image",
        "ttf" | "otf" | "woff" | "woff2" => "font",
        "md" | "txt" | "json" | "yaml" | "yml" | "lock" => "text",
        _ => "file",
    }
}

/// `path` relative to the project folder with `/` between names.
pub(crate) fn slashed(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// `path` as a person writes it. On Windows a canonical path starts with
/// `\\?\`, which is for the system's calls and not for reading.
#[must_use]
pub fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) { plain(&text) } else { text }
}

/// `text` without the prefix of a verbatim Windows path.
fn plain(text: &str) -> String {
    match text.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_string(),
        },
        None => text.to_string(),
    }
}

/// `path` with the home folder written `~`, as the Project window's root
/// row shows it.
#[must_use]
pub fn home_relative(path: &Path) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let path = PathBuf::from(shown(path));
    if let Some(home) = home {
        if let Ok(rest) = path.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", slashed(rest))
            };
        }
    }
    path.display().to_string()
}

/// A count or a depth as the view's `Int`.
fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests;
