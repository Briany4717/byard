//! `Files`: what is in a file or a directory, now and whenever it changes, and
//! writing one whole (RFC-0083 §5).

use std::sync::Arc;
use std::time::Duration;

use byard_core::bridge::{HostValue, Stream};
use byard_macro::{IntoHostValue, byard_controller};
use byard_project::desktop::DesktopConfig;

use crate::ServiceError;
use crate::paths::{Allowed, open};
use crate::shared::{Say, Sources};

mod read;
mod watch;

use read::Seen;
use watch::Watcher;

/// Changes that come this close together are one.
const TOGETHER: Duration = Duration::from_millis(50);

/// Something in a directory.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct Entry {
    /// Its name again: what a `for` can have as its `key`.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether it is a directory.
    pub dir: bool,
    /// How many bytes it has.
    pub size: i64,
    /// When it last changed, in the local time, as `now()` writes it.
    pub modified: String,
}

/// What a JSON file says.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct JsonFile {
    /// The last value that could be read. `none` until there is one.
    pub value: HostValue,
    /// What is wrong with the file now. `none` when nothing is.
    pub problem: Option<String>,
}

/// Files and directories, inside what `[desktop.files]` allows.
#[byard_controller]
#[derive(Clone)]
pub struct Files {
    shared: Arc<Shared>,
}

struct Shared {
    read: Allowed,
    write: Allowed,
    texts: Sources<String, Seen<Arc<str>>>,
    values: Sources<String, Read>,
    listings: Sources<String, Seen<Arc<[Entry]>>>,
    watcher: Watcher,
}

/// A JSON file as its source knows it.
#[derive(PartialEq)]
struct Read {
    value: Arc<HostValue>,
    problem: Option<Arc<str>>,
}

#[byard_controller(needs("files"))]
impl Files {
    /// A file's text, now and whenever it changes. `none` while there is no
    /// such file.
    #[byard(state)]
    async fn text(&self, path: String) -> Result<impl Stream<Item = Option<String>>, ServiceError> {
        self.may_read(&path).await?;
        let source = self.source(&path);
        let texts = self
            .shared
            .texts
            .follow(path, |say| source.tell(read::text, say));
        Ok(texts.each(|seen| seen.there().map(|text| String::from(&**text))))
    }

    /// The value of a JSON file, now and whenever it changes: the last one that
    /// could be read, and what is wrong with the file now.
    #[byard(state)]
    async fn json(&self, path: String) -> Result<impl Stream<Item = JsonFile>, ServiceError> {
        self.may_read(&path).await?;
        let source = self.source(&path);
        let values = self.shared.values.follow(path, |say| source.tell_json(say));
        // A message is its reader's own, all of it.
        Ok(values.each(|read| JsonFile {
            value: HostValue::clone(&read.value),
            problem: read
                .problem
                .as_ref()
                .map(|problem| String::from(&**problem)),
        }))
    }

    /// What a directory holds, by name, now and whenever it changes. `none`
    /// while there is no such directory.
    #[byard(state)]
    async fn dir(
        &self,
        path: String,
    ) -> Result<impl Stream<Item = Option<Vec<Entry>>>, ServiceError> {
        self.may_read(&path).await?;
        let source = self.source(&path);
        let listings = self
            .shared
            .listings
            .follow(path, |say| source.tell(read::listing, say));
        Ok(listings.each(|seen| seen.there().map(|entries| Vec::from(&**entries))))
    }

    /// Replaces a file, whole or not at all. The directories on the way to it
    /// are made.
    #[byard(complete)]
    async fn write(&self, path: String, text: String) -> Result<(), ServiceError> {
        let shared = Arc::clone(&self.shared);
        apart(move || {
            let real = shared.write.check(&path)?;
            open::replace(&real.path, text.as_bytes())
                .map_err(|e| ServiceError::refused(format!("`{path}` was not written: {e}")))
        })
        .await
    }
}

impl Files {
    /// The service with what `config` allows. Paths with no place of their own
    /// start from `project`.
    #[must_use]
    pub fn new(config: &DesktopConfig, project: &std::path::Path) -> Self {
        Self {
            shared: Arc::new(Shared {
                read: Allowed::new(&config.read, "[desktop.files] read", project),
                write: Allowed::new(&config.write, "[desktop.files] write", project),
                texts: Sources::default(),
                values: Sources::default(),
                listings: Sources::default(),
                watcher: Watcher::default(),
            }),
        }
    }

    /// The first check, whose refusal is the call's `err`. The source checks
    /// again before each reading.
    async fn may_read(&self, path: &str) -> Result<(), ServiceError> {
        let shared = Arc::clone(&self.shared);
        let path = String::from(path);
        apart(move || shared.read.check(&path).map(drop)).await
    }

    fn source(&self, path: &str) -> Source {
        Source {
            shared: Arc::clone(&self.shared),
            path: path.into(),
        }
    }
}

/// Runs `work`, which waits for a disk, off the pool's own threads.
async fn apart<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ServiceError> + Send + 'static,
) -> Result<T, ServiceError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(ServiceError::refused(e.to_string())))
}

/// A path that is watched and read again when something on the way to it
/// changes.
struct Source {
    shared: Arc<Shared>,
    path: Arc<str>,
}

impl Source {
    /// Says what `look` finds, now and after each change.
    async fn tell<T: PartialEq + Send + 'static>(
        self,
        look: fn(&std::path::Path) -> Seen<T>,
        say: Say<Seen<T>>,
    ) {
        self.follow(look, |seen| {
            // The value has no place for a problem, so the terminal has it.
            if let Seen::Problem(problem) = &seen {
                eprintln!("byard: Files: `{}`: {problem}", self.path);
            }
            say.tell(seen);
        })
        .await;
    }

    /// Says the last value that could be read, and what is wrong now.
    async fn tell_json(self, say: Say<Read>) {
        let mut last = Arc::new(HostValue::Unit);
        self.follow(read::json, |seen| {
            let problem = match seen {
                Seen::There(value) => {
                    last = Arc::new(value);
                    None
                }
                Seen::Missing => Some(format!("`{}` does not exist", self.path)),
                Seen::Problem(problem) => Some(format!("`{}`: {problem}", self.path)),
            };
            say.tell(Read {
                value: Arc::clone(&last),
                problem: problem.map(Arc::from),
            });
        })
        .await;
    }

    async fn follow<T: Send + 'static>(
        &self,
        look: fn(&std::path::Path) -> Seen<T>,
        mut found: impl FnMut(Seen<T>),
    ) {
        let mut watch = self.shared.watcher.watch();
        loop {
            let shared = Arc::clone(&self.shared);
            let path = Arc::clone(&self.path);
            let looked = tokio::task::spawn_blocking(move || {
                // What is watched is decided before what is read, so a change
                // while it is read is another change, and not a lost one.
                let seen = match watch.settle(|| shared.read.check(&path)) {
                    Ok(real) if real.exists => look(&real.path),
                    Ok(_) => Seen::Missing,
                    Err(e) => Seen::Problem(e.to_string()),
                };
                (watch, seen)
            })
            .await;
            let Ok((back, seen)) = looked else {
                // The program is ending.
                return;
            };
            watch = back;
            found(seen);
            watch.changed().await;
            tokio::time::sleep(TOGETHER).await;
        }
    }
}

#[cfg(test)]
mod tests;
