//! Plugins: folders that add themes, languages, snippets, actions and panels
//! to Iris (RFC-0088).
//!
//! ```text
//! json-tools/
//!   plugin.toml          what it is, its actions and its panels
//!   themes/*.toml        as the user's own, or as Zed's
//!   languages/*.toml     how a language is coloured
//!   snippets/rust.json   as Zed's and VS Code's
//!   src/*.byd            the views of its panels
//! ```
//!
//! The ones that are installed are folders of Iris's data, and one that is
//! being made is read where it is written. What a plugin can run is what its
//! file says and nothing runs until the person has said yes to that: a plugin
//! whose commands are others asks again.

pub mod editor;
pub mod manifest;
pub mod panel;
mod run;
pub mod snippets;
pub mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use byard_core::KeyChord;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::languages::{Language, Languages};
use crate::words::{self, Arg, Language as UiLanguage};
use crate::{programs, tree};
use manifest::{Action, Gives, Manifest, Reads};
pub use run::Place;
use snippets::{Snippets, Written};

/// How long an action's program may take.
const LONGEST: Duration = Duration::from_secs(30);

/// What is kept of a plugin between runs, by its id.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// Whether it was put aside.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    off: bool,
    /// The commands the person said yes to.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    allowed: BTreeSet<String>,
    /// Where it is, for one that is read where it is written.
    #[serde(skip_serializing_if = "Option::is_none")]
    linked: Option<PathBuf>,
    /// The address it came from.
    #[serde(skip_serializing_if = "String::is_empty")]
    from: String,
}

/// A plugin that was read.
#[derive(Debug)]
struct Plugin {
    manifest: Manifest,
    folder: PathBuf,
    linked: bool,
    from: String,
    on: bool,
    /// The commands it waits for a yes to.
    asks: Vec<String>,
    themes: Vec<PathBuf>,
    languages: Vec<Arc<Language>>,
    snippets: Snippets,
    /// What is wrong with what it brings.
    problems: Vec<String>,
}

/// A plugin, as the panel shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct PluginRow {
    /// What it is known by.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it is for.
    pub about: String,
    /// Who made it.
    pub by: String,
    /// Whether it is in use.
    pub on: bool,
    /// Whether it is read where it is written.
    pub linked: bool,
    /// Whether it came from an address, where a newer one may be.
    pub updates: bool,
    /// Where it is, as a person reads it.
    pub shown: String,
    /// What it adds: `2 themes, 1 action`.
    pub brings: String,
    /// The commands it waits for a yes to (canonical persisted keys).
    pub asks: Vec<String>,
    /// The commands it waits for a yes to, translated for display.
    #[host(rename = "asksShown")]
    pub asks_shown: Vec<String>,
    /// What is wrong with it.
    pub problems: Vec<String>,
}

/// An action of a plugin's.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct PluginAction {
    /// What it is run by: `json-tools/sort`.
    pub id: String,
    /// Its name.
    pub title: String,
    /// Its keys, as a shortcut is written, or the empty text.
    pub keys: String,
}

/// A panel of a plugin's.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct PluginPanel {
    /// What it is shown by: `json-tools/notes`.
    pub id: String,
    /// Its name.
    pub title: String,
}

/// Every plugin there is and what they add.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct PluginsNow {
    /// The plugins, by name.
    pub rows: Vec<PluginRow>,
    /// The actions of those that are on.
    pub actions: Vec<PluginAction>,
    /// Their panels.
    pub panels: Vec<PluginPanel>,
    /// Folders that are no plugin, and why.
    pub problems: Vec<String>,
}

/// What a panel is drawn from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelSource {
    /// What the plugin is known by.
    pub id: String,
    /// Its folder.
    pub folder: PathBuf,
    /// The panel's name.
    pub title: String,
    /// The view.
    pub view: String,
    /// The programs it may run now.
    pub programs: Vec<String>,
    /// Whether it may use the network now.
    pub network: bool,
}

/// What came of an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
    /// Nothing to show.
    Nothing,
    /// This is said.
    Notice(String),
    /// This goes where what was read is.
    Text(String),
}

