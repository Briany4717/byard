//! The controller behind Search Everywhere and Recent Locations,
//! `inject Finder as finder`.
//!
//! Search Everywhere finds a project's files, views, previews and theme
//! tokens and Iris's actions by a few letters of their names, ranked as
//! an IDE ranks them ([`fuzzy`]). Recent Locations lists the places the
//! caret was at and the canvas changed ([`locations`]), each with the lines
//! around it.

pub mod actions;
pub mod fuzzy;
pub mod index;
pub mod locations;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use crate::plugins::Plugins;
use crate::settings::Settings;
use crate::source::{self, CodeLine};
use crate::words::{self, Arg, Language};
use fuzzy::Matcher;
use index::{Entry, Index, Kind};
use locations::Locations;

/// How many results a tab shows.
pub const SHOWN: usize = 50;
/// How many of each kind the All tab shows.
pub const SHOWN_IN_ALL: usize = 6;
/// What a match on a thing's other words (a file's folder, an action's
/// synonyms) is worth against the same match on its name.
const ALSO_LESS: i32 = 12;

/// A piece of a found name: matched letters are `hit`.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Part {
    /// The letters.
    pub text: String,
    /// Whether the query matched them.
    pub hit: bool,
}

/// One result of Search Everywhere.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Found {
    /// `file`, `view`, `preview`, `token` or `action`.
    pub kind: String,
    /// Its name, in pieces that say which letters matched.
    pub parts: Vec<Part>,
    /// Its name whole.
    pub name: String,
    /// What is shown beside it.
    pub detail: String,
    /// The file it opens, by id, or the empty text.
    pub file: String,
    /// The line it opens at, from 1, or 0.
    pub line: i64,
    /// For an action, its id.
    pub action: String,
    /// In the All tab, the heading over the first of each kind; else empty.
    pub heading: String,
}

/// One place of Recent Locations.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Location {
    /// The file, by id.
    pub file: String,
    /// The file's name.
    pub name: String,
    /// The line, from 1.
    pub line: i64,
    /// The column, from 1.
    pub column: i64,
    /// Whether the canvas changed the file here.
    pub edited: bool,
    /// The view the line is in, or the empty text.
    pub view: String,
    /// When it was last at, as a person says it: `just now`, `5 min ago`.
    pub ago: String,
    /// The line and the ones around it, coloured.
    pub lines: Vec<CodeLine>,
}

/// The Search Everywhere and Recent Locations controller. Cloned for every
/// call, so what it holds is shared.
#[byard::byard_controller]
#[derive(Clone)]
pub struct Finder {
    inner: Arc<Inner>,
}

struct Inner {
    /// The index of the project searched last.
    index: Mutex<Option<Arc<Index>>>,
    locations: Arc<Locations>,
    /// What lists the files and has the keys, those of always until it is told.
    settings: OnceLock<Arc<Settings>>,
    /// What adds languages and actions, once it is told.
    plugins: OnceLock<Arc<Plugins>>,
    /// Whether Iris speaks Spanish, once it is told.
    is_spanish: OnceLock<Arc<AtomicBool>>,
}

impl Finder {
    /// A finder keeping its places in `locations`.
    #[must_use]
    pub fn new(locations: Arc<Locations>) -> Self {
        Self {
            inner: Arc::new(Inner {
                index: Mutex::new(None),
                locations,
                settings: OnceLock::new(),
                plugins: OnceLock::new(),
                is_spanish: OnceLock::new(),
            }),
        }
    }

