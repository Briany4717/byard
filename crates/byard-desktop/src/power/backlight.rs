//! Sysfs backlight reading, optimistic overlay, write coalescing, and
//! zero-poll watching (RFC-0083 §7, §11).

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_core::bridge::Stream;
use tokio::sync::{oneshot, watch};

use crate::error::ServiceError;
use crate::power::Backlight;
use crate::power::parse::{copy_backlight, extract_screen_name, is_valid_backlight_id};
use crate::shared::{Say, Sources};

/// Default Linux sysfs directory containing backlight device subdirectories.
pub(super) const DEFAULT_SYSFS_BACKLIGHT: &str = "/sys/class/backlight";
/// Maximum number of backlight devices reported.
pub(super) const MAX_BACKLIGHTS: usize = 32;

/// Reads all valid backlight devices under `root`, sorted by `id`.
#[must_use]
pub(super) fn read_all_backlights(root: &Path) -> Vec<Backlight> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if out.len() >= MAX_BACKLIGHTS {
            break;
        }
        let Some(id) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if !is_valid_backlight_id(&id) {
            continue;
        }
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(max) = read_u32_file(&dir.join("max_brightness")).filter(|&v| v > 0) else {
            continue;
        };
        let actual = read_u32_file(&dir.join("actual_brightness"))
            .or_else(|| read_u32_file(&dir.join("brightness")));
        let Some(actual) = actual else {
            continue;
        };
        let level = (f64::from(actual.min(max)) / f64::from(max)).clamp(0.0, 1.0);
        let screen = fs::read_link(dir.join("device"))
            .ok()
            .and_then(|target| extract_screen_name(&target));
        out.push(Backlight { id, screen, level });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Reads and validates `max_brightness` for a single backlight device.
pub(super) fn read_max_brightness(root: &Path, id: &str) -> Result<u32, ServiceError> {
    if !is_valid_backlight_id(id) {
        return Err(ServiceError::Gone {
            id: String::from(id),
        });
    }
    let path = root.join(id).join("max_brightness");
    let raw = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(ServiceError::Gone {
                id: String::from(id),
            });
        }
        Err(err) => {
            return Err(ServiceError::refused(format!(
                "could not read max_brightness for `{id}`: {err}"
            )));
        }
    };
    let max = raw.trim().parse::<u32>().map_err(|err| {
        ServiceError::refused(format!("invalid max_brightness for `{id}`: {err}"))
    })?;
    if max == 0 {
        return Err(ServiceError::refused(format!(
            "max_brightness for `{id}` is zero"
        )));
    }
    Ok(max)
}

/// Converts a normalized brightness level (`0.0..=1.0`) to a raw sysfs value.
#[must_use]
pub(super) fn level_to_raw(level: f64, max: u32) -> u32 {
    if level.is_nan() {
        return 0;
    }
    let clamped = level.clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let raw = (clamped * f64::from(max)).round() as u32;
    raw.min(max)
}

fn read_u32_file(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse::<u32>().ok()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Overrides {
    next_gen: u64,
    values: HashMap<String, (f64, u64)>,
}

impl Overrides {
    fn set(&mut self, id: &str, level: f64) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1);
        let generation = self.next_gen;
        self.values.insert(String::from(id), (level, generation));
        generation
    }

    fn clear_if_gen(&mut self, id: &str, generation: u64) -> bool {
        if let Some(&(_, current_gen)) = self.values.get(id)
            && current_gen == generation
        {
            self.values.remove(id);
            return true;
        }
        false
    }
}

struct PendingWrite {
    raw: u32,
    override_gen: u64,
    reply_tx: oneshot::Sender<Result<(), ServiceError>>,
}

#[derive(Default)]
struct WriteSlot {
    in_flight: bool,
    pending: Option<PendingWrite>,
}

struct SlotGuard {
    state: Arc<BacklightState>,
    id: Arc<str>,
    active: bool,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if self.active {
            let mut queue = lock(&self.state.writes);
            if let Some(slot) = queue.get_mut(self.id.as_ref()) {
                slot.in_flight = false;
                if let Some(pending) = slot.pending.take() {
                    let _ = pending
                        .reply_tx
                        .send(Err(ServiceError::refused("backlight write task aborted")));
                }
            }
            queue.remove(self.id.as_ref());
        }
    }
}