#[derive(Default)]
struct Held {
    /// The folder of each, also of one that cannot be read.
    looked_in: Arc<Vec<PathBuf>>,
    plugins: Arc<Vec<Plugin>>,
    problems: Arc<Vec<String>>,
    /// The user's own snippets.
    snippets: Arc<Snippets>,
}

/// The plugins of the user.
#[derive(Default)]
pub struct Plugins {
    /// Where the installed ones are.
    folder: PathBuf,
    /// What is kept of them.
    file: PathBuf,
    /// The user's own snippets.
    snippets: PathBuf,
    languages: Languages,
    held: Mutex<Held>,
    /// Shared Spanish flag from `Iris`.
    is_spanish: Arc<AtomicBool>,
    /// How many times they were read, told each time.
    told: watch::Sender<u64>,
}

impl Plugins {
    /// Those in Iris's data directory. The default ones are none.
    #[must_use]
    pub fn at(data_dir: &Path) -> Self {
        let plugins = Self {
            folder: data_dir.join("plugins"),
            file: data_dir.join("plugins.json"),
            snippets: data_dir.join("snippets"),
            languages: Languages::default(),
            held: Mutex::default(),
            is_spanish: Arc::new(AtomicBool::new(false)),
            told: watch::Sender::new(0),
        };
        plugins.read();
        plugins
    }

    /// Follows the shared Spanish flag from `Iris`.
    #[must_use]
    pub fn with_language(mut self, is_spanish: Arc<AtomicBool>) -> Self {
        self.is_spanish = is_spanish;
        self
    }

    /// The language used for display strings and errors.
    #[must_use]
    pub fn language(&self) -> UiLanguage {
        if self.is_spanish.load(Ordering::Relaxed) {
            UiLanguage::Es
        } else {
            UiLanguage::En
        }
    }

    /// Wakes `watch::plugins` so translated rows and notices re-emit after a
    /// language switch.
    pub fn note_language_change(&self) {
        self.told.send_modify(|times| *times += 1);
    }

    /// The languages there are, with theirs.
    #[must_use]
    pub const fn languages(&self) -> &Languages {
        &self.languages
    }

    /// Makes the folders the user puts things in: one that is not there cannot
    /// be watched.
    pub fn make_folders(&self) {
        for folder in [&self.folder, &self.snippets] {
            let _ = std::fs::create_dir_all(folder);
        }
    }

    /// The folders whose files say what they are: the one of the installed
    /// ones, the user's own snippets, and those in each plugin.
    #[must_use]
    pub fn folders(&self) -> Vec<PathBuf> {
        let mut out = vec![
            self.folder.as_path().to_owned(),
            self.snippets.as_path().to_owned(),
        ];
        let looked_in = Arc::clone(&self.held().looked_in);
        for plugin in looked_in.iter() {
            out.push(plugin.as_path().to_owned());
            let within = ["themes", "languages", "snippets", "src"];
            out.extend(within.iter().map(|w| plugin.join(w)));
        }
        out.retain(|f| f.is_dir());
        out
    }

