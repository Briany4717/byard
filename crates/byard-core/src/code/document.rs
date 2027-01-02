//! Documents an app shares with its `CodeEditor` elements.
//!
//! An app makes one [`Documents`], hands it to the interpreter with
//! `App::share`, and keeps it: a `CodeEditor #[document: key]` edits the
//! document opened under `key`, and the app's Rust reads and edits the same
//! one. A document is behind a lock, because the editor edits it on the
//! logic thread and the app reads it on its own threads; the lock is held
//! for the length of one edit or one read, never while anything waits.
//!
//! Whoever follows the documents (to save them, to colour them with a full
//! parse, to tell a language server) waits on [`Documents::wait`], which
//! sleeps until a document's text or its saved state changes. A thread that
//! waits there costs nothing while nobody types. An edit made from outside
//! the editor asks the app for a frame, through the [`Wake`] the interpreter
//! gives the documents when an editor first shows one, so the editor draws
//! it; an edit the editor made is drawn in the frame it was made in.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::Wake;

use super::buffer::Buffer;
use super::highlight::Highlighter;

/// What changed, and when, for whoever waits.
#[derive(Default)]
struct Pending {
    /// Counts up with each change of any document.
    serial: u64,
    /// The serial of each document's last change.
    changed: HashMap<Arc<str>, u64>,
    /// Set when the documents are dropped by their app, so a waiter stops.
    stopped: bool,
}

/// What the documents and their followers share.
#[derive(Default)]
struct Hub {
    revision: AtomicU64,
    pending: Mutex<Pending>,
    cond: Condvar,
    wake: Mutex<Option<Wake>>,
}

impl Hub {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        // Every change to it is a few assignments of whole values.
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn note(&self, key: &Arc<str>) {
        let mut p = self.pending();
        p.serial += 1;
        let serial = p.serial;
        p.changed.insert(Arc::clone(key), serial);
        drop(p);
        self.cond.notify_all();
    }

    fn frame(&self) {
        self.revision.fetch_add(1, Ordering::Release);
        if let Some(wake) = self
            .wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            wake.frame();
        }
    }
}

/// One document: a [`Buffer`] under a lock, named by its key.
pub struct Document {
    key: Arc<str>,
    buffer: Mutex<Buffer>,
    hub: Arc<Hub>,
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// A copy of a document's text and state, for a thread that works on it
/// without holding the lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The version the text is.
    pub version: u64,
    /// The text, as it would be saved.
    pub text: String,
    /// Whether it differs from what was last saved.
    pub modified: bool,
}

impl Document {
    /// The key it was opened under.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    fn lock(&self) -> MutexGuard<'_, Buffer> {
        // A panic inside an edit leaves the buffer as the last whole change
        // left it: every change is one splice of lines.
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the buffer.
    pub fn read<R>(&self, f: impl FnOnce(&Buffer) -> R) -> R {
        f(&self.lock())
    }

    /// Changes the buffer from outside the editor: whoever follows the
    /// documents hears of it when its text or saved state changed, and the
    /// editor showing it draws it in the next frame.
    pub fn update<R>(&self, f: impl FnOnce(&mut Buffer) -> R) -> R {
        let (r, changed) = self.change(f);
        if changed {
            self.hub.note(&self.key);
        }
        self.hub.frame();
        r
    }

    /// Changes the buffer from the editor that shows it: the change is drawn
    /// in the frame it was made in, so no frame is asked for.
    #[doc(hidden)]
    pub fn update_in_view<R>(&self, f: impl FnOnce(&mut Buffer) -> R) -> R {
        let (r, changed) = self.change(f);
        if changed {
            self.hub.note(&self.key);
        }
        r
    }

    fn change<R>(&self, f: impl FnOnce(&mut Buffer) -> R) -> (R, bool) {
        let mut buffer = self.lock();
        let (version, modified) = (buffer.version(), buffer.modified());
        let r = f(&mut buffer);
        let changed = buffer.version() != version || buffer.modified() != modified;
        (r, changed)
    }

    /// A copy of its text and state.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let buffer = self.lock();
        Snapshot {
            version: buffer.version(),
            text: buffer.to_text(),
            modified: buffer.modified(),
        }
    }
}

/// The documents of an app, by key.
pub struct Documents {
    docs: Mutex<HashMap<Arc<str>, Arc<Document>>>,
    hub: Arc<Hub>,
}

impl Default for Documents {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Documents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Documents")
            .field("open", &self.docs().len())
            .finish()
    }
}

impl Drop for Documents {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Documents {
    /// No documents.
    #[must_use]
    pub fn new() -> Self {
        Self {
            docs: Mutex::new(HashMap::new()),
            hub: Arc::new(Hub::default()),
        }
    }

