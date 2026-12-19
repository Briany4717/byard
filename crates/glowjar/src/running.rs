//! Where Glowjar learns which apps are running: the boundary the inspect
//! client plugs into.
//!
//! [`AppSource`] is all the rest of Glowjar knows of it. Today the one
//! source is [`DiscoverySource`], which reads the discovery directory of
//! RFC-0077 §1 and watches it; the inspect client (issue G06) connects to the
//! endpoints a listing names, and reports through the same trait when one of
//! them goes away.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::discovery::{self, Listing};

/// How often the apps of a non-empty listing are checked for a process that
/// died without removing its file (a crash, `kill -9`). An empty listing is
/// never checked: nothing is running, so nothing wakes.
pub const RECHECK: Duration = Duration::from_secs(2);

/// Something that knows which apps are running.
pub trait AppSource: Send + Sync {
    /// The apps running now.
    fn list(&self) -> Listing;

    /// Starts telling `changed` each time the listing may have changed, for
    /// as long as the returned value is kept. A source that cannot watch
    /// says why; the caller then lists once and does not poll.
    ///
    /// # Errors
    ///
    /// A line saying why the source cannot be watched.
    fn watch(&self, changed: Notify) -> Result<Box<dyn Send>, String>;
}

/// The callback a watching source calls; it may be called from any thread,
/// and more often than the listing changes.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// The running apps of this user, from the discovery directory.
#[derive(Debug, Clone)]
pub struct DiscoverySource {
    /// The directory, or why there is none.
    dir: Result<PathBuf, discovery::DiscoveryError>,
}

impl DiscoverySource {
    /// The source for this user's discovery directory.
    #[must_use]
    pub fn for_user() -> Self {
        Self {
            dir: discovery::directory(),
        }
    }

    /// The source for the discovery directory `dir`.
    #[must_use]
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Ok(dir.into()),
        }
    }

    /// The directory read, after making it if it does not exist and checking
    /// it can be trusted.
    fn ready(&self) -> Result<&PathBuf, String> {
        let dir = self.dir.as_ref().map_err(ToString::to_string)?;
        discovery::prepare(dir).map_err(|e| e.to_string())?;
        Ok(dir)
    }
}

impl AppSource for DiscoverySource {
    fn list(&self) -> Listing {
        match self.ready() {
            Ok(dir) => discovery::scan(dir, &|pid| discovery::liveness(pid)),
            Err(problem) => Listing {
                apps: Vec::new(),
                problems: vec![problem],
            },
        }
    }

    fn watch(&self, changed: Notify) -> Result<Box<dyn Send>, String> {
        use notify::Watcher;
        let dir = self.ready()?;
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                // What the directory holds is read again after any event, not
                // inferred from it, so a watch error is answered the same way.
                // Reading a file is the one event that changes nothing.
                let relevant = match &event {
                    Ok(e) => !e.kind.is_access(),
                    Err(_) => true,
                };
                if relevant {
                    changed();
                }
            })
            .map_err(|e| format!("cannot watch {}: {e}", dir.display()))?;
        watcher
            .watch(dir, notify::RecursiveMode::NonRecursive)
            .map_err(|e| format!("cannot watch {}: {e}", dir.display()))?;
        Ok(Box::new(watcher))
    }
}

/// The listings of `source` as they change: the first at once, then one each
/// time it differs from the last.
///
/// Between changes the future waits on the watch, so with nothing running it
/// takes no time at all. While apps are listed it also lists again every
/// [`RECHECK`], to notice one that died without removing its file; that runs
/// on the pool and reaches the views only if the listing changed.
pub fn listings(source: Arc<dyn AppSource>) -> impl byard::Stream<Item = Listing> {
    byard::feed(move |tx| async move {
        let (wake, mut woken) = tokio::sync::mpsc::channel::<()>(1);
        let notify: Notify = Arc::new(move || {
            // A full channel already holds a wake-up; one is enough.
            let _ = wake.try_send(());
        });
        let watch = source.watch(notify);
        let mut last = source.list();
        // Without a watch the first listing is the only one, and it says why.
        let _watch = match watch {
            Ok(watch) => watch,
            Err(problem) => {
                // A directory that cannot be read says so once, not once for
                // the listing and again for the watch.
                if !last.problems.contains(&problem) {
                    last.problems.push(problem);
                }
                let _ = tx.send(last).await;
                return;
            }
        };
        // The listing sent is the view's; the one kept is what the next is
        // compared with.
        if tx.send(last.clone()).await.is_err() {
            return;
        }
        loop {
            if last.apps.is_empty() {
                if woken.recv().await.is_none() {
                    return;
                }
            } else {
                // A timeout is the recheck; a wake is a change.
                if let Ok(None) = tokio::time::timeout(RECHECK, woken.recv()).await {
                    return;
                }
            }
            // A file is written under a temporary name and renamed, so the
            // listing after any event is whole; events that arrive while it
            // is read are taken with it.
            while woken.try_recv().is_ok() {}
            let now = source.list();
            if now != last {
                if tx.send(now.clone()).await.is_err() {
                    return;
                }
                last = now;
            }
        }
    })
}

#[cfg(test)]
mod tests;
