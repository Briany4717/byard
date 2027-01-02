//! What changes in an open project's folder behind Iris: a branch checked
//! out, a formatter run, another editor, a build.
//!
//! The system's events are gathered until they pause. Then the documents Iris
//! has open take what their files say now ([`Buffers::follow_disk`]), the tree
//! and the branch are read again, and the views are told what is new. What
//! Iris writes itself comes back as events too, and changes nothing.
//!
//! Between changes nothing runs. A project the system cannot watch is shown as
//! it was opened, and saving still sees a file that changed
//! ([`Buffers::save`]).

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::buffers::{Buffers, Followed};
use crate::controller::{Spoken, branch, describe, git_folder};
use crate::plugins::{Plugins, PluginsNow};
use crate::settings::{self, Settings, SettingsNow};
use crate::themes::{Themes, Wardrobe, is_theme};
use crate::tree::{self, Listed, TreeRow};

/// How long a folder is quiet before what changed in it is read: a file is
/// written in several steps, and a checkout writes many.
const SETTLE: Duration = Duration::from_millis(90);

/// What is new in a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Changed {
    /// Whether the tree is another: `rows` and `truncated` are the new one.
    pub listed: bool,
    /// The tree's rows, when it is another.
    pub rows: Vec<TreeRow>,
    /// Whether the tree was cut short.
    pub truncated: bool,
    /// The branch that is checked out.
    pub branch: String,
    /// Whether a file the project is checked from changed.
    pub sources: bool,
    /// The files (by id) that changed under a document with changes not
    /// saved, which keeps them.
    pub kept: Vec<String>,
}

/// The changes of the project at `root`, whose open files are in `buffers`, and
/// which is listed as `settings` say.
pub fn changes(
    root: PathBuf,
    buffers: Weak<Buffers>,
    settings: Arc<Settings>,
) -> impl byard::Stream<Item = Changed> {
    byard::feed(move |tx| async move {
        let (heard, mut events) = unbounded_channel();
        let watcher = notify::recommended_watcher(move |event| {
            if let Some(paths) = written(event) {
                let _ = heard.send(paths);
            }
        });
        let Ok(watcher) = watcher else {
            return;
        };
        let mut watch = Watch {
            watcher,
            folders: HashSet::new(),
        };
        watch.start(&root);
        let mut chosen = settings.changes();
        // What the project says now is told first: it was opened before it was
        // watched, and what changed in between is no event.
        let mut paths = open_under(&root, &buffers);
        let (mut seen, mut on) = (None, String::new());
        loop {
            let mut changed = Changed::default();
            {
                // Held no longer than it is read, so they end with the program.
                let Some(buffers) = buffers.upgrade() else {
                    return;
                };
                for path in &paths {
                    read(&root, path, &buffers, &mut changed);
                }
            }
            // The folder of its settings may be new, and is not there to be
            // watched before.
            let own = settings.project_folder();
            if own.is_some_and(|own| paths.iter().any(|path| path.starts_with(&own))) {
                settings.look_again();
            }
            let (rows, truncated) = watch.list(&root, &settings);
            let now = Some(digest(&rows));
            changed.listed = now != seen;
            changed.branch = branch(&root);
            let new = changed.listed
                || changed.branch != on
                || changed.sources
                || !changed.kept.is_empty();
            if changed.listed {
                (changed.rows, changed.truncated, seen) = (rows, truncated, now);
            }
            if new {
                on.clone_from(&changed.branch);
                if tx.send(changed).await.is_err() {
                    return;
                }
            }
            let more = tokio::select! {
                paths = events.recv() => gathered(paths, &mut events).await,
                Ok(()) = chosen.changed() => Some(HashSet::new()),
            };
            match more {
                Some(more) => paths = more,
                None => return,
            }
        }
    })
}

/// The settings in effect, now and each time they are others. A file of theirs
/// that something else wrote is read again, and the documents of `buffers` are
/// typed in as they say.
pub(crate) fn settings(
    settings: Arc<Settings>,
    spoken: Arc<Spoken>,
    plugins: Arc<Plugins>,
    wardrobe: Arc<Wardrobe>,
    buffers: Weak<Buffers>,
) -> impl byard::Stream<Item = SettingsNow> {
    byard::feed(move |tx| async move {
        let mut changes = settings.changes();
        let (heard, mut events) = unbounded_channel();
        let watcher = notify::recommended_watcher(move |event| {
            if let Some(mut paths) = written(event) {
                paths.retain(|p| p.file_name().is_some_and(|n| n == settings::FILE));
                if !paths.is_empty() {
                    let _ = heard.send(paths);
                }
            }
        });
        // Without a watch they are the ones Iris itself changes.
        let mut watcher = watcher.ok();
        let mut look_in = |folder: &Path| {
            let watcher = watcher.as_mut();
            watcher.is_some_and(|w| w.watch(folder, RecursiveMode::NonRecursive).is_ok())
        };
        if let Some(folder) = settings.file().parent() {
            let _ = std::fs::create_dir_all(folder);
            look_in(folder);
        }
        let mut looked_in: Option<PathBuf> = None;
        let mut told: Option<SettingsNow> = None;
        loop {
            let project = settings.project_folder();
            if project != looked_in {
                looked_in = project.filter(|folder| look_in(folder));
            }
            let (_, lang_changed) = spoken.sync(&settings);
            if lang_changed {
                plugins.note_language_change();
            }
            let now = SettingsNow::of(&settings, &wardrobe);
            if told.as_ref() != Some(&now) {
                if let Some(buffers) = buffers.upgrade() {
                    buffers.follow_settings();
                }
                if tx.send(SettingsNow::clone(&now)).await.is_err() {
                    return;
                }
                told = Some(now);
            }
            tokio::select! {
                paths = events.recv() => {
                    if gathered(paths, &mut events).await.is_none() {
                        return;
                    }
                    settings.read();
                }
                Ok(()) = changes.changed() => {}
            }
        }
    })
}

