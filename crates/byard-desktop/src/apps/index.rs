//! One observation per data root. Keep shadowed entries so removing a local
//! override immediately reveals the system copy.
use super::App;
use super::entry::{self, Entry, Settings};
use crate::files::watch::{Watch, Watcher};
use crate::shared::{Reader, Say, Sources};
use crate::{ServiceError, paths, xdg};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Notify, OnceCell};
use tokio::task::{JoinSet, spawn_blocking};

type Rows = Arc<[Arc<Entry>]>;
type Root = HashMap<String, Option<Arc<Entry>>>;
type Counts = HashMap<String, (f64, i64)>;

pub struct Index {
    roots: Vec<PathBuf>,
    lists: Sources<(), Rows>,
    history: Option<PathBuf>,
    counts: OnceCell<Mutex<Counts>>,
    saving: Mutex<()>,
}

impl Index {
    pub fn new(app_id: &str, roots: Vec<PathBuf>) -> Self {
        let history = roots
            .first()
            .filter(|_| {
                !app_id.is_empty() && !app_id.contains('/') && !matches!(app_id, "." | "..")
            })
            .map(|d| d.join("byard").join(app_id).join("launches.json"));
        Self {
            roots,
            history,
            lists: Sources::default(),
            counts: OnceCell::new(),
            saving: Mutex::new(()),
        }
    }

    pub fn follow(self: &Arc<Self>) -> Reader<Rows> {
        self.lists.follow((), |say| Arc::clone(self).observe(say))
    }

    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.lists.running()
    }

    async fn observe(self: Arc<Self>, say: Say<Rows>) {
        tokio::select! {
            ()=self.follow_roots(&say)=>{}
            ()=crate::icons::changes::follow(||say.refresh())=>{}
        }
    }

    async fn follow_roots(self: Arc<Self>, say: &Say<Rows>) {
        let mut roots = HashMap::new();
        let mut jobs = JoinSet::new();
        for i in 0..self.roots.len() {
            jobs.spawn(Arc::clone(&self).scan(i, None));
        }
        if jobs.is_empty() {
            say.tell(Arc::from([]));
        }
        while let Some(Ok((i, root, watches))) = jobs.join_next().await {
            roots.insert(i, root);
            jobs.spawn(Arc::clone(&self).scan(i, Some(watches)));
            if roots.len() != self.roots.len() {
                continue;
            }
            let mut seen = HashSet::new();
            let mut rows = Vec::new();
            for i in 0..roots.len() {
                for (id, entry) in &roots[&i] {
                    if seen.insert(id)
                        && let Some(e) = entry
                    {
                        rows.push(Arc::clone(e));
                    }
                }
            }
            rows.sort_unstable_by(|a, b| (&a.folded, &a.app.id).cmp(&(&b.folded, &b.app.id)));
            say.tell(rows.into());
        }
    }

    async fn scan(self: Arc<Self>, i: usize, old: Option<Watches>) -> (usize, Root, Watches) {
        if let Some(old) = old.as_ref() {
            old.signal.notified().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            crate::clear_icons();
        }
        let (rows, watches) = spawn_blocking(move || {
            drop(old);
            let mut watches = Watches::default();
            let mut rows = Root::new();
            let dir = self.roots[i].join("applications");
            watches.walk(&dir, &dir, &Settings::environment(), &mut rows);
            (rows, watches)
        })
        .await
        .unwrap_or_default();
        (i, rows, watches)
    }

    async fn counts(self: &Arc<Self>) -> &Mutex<Counts> {
        self.counts
            .get_or_init(|| async {
                let this = Arc::clone(self);
                let counts = spawn_blocking(move || {
                    let bytes = xdg::read(this.history.as_ref()?, 1024 * 1024)?;
                    serde_json::from_slice(&bytes).ok()
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                Mutex::new(counts)
            })
            .await
    }

    pub async fn search(
        self: &Arc<Self>,
        query: &str,
        limit: Option<i64>,
    ) -> Result<Vec<App>, ServiceError> {
        if query.len() > 8192 || limit.is_some_and(|n| n <= 0) {
            return Ok(Vec::new());
        }
        let rows = self.follow().current().await?;
        let counts = self.counts().await.lock().await;
        let query = query.trim().to_lowercase();
        let now = chrono::Utc::now().timestamp();
        let mut hits: Vec<_> = rows
            .iter()
            .filter_map(|e| {
                let rank = rank(e, &query)?;
                let score = counts.get(&e.app.id).map_or(0., |c| decay(*c, now));
                Some((rank, score, &e.app))
            })
            .collect();
        drop(counts);
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)));
        let n = usize::try_from(limit.unwrap_or(i64::MAX).max(0)).unwrap_or(usize::MAX);
        Ok(hits
            .into_iter()
            .take(n)
            .map(|(_, _, app)| app)
            .cloned()
            .collect())
    }

    pub async fn launch(
        self: &Arc<Self>,
        id: String,
        action: Option<String>,
    ) -> Result<(), ServiceError> {
        let rows = self.follow().current().await?;
        let Some(entry) = rows.iter().find(|e| e.app.id == id) else {
            return Err(ServiceError::Gone { id });
        };
        super::launch::start(Arc::clone(entry), action).await?;
        // Serialise saves, but never hold up a search behind a disk flush.
        let _saving = self.saving.lock().await;
        let mut counts = self.counts().await.lock().await;
        let now = chrono::Utc::now().timestamp();
        let score = counts.get(&id).map_or(0., |c| decay(*c, now));
        counts.insert(id, (score + 1., now));
        if self.history.is_some()
            && let Ok(bytes) = serde_json::to_vec(&*counts)
        {
            drop(counts);
            let this = Arc::clone(self);
            let _ = spawn_blocking(move || {
                if let Some(path) = &this.history {
                    let _ = paths::open::replace(path, &bytes);
                }
            })
            .await;
        }
        Ok(())
    }
}

