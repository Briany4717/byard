//! The Problems tool window: what `byard check` says about the project,
//! worked out the way `byard check` works it out, with no window and no
//! process of its own.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use byard_compiler::CompileError;
use byard_compiler::resolve::SourceMap;
use byard_project::manifest::Manifest;

/// One diagnostic of the project.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Problem {
    /// `error` or `warning`.
    pub severity: String,
    /// The diagnostic's name, such as `UnknownAttribute`.
    pub kind: String,
    /// Its headline.
    pub message: String,
    /// The file: as the Project tool window names it (`src/main.byd`) when
    /// it is in the project, else as the checker names it (a package's
    /// file), or the empty text for a problem with no place.
    pub file: String,
    /// Whether [`file`](Self::file) is a file of the project, which the
    /// editor can open.
    #[host(rename = "inProject")]
    pub in_project: bool,
    /// The line, from 1, or 0 for a problem with no place.
    pub line: i64,
    /// The column, from 1, or 0.
    pub column: i64,
}

/// The diagnostics of the project in `root`, errors first, each group in
/// file and line order. A project that cannot be read at all (no
/// `byard.toml`, a manifest that does not parse, a package that cannot be
/// found) is an error with what went wrong.
///
/// # Errors
///
/// The manifest's or the resolver's message, when the program cannot be put
/// together to be checked.
pub fn check(root: &Path) -> Result<Vec<Problem>, String> {
    byard_desktop::link();
    let mut manifest = Manifest::discover(Some(root)).map_err(|e| e.to_string())?;
    let (program, _provider) =
        byard_project::deps::resolve_project(&manifest).map_err(|e| e.to_string())?;
    // The check takes the theme, and nothing after it reads the manifest's.
    let theme = std::mem::take(&mut manifest.theme);
    // As `byard check` does: pictures the views name are read from the
    // project's folder.
    let mut diagnostics =
        byard_project::check::check_program_at(&program, theme, &manifest.project_root);
    // `[lints]` in `byard.toml` can switch a warning off by name.
    diagnostics.retain(|d| !manifest.allows(d));
    // The checker names a project file as the resolver was given it, by its
    // place under the entry's folder; the tool window names it by its place
    // in the project.
    let paths: HashMap<String, PathBuf> = byard_project::deps::project_source_paths(&manifest)
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect();
    let id_of = |name: &str| {
        paths
            .get(name)
            .and_then(|path| tree_id(path, &manifest.project_root))
    };
    let mut problems: Vec<Problem> = diagnostics
        .iter()
        .map(|d| problem(d, &program.source_map, &id_of))
        .collect();
    order(&mut problems);
    Ok(problems)
}

/// Errors first, then warnings, each in file, line and column order.
fn order(problems: &mut [Problem]) {
    problems.sort_by(|a, b| {
        (a.severity != "error", &a.file, a.line, a.column).cmp(&(
            b.severity != "error",
            &b.file,
            b.line,
            b.column,
        ))
    });
}

/// One diagnostic as the tool window shows it.
fn problem(d: &CompileError, map: &SourceMap, id_of: &dyn Fn(&str) -> Option<String>) -> Problem {
    let severity = if d.is_warning() { "warning" } else { "error" };
    let (file, in_project, line, column) = match map.caret(d) {
        Some(at) => {
            // A file of the project is named by its tree id; one outside it
            // (a package's) by the name the checker gives it.
            let (file, in_project) = id_of(&at.file).map_or((at.file, false), |id| (id, true));
            (
                file,
                in_project,
                i64::try_from(at.line).unwrap_or(0),
                i64::try_from(at.column).unwrap_or(0),
            )
        }
        None => (String::new(), false, 0, 0),
    };
    Problem {
        severity: severity.to_string(),
        kind: d.kind().to_string(),
        message: d.headline(),
        file,
        in_project,
        line,
        column,
    }
}

/// The tree id of `file`, a path relative to the project or absolute inside
/// it, or `None` for a file outside it.
fn tree_id(file: &Path, root: &Path) -> Option<String> {
    let relative = if file.is_absolute() {
        file.strip_prefix(root).ok()?
    } else {
        file
    };
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests;