    /// A finder whose places are kept in memory: a test's.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::new(Arc::new(Locations::in_memory()))
    }

    /// Goes by `settings` and `plugins` from now on.
    pub fn go_by(&self, settings: Arc<Settings>, plugins: Arc<Plugins>) {
        // Told once, when Iris is put together.
        let _ = self.inner.settings.set(settings);
        let _ = self.inner.plugins.set(plugins);
    }

    /// Follows the shared language flag from now on.
    pub fn follow_language(&self, is_spanish: Arc<AtomicBool>) {
        let _ = self.inner.is_spanish.set(is_spanish);
    }

    fn language(&self) -> Language {
        if self
            .inner
            .is_spanish
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Language::Es
        } else {
            Language::En
        }
    }

    fn plugins(&self) -> Arc<Plugins> {
        self.inner
            .plugins
            .get()
            .map_or_else(Arc::default, Arc::clone)
    }

    /// The places, which the canvas's edits note too.
    #[must_use]
    pub fn locations(&self) -> Arc<Locations> {
        Arc::clone(&self.inner.locations)
    }

    fn lock(&self) -> MutexGuard<'_, Option<Arc<Index>>> {
        self.inner
            .index
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The index of the project at `root`, read again when its files
    /// changed or another project is searched.
    fn index(&self, root: &Path, fresh: bool) -> Arc<Index> {
        let settings = self.inner.settings.get();
        let prefs = settings.map_or_else(Arc::default, |s| s.prefs());
        let plugins = self.plugins();
        let lang = self.language();
        // Looked at with the lock let go: the check reads the disk.
        let held = self.lock().as_ref().map(Arc::clone);
        if let Some(index) = held {
            let follows = index.root() == root && index.follows(&prefs, &plugins, lang);
            if follows && (!fresh || index.is_current(root)) {
                return index;
            }
        }
        let made = Arc::new(Index::read(root, prefs, &plugins, lang));
        *self.lock() = Some(Arc::clone(&made));
        made
    }
}

impl Default for Finder {
    fn default() -> Self {
        Self::in_memory()
    }
}

#[byard::byard_controller]
impl Finder {
    /// Reads the project at `root` for searching, again when its files
    /// changed since; answers how many things it holds. Search Everywhere
    /// calls it when it opens.
    #[allow(clippy::needless_pass_by_value)]
    fn open(&self, root: String) -> i64 {
        let index = self.index(Path::new(&root), true);
        i64::try_from(index.entries().len()).unwrap_or(i64::MAX)
    }

    /// What `query` finds in the project at `root`, in the tab `tab`
    /// (`all`, `files`, `views`, `previews`, `tokens` or `actions`), best
    /// first. An empty query lists the files the caret was in last, then
    /// the tab's things in order.
    #[allow(clippy::needless_pass_by_value)]
    fn search(&self, root: String, query: String, tab: String) -> Vec<Found> {
        let index = self.index(Path::new(&root), false);
        let only = Kind::of_tab(&tab);
        let lang = self.language();
        if query.trim().is_empty() {
            return unsearched(&index, only, &self.inner.locations.files(&root), lang);
        }
        ranked_in(index.entries(), &query, only, lang)
    }

    /// Notes that the caret is at `line` and `column` of `file` in the
    /// project at `root`; answers whether it was a place (a file and a
    /// line).
    #[allow(clippy::needless_pass_by_value)]
    fn visited(&self, root: String, file: String, line: i64, column: i64) -> bool {
        if file.is_empty() || line < 1 {
            return false;
        }
        let line = u32::try_from(line).unwrap_or(u32::MAX);
        let column = u32::try_from(column.max(1)).unwrap_or(u32::MAX);
        self.inner.locations.note(&root, &file, line, column, false);
        true
    }

    /// The places of the project at `root`, newest first, each with its
    /// lines; only the changed ones when `edited_only`.
    #[allow(clippy::needless_pass_by_value)]
    fn recent_locations(&self, root: String, edited_only: bool) -> Vec<Location> {
        let places = self.inner.locations.of(&root, edited_only);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let root = PathBuf::from(root);
        let mut sources: HashMap<&str, Option<source::Source>> = HashMap::new();
        let mut out = Vec::with_capacity(places.len());
        let plugins = self.plugins();
        let lang = self.language();
        for place in &places {
            let read = sources
                .entry(place.file.as_str())
                .or_insert_with(|| source::read(&root.join(&place.file), plugins.languages()).ok());
            // A file that is gone, or now shorter than the place, is not a
            // place any more.
            let Some(read) = read else {
                continue;
            };
            let at = usize::try_from(place.line).unwrap_or(usize::MAX);
            if at == 0 || at > read.lines.len() {
                continue;
            }
            let from = at.saturating_sub(2);
            let to = (at + 1).min(read.lines.len());
            out.push(Location {
                file: place.file.clone(),
                name: place
                    .file
                    .rsplit_once('/')
                    .map_or(place.file.as_str(), |(_, n)| n)
                    .to_string(),
                line: i64::from(place.line),
                column: i64::from(place.column),
                edited: place.edited,
                view: read.lines[at - 1].view.clone(),
                ago: ago(lang, now.saturating_sub(place.at)),
                lines: read.lines[from..to].to_vec(),
            });
        }
        out
    }
}

