//! Watching on Linux: one inotify descriptor, read by one task of the pool.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use rustix::fd::OwnedFd;
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use tokio::io::unix::AsyncFd;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::{Names, Readers, forget, lock, note, tell};
use crate::shared::spawn;

/// What happens to a name in a directory: it is made, goes, or is written by
/// another way than the file that was there. A file written in place is told
/// by a watch on the file, so what its neighbours write wakes nobody.
const NAMES: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF);

/// What happens to a file, or inside a directory that is listed.
const INSIDE: WatchFlags = NAMES
    .union(WatchFlags::MODIFY)
    .union(WatchFlags::ATTRIB)
    .union(WatchFlags::CLOSE_WRITE);

pub(super) struct System {
    inotify: Arc<AsyncFd<OwnedFd>>,
    /// The places watched, by the kernel's number for each.
    places: HashMap<i32, (PathBuf, Readers)>,
    reader: Option<AbortHandle>,
}

impl System {
    pub fn start() -> io::Result<Arc<Mutex<Self>>> {
        let inotify = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
        let inotify = Arc::new(AsyncFd::new(inotify)?);
        let system = Arc::new(Mutex::new(Self {
            inotify: Arc::clone(&inotify),
            places: HashMap::new(),
            reader: None,
        }));
        let reader = spawn(read(inotify, Arc::downgrade(&system)));
        lock(&system).reader = Some(reader.abort_handle());
        Ok(system)
    }

    /// Tells `told` of what happens to `names` in `place`.
    pub fn add(&mut self, place: &Path, names: &Names, told: &Arc<Notify>) -> io::Result<()> {
        let what = match names {
            Names::Some(_) => NAMES | WatchFlags::ONLYDIR,
            Names::All => INSIDE,
        };
        // Added to what others asked of the same directory, and never through a
        // link: `place` had none.
        let how = what | WatchFlags::MASK_ADD | WatchFlags::DONT_FOLLOW;
        let number = inotify::add_watch(&*self.inotify, place, how)?;
        let (_, readers) = self
            .places
            .entry(number)
            .or_insert_with(|| (place.into(), Readers::new()));
        note(readers, names, told);
        Ok(())
    }

    pub fn remove(&mut self, place: &Path, told: &Arc<Notify>) {
        self.remove_matching(told, |at| at == place);
    }

    pub fn remove_matching(&mut self, told: &Arc<Notify>, matches: impl Fn(&Path) -> bool) {
        let inotify = &self.inotify;
        self.places.retain(|number, (at, readers)| {
            let kept = !matches(at) || forget(readers, told);
            if !kept {
                // An error is a directory that is gone, and its watch with it.
                let _ = inotify::remove_watch(&**inotify, *number);
            }
            kept
        });
    }

    fn event(&mut self, event: &inotify::Event<'_>) {
        let what = event.events();
        if what.contains(ReadFlags::QUEUE_OVERFLOW) {
            // Some were lost: everyone looks again.
            for (_, readers) in self.places.values() {
                tell(readers, None);
            }
            return;
        }
        let Some((_, readers)) = self.places.get(&event.wd()) else {
            return;
        };
        let name = event.file_name().map(|n| OsStr::from_bytes(n.to_bytes()));
        tell(readers, name);
        if what.contains(ReadFlags::IGNORED) {
            self.places.remove(&event.wd());
        }
    }
}

impl Drop for System {
    fn drop(&mut self) {
        if let Some(reader) = &self.reader {
            reader.abort();
        }
    }
}

async fn read(inotify: Arc<AsyncFd<OwnedFd>>, system: Weak<Mutex<System>>) {
    let mut space = [MaybeUninit::uninit(); 4096];
    loop {
        let Ok(mut ready) = inotify.readable().await else {
            return;
        };
        let Some(system) = system.upgrade() else {
            return;
        };
        let mut system = lock(&system);
        let mut events = inotify::Reader::new(&*inotify, &mut space);
        loop {
            match events.next() {
                Ok(event) => system.event(&event),
                Err(rustix::io::Errno::INTR) => {}
                Err(rustix::io::Errno::AGAIN) => {
                    ready.clear_ready();
                    break;
                }
                Err(_) => return,
            }
        }
    }
}