/// The plugins there are and what they add, now and whenever they are others:
/// changed in Iris, or in one of their files. The documents of `buffers` take
/// their languages.
pub fn plugins(
    plugins: Arc<Plugins>,
    buffers: Weak<Buffers>,
) -> impl byard::Stream<Item = PluginsNow> {
    byard::feed(move |tx| async move {
        let mut changes = plugins.changes();
        let (heard, mut events) = unbounded_channel();
        let watcher = notify::recommended_watcher(move |event| {
            if let Some(paths) = written(event) {
                let _ = heard.send(paths);
            }
        });
        // Without a watch they are the ones Iris itself changes.
        let mut watcher = watcher.ok();
        plugins.make_folders();
        let mut looked_in: HashSet<PathBuf> = HashSet::new();
        let mut told: Option<PluginsNow> = None;
        loop {
            changes.borrow_and_update();
            // Each on its own, and not all there is in a plugin that is being
            // made: what it builds is no part of it.
            let folders: HashSet<PathBuf> = plugins.folders().into_iter().collect();
            if let Some(watcher) = &mut watcher {
                for gone in looked_in.difference(&folders) {
                    let _ = watcher.unwatch(gone);
                }
                for new in folders.difference(&looked_in) {
                    let _ = watcher.watch(new, RecursiveMode::NonRecursive);
                }
            }
            looked_in = folders;
            if let Some(buffers) = buffers.upgrade() {
                buffers.follow_languages();
            }
            let now = plugins.now();
            if told.as_ref() != Some(&now) {
                if tx.send(PluginsNow::clone(&now)).await.is_err() {
                    return;
                }
                told = Some(now);
            }
            tokio::select! {
                paths = events.recv() => {
                    if gathered(paths, &mut events).await.is_none() {
                        return;
                    }
                    plugins.read();
                }
                Ok(()) = changes.changed() => {}
            }
        }
    })
}

/// Every theme there is, now and whenever a file in the folder of `wardrobe`
/// changes, or the plugins do.
pub fn themes(wardrobe: Arc<Wardrobe>) -> impl byard::Stream<Item = Themes> {
    byard::feed(move |tx| async move {
        let (heard, mut events) = unbounded_channel();
        // One that is not there cannot be watched. Without a watch the themes
        // are those there are now.
        let _ = std::fs::create_dir_all(wardrobe.folder());
        let watcher = notify::recommended_watcher(move |event| {
            if let Some(mut paths) = written(event) {
                paths.retain(|p| is_theme(p));
                if !paths.is_empty() {
                    let _ = heard.send(paths);
                }
            }
        });
        let _watcher = watcher.ok().and_then(|mut watcher| {
            let folder = wardrobe.folder();
            watcher.watch(folder, RecursiveMode::NonRecursive).ok()?;
            Some(watcher)
        });
        let mut plugged = wardrobe.plugins().changes();
        let mut told: Option<Themes> = None;
        loop {
            // Read once what was written is there, and told whole.
            let all = wardrobe.all();
            if told.as_ref() != Some(&all) {
                if tx.send(Themes::clone(&all)).await.is_err() {
                    return;
                }
                told = Some(all);
            }
            tokio::select! {
                first = events.recv() => {
                    if gathered(first, &mut events).await.is_none() {
                        return;
                    }
                }
                Ok(()) = plugged.changed() => {}
            }
        }
    })
}

/// The project's folders, watched. On Linux each folder is one the system
/// counts, so those of the tree are watched and a build's thousands are not;
/// elsewhere a folder is watched with all in it.
struct Watch {
    watcher: RecommendedWatcher,
    /// Those watched one by one.
    folders: HashSet<PathBuf>,
}

impl Watch {
    const EACH: bool = cfg!(target_os = "linux");

    fn start(&mut self, root: &Path) {
        let mode = if Self::EACH {
            RecursiveMode::NonRecursive
        } else {
            RecursiveMode::Recursive
        };
        let _ = self.watcher.watch(root, mode);
        // The branch, which may be kept outside of the project.
        if let Some(git) = git_folder(root).filter(|g| Self::EACH || !g.starts_with(root)) {
            let _ = self.watcher.watch(&git, RecursiveMode::NonRecursive);
        }
    }