/// Shared backlight state, optimistic overlay, write coalescer, and watcher.
pub(super) struct BacklightState {
    root: Arc<Path>,
    sources: Sources<(), Vec<Backlight>>,
    actual: Mutex<Vec<Backlight>>,
    overrides: Mutex<Overrides>,
    writes: Mutex<HashMap<Arc<str>, WriteSlot>>,
    change_tx: watch::Sender<u64>,
}

impl BacklightState {
    /// Creates a new [`BacklightState`] rooted at `root`.
    #[must_use]
    pub(super) fn new(root: PathBuf) -> Self {
        let (change_tx, _change_rx) = watch::channel(0);
        Self {
            root: Arc::from(root),
            sources: Sources::default(),
            actual: Mutex::default(),
            overrides: Mutex::default(),
            writes: Mutex::default(),
            change_tx,
        }
    }

    /// Follows backlight devices and levels, starting one watcher while read.
    pub(super) fn follow(self: &Arc<Self>) -> impl Stream<Item = Vec<Backlight>> + Send {
        let state = Arc::clone(self);
        self.sources
            .follow((), move |say| async move {
                state.run_watcher(say).await;
            })
            .each(|list| list.iter().map(copy_backlight).collect())
    }

    /// Returns how many backlight sources are currently running.
    #[cfg(test)]
    pub(super) fn sources_running(&self) -> usize {
        self.sources.running()
    }

    /// Validates, applies an optimistic overlay, and coalesces writes per `id`.
    ///
    /// At most one `writer` call runs per backlight at a time; newer pending
    /// requests replace older pending ones (which resolve with `Ok(())`).
    pub(super) async fn set_level<W, F>(
        self: &Arc<Self>,
        id: String,
        level: f64,
        writer: W,
    ) -> Result<(), ServiceError>
    where
        W: Fn(String, u32) -> F + Send + 'static,
        F: Future<Output = Result<(), ServiceError>> + Send + 'static,
    {
        if !level.is_finite() {
            return Err(ServiceError::refused(
                "backlight level must be a finite number",
            ));
        }
        let clamped = level.clamp(0.0, 1.0);
        let root = Arc::clone(&self.root);
        let read_id = String::from(id.as_str());
        let max = tokio::task::spawn_blocking(move || read_max_brightness(&root, &read_id))
            .await
            .map_err(|err| ServiceError::refused(format!("backlight read failed: {err}")))??;
        let raw = level_to_raw(clamped, max);

        let override_gen = lock(&self.overrides).set(&id, clamped);
        self.bump();

        let (reply_tx, reply_rx) = oneshot::channel();
        let start = {
            let mut queue = lock(&self.writes);
            if let Some(slot) = queue.get_mut(id.as_str()) {
                if slot.in_flight {
                    if let Some(old) = slot.pending.replace(PendingWrite {
                        raw,
                        override_gen,
                        reply_tx,
                    }) {
                        let _ = old.reply_tx.send(Ok(()));
                    }
                    None
                } else {
                    slot.in_flight = true;
                    Some((Arc::from(id.as_str()), reply_tx))
                }
            } else {
                let key: Arc<str> = Arc::from(id.as_str());
                queue.insert(
                    Arc::clone(&key),
                    WriteSlot {
                        in_flight: true,
                        pending: None,
                    },
                );
                Some((key, reply_tx))
            }
        };

        if let Some((key, first_reply)) = start {
            let state = Arc::clone(self);
            crate::shared::spawn(async move {
                let mut guard = SlotGuard {
                    state,
                    id: key,
                    active: true,
                };
                let mut current_raw = raw;
                let mut current_gen = override_gen;
                let mut current_reply = first_reply;

                loop {
                    let result = writer(String::from(guard.id.as_ref()), current_raw).await;
                    let ok = result.is_ok();
                    let next = {
                        let mut queue = lock(&guard.state.writes);
                        if let Some(slot) = queue.get_mut(guard.id.as_ref()) {
                            if let Some(pending) = slot.pending.take() {
                                Some(pending)
                            } else {
                                slot.in_flight = false;
                                queue.remove(guard.id.as_ref());
                                guard.active = false;
                                None
                            }
                        } else {
                            guard.active = false;
                            None
                        }
                    };
                    if let Some(next) = next {
                        let _ = current_reply.send(result);
                        current_raw = next.raw;
                        current_gen = next.override_gen;
                        current_reply = next.reply_tx;
                        continue;
                    }
                    if ok {
                        guard
                            .state
                            .refresh_and_clear_override(&guard.id, current_gen)
                            .await;
                    } else {
                        lock(&guard.state.overrides).clear_if_gen(&guard.id, current_gen);
                        guard.state.refresh_actual().await;
                    }
                    let _ = current_reply.send(result);
                    break;
                }
            });
        }

        reply_rx.await.unwrap_or(Ok(()))
    }

