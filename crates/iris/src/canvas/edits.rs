//! Writing what the canvas changes into the project's files (RFC-0078 §1,
//! §2): one gesture, one structural edit through `byard_compiler::edit`,
//! checked before it is written, undone byte for byte.
//!
//! Where an edit lands is a [`Sink`]. Today that is [`DiskSink`]: the file,
//! written through a temporary file and a rename, with Iris's own undo
//! (RFC-0077 §8, "When no language server is attached"). With an editor
//! attached (G16), a sink that sends `byld/applyEdit` takes its place and the
//! editor's undo does the rest; nothing else here changes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use byard_compiler::code::history::next_step;
use byard_compiler::edit::{Change, Document, EditError, NodePath};
use byard_compiler::fmt::Edit;
use byard_compiler::symbol::Symbol;

use super::made_up;
use super::project::{Overlay, ProjectFiles};
use crate::words::{self, Arg, Language};

/// Where an edit's text goes, and where a file's text is read from.
pub trait Sink: Send + Sync {
    /// The text of file `id` as the canvas edits it.
    ///
    /// # Errors
    ///
    /// Why it cannot be read.
    fn read(&self, id: &str) -> Result<String, String>;

    /// Makes `edits` (on `before`, in order, none overlapping) on file
    /// `id`, whose text becomes `after`.
    ///
    /// # Errors
    ///
    /// Why it was not made; the file is then as it was.
    fn write(&self, id: &str, before: &str, edits: &[Edit], after: &str) -> Result<(), String>;

    /// As [`write`](Self::write), for the undo or the redo of an edit the
    /// canvas keeps itself: where the edits land keeps no step of it.
    ///
    /// # Errors
    ///
    /// Why it was not made; the file is then as it was.
    fn replay(&self, id: &str, before: &str, edits: &[Edit], after: &str) -> Result<(), String> {
        self.write(id, before, edits, after)
    }

    /// Whether file `id`'s edits are undone where they land (a document open
    /// in Code mode), so the canvas keeps no undo of its own for them.
    fn owns_undo(&self, id: &str) -> bool {
        let _ = id;
        false
    }
}

/// The files on disk, under a project's folder.
#[derive(Debug, Clone)]
pub struct DiskSink {
    root: PathBuf,
    is_spanish: Arc<OnceLock<Arc<AtomicBool>>>,
}

impl DiskSink {
    /// Files under `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            is_spanish: Arc::new(OnceLock::new()),
        }
    }

    /// Reads the UI language from `is_spanish`.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.is_spanish.set(is_spanish);
    }

    fn language(&self) -> Language {
        if self
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        crate::controller::inside(&self.root, id).map_err(crate::controller::Failure::says)
    }
}

impl Sink for DiskSink {
    fn read(&self, id: &str) -> Result<String, String> {
        let path = self.path(id)?;
        let lang = self.language();
        std::fs::read_to_string(&path).map_err(|e| {
            let err = e.to_string();
            words::say(
                lang,
                "cannot read {path}: {error}",
                &[("path", Arg::from(id)), ("error", Arg::from(err.as_str()))],
            )
        })
    }

    fn write(&self, id: &str, before: &str, _edits: &[Edit], after: &str) -> Result<(), String> {
        let path = self.path(id)?;
        let lang = self.language();
        // The file is written whole: a file on disk takes no range edits.
        // It must still be what the edit was computed on.
        let now = std::fs::read_to_string(&path).map_err(|e| {
            let err = e.to_string();
            words::say(
                lang,
                "cannot read {path}: {error}",
                &[("path", Arg::from(id)), ("error", Arg::from(err.as_str()))],
            )
        })?;
        if now != before {
            return Err(words::say(
                lang,
                "{path} changed on disk since it was read; nothing was written",
                &[("path", Arg::from(id))],
            ));
        }
        write_atomically(&path, after).map_err(|e| {
            let err = e.to_string();
            words::say(
                lang,
                "cannot write {path}: {error}",
                &[("path", Arg::from(id)), ("error", Arg::from(err.as_str()))],
            )
        })
    }
}

/// Writes `text` to `path` through a temporary file beside it and a
/// rename, so a reader never sees half of it.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = path.with_file_name(format!(".{name}.iris-{}", std::process::id()));
    std::fs::write(&temp, text)?;
    if let Err(e) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

/// Why an edit was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The edit module refused it: a stale element, a source that is not one
    /// of what it must be, and the like, in its own words.
    Edit(String),
    /// The edited file would have an error it did not have, which `byard
    /// check` gives as this (RFC-0078 §2, Q5).
    Check(String),
    /// The file could not be read or written.
    Io(String),
    /// Nothing to undo or redo, or the file changed since.
    Nothing(String),
}

