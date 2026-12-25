//! What a language server changes of a project's files: a name everywhere it
//! is, the way out of a mistake, a part of a function in one of its own.
//!
//! A file that is open is changed in its document, so its undo takes it back,
//! and saved when there was nothing else to save in it. Any other is changed
//! on disk. Nothing outside the project is written.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use byard_compiler::code::Buffer;
use byld_channel::text::path_of;
use lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, ResourceOp, TextEdit, WorkspaceEdit,
};

use super::language::{apply, pos_in};
use super::{Buffers, Shared};

/// One change of those a server asks for, in the order they are made.
enum Change {
    Edit(PathBuf, Option<i32>, Vec<TextEdit>),
    Create(PathBuf),
    Rename(PathBuf, PathBuf),
}

/// Makes `edit`, and gives how many files it changed.
///
/// # Errors
///
/// Why it was not made. What is known to be wrong is known before the first
/// file is touched.
pub(super) fn make(shared: &Shared, edit: WorkspaceEdit) -> Result<usize, String> {
    let changes = changes(edit)?;
    let roots: Vec<PathBuf> = {
        let state = shared.lock();
        let mut roots: Vec<&Path> = state.files.values().map(|f| f.root.as_path()).collect();
        roots.sort_unstable();
        roots.dedup();
        let mut roots: Vec<PathBuf> = roots.into_iter().map(Path::to_owned).collect();
        // A project may be one of several in a workspace, whose others the
        // name is in too.
        let wide = roots
            .iter()
            .filter_map(|root| crate::cargo::workspace_of(root));
        let wide: Vec<PathBuf> = wide.collect();
        roots.extend(wide);
        roots
    };
    let is_ours = |path: &Path| {
        // One that goes up may leave the project through a folder that is not
        // there yet, so that where it leads cannot be asked.
        if path.components().any(|c| c == Component::ParentDir) {
            return false;
        }
        let folder = path.parent().unwrap_or(path);
        let folder = folder
            .canonicalize()
            .unwrap_or_else(|_| folder.to_path_buf());
        roots.iter().any(|root| folder.starts_with(root))
    };
    for change in &changes {
        let paths = match change {
            Change::Edit(path, version, _) => {
                let known = shared.lock().sent.get(&*Buffers::key_of(path)).map(|s| s.0);
                let known = known.and_then(|v| i32::try_from(v).ok());
                if version.is_some_and(|v| known.is_some_and(|k| k != v)) {
                    return Err(format!("{} changed meanwhile", name_of(path)));
                }
                [path, path]
            }
            Change::Create(path) => [path, path],
            Change::Rename(from, to) => [from, to],
        };
        if let Some(path) = paths.into_iter().find(|p| !is_ours(p)) {
            return Err(format!("{} is not a file of the project", name_of(path)));
        }
    }
    let count = changes.len();
    for change in changes {
        match change {
            Change::Edit(path, _, edits) => edit_file(shared, &path, &edits)?,
            Change::Create(path) => {
                if !path.exists() {
                    write(&path, "")?;
                }
            }
            Change::Rename(from, to) => {
                if to.exists() {
                    return Err(format!("{} is there already", name_of(&to)));
                }
                let key = Buffers::key_of(&from);
                if shared.docs.get(&key).is_some() {
                    super::write(shared, &key, false, None)
                        .map_err(crate::controller::Failure::says)?;
                }
                if let Some(folder) = to.parent() {
                    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
                }
                std::fs::rename(&from, &to).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(count)
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    super::write_atomically(path, text).map_err(|e| format!("cannot write {}: {e}", name_of(path)))
}

/// Makes `edits` in the file at `path`, in its document when it is open.
fn edit_file(shared: &Shared, path: &Path, edits: &[TextEdit]) -> Result<(), String> {
    let key = Buffers::key_of(path);
    let Some(doc) = shared.docs.get(&key) else {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", name_of(path)))?;
        return write(path, &apply(&text, edits));
    };
    let had_more = doc.read(Buffer::modified);
    doc.update(|b| {
        let text = b.to_text();
        let ranges = edits.iter().map(|e| {
            let at = |p| pos_in(&text, byld_channel::text::offset(&text, p));
            (at(e.range.start), at(e.range.end), e.new_text.as_str())
        });
        b.edit(&ranges.collect::<Vec<_>>(), None);
    });
    if !had_more {
        super::write(shared, &key, false, None).map_err(crate::controller::Failure::says)?;
        super::speaks::saved(shared, &key);
    }
    Ok(())
}

/// The changes of `edit`, in their order.
fn changes(edit: WorkspaceEdit) -> Result<Vec<Change>, String> {
    let path = |uri: &lsp_types::Uri| {
        let path = path_of(uri).ok_or_else(|| format!("{} is no file", uri.as_str()))?;
        Ok::<_, String>(path.canonicalize().unwrap_or(path))
    };
    let edited = |e: lsp_types::TextDocumentEdit| {
        let edits = e.edits.into_iter().map(|e| match e {
            OneOf::Left(edit) => edit,
            OneOf::Right(annotated) => annotated.text_edit,
        });
        Ok::<_, String>(Change::Edit(
            path(&e.text_document.uri)?,
            e.text_document.version,
            edits.collect(),
        ))
    };
    match (edit.document_changes, edit.changes) {
        (Some(DocumentChanges::Edits(edits)), _) => edits.into_iter().map(edited).collect(),
        (Some(DocumentChanges::Operations(operations)), _) => operations
            .into_iter()
            .map(|operation| match operation {
                DocumentChangeOperation::Edit(e) => edited(e),
                DocumentChangeOperation::Op(ResourceOp::Create(c)) => {
                    Ok(Change::Create(path(&c.uri)?))
                }
                DocumentChangeOperation::Op(ResourceOp::Rename(r)) => {
                    Ok(Change::Rename(path(&r.old_uri)?, path(&r.new_uri)?))
                }
                DocumentChangeOperation::Op(ResourceOp::Delete(d)) => {
                    let path = path(&d.uri)?;
                    Err(format!(
                        "{} would be deleted, which is yours to do",
                        name_of(&path)
                    ))
                }
            })
            .collect(),
        (None, Some(changes)) => changes
            .into_iter()
            .map(|(uri, edits)| Ok(Change::Edit(path(&uri)?, None, edits)))
            .collect(),
        (None, None) => Ok(Vec::new()),
    }
}

/// [`make`], for what a person asked for.
pub(super) fn made(
    shared: &Arc<Shared>,
    edit: WorkspaceEdit,
) -> Result<i64, crate::controller::Failure> {
    make(shared, edit)
        .map(|n| i64::try_from(n).unwrap_or(i64::MAX))
        .map_err(crate::controller::Failure::edit)
}