/// `entries` ranked against `query`, of the kind `only` or, for All, the
/// best few of each kind under a heading, the kinds in the order of their
/// best.
#[must_use]
pub fn ranked(entries: &[Entry], query: &str, only: Option<Kind>) -> Vec<Found> {
    ranked_in(entries, query, only, Language::En)
}

/// `entries` ranked against `query` in `lang`, of the kind `only` or, for All,
/// the best few of each kind under a heading, the kinds in the order of their
/// best.
#[must_use]
pub fn ranked_in(entries: &[Entry], query: &str, only: Option<Kind>, lang: Language) -> Vec<Found> {
    let mut matcher = Matcher::new(query);
    let mut scored: Vec<(i32, usize)> = Vec::new();
    for (at, entry) in entries.iter().enumerate() {
        if only.is_some_and(|k| k != entry.kind) {
            continue;
        }
        let on_name = matcher.score(&entry.name, None);
        let on_also = if entry.also.is_empty() {
            None
        } else {
            matcher.score(&entry.also, None).map(|s| s - ALSO_LESS)
        };
        if let Some(score) = on_name.max(on_also) {
            scored.push((score, at));
        }
    }
    // Best first; a tie goes to the shorter name, then the earlier entry.
    let order = |a: &(i32, usize), b: &(i32, usize)| {
        b.0.cmp(&a.0)
            .then_with(|| entries[a.1].name.len().cmp(&entries[b.1].name.len()))
            .then_with(|| a.1.cmp(&b.1))
    };
    let picked: Vec<(i32, usize)> = if only.is_some() {
        if scored.len() > SHOWN {
            scored.select_nth_unstable_by(SHOWN - 1, order);
            scored.truncate(SHOWN);
        }
        scored.sort_unstable_by(order);
        scored
    } else {
        scored.sort_unstable_by(order);
        let mut groups: Vec<(Kind, Vec<(i32, usize)>)> = Vec::new();
        for hit in scored {
            let kind = entries[hit.1].kind;
            match groups.iter_mut().find(|(k, _)| *k == kind) {
                Some((_, group)) if group.len() < SHOWN_IN_ALL => group.push(hit),
                Some(_) => {}
                None => groups.push((kind, vec![hit])),
            }
        }
        groups.into_iter().flat_map(|(_, group)| group).collect()
    };
    let mut places = Vec::new();
    let mut previous: Option<Kind> = None;
    picked
        .into_iter()
        .map(|(_, at)| {
            let entry = &entries[at];
            let parts = match matcher.score(&entry.name, Some(&mut places)) {
                Some(_) => parts(&entry.name, &places),
                None => parts(&entry.name, &[]),
            };
            let heading = if only.is_none() && previous != Some(entry.kind) {
                String::from(entry.kind.heading_in(lang))
            } else {
                String::new()
            };
            previous = Some(entry.kind);
            found(entry, parts, heading)
        })
        .collect()
}

/// What an empty query lists: in All and Files, the files the caret was in
/// last; then the tab's things in the index's order.
fn unsearched(index: &Index, only: Option<Kind>, recent: &[String], lang: Language) -> Vec<Found> {
    let entries = index.entries();
    let mut out: Vec<Found> = Vec::new();
    if matches!(only, None | Some(Kind::File)) {
        for file in recent.iter().take(SHOWN_IN_ALL * 2) {
            if let Some(entry) = entries
                .iter()
                .find(|e| e.kind == Kind::File && &e.file == file)
            {
                let heading = if out.is_empty() {
                    String::from(words::tr(lang, "Recent files"))
                } else {
                    String::new()
                };
                out.push(found(entry, parts(&entry.name, &[]), heading));
            }
        }
    }
    if let Some(kind) = only {
        let listed = out.len();
        let rest: Vec<Found> = entries
            .iter()
            .filter(|e| e.kind == kind)
            // A recent file is not listed twice.
            .filter(|e| kind != Kind::File || !out.iter().any(|f| f.file == e.file))
            .take(SHOWN.saturating_sub(listed))
            .map(|e| found(e, parts(&e.name, &[]), String::new()))
            .collect();
        out.extend(rest);
    }
    out
}

fn found(entry: &Entry, parts: Vec<Part>, heading: String) -> Found {
    Found {
        kind: entry.kind.name().to_string(),
        parts,
        name: entry.name.clone(),
        detail: entry.detail.clone(),
        file: entry.file.clone(),
        line: entry.line,
        action: entry.action.clone(),
        heading,
    }
}