    /// Each time they are others.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.told.subscribe()
    }

    /// Another number each time they are others.
    #[must_use]
    pub fn generation(&self) -> u64 {
        *self.told.borrow()
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn plugins(&self) -> Arc<Vec<Plugin>> {
        Arc::clone(&self.held().plugins)
    }

    /// Reads them again from their files.
    pub fn read(&self) {
        let mut kept = self.kept();
        let mut plugins = Vec::new();
        let mut problems = Vec::new();
        let mut renamed = false;
        // Each with what it is known by here: the name of its folder, or what
        // it was added as. What the person said yes to is kept under it.
        let mut folders: Vec<(PathBuf, String, bool)> = std::fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.path()))
            // One that begins with a dot is not whole yet.
            .filter(|p| p.is_dir() && !name_of(p).starts_with('.'))
            .map(|p| {
                let id = name_of(&p);
                (p, id, false)
            })
            .collect();
        folders.extend(kept.iter().filter_map(|(id, kept)| {
            let folder = kept.linked.as_deref()?;
            Some((folder.to_owned(), id.as_str().to_owned(), true))
        }));
        folders.sort_unstable();
        let lang = self.language();
        let looked_in = folders.iter().map(|f| f.0.as_path().to_owned()).collect();
        for (folder, id, linked) in folders {
            match Manifest::read_in(lang, &folder) {
                // One that takes the name of another would have what the person
                // let that one do. One that is being written may have a new
                // name, and begins again with nothing let to it.
                Ok(manifest)
                    if manifest.id != id && (!linked || kept.contains_key(&manifest.id)) =>
                {
                    let folder_name = name_of(&folder);
                    problems.push(words::say(
                        lang,
                        "{folder}: it says it is \"{manifest_id}\", and it was added as \"{id}\"",
                        &[
                            ("folder", Arg::from(folder_name.as_str())),
                            ("manifest_id", Arg::from(manifest.id.as_str())),
                            ("id", Arg::from(id.as_str())),
                        ],
                    ));
                }
                Ok(manifest) => {
                    if manifest.id != id {
                        kept.remove(&id);
                        let new = Kept {
                            linked: Some(folder.as_path().to_owned()),
                            ..Kept::default()
                        };
                        kept.insert(manifest.id.as_str().to_owned(), new);
                        renamed = true;
                    }
                    let none = Kept::default();
                    let kept = kept.get(&manifest.id).unwrap_or(&none);
                    // The one that is being written comes before its copy.
                    let twice = plugins
                        .iter()
                        .position(|p: &Plugin| p.manifest.id == manifest.id);
                    match twice {
                        Some(at) if linked => {
                            plugins[at] = Plugin::read(lang, manifest, folder, linked, kept);
                        }
                        Some(_) => {}
                        None => plugins.push(Plugin::read(lang, manifest, folder, linked, kept)),
                    }
                }
                Err(why) => problems.push(format!("{}: {why}", name_of(&folder))),
            }
        }
        if renamed {
            problems.extend(self.save(&kept).err());
        }
        plugins.sort_by_key(|p| p.manifest.name.to_lowercase());
        let on = || plugins.iter().filter(|p| p.on);
        self.languages.plug(
            on().flat_map(|p| p.languages.iter().map(Arc::clone))
                .collect(),
        );
        let mut own = Snippets::new();
        snippets::read_in(lang, &self.snippets, &mut own, &mut problems);
        *self.held() = Held {
            looked_in: Arc::new(looked_in),
            plugins: Arc::new(plugins),
            problems: Arc::new(problems),
            snippets: Arc::new(own),
        };
        self.told.send_modify(|times| *times += 1);
    }

    fn kept(&self) -> BTreeMap<String, Kept> {
        let text = std::fs::read_to_string(&self.file).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// Changes what is kept of the plugin `id`, and reads them again.
    fn keep(&self, id: &str, change: impl FnOnce(&mut Kept)) -> Result<(), String> {
        let mut kept = self.kept();
        change(kept.entry(id.to_owned()).or_default());
        self.write(&kept)
    }

    fn write(&self, kept: &BTreeMap<String, Kept>) -> Result<(), String> {
        self.save(kept)?;
        self.read();
        Ok(())
    }

    fn save(&self, kept: &BTreeMap<String, Kept>) -> Result<(), String> {
        let text = serde_json::to_string_pretty(kept).map_err(|e| e.to_string())?;
        if let Some(folder) = self.file.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        crate::buffers::write_atomically(&self.file, &text).map_err(|e| {
            let path = tree::shown(&self.file);
            let err = e.to_string();
            words::say(
                self.language(),
                "{path} cannot be written: {error}",
                &[
                    ("path", Arg::from(path.as_str())),
                    ("error", Arg::from(err.as_str())),
                ],
            )
        })
    }

    /// What the views show.
    #[must_use]
    pub fn now(&self) -> PluginsNow {
        self.now_in(self.language())
    }

    /// What the views show, translated into `lang`.
    #[must_use]
    pub fn now_in(&self, lang: UiLanguage) -> PluginsNow {
        let (plugins, problems) = {
            let held = self.held();
            (Arc::clone(&held.plugins), Arc::clone(&held.problems))
        };
        let on = || plugins.iter().filter(|p| p.on);
        PluginsNow {
            rows: plugins.iter().map(|p| p.row(lang)).collect(),
            actions: on()
                .flat_map(|p| {
                    p.manifest.actions.iter().map(|a| PluginAction {
                        id: format!("{}/{}", p.manifest.id, a.id),
                        title: a.title.as_str().to_owned(),
                        keys: a.keys.as_str().to_owned(),
                    })
                })
                .collect(),
            panels: on()
                .flat_map(|p| {
                    p.manifest.panels.iter().map(|a| PluginPanel {
                        id: format!("{}/{}", p.manifest.id, a.id),
                        title: a.title.as_str().to_owned(),
                    })
                })
                .collect(),
            problems: problems.iter().map(ToOwned::to_owned).collect(),
        }
    }

    /// The files of the themes of those that are on, each with the name of its
    /// plugin.
    #[must_use]
    pub fn themes(&self) -> Vec<(PathBuf, String)> {
        let plugins = self.plugins();
        let on = plugins.iter().filter(|p| p.on);
        on.flat_map(|p| {
            let name = p.manifest.name.as_str();
            p.themes
                .iter()
                .map(move |t| (t.to_owned(), name.to_owned()))
        })
        .collect()
    }

    /// Gives each snippet for `language` that begins as `word` to `take`, the
    /// user's own first.
    pub fn snippets(&self, language: &str, word: &str, mut take: impl FnMut(&Written)) {
        let (plugins, own) = {
            let held = self.held();
            (Arc::clone(&held.plugins), Arc::clone(&held.snippets))
        };
        snippets::starting(&own, language, word).for_each(&mut take);
        for plugin in plugins.iter().filter(|p| p.on) {
            snippets::starting(&plugin.snippets, language, word).for_each(&mut take);
        }
    }

    /// Each action that is on, with its keys as this computer writes them.
    pub fn each_action(&self, mut take: impl FnMut(&str, &str, &str, String)) {
        for plugin in self.plugins().iter().filter(|p| p.on) {
            for action in &plugin.manifest.actions {
                let keys = KeyChord::parse(&action.keys);
                let keys = keys.map_or_else(|_| String::new(), |k| crate::settings::shown(&k));
                let id = format!("{}/{}", plugin.manifest.id, action.id);
                take(&id, &action.title, &plugin.manifest.name, keys);
            }
        }
    }

    /// What the action `id` reads, when it may be run on a document of
    /// `language`, or on none.
    ///
    /// # Errors
    ///
    /// Why it may not.
    pub fn reads(&self, id: &str, language: Option<&str>) -> Result<Reads, String> {
        let lang = self.language();
        self.with_action(id, |plugin, action| {
            let writes = action.reads != Reads::Nothing || action.gives == Gives::Text;
            if language.is_none() && writes {
                return Err(words::say(
                    lang,
                    "{title} needs a file that is open",
                    &[("title", Arg::from(action.title.as_str()))],
                ));
            }
            let of = |l: &String| language.is_some_and(|language| l.eq_ignore_ascii_case(language));
            if !action.languages.is_empty() && !action.languages.iter().any(of) {
                let some = action.languages.join(", ");
                return Err(words::say(
                    lang,
                    "{title} is for {languages}",
                    &[
                        ("title", Arg::from(action.title.as_str())),
                        ("languages", Arg::from(some.as_str())),
                    ],
                ));
            }
            plugin.may(lang, &manifest::asks_to_run(&action.run))?;
            Ok(action.reads)
        })
    }

    /// Runs the action `id` at `place`, reading `input`.
    ///
    /// # Errors
    ///
    /// Why it was not run, or what went wrong.
    pub fn run(&self, id: &str, place: &Place, input: &str) -> Result<Came, String> {
        let lang = self.language();
        self.with_action(id, |plugin, action| {
            plugin.may(lang, &manifest::asks_to_run(&action.run))?;
            let wrote = run::run_in(lang, &action.run, &plugin.folder, place, input, LONGEST)?;
            Ok(match action.gives {
                Gives::Nothing => Came::Nothing,
                Gives::Notice => Came::Notice(wrote.trim().to_owned()),
                Gives::Text => Came::Text(wrote),
            })
        })
    }

    fn with_action<T>(
        &self,
        id: &str,
        then: impl FnOnce(&Plugin, &Action) -> Result<T, String>,
    ) -> Result<T, String> {
        let lang = self.language();
        let plugins = self.plugins();
        let (plugin, action) = id.split_once('/').unwrap_or((id, ""));
        let plugin = plugins.iter().find(|p| p.on && p.manifest.id == plugin);
        let found = plugin.and_then(|p| {
            let action = p.manifest.actions.iter().find(|a| a.id == action)?;
            Some((p, action))
        });
        match found {
            Some((plugin, action)) => then(plugin, action),
            None => Err(words::say(
                lang,
                "there is no action {id}",
                &[("id", Arg::from(id))],
            )),
        }
    }

    /// What the panel `id` is drawn from.
    #[must_use]
    pub fn panel(&self, id: &str) -> Option<PanelSource> {
        let plugins = self.plugins();
        let (plugin, panel) = id.split_once('/')?;
        let plugin = plugins.iter().find(|p| p.on && p.manifest.id == plugin)?;
        let panel = plugin.manifest.panels.iter().find(|p| p.id == panel)?;
        let programs = plugin.manifest.programs.iter();
        let lang = self.language();
        Some(PanelSource {
            id: plugin.manifest.id.as_str().to_owned(),
            folder: plugin.folder.as_path().to_owned(),
            title: panel.title.as_str().to_owned(),
            view: panel.view.as_str().to_owned(),
            network: plugin.manifest.network && plugin.may(lang, manifest::NETWORK).is_ok(),
            programs: programs
                .filter(|p| {
                    plugin
                        .may(lang, &manifest::asks_for_program(p.trim()))
                        .is_ok()
                })
                .map(|p| p.trim().to_owned())
                .collect(),
        })
    }

    /// Puts the plugin `id` in use, or aside.
    ///
    /// # Errors
    ///
    /// Why it could not be kept.
    pub fn turn(&self, id: &str, on: bool) -> Result<(), String> {
        self.keep(id, |kept| kept.off = !on)
    }

    /// Says yes to the commands the plugin `id` asks for, which are `seen`: what
    /// it says now may be another thing.
    ///
    /// # Errors
    ///
    /// Why it could not be kept.
    pub fn allow(&self, id: &str, seen: Vec<String>) -> Result<(), String> {
        self.keep(id, |kept| kept.allowed.extend(seen))
    }

    /// Takes the plugin `id` away. One that is read where it is written stays
    /// there.
    ///
    /// # Errors
    ///
    /// Why it could not be.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        let lang = self.language();
        let plugins = self.plugins();
        let plugin = plugins.iter().find(|p| p.manifest.id == id);
        let plugin = plugin
            .ok_or_else(|| words::say(lang, "there is no plugin {id}", &[("id", Arg::from(id))]))?;
        if !plugin.linked {
            std::fs::remove_dir_all(&plugin.folder).map_err(|e| {
                let path = tree::shown(&plugin.folder);
                let err = e.to_string();
                words::say(
                    lang,
                    "{path} cannot be removed: {error}",
                    &[
                        ("path", Arg::from(path.as_str())),
                        ("error", Arg::from(err.as_str())),
                    ],
                )
            })?;
        }
        let mut kept = self.kept();
        kept.remove(id);
        self.write(&kept)
    }

    /// Adds the plugin at `from`, a folder, which is read where it is, or the
    /// address of a git repository. Gives its id.
    ///
    /// # Errors
    ///
    /// Why it could not be added.
    pub fn add(&self, from: &str) -> Result<String, String> {
        let lang = self.language();
        let from = from.trim();
        if is_address(from) {
            return self.fetch(from);
        }
        let folder = Path::new(from);
        let folder = folder.canonicalize().map_err(|_| {
            words::say(
                lang,
                "{from} is no folder, and no address of a repository",
                &[("from", Arg::from(from))],
            )
        })?;
        let manifest = Manifest::read_in(lang, &folder)?;
        self.is_new(&manifest)?;
        // Nothing that was let to another of its name, taken away by hand, is
        // let to it.
        self.keep(&manifest.id, |kept| {
            *kept = Kept {
                linked: Some(folder),
                ..Kept::default()
            };
        })?;
        Ok(manifest.id)
    }

    fn is_new(&self, manifest: &Manifest) -> Result<(), String> {
        let plugins = self.plugins();
        match plugins.iter().find(|p| p.manifest.id == manifest.id) {
            Some(there) => Err(words::say(
                self.language(),
                "{name} is there already",
                &[("name", Arg::from(there.manifest.name.as_str()))],
            )),
            None => Ok(()),
        }
    }

    /// Installs the one in the repository at `address`.
    fn fetch(&self, address: &str) -> Result<String, String> {
        let lang = self.language();
        std::fs::create_dir_all(&self.folder).map_err(|e| e.to_string())?;
        // Under another name until it is known to be one.
        let new = self.folder.join(format!(".new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&new);
        let done = git(
            lang,
            &["clone", "--quiet", "--depth", "1", "--", address],
            Some(&new),
        )
        .and_then(|()| Manifest::read_in(lang, &new))
        .and_then(|manifest| {
            self.is_new(&manifest)?;
            std::fs::rename(&new, self.folder.join(&manifest.id)).map_err(|e| e.to_string())?;
            Ok(manifest.id)
        });
        if done.is_err() {
            let _ = std::fs::remove_dir_all(&new);
        }
        let id = done?;
        self.keep(&id, |kept| {
            *kept = Kept {
                from: address.to_owned(),
                ..Kept::default()
            };
        })?;
        Ok(id)
    }

    /// Brings the newest of the plugin `id` from where it came. Says whether
    /// there was one.
    ///
    /// # Errors
    ///
    /// Why it could not be brought.
    pub fn update(&self, id: &str) -> Result<bool, String> {
        let lang = self.language();
        let plugins = self.plugins();
        let plugin = plugins
            .iter()
            .find(|p| p.manifest.id == id && !p.from.is_empty());
        let plugin = plugin.ok_or_else(|| {
            words::say(
                lang,
                "{id} did not come from an address",
                &[("id", Arg::from(id))],
            )
        })?;
        let at = tree::shown(&plugin.folder);
        let head = || std::fs::read_to_string(plugin.folder.join(".git/FETCH_HEAD")).ok();
        let version = |m: &Manifest| m.version.as_str().to_owned();
        let before = (head(), version(&plugin.manifest));
        git(lang, &["-C", &at, "pull", "--quiet", "--ff-only"], None)?;
        self.read();
        let now = Manifest::read_in(lang, &plugin.folder)?;
        if now.id != id {
            return Err(words::say(
                lang,
                "the new one says it is \"{new_id}\", not \"{id}\"",
                &[
                    ("new_id", Arg::from(now.id.as_str())),
                    ("id", Arg::from(id)),
                ],
            ));
        }
        Ok((head(), version(&now)) != before && now != plugin.manifest)
    }

    /// Writes a plugin to begin with in a new folder of `within`, and adds it.
    /// Gives its folder.
    ///
    /// # Errors
    ///
    /// Why it could not be written.
    pub fn create(&self, within: &Path) -> Result<PathBuf, String> {
        let taken = |id: &str| {
            within.join(id).exists() || self.plugins().iter().any(|p| p.manifest.id == id)
        };
        let (mut id, mut name) = ("my-plugin".to_owned(), "My plugin".to_owned());
        let mut n = 1;
        while taken(&id) {
            n += 1;
            (id, name) = (format!("my-plugin-{n}"), format!("My plugin {n}"));
        }
        let folder = within.join(&id);
        let write = |file: &str, text: &str| {
            let path = folder.join(file);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, text.replace("$ID", &id).replace("$NAME", &name))
        };
        write(manifest::FILE, include_str!("../template/plugin.toml"))
            .and_then(|()| write("src/panel.byd", include_str!("../template/src/panel.byd")))
            .and_then(|()| {
                write(
                    "snippets/byld.json",
                    include_str!("../template/snippets/byld.json"),
                )
            })
            .map_err(|e| {
                let path = tree::shown(&folder);
                let err = e.to_string();
                words::say(
                    self.language(),
                    "{path} cannot be written: {error}",
                    &[
                        ("path", Arg::from(path.as_str())),
                        ("error", Arg::from(err.as_str())),
                    ],
                )
            })?;
        self.add(&folder.to_string_lossy())?;
        Ok(folder)
    }
}

