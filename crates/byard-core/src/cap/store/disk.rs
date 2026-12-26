//! `Store` on a disk: one JSON file in the app's data directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::bridge::HostValue;

use super::{FILE_NAME, document, read_document};

/// Whether someone else may have written since the last look. Two processes
/// of one app may (`App`'s single instance is what an app that minds asks
/// for); reading the file again on every `get` would not make them take turns.
pub(super) const SHARED: bool = false;

/// The directory where the app named `app_id` keeps its data: the one
/// [`Store`](super::Store) writes its file in, and the place for any file an
/// app keeps beside it.
///
/// macOS `~/Library/Application Support/<app>`, with `dev.byard.` before an
/// `<app>` that is a name alone and no identifier of its own (`com.acme.notes`);
/// Linux `~/.local/share/<app>`; Windows `%APPDATA%\byard\<app>\data`. The
/// directory is not created; create it before writing (`Store` does so on its
/// first write).
///
/// `app_id` is the app's identity (RFC-0029 O5): the executable's name unless
/// the app sets `App::app_id`, and the project's name under `byard dev`. This
/// is the only place that turns an identity into a path, so a controller and
/// the `Store` cannot disagree about it.
///
/// Falls back to a `.byard` directory under the current working directory when
/// the OS reports no data dir (a sandbox, a service account).
#[must_use]
pub fn data_dir(app_id: &str) -> PathBuf {
    let named = |qualifier, maker| {
        directories::ProjectDirs::from(qualifier, maker, app_id)
            .map(|dirs| dirs.data_dir().to_path_buf())
    };
    let under_byard = named("dev", "byard");
    let dir = if cfg!(target_os = "macos") && app_id.contains('.') {
        let own = named("", "");
        if let (Some(own), Some(before)) = (&own, &under_byard) {
            moved(before, own);
        }
        own
    } else {
        under_byard
    };
    dir.unwrap_or_else(|| PathBuf::from(".byard").join(app_id))
}

/// Takes what an app kept at `before`, where an identifier had `dev.byard.`
/// before it, to `own`. One that has data in both keeps both, and reads `own`.
fn moved(before: &Path, own: &Path) {
    if !own.exists() && before.is_dir() {
        // Another process of the app may be doing the same, and then it is
        // done.
        let _ = std::fs::rename(before, own);
    }
}

/// Reads and parses the file, or an empty map if it is absent or unreadable.
///
/// Returns the diagnostic separately rather than logging it here, so the
/// decision about where a warning goes stays with the caller.
pub(super) async fn load(path: &Path) -> (BTreeMap<String, HostValue>, Option<String>) {
    let path = path.to_path_buf();
    // The read is blocking, so it goes to the blocking pool rather than
    // stalling an async worker.
    tokio::task::spawn_blocking(move || match std::fs::read_to_string(&path) {
        Ok(text) => read_document(&text, &path),
        // Absent is the ordinary first-run case, not a problem to report.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (BTreeMap::new(), None),
        Err(e) => (
            BTreeMap::new(),
            Some(format!("could not read {}: {e}", path.display())),
        ),
    })
    .await
    .unwrap_or_else(|_| (BTreeMap::new(), Some("the store load task failed".into())))
}

/// Writes `map` over the file, atomically.
pub(super) async fn save(path: &Path, map: &BTreeMap<String, HostValue>) -> Result<(), String> {
    let (path, text) = (path.to_path_buf(), document(map));
    tokio::task::spawn_blocking(move || store_atomically(&path, &text))
        .await
        .map_err(|_| "the store write task failed".to_string())?
        .map_err(|e| format!("could not write the store: {e}"))
}

/// Monotonic per-write counter, so two writers in one process never pick the
/// same temporary name even when they are two independent
/// [`Store`](super::Store) values over one path (which the per-`Store` lock
/// does not cover).
static WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Writes `text` to `path` atomically: a temporary file in the same directory,
/// then a rename.
///
/// Same directory on purpose: a rename across filesystems is not atomic and
/// on some platforms is not a rename at all.
///
/// The temporary name is **unique per write**, not a fixed `.tmp` sibling. The
/// async `Mutex` serialises writers inside one `Store`; it does nothing about
/// two processes running the same app, or two `Store::at` values over one path.
/// Sharing a temporary name across those reintroduces exactly the race the
/// rename exists to prevent: both write the same file, the first rename moves
/// it away, and the second fails with `ENOENT` having lost its write. Process
/// id plus a counter is unique across both axes, and the file is removed on
/// the failure path so a crashed write leaves no litter.
fn store_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }

    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(FILE_NAME);
    let seq = WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()));

    std::fs::write(&temp, text)?;
    match rename_replacing(&temp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // The rename is the only step that can fail after the bytes are
            // down. Leaving the temporary file behind would accumulate one per
            // failed write, in the directory the app's user can see.
            let _ = std::fs::remove_file(&temp);
            Err(e)
        }
    }
}

/// Renames `temp` over `path`, retrying brief Windows sharing denials.
fn rename_replacing(temp: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        for attempt in 0..5 {
            match std::fs::rename(temp, path) {
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 4 => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                other => return other,
            }
        }
    }
    std::fs::rename(temp, path)
}