    /// The rows of the tree and whether it was cut short, its folders watched
    /// before they were read, so what changes after is seen.
    fn list(&mut self, root: &Path, settings: &Settings) -> (Vec<TreeRow>, bool) {
        loop {
            let listed = list(root, settings);
            if !self.follow(root, &listed.0) {
                return listed;
            }
        }
    }

    /// Watches the folders of the tree `rows` that are not yet, and says
    /// whether there were any.
    fn follow(&mut self, root: &Path, rows: &[TreeRow]) -> bool {
        if !Self::EACH {
            return false;
        }
        let mut new = false;
        // One that is gone took its watch with it.
        self.folders.retain(|f| f.is_dir());
        for row in rows.iter().filter(|r| r.kind == "folder") {
            let folder = root.join(&row.id);
            if !self.folders.contains(&folder)
                && self
                    .watcher
                    .watch(&folder, RecursiveMode::NonRecursive)
                    .is_ok()
            {
                new |= self.folders.insert(folder);
            }
        }
        new
    }
}

/// The files under `root` that are open.
fn open_under(root: &Path, buffers: &Weak<Buffers>) -> HashSet<PathBuf> {
    let buffers = buffers.upgrade();
    let keys = buffers.map_or_else(Vec::new, |buffers| buffers.documents().keys());
    let open = keys.iter().map(|key| PathBuf::from(&**key));
    open.filter(|path| path.starts_with(root)).collect()
}

/// The paths `event` says were written, made, renamed or removed.
fn written(event: notify::Result<notify::Event>) -> Option<Vec<PathBuf>> {
    use notify::event::{AccessKind, AccessMode};
    let event = event.ok()?;
    let closed = EventKind::Access(AccessKind::Close(AccessMode::Write));
    let mut paths = event.paths;
    if event.kind.is_access() && event.kind != closed {
        return None;
    }
    paths.retain(|p| !tree::is_made(p));
    (!paths.is_empty()).then_some(paths)
}

/// The paths `first` heard of and those after it until there was a pause, or
/// `None` once there is nobody to hear of more.
async fn gathered(
    first: Option<Vec<PathBuf>>,
    events: &mut UnboundedReceiver<Vec<PathBuf>>,
) -> Option<HashSet<PathBuf>> {
    let mut paths: HashSet<PathBuf> = first?.into_iter().collect();
    while let Ok(Some(more)) = tokio::time::timeout(SETTLE, events.recv()).await {
        paths.extend(more);
    }
    Some(paths)
}

/// Reads the file at `path` for its document, if it has one, and notes in
/// `changed` what came of it.
fn read(root: &Path, path: &Path, buffers: &Buffers, changed: &mut Changed) {
    let source = path.extension().is_some_and(|x| x == "byd")
        || path.file_name().is_some_and(|n| n == "byard.toml");
    match buffers.follow_disk(path) {
        Followed::Same => {}
        Followed::Taken | Followed::NotOpen => changed.sources |= source,
        Followed::Kept => {
            if let Ok(id) = path.strip_prefix(root) {
                changed.kept.push(tree::slashed(id));
            }
        }
    }
}

fn list(root: &Path, settings: &Settings) -> (Vec<TreeRow>, bool) {
    let (root, name, entry, _) = describe(root);
    let entry = entry.as_deref().and_then(|e| e.strip_prefix(&root).ok());
    tree::walk(&root, &name, entry, &Listed::of(&settings.prefs())).unwrap_or_default()
}

fn digest(rows: &[TreeRow]) -> u64 {
    let mut hasher = DefaultHasher::new();
    rows.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;

    use byard::Stream;

    use super::*;

    #[tokio::test]
    async fn what_changed_before_it_was_watched_is_told_first() {
        let root = std::env::temp_dir().join(format!("iris-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("byard.toml"), "[project]\nname = \"w\"\n").unwrap();
        std::fs::write(root.join("src/main.byd"), "View Main() {}\n").unwrap();
        let root = root.canonicalize().unwrap();
        let buffers = Arc::new(Buffers::new(None));
        let open = buffers.open(root.to_str().unwrap(), "src/main.byd", 1, 1);
        let key = open.unwrap().key;

        std::fs::write(root.join("src/main.byd"), "View Main() { Box {} }\n").unwrap();
        std::fs::write(root.join("src/other.byd"), "View Other() {}\n").unwrap();
        let settings = Arc::new(Settings::usual());
        let changes = changes(root.join(""), Arc::downgrade(&buffers), settings);
        let mut changes = std::pin::pin!(changes);
        let first = poll_fn(|cx| changes.as_mut().poll_next(cx)).await.unwrap();
        assert!(first.listed && first.sources && first.kept.is_empty());
        assert!(first.rows.iter().any(|r| r.id == "src/other.byd"));
        let text = buffers.documents().get(&key).unwrap().snapshot().text;
        assert_eq!(&*text, "View Main() { Box {} }\n");
        let _ = std::fs::remove_dir_all(&root);
    }
}
