//! Watches the open `.estela`, family `.toml`, or `.svg` file for changes made outside
//! Estela.
//!
//! The parent folder is watched non-recursively so atomic saves (delete or rename and
//! recreate) are always caught. Events are debounced until they pause for `SETTLE`.
//! Between changes nothing runs, and Estela's own saves are ignored because their bytes
//! match what was written.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use estela_core::eval::Evaluator;
use notify::{EventKind, RecursiveMode, Watcher};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::files::{self, Mark};
use crate::studio::{Inner, PendingDisk, Studio, path_copy};

/// How long the folder is quiet before the open file is read again: an editor often
/// writes a file in several steps.
const SETTLE: Duration = Duration::from_millis(90);

/// Watches the open file in `studio` and yields `true` whenever a disk change is
/// reloaded or raises a conflict.
pub fn changes(studio: Arc<Studio>) -> impl byard::Stream<Item = bool> {
    byard::feed(move |tx| async move {
        let (heard, mut events) = unbounded_channel();
        let watcher = notify::recommended_watcher(move |event| {
            if let Some(paths) = written(event) {
                let _ = heard.send(paths);
            }
        });
        let Ok(mut watcher) = watcher else {
            return;
        };
        let mut studio_changes = studio.watch();
        let mut watched_file: Option<PathBuf> = None;
        let mut watched_dir: Option<PathBuf> = None;

        loop {
            let next_file = studio.lock().watched.as_deref().map(path_copy);
            if next_file != watched_file {
                let next_dir = next_file.as_deref().and_then(Path::parent).map(path_copy);
                if next_dir != watched_dir {
                    if let Some(old) = watched_dir.take() {
                        let _ = watcher.unwatch(&old);
                    }
                    if let Some(dir) = next_dir.as_deref() {
                        if watcher.watch(dir, RecursiveMode::NonRecursive).is_ok() {
                            watched_dir = Some(path_copy(dir));
                        }
                    }
                }
                watched_file = next_file;
            }

            tokio::select! {
                first = events.recv() => {
                    let Some(paths) = gathered(first, &mut events).await else {
                        return;
                    };
                    let Some(target) = watched_file.as_deref() else {
                        continue;
                    };
                    if paths.iter().any(|p| same_target(target, p))
                        && check_disk(&studio, target)
                        && tx.send(true).await.is_err()
                    {
                        return;
                    }
                }
                changed = studio_changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        }
    })
}

/// Reads `target` again when it is another than what was last read from it or saved to
/// it. Says whether there is something new to show.
pub fn check_disk(studio: &Studio, target: &Path) -> bool {
    // It is not there in the middle of a save. It is heard of again when it is back.
    let Ok(mark) = Mark::at(target) else {
        return false;
    };
    let known = |i: &Inner| {
        i.watched.as_deref() != Some(target)
            || i.on_disk == Some(mark)
            || i.pending_disk.as_ref().is_some_and(|p| p.mark == mark)
    };
    let letters = {
        let mut i = studio.lock();
        if known(&i) {
            return false;
        }
        Arc::clone(i.session.evaluator().letters())
    };
    // Read with nothing held, since a large one takes a while.
    let read = files::open_marked(target, &mut Evaluator::new(letters));
    let mut i = studio.lock();
    if known(&i) {
        return false;
    }
    match read {
        Ok((opened, mark)) if i.session.is_changed() => {
            i.pending_disk = Some(PendingDisk {
                document: opened.document,
                mark,
            });
        }
        Ok((opened, mark)) => {
            i.still();
            i.on_disk = Some(mark);
            i.pending_disk = None;
            if !i.session.reload(opened.document, "Reload") {
                return false;
            }
            i.say(format!("Reloaded {}", files::stem(target)), false);
        }
        Err(why) => {
            i.on_disk = Some(mark);
            i.say(format!("It changed on disk, and {why}"), true);
        }
    }
    drop(i);
    studio.touch();
    true
}

/// The paths `event` says were written, made, renamed or removed.
fn written(event: notify::Result<notify::Event>) -> Option<Vec<PathBuf>> {
    use notify::event::{AccessKind, AccessMode};
    let event = event.ok()?;
    let closed = EventKind::Access(AccessKind::Close(AccessMode::Write));
    if event.kind.is_access() && event.kind != closed {
        return None;
    }
    (!event.paths.is_empty()).then_some(event.paths)
}

/// The paths `first` heard of and those after it until there was a pause, or `None`
/// once the sender is gone.
async fn gathered(
    first: Option<Vec<PathBuf>>,
    events: &mut UnboundedReceiver<Vec<PathBuf>>,
) -> Option<Vec<PathBuf>> {
    let mut paths = first?;
    while let Ok(Some(more)) = tokio::time::timeout(SETTLE, events.recv()).await {
        paths.extend(more);
    }
    Some(paths)
}

/// Whether `event_path` refers to the same file name in the same parent folder as
/// `target`, without requiring the file itself to exist at the moment of the event.
fn same_target(target: &Path, event_path: &Path) -> bool {
    if target == event_path {
        return true;
    }
    if target.file_name() != event_path.file_name() {
        return false;
    }
    match (target.parent(), event_path.parent()) {
        (Some(a), Some(b)) => {
            a == b
                || std::fs::canonicalize(a)
                    .ok()
                    .zip(std::fs::canonicalize(b).ok())
                    .is_some_and(|(ca, cb)| ca == cb)
        }
        _ => false,
    }
}