    fn bump(&self) {
        self.change_tx.send_modify(|g| *g = g.wrapping_add(1));
    }

    fn snapshot(&self) -> Vec<Backlight> {
        let actual = lock(&self.actual);
        let overrides = lock(&self.overrides);
        actual
            .iter()
            .map(|b| {
                let level = overrides
                    .values
                    .get(b.id.as_str())
                    .map_or(b.level, |&(over, _)| over);
                Backlight {
                    id: String::from(b.id.as_str()),
                    screen: b.screen.as_deref().map(String::from),
                    level,
                }
            })
            .collect()
    }

    async fn refresh_actual(&self) {
        let root = Arc::clone(&self.root);
        if let Ok(fresh) = tokio::task::spawn_blocking(move || read_all_backlights(&root)).await {
            *lock(&self.actual) = fresh;
            self.bump();
        }
    }

    async fn refresh_and_clear_override(&self, id: &str, generation: u64) {
        let root = Arc::clone(&self.root);
        if let Ok(fresh) = tokio::task::spawn_blocking(move || read_all_backlights(&root)).await {
            *lock(&self.actual) = fresh;
            lock(&self.overrides).clear_if_gen(id, generation);
            self.bump();
        } else {
            lock(&self.overrides).clear_if_gen(id, generation);
            self.bump();
        }
    }

    #[cfg(target_os = "linux")]
    fn actual_ids(&self) -> Vec<String> {
        lock(&self.actual)
            .iter()
            .map(|b| String::from(b.id.as_str()))
            .collect()
    }

    #[cfg(target_os = "linux")]
    async fn run_watcher(self: &Arc<Self>, say: Say<Vec<Backlight>>) {
        use std::mem::MaybeUninit;

        use rustix::fs::inotify::{self, CreateFlags};
        use tokio::io::unix::AsyncFd;
        use tokio::sync::Notify;

        let mut change_rx = self.change_tx.subscribe();
        self.refresh_actual().await;
        let _ = change_rx.borrow_and_update();
        say.tell(self.snapshot());

        let Ok(inotify_fd) = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC) else {
            while change_rx.changed().await.is_ok() {
                say.tell(self.snapshot());
            }
            return;
        };
        let Ok(inotify) = AsyncFd::new(inotify_fd) else {
            while change_rx.changed().await.is_ok() {
                say.tell(self.snapshot());
            }
            return;
        };

        let mut watches = LinuxWatches::default();
        // What the kernel says of the levels, of which one is as good as many.
        let told = Arc::new(Notify::new());

        let ids = self.actual_ids();
        rebuild_watches(&inotify, &self.root, &ids, &mut watches, &told);