    fn docs(&self) -> MutexGuard<'_, HashMap<Arc<str>, Arc<Document>>> {
        self.docs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The document open under `key`, or a new one holding `text`, coloured
    /// by `highlighter`. A document already open keeps its text, with any
    /// change not saved: opening it again is how an app shows it again.
    pub fn open(
        &self,
        key: &str,
        text: &str,
        highlighter: Option<Arc<dyn Highlighter>>,
    ) -> Arc<Document> {
        let mut docs = self.docs();
        if let Some(doc) = docs.get(key) {
            return Arc::clone(doc);
        }
        let key: Arc<str> = Arc::from(key);
        let doc = Arc::new(Document {
            key: Arc::clone(&key),
            buffer: Mutex::new(Buffer::new(text, highlighter)),
            hub: Arc::clone(&self.hub),
        });
        docs.insert(Arc::clone(&key), Arc::clone(&doc));
        drop(docs);
        self.hub.note(&key);
        self.hub.frame();
        doc
    }

    /// The document open under `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Arc<Document>> {
        self.docs().get(key).map(Arc::clone)
    }

    /// Closes the document under `key`, and gives it back.
    pub fn close(&self, key: &str) -> Option<Arc<Document>> {
        let doc = self.docs().remove(key)?;
        self.hub.note(&doc.key);
        self.hub.frame();
        Some(doc)
    }

    /// The keys of the open documents.
    #[must_use]
    pub fn keys(&self) -> Vec<Arc<str>> {
        self.docs().keys().map(Arc::clone).collect()
    }

    /// Gives the documents the handle that asks the app for a frame.
    pub fn set_wake(&self, wake: Wake) {
        *self.hub.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }

    /// Whether they have a handle that asks for a frame.
    #[must_use]
    pub fn has_wake(&self) -> bool {
        self.hub
            .wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// External edits also include selection and style changes that do not
    /// alter the text serial. Each window tracks its own last painted revision.
    #[must_use]
    pub fn frame_revision(&self) -> u64 {
        self.hub.revision.load(Ordering::Acquire)
    }

    /// The serial of the last change.
    #[must_use]
    pub fn serial(&self) -> u64 {
        self.hub.pending().serial
    }

    /// Sleeps until a document changes after serial `seen`, or until
    /// `timeout` when one is given, and gives the serial then with the keys
    /// changed since `seen`. Gives `None` once the documents are stopped.
    #[must_use]
    pub fn wait(&self, seen: u64, timeout: Option<Duration>) -> Option<(u64, Vec<Arc<str>>)> {
        let mut p = self.hub.pending();
        while p.serial <= seen && !p.stopped {
            p = match timeout {
                Some(t) => {
                    let (guard, result) = self
                        .hub
                        .cond
                        .wait_timeout(p, t)
                        .unwrap_or_else(PoisonError::into_inner);
                    // A change made as the time ran out is still told.
                    if result.timed_out() && guard.serial <= seen {
                        return Some((guard.serial, Vec::new()));
                    }
                    guard
                }
                None => self
                    .hub
                    .cond
                    .wait(p)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
        if p.stopped {
            return None;
        }
        let keys = p
            .changed
            .iter()
            .filter(|(_, s)| **s > seen)
            .map(|(k, _)| Arc::clone(k))
            .collect();
        Some((p.serial, keys))
    }

    /// Stops every waiter: what an app does when it is done with them.
    pub fn stop(&self) {
        self.hub.pending().stopped = true;
        self.hub.cond.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::text::Pos;

    #[test]
    fn opening_twice_keeps_what_was_typed() {
        let docs = Documents::new();
        let a = docs.open("a.byd", "one", None);
        a.update(|b| b.edit(&[(Pos::new(0, 3), Pos::new(0, 3), "!")], None));
        let again = docs.open("a.byd", "something else", None);
        assert_eq!(again.snapshot().text, "one!");
        assert!(again.snapshot().modified);
    }

    #[test]
    fn a_waiter_hears_which_document_changed() {
        let docs = Arc::new(Documents::new());
        let doc = docs.open("x", "", None);
        let seen = docs.serial();
        let waiter = {
            let docs = Arc::clone(&docs);
            std::thread::spawn(move || docs.wait(seen, None))
        };
        doc.update(|b| b.edit(&[(Pos::new(0, 0), Pos::new(0, 0), "a")], None));
        let (serial, keys) = waiter.join().unwrap().unwrap();
        assert!(serial > seen);
        assert_eq!(keys, vec![Arc::from("x")]);
        // A read changes nothing and wakes nobody.
        assert_eq!(
            docs.wait(serial, Some(Duration::from_millis(10))),
            Some((serial, Vec::new()))
        );
        docs.stop();
        assert_eq!(docs.wait(serial, None), None);
    }
}