impl Refused {
    /// Renders the refusal reason in `lang`.
    #[must_use]
    pub fn message(&self, lang: Language) -> String {
        match self {
            Self::Edit(why) | Self::Io(why) | Self::Nothing(why) => why.as_str().to_owned(),
            Self::Check(why) => words::say(
                lang,
                "the edit would leave an error: {error}",
                &[("error", Arg::from(why.as_str()))],
            ),
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Edit(why) | Self::Io(why) | Self::Nothing(why) => f.write_str(why),
            Self::Check(why) => write!(f, "the edit would leave an error: {why}"),
        }
    }
}

/// One edit made: what to put back to undo it, and to make again to redo.
#[derive(Debug, Clone)]
struct Done {
    /// Its place in the order of every document's steps.
    step: u64,
    file: String,
    /// The edits as made, on the text before.
    edits: Vec<Edit>,
    /// The same ranges in the text after, with the bytes they replaced.
    back: Vec<Edit>,
    /// The text after, which the file must still be to undo.
    after_hash: u64,
    /// The text before, which the file must still be to redo.
    before_hash: u64,
}

/// Edits of one project's files, checked and undoable.
pub struct Editor {
    root: PathBuf,
    sink: Box<dyn Sink>,
    history: Mutex<History>,
    is_spanish: OnceLock<Arc<AtomicBool>>,
}

#[derive(Default)]
struct History {
    undo: Vec<Done>,
    redo: Vec<Done>,
}

impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editor")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

/// The most edits kept to undo.
const MAX_UNDO: usize = 200;