impl Plugin {
    fn read(
        lang: UiLanguage,
        manifest: Manifest,
        folder: PathBuf,
        linked: bool,
        kept: &Kept,
    ) -> Self {
        let mut problems = Vec::new();
        let mut snippets = Snippets::new();
        snippets::read_in(lang, &folder.join("snippets"), &mut snippets, &mut problems);
        let mut languages = Vec::new();
        for path in files(&folder.join("languages"), |e| e == "toml") {
            let read = std::fs::read_to_string(&path).map_err(|e| e.to_string());
            match read.and_then(|text| Language::read(&text)) {
                Ok(language) => languages.push(Arc::new(language)),
                Err(why) => problems.push(format!("languages/{}: {why}", name_of(&path))),
            }
        }
        let asks = manifest.asks().into_iter();
        Self {
            asks: asks.filter(|c| !kept.allowed.contains(c)).collect(),
            themes: files(&folder.join("themes"), |e| e == "toml" || e == "json"),
            from: kept.from.as_str().to_owned(),
            on: !kept.off,
            manifest,
            folder,
            linked,
            languages,
            snippets,
            problems,
        }
    }

    /// Whether the person said yes to `command`.
    fn may(&self, lang: UiLanguage, command: &str) -> Result<(), String> {
        if self.asks.iter().any(|c| c == command) {
            let name = &self.manifest.name;
            let shown = manifest::describe_consent_in(lang, command);
            return Err(words::say(
                lang,
                "{name} waits for your yes to {shown}: it is in Plugins",
                &[
                    ("name", Arg::from(name.as_str())),
                    ("shown", Arg::from(shown.as_ref())),
                ],
            ));
        }
        Ok(())
    }

