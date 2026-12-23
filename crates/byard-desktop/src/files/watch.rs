//! Being told that a path may name something else, or that what it names
//! changed.
//!
//! An editor saves by renaming a new file over the old one, so a watch on the
//! file would follow the old one away. What is watched is every directory in
//! which a name decides what the path means: each link on the way, and the
//! thing itself.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use tokio::sync::Notify;

use crate::ServiceError;
use crate::paths::Real;

#[cfg(target_os = "linux")]
#[path = "inotify.rs"]
mod system;
#[cfg(not(target_os = "linux"))]
#[path = "events.rs"]
mod system;

use system::System;

/// One watcher for every service on this runtime, until the last watch goes.
pub(crate) struct Watcher;
type Running = HashMap<tokio::runtime::Id, Weak<Mutex<System>>>;

/// What tells one source that something changed.
pub(crate) struct Watch {
    system: io::Result<Arc<Mutex<System>>>,
    /// Told of each change.
    told: Arc<Notify>,
    /// What is watched for it now.
    places: HashMap<PathBuf, Names>,
}

/// Which names of a directory matter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Names {
    /// These.
    Some(Vec<OsString>),
    /// All, with what happens inside each.
    All,
}

impl Names {
    /// Whether something that happened to `name`, or to the directory itself
    /// for `None`, matters.
    fn matter(&self, name: Option<&OsStr>) -> bool {
        match (self, name) {
            (Self::Some(names), Some(name)) => names.iter().any(|n| n == name),
            _ => true,
        }
    }
}

/// Who is told of what happens in one directory, or to one file.
type Readers = Vec<(Arc<Notify>, Names)>;

fn tell(readers: &Readers, name: Option<&OsStr>) {
    for (told, names) in readers {
        if names.matter(name) {
            told.notify_one();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Watcher {
    /// A watch on nothing yet. Called on the pool, where it runs.
    pub fn watch() -> Watch {
        Self::listening(Arc::default())
    }

    pub(crate) fn listening(told: Arc<Notify>) -> Watch {
        static ALL: std::sync::LazyLock<Mutex<Running>> = std::sync::LazyLock::new(Mutex::default);
        let mut all = lock(&ALL);
        all.retain(|_, weak| weak.strong_count() > 0);
        let running = all
            .entry(tokio::runtime::Handle::current().id())
            .or_default();
        let system = match running.upgrade() {
            Some(system) => Ok(system),
            None => System::start(),
        };
        if let Ok(system) = &system {
            *running = Arc::downgrade(system);
        }
        Watch {
            system,
            told,
            places: HashMap::new(),
        }
    }
}

impl Watch {
    /// What `check` says the path names, once that is what is watched: a change
    /// from then on is told.
    pub fn settle(
        &mut self,
        check: impl Fn() -> Result<Real, ServiceError>,
    ) -> Result<Real, ServiceError> {
        // Each round is one change that came between a look and the watch, so
        // a path that never settles is one that never stops changing.
        for _ in 0..16 {
            let real = check()?;
            self.on(&real).map_err(|e| {
                ServiceError::refused(format!("it cannot be watched, so it is not shown: {e}"))
            })?;
            if check()? == real {
                return Ok(real);
            }
        }
        check()
    }

    /// Watches `real` and nothing else.
    fn on(&mut self, real: &Real) -> io::Result<()> {
        let system = match &self.system {
            Ok(system) => system,
            Err(e) => return Err(io::Error::new(e.kind(), e.to_string())),
        };
        let mut places: HashMap<PathBuf, Names> = HashMap::new();
        for spot in &real.spots {
            let names = places
                .entry(PathBuf::from(&spot.dir))
                .or_insert_with(|| Names::Some(Vec::new()));
            if let Names::Some(names) = names {
                names.push(OsString::from(&spot.name));
            }
        }
        if real.exists {
            places.insert(PathBuf::from(&real.path), Names::All);
        }
        if places == self.places {
            return Ok(());
        }
        let mut system = lock(system);
        for (place, names) in &places {
            if self.places.get(place) != Some(names) {
                match system.add(place, names, &self.told) {
                    // It went away since: the next look will say so.
                    Err(e) if crate::paths::missing(&e) => {}
                    added => added?,
                }
            }
        }
        for place in self.places.keys() {
            if !places.contains_key(place) {
                system.remove(place, &self.told);
            }
        }
        self.places = places;
        Ok(())
    }

    /// Add a nested directory. Its parent already observes replacement.
    #[cfg(all(feature = "apps", target_os = "linux"))]
    pub(crate) fn inside(&mut self, dir: &std::path::Path) -> io::Result<()> {
        let system = self
            .system
            .as_ref()
            .map_err(|e| io::Error::from(e.kind()))?;
        lock(system).add(dir, &Names::All, &self.told)?;
        self.places.insert(dir.into(), Names::All);
        Ok(())
    }

    /// Returns when something changed since the last time it did.
    pub async fn changed(&self) {
        self.told.notified().await;
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Ok(system) = &self.system {
            let mut system = lock(system);
            #[cfg(target_os = "linux")]
            system.remove_matching(&self.told, |place| self.places.contains_key(place));
            #[cfg(not(target_os = "linux"))]
            for place in self.places.keys() {
                system.remove(place, &self.told);
            }
        }
    }
}

/// Puts `told` among `readers`, with `names` in place of what it had.
fn note(readers: &mut Readers, names: &Names, told: &Arc<Notify>) {
    let names = match names {
        Names::Some(names) => Names::Some(names.iter().map(OsString::from).collect()),
        Names::All => Names::All,
    };
    match readers.iter_mut().find(|(who, _)| Arc::ptr_eq(who, told)) {
        Some(reader) => reader.1 = names,
        None => readers.push((Arc::clone(told), names)),
    }
}

/// Takes `told` from the readers of `place`, and says whether it had others.
fn forget(readers: &mut Readers, told: &Arc<Notify>) -> bool {
    readers.retain(|(who, _)| !Arc::ptr_eq(who, told));
    !readers.is_empty()
}
