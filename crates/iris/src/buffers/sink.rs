//! The canvas's edits of a file open in Code mode (RFC-0079 §7): they land
//! in the document, as one step of its undo, so the code shows them at once
//! and Undo takes back typing and canvas edits in the order they were made.

use std::path::PathBuf;
use std::sync::Arc;

use byard_compiler::code::{Buffer, Outcome, Pos};
use byard_compiler::fmt::Edit;

use super::Buffers;
use crate::canvas::edits::Sink;
use crate::words::{self, Arg};

/// A file open in Iris's Code mode is read from its document and edited
/// there; any other goes to `inner` (the disk, or the user's editor).
pub struct BufferSink {
    root: PathBuf,
    buffers: Arc<Buffers>,
    inner: Box<dyn Sink>,
}

impl BufferSink {
    /// The files of the project at `root`, through `buffers`, then `inner`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, buffers: Arc<Buffers>, inner: Box<dyn Sink>) -> Self {
        let root = root.into();
        let root = root.canonicalize().unwrap_or(root);
        Self {
            root,
            buffers,
            inner,
        }
    }

    /// The key of file `id`'s document, when Iris edits it itself.
    fn owned(&self, id: &str) -> Option<String> {
        let path = crate::controller::inside(&self.root, id).ok()?;
        let path = path.canonicalize().unwrap_or(path);
        let key = Buffers::key_of(&path);
        let linked = self
            .buffers
            .shared
            .lock()
            .files
            .get(key.as_str())
            .is_none_or(|f| f.linked.is_some());
        (!linked).then_some(key)
    }

    /// Makes `edits` on file `id`'s document with `make`, or gives it back
    /// when no document of Iris's holds the file.
    fn in_document(
        &self,
        id: &str,
        before: &str,
        edits: &[Edit],
        make: impl FnOnce(&mut Buffer, &[(Pos, Pos, &str)]) -> Outcome,
    ) -> Option<Result<(), String>> {
        let doc = self
            .owned(id)
            .and_then(|k| self.buffers.shared.docs.get(&k))?;
        Some(doc.update(|b| {
            if b.to_text() != before {
                return Err(words::say(
                    self.buffers.shared.lang(),
                    "{id} changed in the editor since it was read; nothing was written",
                    &[("id", Arg::from(id))],
                ));
            }
            let t = b.text();
            let ranges: Vec<_> = edits
                .iter()
                .map(|e| (t.pos_at(e.start), t.pos_at(e.end), e.text.as_str()))
                .collect();
            make(b, &ranges);
            Ok(())
        }))
    }
}

impl Sink for BufferSink {
    fn read(&self, id: &str) -> Result<String, String> {
        match self
            .owned(id)
            .and_then(|k| self.buffers.shared.docs.get(&k))
        {
            Some(doc) => Ok(doc.snapshot().text),
            None => self.inner.read(id),
        }
    }

    fn write(&self, id: &str, before: &str, edits: &[Edit], after: &str) -> Result<(), String> {
        self.in_document(id, before, edits, |b, ranges| b.edit(ranges, None))
            .unwrap_or_else(|| self.inner.write(id, before, edits, after))
    }

    fn replay(&self, id: &str, before: &str, edits: &[Edit], after: &str) -> Result<(), String> {
        self.in_document(id, before, edits, |b, ranges| b.replay(ranges))
            .unwrap_or_else(|| self.inner.replay(id, before, edits, after))
    }

    fn owns_undo(&self, id: &str) -> bool {
        self.owned(id)
            .is_some_and(|k| self.buffers.shared.docs.get(&k).is_some())
    }
}
