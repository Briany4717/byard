//! Watching on macOS and Windows, with what the system has for it. Both tell a
//! thread, and there is one for all the watches of the program.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher as _};
use tokio::sync::Notify;

use super::{Names, Readers, forget, lock, note, tell};

/// Who is told of what happens to a place, or to a name in it. Its lock is
/// never held while the watcher is asked for something: that waits for the
/// thread that takes it.
type Places = Arc<Mutex<HashMap<PathBuf, Readers>>>;

pub(super) struct System {
    watcher: RecommendedWatcher,
    places: Places,
    /// The directories the system watches.
    watched: HashSet<PathBuf>,
}

impl System {
    pub fn start() -> io::Result<Arc<Mutex<Self>>> {
        let places = Places::default();
        let told = Arc::clone(&places);
        let watcher = notify::recommended_watcher(move |event| {
            tell_of(&lock(&told), &event);
        })
        .map_err(io::Error::other)?;
        Ok(Arc::new(Mutex::new(Self {
            watcher,
            places,
            watched: HashSet::new(),
        })))
    }

    /// Tells `told` of what happens to `names` in `place`.
    pub fn add(&mut self, place: &Path, names: &Names, told: &Arc<Notify>) -> io::Result<()> {
        note(
            lock(&self.places).entry(place.into()).or_default(),
            names,
            told,
        );
        // A file is told of by the directory it is in, which is watched too.
        if self.watched.contains(place) || !place.is_dir() {
            return Ok(());
        }
        self.watcher
            .watch(place, RecursiveMode::NonRecursive)
            .map_err(io::Error::other)?;
        self.watched.insert(place.into());
        self.started_again(told);
        Ok(())
    }

    pub fn remove(&mut self, place: &Path, told: &Arc<Notify>) {
        let read = {
            let mut places = lock(&self.places);
            let read = places
                .get_mut(place)
                .is_some_and(|readers| forget(readers, told));
            if !read {
                places.remove(place);
            }
            read
        };
        if !read && self.watched.remove(place) {
            // An error is a directory that is gone, and its watch with it.
            let _ = self.watcher.unwatch(place);
            self.started_again(told);
        }
    }

    /// macOS has one stream for all the places and begins it again for each
    /// new one, without what happened in between: the others look again.
    fn started_again(&self, by: &Arc<Notify>) {
        if !cfg!(target_os = "macos") {
            return;
        }
        for (told, _) in lock(&self.places).values().flatten() {
            if !Arc::ptr_eq(told, by) {
                told.notify_one();
            }
        }
    }
}

fn tell_of(places: &HashMap<PathBuf, Readers>, event: &notify::Result<Event>) {
    let paths = match event {
        Ok(event) if !event.need_rescan() => &event.paths,
        // Something was lost: everyone looks again.
        _ => {
            for readers in places.values() {
                tell(readers, None);
            }
            return;
        }
    };
    for path in paths {
        if let Some(readers) = places.get(path) {
            tell(readers, None);
        }
        if let (Some(dir), Some(name)) = (path.parent(), path.file_name())
            && let Some(readers) = places.get(dir)
        {
            tell(readers, Some(name));
        }
    }
}
