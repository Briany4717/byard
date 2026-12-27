//! Where Iris learns which apps are running, and how it reaches one: the
//! boundary between Iris and the inspect protocol.
//!
//! [`AppSource`] is all the rest of Iris knows of it. The one source a
//! person uses is [`DiscoverySource`], which reads the discovery directory of
//! RFC-0077 §1 through the protocol crate (`byard-inspect-protocol`), watches
//! it, and connects to the endpoint an app lists with the protocol's client.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use byard_inspect_protocol::{
    Client, ClientHello, ClientReader, ClientWriter, Found, PROTOCOL, discovery,
};

use crate::words::{self, Arg, Language};

/// A running app, as its discovery file describes it.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct RunningApp {
    /// The file's name without `.json`, `stockroom-48211`: unique among
    /// the apps running now.
    pub key: String,
    /// The app's name.
    pub app: String,
    /// Its process id.
    pub pid: i64,
    /// The Byard version it was built with.
    pub byard: String,
    /// The protocol it speaks, `1.0`.
    pub protocol: String,
    /// Whether this Iris speaks it: the majors are equal.
    pub compatible: bool,
    /// The folder of its project.
    pub project: String,
    /// The same folder as the views show it.
    pub folder: String,
    /// Its entry file, relative to the project folder.
    pub entry: String,
    /// The endpoint an inspect client connects to.
    pub endpoint: String,
}

impl RunningApp {
    /// The app a discovery file found by the protocol crate describes.
    #[must_use]
    pub fn from_found(found: &Found) -> Self {
        let d = &found.discovery;
        // As a project is opened, so an app is known for one of the project
        // that is open: a folder reached through a link has two names.
        let given = Path::new(&d.project);
        let project = given.canonicalize().unwrap_or_else(|_| given.to_path_buf());
        Self {
            key: found
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .map_or_else(|| discovery::file_stem(&d.app, d.pid), str::to_owned),
            app: d.app.clone(),
            pid: i64::from(d.pid),
            byard: d.byard.clone(),
            protocol: d.protocol.to_string(),
            compatible: d.protocol.major == PROTOCOL.major,
            folder: crate::tree::shown(&project),
            project: project.to_string_lossy().into_owned(),
            entry: d.entry.clone(),
            endpoint: d.endpoint.clone(),
        }
    }
}

/// What a look at the discovery directory found.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Listing {
    /// The apps running now, by name and then pid.
    pub apps: Vec<RunningApp>,
    /// One line for each file that could not be read, or the reason the
    /// directory itself could not be.
    pub problems: Vec<String>,
}

/// A connection to a running app after the handshake: the half that waits
/// for its messages, and the half that sends to it.
#[derive(Debug)]
pub struct Link {
    /// Reads what the app sends.
    pub reader: ClientReader,
    /// Sends requests to the app.
    pub writer: ClientWriter,
}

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

    /// Connects to the running app `key` names (a [`RunningApp::key`]) and
    /// runs the handshake with `hello`.
    ///
    /// # Errors
    ///
    /// A line saying why it could not: the app is not listed any more, or
    /// its endpoint did not answer as an inspect server does.
    fn attach(&self, key: &str, hello: &ClientHello) -> Result<Link, String>;
}

/// The callback a watching source calls; it may be called from any thread,
/// and more often than the listing changes.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// What a source without a directory says.
const NO_DIRECTORY: &str = "no directory for running apps on this system";

/// The running apps of this user, from the discovery directory.
#[derive(Debug, Clone)]
pub struct DiscoverySource {
    /// The directory, or `None` on a system that has none.
    dir: Option<PathBuf>,
    /// Shared flag saying whether Iris currently speaks Spanish.
    language: OnceLock<Arc<AtomicBool>>,
}

impl DiscoverySource {
    /// The source for this user's discovery directory, where apps list
    /// themselves ([`discovery::discovery_dir`]).
    #[must_use]
    pub fn for_user() -> Self {
        Self {
            dir: discovery::discovery_dir(),
            language: OnceLock::new(),
        }
    }