impl Editor {
    /// Edits of the project at `root`, written to disk.
    #[must_use]
    pub fn on_disk(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            sink: Box::new(DiskSink::new(&root)),
            root,
            history: Mutex::new(History::default()),
            is_spanish: OnceLock::new(),
        }
    }

    /// Edits of the project at `root`, made through `sink`.
    #[must_use]
    pub fn with_sink(root: impl Into<PathBuf>, sink: Box<dyn Sink>) -> Self {
        Self {
            root: root.into(),
            sink,
            history: Mutex::new(History::default()),
            is_spanish: OnceLock::new(),
        }
    }

    /// Reads the UI language from `is_spanish`.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.is_spanish.set(is_spanish);
    }

    /// The language this editor formats messages in.
    #[must_use]
    pub fn language(&self) -> Language {
        if self
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    /// The project's folder.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The text of `file` as edits see it.
    ///
    /// # Errors
    ///
    /// Why it cannot be read.
    pub fn read(&self, file: &str) -> Result<String, Refused> {
        self.sink.read(file).map_err(Refused::Io)
    }

    /// Makes `change` on `file`: plans it, checks the project with the
    /// result in memory, and writes it only when it adds no error.
    ///
    /// # Errors
    ///
    /// [`Refused`] says why nothing was written.
    pub fn apply(&self, file: &str, change: &Change) -> Result<(), Refused> {
        let before = self.read(file)?;
        let mut doc = Document::new(before.clone()).map_err(|e| Refused::Edit(e.to_string()))?;
        let applied = doc.apply(change).map_err(|e| Refused::Edit(describe(&e)))?;
        let after = doc.into_source();
        self.commit(file, &before, applied.edits, &after)
    }

    /// Makes the changes `edit` makes on the document of `file`, as one
    /// edit with one undo: a gesture that is several structural changes
    /// (an extract, a delete of several elements). Checked and written as
    /// [`apply`](Self::apply) is.
    ///
    /// # Errors
    ///
    /// [`Refused`] says why nothing was written: `edit`'s own refusal, or
    /// the check's.
    pub fn apply_with(
        &self,
        file: &str,
        edit: impl FnOnce(&mut Document) -> Result<(), Refused>,
    ) -> Result<(), Refused> {
        let before = self.read(file)?;
        let mut doc = Document::new(before.clone()).map_err(|e| Refused::Edit(e.to_string()))?;
        edit(&mut doc)?;
        let after = doc.into_source();
        let edits = difference(&before, &after).into_iter().collect();
        self.commit(file, &before, edits, &after)
    }

    /// Checks `after`, writes it with `edits`, and keeps the undo.
    fn commit(
        &self,
        file: &str,
        before: &str,
        edits: Vec<Edit>,
        after: &str,
    ) -> Result<(), Refused> {
        if edits.is_empty() {
            return Err(Refused::Nothing(
                words::tr(self.language(), "the edit changes nothing").to_owned(),
            ));
        }
        self.check(file, before, after)?;
        self.sink
            .write(file, before, &edits, after)
            .map_err(Refused::Io)?;
        if self.sink.owns_undo(file) {
            return Ok(());
        }
        let back = reverse(before, &edits);
        let mut history = self.history();
        history.undo.push(Done {
            step: next_step(),
            file: file.to_string(),
            edits,
            back,
            after_hash: hash(after),
            before_hash: hash(before),
        });
        if history.undo.len() > MAX_UNDO {
            history.undo.remove(0);
        }
        history.redo.clear();
        Ok(())
    }

    /// The text `file` would have after `change`, neither checked nor
    /// written: what the canvas draws while a handle is dragged.
    ///
    /// # Errors
    ///
    /// [`Refused`] when the change cannot be made.
    pub fn try_change(&self, file: &str, change: &Change) -> Result<String, Refused> {
        let before = self.read(file)?;
        let mut doc = Document::new(before).map_err(|e| Refused::Edit(e.to_string()))?;
        doc.apply(change).map_err(|e| Refused::Edit(describe(&e)))?;
        Ok(doc.into_source())
    }

    /// Puts back the bytes the last edit replaced.
    ///
    /// # Errors
    ///
    /// [`Refused::Nothing`] when there is no edit to undo, or its file
    /// changed since; [`Refused::Io`] when it cannot be written.
    pub fn undo(&self) -> Result<String, Refused> {
        let mut history = self.history();
        let done = history.undo.pop().ok_or_else(|| {
            Refused::Nothing(words::tr(self.language(), "there is nothing to undo").to_owned())
        })?;
        match self.replay(&done.file, &done.back, done.after_hash) {
            Ok(()) => {
                let file = done.file.clone();
                history.redo.push(done);
                Ok(file)
            }
            Err(e) => Err(e),
        }
    }

    /// Makes the last undone edit again.
    ///
    /// # Errors
    ///
    /// As [`undo`](Self::undo).
    pub fn redo(&self) -> Result<String, Refused> {
        let mut history = self.history();
        let done = history.redo.pop().ok_or_else(|| {
            Refused::Nothing(words::tr(self.language(), "there is nothing to redo").to_owned())
        })?;
        match self.replay(&done.file, &done.edits, done.before_hash) {
            Ok(()) => {
                let file = done.file.clone();
                history.undo.push(done);
                Ok(file)
            }
            Err(e) => Err(e),
        }
    }

    /// Where the edits undo and redo would take are in the order of every
    /// document's steps, or none.
    #[must_use]
    pub fn undo_redo_steps(&self) -> (Option<u64>, Option<u64>) {
        let history = self.history();
        (
            history.undo.last().map(|d| d.step),
            history.redo.last().map(|d| d.step),
        )
    }

    fn history(&self) -> std::sync::MutexGuard<'_, History> {
        self.history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Makes `edits` on `file`, which must hash to `expected`.
    fn replay(&self, file: &str, edits: &[Edit], expected: u64) -> Result<(), Refused> {
        let now = self.read(file)?;
        if hash(&now) != expected {
            return Err(Refused::Nothing(words::say(
                self.language(),
                "{file} changed since the edit; it was not undone",
                &[("file", Arg::from(file))],
            )));
        }
        let after = splice(&now, edits);
        self.sink
            .replay(file, &now, edits, &after)
            .map_err(Refused::Io)
    }

    /// Refuses `after` when the project with it has an error the project
    /// with `before` does not (RFC-0078 §2, "Checked before written").
    fn check(&self, file: &str, before: &str, after: &str) -> Result<(), Refused> {
        let project = ProjectFiles::open(&self.root).map_err(Refused::Io)?;
        let errors_with = |text: &str| -> Result<Vec<String>, Refused> {
            let mut overlay = Overlay::new();
            overlay.insert(file.to_string(), Arc::new(text.to_string()));
            let resolved = project
                .resolve_in(self.language(), &overlay)
                .map_err(Refused::Io)?;
            let mut lines: Vec<String> = resolved
                .program
                .errors
                .iter()
                .filter(|e| !e.is_warning())
                .map(byard_compiler::CompileError::headline)
                .collect();
            // A check of the views as `byard check` does it.
            let theme = resolved.theme;
            let mut program = resolved.program;
            // Freshly resolved, so nothing else holds the views.
            program.views = std::sync::Arc::try_unwrap(resolved.views)
                .unwrap_or_else(|shared| (*shared).clone());
            lines.extend(
                byard_project::check::check_program_at(&program, theme, &resolved.assets)
                    .iter()
                    .filter(|e| !e.is_warning())
                    .map(byard_compiler::CompileError::headline),
            );
            Ok(lines)
        };
        let mut old = errors_with(before)?;
        for error in errors_with(after)? {
            match old.iter().position(|e| *e == error) {
                Some(at) => {
                    old.swap_remove(at);
                }
                None => return Err(Refused::Check(error)),
            }
        }
        Ok(())
    }
}

