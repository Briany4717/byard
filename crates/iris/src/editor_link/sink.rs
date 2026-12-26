//! Where the canvas's edits land when an editor may have the file open
//! (RFC-0077 §8, "Edits"; RFC-0078 §1).

use std::path::PathBuf;
use std::sync::Arc;

use byard_compiler::fmt::Edit;

use super::EditorLink;
use crate::canvas::edits::{DiskSink, Sink};

/// A file the editor has open is read from its buffer and edited there, as
/// `workspace/applyEdit`, so the edit is a step of the editor's undo and is
/// refused there if the user typed into the file since. A file it does not
/// have open is read and written on disk, with Iris's own undo.
#[derive(Debug)]
pub struct LinkedSink {
    root: PathBuf,
    link: Arc<EditorLink>,
    disk: DiskSink,
}

impl LinkedSink {
    /// Files under `root`, through `link`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, link: Arc<EditorLink>) -> Self {
        let root = root.into();
        let root = root.canonicalize().unwrap_or(root);
        Self {
            disk: DiskSink::new(&root),
            root,
            link,
        }
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        crate::controller::inside(&self.root, id).map_err(crate::controller::Failure::says)
    }
}

impl Sink for LinkedSink {
    fn read(&self, id: &str) -> Result<String, String> {
        match self.link.buffer(&self.path(id)?) {
            // The link's copy is kept: the text is copied only while it holds it.
            Some((_, text)) => Ok(Arc::unwrap_or_clone(text)),
            None => self.disk.read(id),
        }
    }

    fn write(&self, id: &str, before: &str, edits: &[Edit], after: &str) -> Result<(), String> {
        let path = self.path(id)?;
        if self.link.buffer(&path).is_none() {
            return self.disk.write(id, before, edits, after);
        }
        let ranges: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|e| (e.start, e.end, e.text.as_str()))
            .collect();
        self.link.apply(&path, before, &ranges, "Iris")
    }
}