fn decay((n, then): (f64, i64), now: i64) -> f64 {
    let days = i32::try_from(now.saturating_sub(then).max(0) / 86400).unwrap_or(i32::MAX);
    n * 2f64.powf(-f64::from(days) / 30.)
}

fn rank(e: &Entry, q: &str) -> Option<u8> {
    if e.folded.starts_with(q) {
        return Some(0);
    }
    if e.folded
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(q))
    {
        return Some(1);
    }
    let mut letters = e.folded.chars();
    if q.chars().all(|c| letters.any(|l| l == c)) {
        return Some(2);
    }
    e.other.contains(q).then_some(3)
}

#[derive(Default)]
struct Watches {
    signal: Arc<Notify>,
    held: Vec<Watch>,
}

impl Watches {
    fn walk(&mut self, root: &Path, dir: &Path, settings: &Settings, rows: &mut Root) {
        if self.held.len() >= 1024 || dir.components().count() > root.components().count() + 16 {
            return;
        }
        let mut watch = Watcher::listening(Arc::clone(&self.signal));
        if dir != root {
            if watch.inside(dir).is_err() {
                return;
            }
        } else if watch
            .settle(|| paths::resolve(dir).map_err(|e| ServiceError::refused(e.to_string())))
            .is_err()
        {
            return;
        }
        self.held.push(watch);
        let Ok(files) = dir.read_dir() else { return };
        for item in files.flatten() {
            if rows.len() >= 16384 {
                break;
            }
            let path = item.path();
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                self.walk(root, &path, settings, rows);
            } else if path.extension().is_some_and(|ext| ext == "desktop") {
                let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
                    continue;
                };
                if relative.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                }) {
                    continue;
                }
                let id = relative.replace('/', "-");
                let entry = xdg::read(&path, 256 * 1024).and_then(|bytes| {
                    entry::parse(
                        relative.replace('/', "-"),
                        &path,
                        std::str::from_utf8(&bytes).ok()?,
                        settings,
                    )
                });
                rows.insert(id, entry.map(Arc::new));
            }
        }
    }
}