/// The edits that undo `edits` (made on `before`): the same ranges in the
/// text after, with the bytes they replaced.
fn reverse(before: &str, edits: &[Edit]) -> Vec<Edit> {
    let mut shift: isize = 0;
    let mut out = Vec::with_capacity(edits.len());
    for edit in edits {
        let start = edit.start.saturating_add_signed(shift);
        out.push(Edit {
            start,
            end: start + edit.text.len(),
            text: before
                .get(edit.start..edit.end)
                .unwrap_or_default()
                .to_string(),
        });
        let removed = isize::try_from(edit.end - edit.start).unwrap_or(isize::MAX);
        let added = isize::try_from(edit.text.len()).unwrap_or(isize::MAX);
        shift += added - removed;
    }
    out
}

/// `text` with `edits` (in order, none overlapping) made.
/// The one edit that makes `after` from `before`: the bytes between their
/// common start and their common end. `None` when they are the same.
pub(crate) fn difference(before: &str, after: &str) -> Option<Edit> {
    if before == after {
        return None;
    }
    let mut start = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !before.is_char_boundary(start) || !after.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = before[start..]
        .bytes()
        .rev()
        .zip(after[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !before.is_char_boundary(before.len() - end) || !after.is_char_boundary(after.len() - end)
    {
        end -= 1;
    }
    Some(Edit {
        start,
        end: before.len() - end,
        text: after[start..after.len() - end].to_string(),
    })
}

fn splice(text: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for edit in edits {
        out.push_str(text.get(at..edit.start).unwrap_or_default());
        out.push_str(&edit.text);
        at = edit.end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

/// A hash of `text`, to tell whether a file is still what an edit left.
fn hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// An edit error as a person reads it.
fn describe(error: &EditError) -> String {
    error.to_string()
}

/// Writes the made-up preview of `view` in `file` of the project at `root`
/// after the view, through [`Change::InsertPreview`], checked as every edit
/// is.
///
/// # Errors
///
/// Why it was not written: no such view, values that cannot be made, or a
/// refused edit.
pub fn write_made_up_preview(editor: &Editor, file: &str, view: &str) -> Result<(), Refused> {
    let lang = editor.language();
    let text = editor.read(file)?;
    let doc = Document::new(text).map_err(|e| Refused::Edit(e.to_string()))?;
    let parsed = doc.parsed();
    let no_view = || {
        Refused::Edit(words::say(
            lang,
            "{file} has no view {view}",
            &[("file", Arg::from(file)), ("view", Arg::from(view))],
        ))
    };
    let decl = parsed
        .views
        .iter()
        .find(|v| v.name.as_str() == view)
        .ok_or_else(no_view)?;
    let mut decl = decl.clone();
    decl.records = std::sync::Arc::new(parsed.records.clone());
    decl.enums = std::sync::Arc::new(parsed.enums.clone());
    let source = made_up::preview_source(&decl, made_up::NAME)
        .map_err(|e| Refused::Edit(e.message(lang)))?;
    let node = doc
        .node(&NodePath::view(Symbol::intern(view)))
        .ok_or_else(no_view)?;
    editor.apply(file, &Change::InsertPreview { view: node, source })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_difference_of_two_texts_is_one_edit_on_whole_characters() {
        let before = "a «b» c";
        let after = "a «x» c";
        let edit = difference(before, after).unwrap();
        assert_eq!(splice(before, std::slice::from_ref(&edit)), after);
        assert!(before.is_char_boundary(edit.start) && before.is_char_boundary(edit.end));
        assert_eq!(difference(before, before), None);
        let grown = difference("ab", "aXb").unwrap();
        assert_eq!((grown.start, grown.end, grown.text.as_str()), (1, 1, "X"));
    }

    #[test]
    fn reversing_edits_gives_the_bytes_back() {
        let before = "abcdef";
        let edits = vec![
            Edit {
                start: 1,
                end: 2,
                text: "XYZ".to_string(),
            },
            Edit {
                start: 4,
                end: 6,
                text: String::new(),
            },
        ];
        let after = splice(before, &edits);
        assert_eq!(after, "aXYZcd");
        assert_eq!(splice(&after, &reverse(before, &edits)), before);
    }
}