    /// The source for the discovery directory `dir`.
    #[must_use]
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
            language: OnceLock::new(),
        }
    }

    /// A source on a system with no discovery directory.
    #[must_use]
    pub const fn nowhere() -> Self {
        Self {
            dir: None,
            language: OnceLock::new(),
        }
    }

    /// Follows the shared language flag for user-facing error messages.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.language.set(is_spanish);
    }

    fn lang(&self) -> Language {
        match self.language.get() {
            Some(flag) if flag.load(Ordering::Relaxed) => Language::Es,
            _ => Language::En,
        }
    }

    /// The directory read, after making it if it does not exist and checking
    /// it can be trusted: a directory another user could write to could list
    /// an endpoint that is not an app's.
    fn ready(&self) -> Result<&Path, String> {
        let lang = self.lang();
        let dir = self
            .dir
            .as_deref()
            .ok_or_else(|| words::tr(lang, NO_DIRECTORY))?;
        discovery::prepare_dir(dir).map_err(|e| {
            let shown = dir.display().to_string();
            let error = e.to_string();
            words::say(
                lang,
                "the directory {dir} {error}",
                &[
                    ("dir", Arg::from(shown.as_str())),
                    ("error", Arg::from(error.as_str())),
                ],
            )
        })?;
        Ok(dir)
    }

    /// The apps in the directory, and a line for each file that is not a
    /// discovery file.
    fn scan(&self) -> Result<discovery::Scan, String> {
        let lang = self.lang();
        let dir = self.ready()?;
        discovery::scan(dir).map_err(|e| {
            let shown = dir.display().to_string();
            let error = e.to_string();
            words::say(
                lang,
                "cannot read {dir}: {error}",
                &[
                    ("dir", Arg::from(shown.as_str())),
                    ("error", Arg::from(error.as_str())),
                ],
            )
        })
    }
}

impl AppSource for DiscoverySource {
    fn list(&self) -> Listing {
        match self.scan() {
            Ok(scan) => Listing {
                apps: scan.found.iter().map(RunningApp::from_found).collect(),
                problems: scan.problems.iter().map(ToString::to_string).collect(),
            },
            Err(problem) => Listing {
                apps: Vec::new(),
                problems: vec![problem],
            },
        }
    }

    fn attach(&self, key: &str, hello: &ClientHello) -> Result<Link, String> {
        let lang = self.lang();
        let scan = self.scan()?;
        let found = scan
            .found
            .iter()
            .find(|f| RunningApp::from_found(f).key == key)
            .ok_or_else(|| {
                words::say(
                    lang,
                    "{key} is not running any more",
                    &[("key", Arg::from(key))],
                )
            })?;
        let app = &found.discovery.app;
        let cannot_attach = |e: &dyn std::fmt::Display| {
            let error = e.to_string();
            words::say(
                lang,
                "cannot attach to {app}: {error}",
                &[
                    ("app", Arg::from(app.as_str())),
                    ("error", Arg::from(error.as_str())),
                ],
            )
        };
        let client = Client::attach(&found.discovery, hello).map_err(|e| cannot_attach(&e))?;
        let (reader, writer) = client.split().map_err(|e| cannot_attach(&e))?;
        Ok(Link { reader, writer })
    }

    fn watch(&self, changed: Notify) -> Result<Box<dyn Send>, String> {
        use notify::Watcher;
        let lang = self.lang();
        let dir = self.ready()?;
        let cannot_watch = |e: &dyn std::fmt::Display| {
            let shown = dir.display().to_string();
            let error = e.to_string();
            words::say(
                lang,
                "cannot watch {dir}: {error}",
                &[
                    ("dir", Arg::from(shown.as_str())),
                    ("error", Arg::from(error.as_str())),
                ],
            )
        };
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
            .map_err(|e| cannot_watch(&e))?;
        watcher
            .watch(dir, notify::RecursiveMode::NonRecursive)
            .map_err(|e| cannot_watch(&e))?;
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