/// `name` cut into runs of matched and unmatched letters; `places` are the
/// matched letters' indexes, in characters, in order.
#[must_use]
pub fn parts(name: &str, places: &[usize]) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let mut next = places.iter().copied().peekable();
    for (at, c) in name.chars().enumerate() {
        let hit = next.next_if_eq(&at).is_some();
        match out.last_mut() {
            Some(last) if last.hit == hit => last.text.push(c),
            _ => out.push(Part {
                text: c.to_string(),
                hit,
            }),
        }
    }
    out
}

/// `seconds` ago, as a person says it.
fn ago(lang: Language, seconds: u64) -> String {
    match seconds {
        0..60 => String::from(words::tr(lang, "just now")),
        60..3600 => {
            let minutes = seconds / 60;
            if minutes == 1 {
                String::from(words::tr(lang, "1 min ago"))
            } else {
                words::say(
                    lang,
                    "{minutes} min ago",
                    &[("minutes", Arg::from(minutes))],
                )
            }
        }
        3600..86_400 => {
            let hours = seconds / 3600;
            if hours == 1 {
                String::from(words::tr(lang, "an hour ago"))
            } else {
                words::say(lang, "{hours} hours ago", &[("hours", Arg::from(hours))])
            }
        }
        _ => {
            let days = seconds / 86_400;
            if days == 1 {
                String::from(words::tr(lang, "yesterday"))
            } else {
                words::say(lang, "{days} days ago", &[("days", Arg::from(days))])
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: Kind, name: &str, also: &str) -> Entry {
        Entry {
            kind,
            name: name.to_string(),
            detail: String::new(),
            also: also.to_string(),
            file: String::new(),
            line: 0,
            action: String::new(),
        }
    }

    #[test]
    fn a_name_is_cut_where_the_query_matched() {
        let cut = parts("ProductList", &[0, 1, 7]);
        let runs: Vec<(&str, bool)> = cut.iter().map(|p| (p.text.as_str(), p.hit)).collect();
        assert_eq!(
            runs,
            vec![("Pr", true), ("oduct", false), ("L", true), ("ist", false)]
        );
        assert_eq!(parts("abc", &[]).len(), 1);
    }

    #[test]
    fn a_tab_ranks_its_own_kind_and_all_groups_the_kinds() {
        let entries = vec![
            entry(Kind::File, "products.byd", "src/products.byd"),
            entry(Kind::View, "ProductList", ""),
            entry(Kind::View, "Spline", ""),
            entry(Kind::Action, "Show the canvas", "mode design previews"),
            entry(Kind::Preview, "plain", "ProductList/plain"),
        ];
        let views = ranked(&entries, "pl", Some(Kind::View));
        let names: Vec<&str> = views.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["ProductList", "Spline"]);
        assert!(views.iter().all(|f| f.heading.is_empty()));

        let all = ranked(&entries, "prodl", None);
        let names: Vec<(&str, &str)> = all
            .iter()
            .map(|f| (f.name.as_str(), f.heading.as_str()))
            .collect();
        // The preview is found by its view's name, with less weight.
        assert_eq!(names[0], ("ProductList", "Views"));
        assert!(names.contains(&("plain", "Previews")));

        let by_words = ranked(&entries, "design", Some(Kind::Action));
        assert_eq!(by_words.len(), 1);
    }

    #[test]
    fn a_tab_shows_at_most_its_share() {
        let entries: Vec<Entry> = (0..200)
            .map(|n| entry(Kind::File, &format!("file{n}.byd"), ""))
            .collect();
        assert_eq!(ranked(&entries, "file", Some(Kind::File)).len(), SHOWN);
        assert_eq!(ranked(&entries, "file", None).len(), SHOWN_IN_ALL);
    }

    #[test]
    fn a_time_is_said_as_a_person_says_it() {
        assert_eq!(ago(Language::En, 5), "just now");
        assert_eq!(ago(Language::En, 60), "1 min ago");
        assert_eq!(ago(Language::En, 300), "5 min ago");
        assert_eq!(ago(Language::En, 3700), "an hour ago");
        assert_eq!(ago(Language::En, 90_000), "yesterday");
        assert_eq!(ago(Language::En, 3 * 86_400), "3 days ago");
    }
}