    fn row(&self, lang: UiLanguage) -> PluginRow {
        let m = &self.manifest;
        PluginRow {
            id: m.id.as_str().to_owned(),
            name: m.name.as_str().to_owned(),
            version: m.version.as_str().to_owned(),
            about: m.about.as_str().to_owned(),
            by: m.by.as_str().to_owned(),
            on: self.on,
            linked: self.linked,
            updates: !self.from.is_empty(),
            shown: tree::home_relative(&self.folder),
            brings: self.brings(lang),
            asks: self.asks.iter().map(ToOwned::to_owned).collect(),
            asks_shown: self
                .asks
                .iter()
                .map(|k| manifest::describe_consent_in(lang, k).into_owned())
                .collect(),
            problems: self.problems.iter().map(ToOwned::to_owned).collect(),
        }
    }

    /// What it adds, counted.
    fn brings(&self, lang: UiLanguage) -> String {
        let snippets = self.snippets.values().map(Vec::len).sum();
        let mut out = String::new();
        for (n, one, more) in [
            (self.manifest.actions.len(), "action", "actions"),
            (self.manifest.panels.len(), "panel", "panels"),
            (self.themes.len(), "theme", "themes"),
            (self.languages.len(), "language", "languages"),
            (snippets, "snippet", "snippets"),
        ] {
            if n > 0 {
                let comma = if out.is_empty() { "" } else { ", " };
                let label = words::tr(lang, if n == 1 { one } else { more });
                let _ = write!(out, "{comma}{n} {label}");
            }
        }
        out
    }
}

/// The files of `folder` whose extension is `wanted`, by name.
fn files(folder: &Path, wanted: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten();
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(&wanted))
        .collect();
    files.sort_unstable();
    files
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Whether `from` is the address of a repository. Only what git fetches over a
/// network: it has others that run a program.
fn is_address(from: &str) -> bool {
    ["https://", "ssh://", "git@"]
        .iter()
        .any(|s| from.starts_with(s))
}

/// Runs git, which asks nothing: there is nobody to answer.
fn git(lang: UiLanguage, words: &[&str], into: Option<&Path>) -> Result<(), String> {
    let program =
        programs::find("git").ok_or_else(|| words::tr(lang, "git is not on this computer"))?;
    let out = programs::with_no_console(&mut Command::new(program))
        .args(words)
        .args(into)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            let err = e.to_string();
            words::say(
                lang,
                "git cannot be run: {error}",
                &[("error", Arg::from(err.as_str()))],
            )
        })?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let last = said.lines().rev().find(|l| !l.trim().is_empty());
    let detail = last.map_or_else(|| words::tr(lang, "it failed"), str::trim);
    Err(format!("git: {detail}"))
}

#[cfg(test)]
mod tests;