        let mut space = [MaybeUninit::uninit(); 4096];
        loop {
            tokio::select! {
                res = change_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                    say.tell(self.snapshot());
                }
                res = inotify.readable() => {
                    let Ok(mut ready) = res else {
                        return;
                    };
                    match drain_inotify_events(&inotify, &mut space, &watches) {
                        InotifyDrain::Error => return,
                        InotifyDrain::Done { dirty, hotplug } => {
                            ready.clear_ready();
                            if dirty {
                                self.refresh_actual().await;
                                let _ = change_rx.borrow_and_update();
                                say.tell(self.snapshot());
                            }
                            if hotplug {
                                let ids = self.actual_ids();
                                rebuild_watches(&inotify, &self.root, &ids, &mut watches, &told);
                            }
                        }
                    }
                }
                () = told.notified() => {
                    self.refresh_actual().await;
                    let _ = change_rx.borrow_and_update();
                    say.tell(self.snapshot());
                }
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    async fn run_watcher(self: &Arc<Self>, say: Say<Vec<Backlight>>) {
        let mut change_rx = self.change_tx.subscribe();
        self.refresh_actual().await;
        let _ = change_rx.borrow_and_update();
        say.tell(self.snapshot());
        while change_rx.changed().await.is_ok() {
            say.tell(self.snapshot());
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct LinuxWatches {
    root_wd: Option<i32>,
    parent_wd: Option<i32>,
    fallback_wds: Vec<i32>,
    pri_tasks: tokio::task::JoinSet<()>,
}

#[cfg(target_os = "linux")]
enum InotifyDrain {
    Done { dirty: bool, hotplug: bool },
    Error,
}

#[cfg(target_os = "linux")]
fn rebuild_watches(
    inotify: &tokio::io::unix::AsyncFd<rustix::fd::OwnedFd>,
    root: &Path,
    ids: &[String],
    watches: &mut LinuxWatches,
    told: &Arc<tokio::sync::Notify>,
) {
    use std::os::unix::fs::FileExt as _;

    use rustix::fs::inotify::{self, WatchFlags};
    use rustix::fs::{Mode, OFlags};
    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

    let root_flags = WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_TO
        | WatchFlags::MOVED_FROM
        | WatchFlags::ONLYDIR;
    let fallback_flags = WatchFlags::CLOSE_WRITE | WatchFlags::MODIFY | WatchFlags::MOVED_TO;

    watches.pri_tasks = tokio::task::JoinSet::new();
    while let Some(wd) = watches.fallback_wds.pop() {
        let _ = inotify::remove_watch(inotify.get_ref(), wd);
    }
    if let Some(wd) = watches.root_wd.take() {
        let _ = inotify::remove_watch(inotify.get_ref(), wd);
    }
    if let Some(wd) = watches.parent_wd.take() {
        let _ = inotify::remove_watch(inotify.get_ref(), wd);
    }

    if let Ok(wd) = inotify::add_watch(inotify.get_ref(), root, root_flags) {
        watches.root_wd = Some(wd);
    } else if let Some(parent) = root.parent()
        && let Ok(wd) = inotify::add_watch(inotify.get_ref(), parent, root_flags)
    {
        watches.parent_wd = Some(wd);
        return;
    } else {
        return;
    }

    for id in ids {
        let dir = root.join(id);
        let bright = dir.join("actual_brightness");
        let opened = rustix::fs::open(
            &bright,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        );
        if let Ok(fd) = opened {
            let file = fs::File::from(fd);
            let mut buf = [0u8; 32];
            let _ = file.read_at(&mut buf, 0);
            if let Ok(afd) = AsyncFd::with_interest(file, Interest::PRIORITY) {
                let told = Arc::clone(told);
                watches.pri_tasks.spawn(async move {
                    let mut buf = [0u8; 32];
                    loop {
                        let Ok(mut guard) = afd.ready(Interest::PRIORITY).await else {
                            return;
                        };
                        guard.clear_ready();
                        let _ = guard.get_ref().get_ref().read_at(&mut buf, 0);
                        told.notify_one();
                    }
                });
                continue;
            }
        }
        if let Ok(wd) = inotify::add_watch(inotify.get_ref(), &dir, fallback_flags) {
            watches.fallback_wds.push(wd);
        }
    }
}

#[cfg(target_os = "linux")]
fn drain_inotify_events(
    inotify: &tokio::io::unix::AsyncFd<rustix::fd::OwnedFd>,
    space: &mut [std::mem::MaybeUninit<u8>],
    watches: &LinuxWatches,
) -> InotifyDrain {
    use rustix::fs::inotify::{self, ReadFlags};

    let mut hotplug = false;
    let mut dirty = false;
    let mut events = inotify::Reader::new(inotify.get_ref(), space);
    loop {
        match events.next() {
            Ok(event) => {
                let what = event.events();
                let wd = event.wd();
                if what.contains(ReadFlags::QUEUE_OVERFLOW)
                    || watches.root_wd == Some(wd)
                    || watches.parent_wd == Some(wd)
                {
                    hotplug = true;
                }
                dirty = true;
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::AGAIN) => return InotifyDrain::Done { dirty, hotplug },
            Err(_) => return InotifyDrain::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use byard_core::bridge::next_item;
    use tokio::sync::Notify;

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "byard-power-backlight-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_backlight(root: &Path, id: &str, max: u32, actual: u32, screen_link: Option<&str>) {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("max_brightness"), format!("{max}\n")).unwrap();
        fs::write(dir.join("actual_brightness"), format!("{actual}\n")).unwrap();
        #[cfg(unix)]
        if let Some(target) = screen_link {
            let _ = fs::remove_file(dir.join("device"));
            std::os::unix::fs::symlink(target, dir.join("device")).unwrap();
        }
    }

    #[test]
    fn reads_and_sorts_valid_backlights() {
        let root = temp_dir("read");
        write_backlight(
            &root,
            "intel_backlight",
            1000,
            250,
            Some("../../drm/card0-eDP-1"),
        );
        write_backlight(&root, "acpi_video0", 10, 10, None);
        // Zero max_brightness should be skipped.
        write_backlight(&root, "broken", 0, 0, None);

        let list = read_all_backlights(&root);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "acpi_video0");
        assert_eq!(list[0].screen, None);
        assert!((list[0].level - 1.0).abs() < f64::EPSILON);
        assert_eq!(list[1].id, "intel_backlight");
        assert_eq!(list[1].screen.as_deref(), Some("eDP-1"));
        assert!((list[1].level - 0.25).abs() < f64::EPSILON);

        assert_eq!(read_max_brightness(&root, "intel_backlight").unwrap(), 1000);
        assert!(matches!(
            read_max_brightness(&root, "missing"),
            Err(ServiceError::Gone { .. })
        ));
        assert!(matches!(
            read_max_brightness(&root, "../escape"),
            Err(ServiceError::Gone { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn level_to_raw_clamps_and_rounds() {
        assert_eq!(level_to_raw(f64::NAN, 100), 0);
        assert_eq!(level_to_raw(-0.5, 100), 0);
        assert_eq!(level_to_raw(0.0, 100), 0);
        assert_eq!(level_to_raw(0.254, 100), 25);
        assert_eq!(level_to_raw(0.256, 100), 26);
        assert_eq!(level_to_raw(1.5, 100), 100);
    }

    #[tokio::test]
    async fn set_level_coalesces_newest_write_and_reverts_on_error() {
        let root = temp_dir("coalesce");
        write_backlight(&root, "edp", 100, 50, Some("../../drm/card0-eDP-1"));
        let state = Arc::new(BacklightState::new(PathBuf::from(root.as_os_str())));

        let mut stream = Box::pin(state.follow());
        let initial = next_item(&mut stream).await.unwrap();
        assert!((initial[0].level - 0.5).abs() < f64::EPSILON);

        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::<u32>::new()));

        let make_writer = || {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let calls = Arc::clone(&calls);
            let seen = Arc::clone(&seen);
            move |_id: String, raw: u32| {
                let started = Arc::clone(&started);
                let release = Arc::clone(&release);
                let calls = Arc::clone(&calls);
                let seen = Arc::clone(&seen);
                async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    lock(&seen).push(raw);
                    if n == 0 {
                        started.notify_one();
                        release.notified().await;
                    }
                    Ok(())
                }
            }
        };

        let s1 = Arc::clone(&state);
        let w1 = make_writer();
        let t1 = tokio::spawn(async move { s1.set_level(String::from("edp"), 0.2, w1).await });
        started.notified().await;

        let s2 = Arc::clone(&state);
        let w2 = make_writer();
        let t2 = tokio::spawn(async move { s2.set_level(String::from("edp"), 0.4, w2).await });
        while (next_item(&mut stream).await.unwrap()[0].level - 0.4).abs() > f64::EPSILON {}

        let s3 = Arc::clone(&state);
        let w3 = make_writer();
        let t3 = tokio::spawn(async move { s3.set_level(String::from("edp"), 0.9, w3).await });
        while (next_item(&mut stream).await.unwrap()[0].level - 0.9).abs() > f64::EPSILON {}

        release.notify_one();
        assert!(t1.await.unwrap().is_ok());
        assert!(t2.await.unwrap().is_ok());
        assert!(t3.await.unwrap().is_ok());

        assert_eq!(*lock(&seen), vec![20, 90]);

        let err = state
            .set_level(String::from("edp"), f64::NAN, |_, _| async { Ok(()) })
            .await;
        assert!(matches!(err, Err(ServiceError::Refused { .. })));

        let err = state
            .set_level(String::from("edp"), 0.8, |_, _| async {
                Err(ServiceError::denied("nope"))
            })
            .await;
        assert!(matches!(err, Err(ServiceError::Denied { .. })));
        let after_err = state.snapshot();
        assert!((after_err[0].level - 0.5).abs() < f64::EPSILON);

        let _ = fs::remove_dir_all(&root);
    }
}
