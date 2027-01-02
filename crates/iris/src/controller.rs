//! The controller Iris's views reach with `inject Iris as iris`: the one
//! place that touches the file system, the running apps and other programs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::buffers::{Buffers, DocInfo};
use crate::cargo::{Cargo, CargoAsk};
use crate::debug::{DebugNow, Debugger};
use crate::editor::{CommandEditor, Editor};
use crate::editor_link::view::LinkView;
use crate::editor_link::{EditorLink, Heard, LinkedEditor, Subscription};
use crate::feedback::{self, Told};
use crate::files;
use crate::layout::{Layout, Recent, Shelf};
use crate::live::{Live, Sessions};
use crate::plugins::editor::PanelAsk;
use crate::plugins::panel::PanelHost;
use crate::plugins::{Plugins, PluginsNow};
use crate::problems::{self, Problem};
use crate::programs;
use crate::projects::{self, Place};
use crate::running::{AppSource, DiscoverySource, Listing};
use crate::runs::{Ended, Runs};
use crate::rust::RustNow;
use crate::settings::{self, Choice, SettingRow, Settings, SettingsNow};
use crate::source::{self, Source};
use crate::themes::{Themes, Wardrobe, Worn};
use crate::tree::{self, Listed, TreeRow};
use crate::usage::Usage;
use crate::watch::Changed;
use crate::words::{self, Arg, Language};

/// Declares [`Failure`]: each case with the function that makes it, all of them
/// said to a view as their kind and a sentence a person can read.
macro_rules! failures {
    ($($(#[$doc:meta])* $case:ident $make:ident;)*) => {
        /// What a failed call tells the view.
        #[derive(Debug, Clone, PartialEq, Eq, byard::HostError)]
        pub enum Failure {
            $(
                $(#[$doc])*
                #[host(message = "{says}")]
                $case {
                    /// What went wrong, in a sentence.
                    says: String,
                },
            )*
        }

        impl Failure {
            $(
                pub(crate) fn $make(says: impl Into<String>) -> Self {
                    Self::$case { says: says.into() }
                }
            )*

            /// What went wrong, in a sentence.
            #[must_use]
            pub fn says(self) -> String {
                match self {
                    $(Self::$case { says })|* => says,
                }
            }
        }
    };
}

failures! {
    /// What was asked for is not there.
    NotFound not_found;
    /// A file that is no text, or too much of it.
    NotText not_text;
    /// A file could not be read or written.
    Io io;
    /// The file is no longer the one that was read.
    Changed changed;
    /// The project could not be checked.
    Check check;
    /// The app could not be started.
    Run run;
    /// The app could not be ended.
    Stop stop;
    /// The attached app did not answer, or refused.
    Inspect inspect;
    /// The editor could not be opened.
    Editor editor;
    /// The system could not open a file.
    Open open;
    /// The previews could not do it.
    Canvas canvas;
    /// The source could not be edited.
    Edit edit;
    /// The project runs nothing of its own until the person trusts it.
    Untrusted untrusted;
    /// `cargo` could not do it.
    Cargo cargo;
}

/// A theme made to be changed.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Copied {
    /// Its name.
    pub name: String,
    /// Its file, as a person reads it.
    pub shown: String,
}

/// What Iris was started with, and what it needs before its first
/// screen.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct Launch {
    /// The project to open, or the empty text for the start screen.
    pub project: String,
    /// The process to attach to, or 0.
    pub attach: i64,
    /// Iris's version.
    pub version: String,
    /// The inspect protocol it speaks, `1.0`.
    pub protocol: String,
    /// The settings, and the themes they name.
    pub now: SettingsNow,
    /// The projects opened before, newest first.
    pub recent: Vec<Recent>,
    /// Which of the first steps to show, or their count for none.
    pub steps: i64,
    /// Whether shortcuts are written as on a Mac.
    pub apple: bool,
    /// Whether the window keeps the platform's title bar. On Linux its buttons
    /// go with it.
    pub framed: bool,
}

/// An open project.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct Project {
    /// Its name: `[project] name`, or its folder's.
    pub name: String,
    /// Its folder.
    pub root: String,
    /// Its entry file, as a tree id (`src/main.byd`), or the empty text.
    pub entry: String,
    /// The branch its repository has checked out, or the empty text.
    pub branch: String,
    /// Its files, in the order the project's tree shows them.
    pub rows: Vec<TreeRow>,
    /// Whether the tree was cut short at [`tree::MAX_ROWS`].
    pub truncated: bool,
    /// What is wrong with its `byard.toml`, or the empty text.
    pub problem: String,
    /// Whether it has a `byard.toml`: there are views in it to check and to
    /// draw.
    pub byard: bool,
    /// Whether it has a `Cargo.toml`: there is Rust in it to build and to run.
    pub cargo: bool,
    /// Whether the person lets it run what is its own.
    pub trusted: bool,
    /// How its window was arranged when it was last open.
    pub layout: Layout,
    /// Its files with a text that was not saved then, open again with it.
    pub unsaved: Vec<String>,
}

/// A run Iris started.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Started {
    /// Its process id.
    pub pid: i64,
    /// The command that was run.
    pub command: String,
    /// The trace file it writes, or the empty text.
    pub trace: String,
}

/// What Iris is asked to do when it starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Start {
    /// The project to open, or the start screen.
    pub project: Option<PathBuf>,
    /// The process to attach to.
    pub attach: Option<u32>,
}

/// Spoken language state shared between `Iris`, `watch`, `Finder`, and `Designer`.
pub(crate) struct Spoken {
    words: Arc<byard::Words>,
    is_spanish: Arc<AtomicBool>,
    /// 0 = follow OS locale, 1 = English, 2 = Spanish.
    system_language: AtomicU8,
}

impl Spoken {
    fn new(lang: Language) -> Self {
        Self {
            words: Arc::new(byard::Words::new(words::catalog(lang))),
            is_spanish: Arc::new(AtomicBool::new(lang.is_spanish())),
            system_language: AtomicU8::new(0),
        }
    }

    fn language(&self) -> Language {
        if self.is_spanish.load(Ordering::Relaxed) {
            Language::Es
        } else {
            Language::En
        }
    }

    fn resolve(&self, setting: &str) -> Language {
        match self.system_language.load(Ordering::Relaxed) {
            1 => words::resolve(setting, Some("en")),
            2 => words::resolve(setting, Some("es")),
            _ => {
                if setting.eq_ignore_ascii_case("es") {
                    Language::Es
                } else if setting.eq_ignore_ascii_case("en") {
                    Language::En
                } else {
                    words::system()
                }
            }
        }
    }

    /// Synchronizes `is_spanish` and `byard::Words` with `settings`.
    /// Returns `(lang, changed)` so callers can notify language-dependent streams.
    pub(crate) fn sync(&self, settings: &Settings) -> (Language, bool) {
        let lang = self.resolve(&settings.prefs().language);
        let was = self.is_spanish.swap(lang.is_spanish(), Ordering::Relaxed);
        self.words.speak(words::catalog(lang));
        (lang, was != lang.is_spanish())
    }
}

/// What the controller was made with.
struct Parts {
    shelf: Shelf,
    usage: Usage,
    settings: Arc<Settings>,
    spoken: Arc<Spoken>,
    wardrobe: Arc<Wardrobe>,
    plugins: Arc<Plugins>,
    apps: Arc<dyn AppSource>,
    /// The session with the attached app, which the calls that send to it
    /// share with the stream that reads it.
    sessions: Arc<Sessions>,
    /// Where "Open in editor" goes.
    editor: Arc<dyn Editor>,
    start: Start,
    /// The user's editor, through the project's language server (G16).
    link: Option<Arc<EditorLink>>,
    /// The attached app following the editor's cursor.
    _following: Option<Subscription>,
    /// The files open in Code mode (RFC-0079 §7).
    buffers: Arc<Buffers>,
    /// What the panels of the plugins are run with (RFC-0088).
    panels: Arc<PanelHost>,
    /// The runs Iris started.
    runs: Arc<Runs>,
    /// What `cargo` does for the Rust half of the project.
    cargo: Arc<Cargo>,
    /// What looks inside its programs.
    debugger: Arc<Debugger>,
}

/// Iris's controller. Cloned for every call, so what it holds is shared.
#[byard::byard_controller]
#[derive(Clone)]
pub struct Iris {
    parts: Arc<Parts>,
    guides: bool,
}

/// How many first steps there are: past the last, none is shown.
const STEPS: i64 = 6;

impl Iris {
    /// The controller for this user: its data in `data_dir`, the running
    /// apps from the discovery directory, starting as `start` says.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>, start: Start) -> Self {
        let apps = Arc::new(DiscoverySource::for_user());
        let iris = Self::with_source(data_dir, Arc::clone(&apps) as Arc<dyn AppSource>, start);
        apps.follow_language(iris.language_flag());
        iris
    }

    /// This one, showing the first steps to who has not seen them.
    #[must_use]
    pub fn guiding(mut self) -> Self {
        self.guides = true;
        self
    }

    /// The controller with its data in `data_dir` and the running apps from
    /// `apps`, starting as `start` says.
    #[must_use]
    pub fn with_source(
        data_dir: impl Into<PathBuf>,
        apps: Arc<dyn AppSource>,
        start: Start,
    ) -> Self {
        Self::with_source_and_link(data_dir, apps, start, None)
    }

    /// [`with_source`](Self::with_source), in step with the user's editor
    /// through `link` when there is one: "Open in editor" goes to it, the
    /// project opened is the one it follows, and its cursor outlines the
    /// element under it in the attached app.
    #[must_use]
    pub fn with_source_and_link(
        data_dir: impl Into<PathBuf>,
        apps: Arc<dyn AppSource>,
        start: Start,
        link: Option<Arc<EditorLink>>,
    ) -> Self {
        let data_dir: PathBuf = data_dir.into();
        let settings = Arc::new(Settings::at(&data_dir));
        let initial_lang = {
            let prefs = settings.prefs();
            if prefs.language.eq_ignore_ascii_case("es") {
                Language::Es
            } else if prefs.language.eq_ignore_ascii_case("en") {
                Language::En
            } else {
                words::system()
            }
        };
        let spoken = Arc::new(Spoken::new(initial_lang));
        let command = CommandEditor::new(Arc::clone(&settings));
        command.follow_language(Arc::clone(&spoken.is_spanish));
        let sessions = Arc::new(Sessions::new());
        sessions.follow_language(Arc::clone(&spoken.is_spanish));
        let (editor, following): (Arc<dyn Editor>, _) = match &link {
            Some(link) => {
                link.follow_language(Arc::clone(&spoken.is_spanish));
                sessions.keep_written();
                let following = follow_cursor(link, &sessions);
                let linked = LinkedEditor::new(Arc::clone(link), command);
                linked.follow_language(Arc::clone(&spoken.is_spanish));
                (Arc::new(linked), Some(following))
            }
            None => (Arc::new(command), None),
        };
        let plugins =
            Arc::new(Plugins::at(&data_dir).with_language(Arc::clone(&spoken.is_spanish)));
        let buffers = Arc::new(Buffers::keeping(
            link.as_ref().map(Arc::clone),
            Arc::clone(&settings),
            Arc::clone(&plugins),
            Some(&data_dir),
        ));
        buffers.follow_language(Arc::clone(&spoken.is_spanish));
        let wardrobe = Arc::new(Wardrobe::at(&data_dir).with(Arc::clone(&plugins)));
        let panels = PanelHost::new(
            Arc::clone(&plugins),
            Arc::clone(&wardrobe),
            Arc::clone(&buffers),
            data_dir.join("panels"),
        );
        let cargo = Arc::new(Cargo::new(buffers.documents()));
        cargo.follow_language(Arc::clone(&spoken.is_spanish));
        let debugger = Debugger::new(
            Arc::clone(&cargo),
            Arc::clone(buffers.stops()),
            Arc::clone(&settings),
        );
        debugger.follow_language(Arc::clone(&spoken.is_spanish));
        Self {
            guides: false,
            parts: Arc::new(Parts {
                cargo,
                debugger,
                editor,
                wardrobe,
                plugins,
                panels: Arc::new(panels),
                usage: Usage::at(&data_dir),
                shelf: Shelf::at(data_dir),
                apps,
                sessions,
                start,
                link,
                _following: following,
                buffers,
                settings,
                spoken,
                runs: Arc::new(Runs::default()),
            }),
        }
    }

    /// The file at `path` was written: what there is to build may be another,
    /// and what `cargo` said of it is of its old text once a server reads it.
    fn saved(&self, path: &Path) {
        let (cargo, servers) = (&self.parts.cargo, self.parts.buffers.servers());
        if path.file_name().is_some_and(|n| n == crate::cargo::FILE) && servers.is_trusted() {
            cargo.look();
        }
        if servers.now().state == "ready" {
            cargo.outdated(path);
        }
    }

    /// Counts that `what` was done, when the person said it may be.
    fn count(&self, what: &str) {
        if self.parts.settings.prefs().metrics {
            self.parts.usage.did(what);
        }
    }

    fn trusted(&self) -> Result<(), Failure> {
        if self.parts.buffers.servers().is_trusted() {
            return Ok(());
        }
        Err(Failure::untrusted(words::tr(
            self.language(),
            "the project is not trusted yet",
        )))
    }

    fn sync_language(&self) {
        let (_, changed) = self.parts.spoken.sync(&self.parts.settings);
        if changed {
            self.parts.plugins.note_language_change();
        }
    }

    fn set<'a>(
        &self,
        chosen: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Result<SettingsNow, Failure> {
        let settings = &self.parts.settings;
        settings.set(chosen).map_err(Failure::io)?;
        self.sync_language();
        if !settings.prefs().metrics {
            self.parts.usage.forget();
        }
        Ok(SettingsNow::of(settings, &self.parts.wardrobe))
    }

    /// The live word catalog shared with `byard::App` and `Glow`.
    #[must_use]
    pub fn words(&self) -> Arc<byard::Words> {
        Arc::clone(&self.parts.spoken.words)
    }

    /// The lock-free Spanish flag shared with `Finder`, `Designer`, and `Plugins`.
    #[must_use]
    pub fn language_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.parts.spoken.is_spanish)
    }

    /// The language Iris is speaking now.
    #[must_use]
    pub fn language(&self) -> Language {
        self.parts.spoken.language()
    }

    /// Overrides the system locale fallback so tests do not depend on host `LANG`.
    #[must_use]
    pub fn with_system_language(self, lang: Language) -> Self {
        let code = if lang.is_spanish() { 2 } else { 1 };
        self.parts
            .spoken
            .system_language
            .store(code, Ordering::Relaxed);
        self.sync_language();
        self
    }

    /// The plugins, whose actions the finder finds too.
    #[must_use]
    pub fn plugins_held(&self) -> Arc<Plugins> {
        Arc::clone(&self.parts.plugins)
    }

    /// What the plugins' panels are run with, for the elements that show them.
    #[must_use]
    pub fn panels_held(&self) -> Arc<PanelHost> {
        Arc::clone(&self.parts.panels)
    }

    /// The settings, which the search of the project goes by too.
    #[must_use]
    pub fn settings_held(&self) -> Arc<Settings> {
        Arc::clone(&self.parts.settings)
    }

    /// The files open in Code mode, whose documents the app shares with its
    /// `CodeEditor` and the canvas edits in place.
    #[must_use]
    pub fn buffers(&self) -> Arc<Buffers> {
        Arc::clone(&self.parts.buffers)
    }
}

#[byard::byard_controller]
impl Iris {
    /// What Iris was started with, its settings and its recent projects.
    fn launch(&self) -> Launch {
        let p = &self.parts;
        let now = SettingsNow::of(&p.settings, &p.wardrobe);
        let recent = p.shelf.recent();
        let project = p.start.project.as_deref();
        let project = project.map(|path| path.to_string_lossy().into_owned());
        // An app to attach to is what was asked for.
        let last = now.prefs.restore_on_startup == "last_session" && p.start.attach.is_none();
        let last = recent.first().filter(|_| last);
        Launch {
            project: project
                .or_else(|| last.map(|recent| recent.path.as_str().to_string()))
                .unwrap_or_default(),
            attach: p.start.attach.map_or(0, i64::from),
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: byard_inspect_protocol::PROTOCOL.to_string(),
            now,
            recent,
            steps: if self.guides { p.shelf.steps() } else { STEPS },
            apple: cfg!(target_os = "macos"),
            framed: cfg!(target_os = "linux"),
        }
    }

    /// Opens the project at `path`: a project folder, its `byard.toml`, a
    /// `.byd` file, or any folder. Remembers it among the recent projects.
    // The controller macro converts only owned arguments.
    #[allow(clippy::needless_pass_by_value)]
    fn open_project(&self, path: String) -> Result<Project, Failure> {
        let began = std::time::Instant::now();
        let given = PathBuf::from(&path);
        let path = given.canonicalize().map_err(|e| {
            let path = given.display().to_string();
            let err = e.to_string();
            Failure::not_found(words::say(
                self.language(),
                "cannot open {path}: {error}",
                &[
                    ("path", Arg::from(path.as_str())),
                    ("error", Arg::from(err.as_str())),
                ],
            ))
        })?;
        let (root, name, entry, problem) = describe(&path);
        let entry_rel = entry
            .as_deref()
            .and_then(|e| e.strip_prefix(&root).ok())
            .map(Path::to_path_buf);
        self.parts.settings.open_project(Some(&root));
        let servers = self.parts.buffers.servers();
        servers.open_project(Some(&root));
        let has_cargo = root.join(crate::cargo::FILE).is_file();
        self.parts.cargo.open_project(has_cargo.then_some(&*root));
        self.parts.debugger.open_project(Some(&root));
        let stops = self.parts.shelf.stops_file(&root);
        self.parts.buffers.stops().open_project(&root, Some(stops));
        let trusted = servers.is_trusted();
        if has_cargo && trusted {
            self.parts.cargo.look();
        }
        let prefs = self.parts.settings.prefs();
        let (rows, truncated) = tree::walk_in(
            self.language(),
            &root,
            &name,
            entry_rel.as_deref(),
            &Listed::of(&prefs),
        )
        .map_err(|e| Failure::not_found(e.format_in(self.language())))?;
        // A project that cannot be added to the recent list still opens.
        let _ = self.parts.shelf.remember(&name, &root);
        if let Some(link) = &self.parts.link {
            link.follow(&root);
        }
        let entry = entry_rel
            .map(|e| {
                e.components()
                    .filter_map(|c| c.as_os_str().to_str())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        let layout = self.parts.shelf.layout(&root);
        if prefs.metrics {
            self.parts.usage.opened(began.elapsed());
        }
        Ok(Project {
            layout: layout.unwrap_or_else(|| Layout::first(&prefs)),
            unsaved: self.parts.buffers.restore(&root.to_string_lossy()),
            branch: branch(&root),
            byard: root.join("byard.toml").is_file(),
            cargo: has_cargo,
            trusted,
            name,
            root: root.to_string_lossy().into_owned(),
            entry,
            rows,
            truncated,
            problem,
        })
    }

    /// Keeps that `seen` of the first steps were.
    fn keep_steps(&self, seen: i64) {
        // They are shown again, which harms nobody.
        let _ = self.parts.shelf.keep_steps(seen);
    }

    /// Counts that `what` was done, when the person said it may be.
    #[allow(clippy::needless_pass_by_value)]
    fn did(&self, what: String) {
        self.count(&what);
    }

    /// The numbers that may go with what a person thinks: this Iris, and what
    /// was counted.
    fn numbers(&self) -> String {
        self.parts.usage.said(self.parts.settings.prefs().metrics)
    }

    /// Writes a page at `path` with what a person thinks: what it is `about`,
    /// their `words`, the `numbers` they let in and their `pictures`. Gives where
    /// it is.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn write_feedback(
        &self,
        path: String,
        about: String,
        words: String,
        numbers: String,
        pictures: Vec<String>,
    ) -> Result<String, Failure> {
        let told = Told {
            about: &about,
            words: &words,
            numbers: &numbers,
            pictures: &pictures,
        };
        let path = Path::new(&path);
        feedback::write_in(self.language(), path, told).map_err(|e| {
            let err = e.to_string();
            Failure::io(words::say(
                self.language(),
                "the page was not written: {error}",
                &[("error", Arg::from(err.as_str()))],
            ))
        })?;
        Ok(tree::home_relative(path))
    }

    /// Where a project called `title` would go in the folder `within`, and why it
    /// cannot. An empty `within` is where the last one is.
    #[allow(clippy::needless_pass_by_value)]
    fn place_project(&self, title: String, within: String) -> Place {
        projects::place_in(self.language(), &title, &within, &self.parts.shelf.recent())
    }

    /// Makes the project called `title` in the folder `within`, beginning as
    /// `starter`, and gives its folder.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn create_project(
        &self,
        title: String,
        within: String,
        starter: String,
    ) -> Result<String, Failure> {
        let folder =
            projects::create_in(self.language(), &title, &within, &starter).map_err(Failure::io)?;
        self.count("create");
        Ok(folder.to_string_lossy().into_owned())
    }

    /// Makes the file `name` in the folder `within` of the project at `root`, and
    /// gives its id. A `.byd` file, which one with no ending is, begins with a
    /// view.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn make_file(&self, root: String, within: String, name: String) -> Result<String, Failure> {
        self.count("new file");
        files::make_in(self.language(), Path::new(&root), &within, &name)
    }

    /// Makes the folder `name` in the folder `within` of the project at `root`,
    /// and gives its id.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn make_folder(&self, root: String, within: String, name: String) -> Result<String, Failure> {
        files::make_folder_in(self.language(), Path::new(&root), &within, &name)
    }

    /// Calls the file or folder `id` of the project at `root` `name`, what is open
    /// of it saved, and gives its new id.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn rename_file(&self, root: String, id: String, name: String) -> Result<String, Failure> {
        let root = Path::new(&root);
        self.parts.buffers.close_under(&inside(root, &id)?)?;
        files::rename_in(self.language(), root, &id, &name)
    }

    /// Puts the file or folder `id` of the project at `root` in the system's
    /// trash, with what is open of it saved.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn discard_file(&self, root: String, id: String) -> Result<(), Failure> {
        let root = Path::new(&root);
        self.parts.buffers.close_under(&inside(root, &id)?)?;
        files::discard_in(self.language(), root, &id)
    }

    /// The file `id` of the project at `root`, read for the editor.
    // A controller method takes `&self` whether it needs it or not: it is how
    // byld calls it.
    #[allow(clippy::needless_pass_by_value)]
    fn source(&self, root: String, id: String) -> Result<Source, Failure> {
        let path = inside(Path::new(&root), &id)?;
        let lang = self.language();
        source::read_in(lang, &path, self.parts.plugins.languages()).map_err(|e| match e {
            source::SourceError::NotText | source::SourceError::TooLarge(_) => {
                Failure::not_text(e.format_in(lang))
            }
            source::SourceError::Unreadable(_) => Failure::io(e.format_in(lang)),
        })
    }

    /// Keeps `layout` for the project at `root`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn save_layout(&self, root: String, layout: Layout) -> Result<(), Failure> {
        self.parts
            .shelf
            .save_layout(Path::new(&root), &layout)
            .map_err(|e| {
                let err = e.to_string();
                Failure::io(words::say(
                    self.language(),
                    "cannot keep the layout: {error}",
                    &[("error", Arg::from(err.as_str()))],
                ))
            })
    }

    /// The settings in effect, now and each time they are others: chosen in
    /// Iris, or written in one of their files.
    fn settings(&self) -> impl byard::Stream<Item = SettingsNow> {
        let p = &self.parts;
        crate::watch::settings(
            Arc::clone(&p.settings),
            Arc::clone(&p.spoken),
            Arc::clone(&p.plugins),
            Arc::clone(&p.wardrobe),
            Arc::downgrade(&p.buffers),
        )
    }

    /// Every setting there is, with what it is now.
    #[byard(read)]
    fn setting_rows(&self) -> Vec<SettingRow> {
        self.parts.settings.rows_in(self.language())
    }

    /// Writes each of `chosen` in the user's file, and gives the settings that
    /// are in effect then.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn choose_settings(&self, chosen: Vec<Choice>) -> Result<SettingsNow, Failure> {
        let chosen = chosen.iter();
        self.set(chosen.map(|c| (c.key.as_str(), Some(c.value.as_str()))))
    }

    /// Takes the setting `key` out of the user's file, so it is what it is when
    /// nobody says otherwise.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn reset_setting(&self, key: String) -> Result<SettingsNow, Failure> {
        self.set([(key.as_str(), None)])
    }

    /// Opens the user's file of settings in their editor, or writes the one of
    /// the project at `root` when there is one open, for Iris to open. Gives
    /// where it is: in the project, as its id.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn open_settings(&self, root: String) -> Result<String, Failure> {
        let project = Path::new(&root);
        let file = if root.is_empty() {
            self.parts.settings.file().to_path_buf()
        } else {
            settings::of_project(project)
        };
        settings::write_first(&file).map_err(|e| {
            let path = file.display().to_string();
            let err = e.to_string();
            Failure::io(words::say(
                self.language(),
                "cannot write {path}: {error}",
                &[
                    ("path", Arg::from(path.as_str())),
                    ("error", Arg::from(err.as_str())),
                ],
            ))
        })?;
        if !root.is_empty() {
            let id = file.strip_prefix(project).unwrap_or(&file);
            return Ok(tree::slashed(id));
        }
        let editor = &self.parts.editor;
        editor.reveal(&file, 1, 1).map_err(Failure::editor)?;
        Ok(tree::home_relative(&file))
    }

    /// The colours of the themes named `light` and `dark`, one for each
    /// scheme.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(read)]
    fn wear(&self, light: String, dark: String) -> Worn {
        self.parts.wardrobe.worn(&light, &dark)
    }

    /// Every theme there is, now and again whenever a file of the user's
    /// folder of themes changes.
    fn themes(&self) -> impl byard::Stream<Item = Themes> {
        crate::watch::themes(Arc::clone(&self.parts.wardrobe))
    }

    /// Writes a theme of the user's with the colours of `name` in the scheme
    /// `dark`, opens its file in their editor when there is one, and gives its
    /// name and where it is.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn copy_theme(&self, name: String, dark: bool) -> Result<Copied, Failure> {
        let (path, name) = (self.parts.wardrobe)
            .copy_in(self.language(), &name, dark)
            .map_err(|e| {
                let err = e.to_string();
                Failure::io(words::say(
                    self.language(),
                    "cannot write the theme: {error}",
                    &[("error", Arg::from(err.as_str()))],
                ))
            })?;
        // The file is there to open by hand.
        let _ = self.parts.editor.reveal(&path, 1, 1);
        Ok(Copied {
            name,
            shown: tree::home_relative(&path),
        })
    }

    /// The plugins there are and what they add, now and each time they are
    /// others.
    fn plugins(&self) -> impl byard::Stream<Item = PluginsNow> {
        let p = &self.parts;
        crate::watch::plugins(Arc::clone(&p.plugins), Arc::downgrade(&p.buffers))
    }

    /// Adds the plugin at `from`: a folder, which is read where it is, or the
    /// address of a git repository. Gives its id.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn add_plugin(&self, from: String) -> Result<String, Failure> {
        self.parts.plugins.add(&from).map_err(Failure::io)
    }

    /// Writes a plugin to begin with in a new folder of `within` and adds it.
    /// Gives its folder.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn create_plugin(&self, within: String) -> Result<String, Failure> {
        let folder = self.parts.plugins.create(Path::new(&within));
        let folder = folder.map_err(Failure::io)?;
        // The file is there to open by hand.
        let file = folder.join(crate::plugins::manifest::FILE);
        let _ = self.parts.editor.reveal(&file, 1, 1);
        Ok(tree::home_relative(&folder))
    }

    /// Puts the plugin `id` in use, or aside.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn turn_plugin(&self, id: String, on: bool) -> Result<(), Failure> {
        self.parts.plugins.turn(&id, on).map_err(Failure::io)
    }

    /// Lets the plugin `id` run `commands`, those the person read.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn allow_plugin(&self, id: String, commands: Vec<String>) -> Result<(), Failure> {
        self.parts.plugins.allow(&id, commands).map_err(Failure::io)
    }

    /// Takes the plugin `id` away.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn remove_plugin(&self, id: String) -> Result<(), Failure> {
        self.parts.plugins.remove(&id).map_err(Failure::io)
    }

    /// Brings the newest of the plugin `id`, and says whether there was one.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn update_plugin(&self, id: String) -> Result<bool, Failure> {
        self.parts.plugins.update(&id).map_err(Failure::io)
    }

    /// Runs the action `id` of a plugin on document `key` (empty for none) of
    /// the project at `root`, and gives what it says.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn run_plugin(&self, id: String, key: String, root: String) -> Result<String, Failure> {
        self.parts.buffers.run_action(&id, &key, &root)
    }

    /// What the plugins' panels ask of the window: a file to open, or something
    /// to say.
    fn panel_asks(&self) -> impl byard::Stream<Item = PanelAsk> {
        let mut asked = self.parts.panels.asked();
        byard::feed(move |tx| async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let ask = match asked.recv().await {
                    Ok(ask) => ask,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                if tx.send(ask).await.is_err() {
                    return;
                }
            }
        })
    }

    /// Takes the project at `path` off the recent projects, and gives the
    /// list that is left.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn forget_recent(&self, path: String) -> Result<Vec<Recent>, Failure> {
        self.parts.shelf.forget(&path).map_err(|e| {
            let err = e.to_string();
            Failure::io(words::say(
                self.language(),
                "cannot change the recent projects: {error}",
                &[("error", Arg::from(err.as_str()))],
            ))
        })?;
        Ok(self.parts.shelf.recent())
    }

    /// Opens file `id` of the project at `root` in Code mode, with the caret
    /// at `line` and `column` (from 1): a file open already shows what was
    /// typed in it.
    #[allow(clippy::needless_pass_by_value)]
    fn open_document(
        &self,
        root: String,
        id: String,
        line: i64,
        column: i64,
    ) -> Result<DocInfo, Failure> {
        self.parts.buffers.open(&root, &id, line, column)
    }

    /// What the views show beside a document's text, each time a document
    /// is read again after a change.
    fn document_info(&self) -> impl byard::Stream<Item = DocInfo> {
        let mut info = self.parts.buffers.info();
        byard::feed(move |tx| async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let now = match info.recv().await {
                    Ok(now) => Arc::unwrap_or_clone(now),
                    // The latest ones are there still.
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                if tx.send(now).await.is_err() {
                    return;
                }
            }
        })
    }

    /// Puts the caret of document `key` at `line` and `column` (from 1).
    #[allow(clippy::needless_pass_by_value)]
    fn reveal_in_document(&self, key: String, line: i64, column: i64) {
        self.parts.buffers.reveal(&key, line, column);
    }

    /// Marks the matches of `query` in document `key`, and selects the one
    /// at or after the selection.
    #[allow(clippy::needless_pass_by_value)]
    fn find_in(
        &self,
        key: String,
        query: String,
        case: bool,
        words: bool,
        regex: bool,
    ) -> crate::buffers::find::Matches {
        let query = crate::buffers::find::Query {
            text: &query,
            case,
            words,
            regex,
        };
        self.parts.buffers.find(&key, query)
    }

    /// Selects the next match in document `key`, or the previous one.
    #[allow(clippy::needless_pass_by_value)]
    fn find_step(&self, key: String, forward: bool) -> crate::buffers::find::Matches {
        self.parts.buffers.find_step(&key, forward)
    }

    /// Replaces the current match of `query` in document `key` with `with`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn replace_match(
        &self,
        key: String,
        query: String,
        with: String,
        case: bool,
        words: bool,
        regex: bool,
    ) -> crate::buffers::find::Matches {
        let query = crate::buffers::find::Query {
            text: &query,
            case,
            words,
            regex,
        };
        self.parts.buffers.replace(&key, query, &with)
    }

    /// Replaces every match of `query` in document `key` with `with`, and
    /// gives how many.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn replace_every(
        &self,
        key: String,
        query: String,
        with: String,
        case: bool,
        words: bool,
        regex: bool,
    ) -> i64 {
        let query = crate::buffers::find::Query {
            text: &query,
            case,
            words,
            regex,
        };
        self.parts.buffers.replace_all(&key, query, &with)
    }

    /// Takes the marks of the matches off document `key`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn end_find(&self, key: String) {
        self.parts.buffers.end_find(&key);
    }

    /// The selected text of document `key`, when it is on one line.
    #[allow(clippy::needless_pass_by_value)]
    fn selected_text(&self, key: String) -> String {
        self.parts.buffers.selected_line_text(&key)
    }

    /// Whether the language features of the code are there: a language
    /// server answers them.
    fn has_language(&self) -> bool {
        self.parts.buffers.has_language()
    }

    /// The completions at the caret of document `key`.
    #[allow(clippy::needless_pass_by_value)]
    fn completions(&self, key: String) -> crate::buffers::language::Completions {
        crate::buffers::language::Completions {
            items: self.parts.buffers.completions(&key),
        }
    }

    /// Puts in document `key`, at its caret, the completion `id` of those that
    /// were offered last, which is `insert`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn complete(&self, key: String, id: i64, insert: String, snippet: bool) {
        self.parts.buffers.complete(&key, id, &insert, snippet);
    }

    /// What the language server says of the code at `line` and `column`
    /// (from 1) of document `key`.
    #[allow(clippy::needless_pass_by_value)]
    fn hover_at(&self, key: String, line: i64, column: i64) -> String {
        // In a program that is paused, what it is now says more.
        let buffers = &self.parts.buffers;
        let value = self.parts.debugger.is_paused().then(|| {
            let of = buffers.expression(&key, line, column);
            self.parts.debugger.value_of(&of)
        });
        let value = value.flatten();
        value.unwrap_or_else(|| buffers.hover(&key, line, column))
    }

    /// Where the name at `line` and `column` (from 1) of document `key` is
    /// declared; with `of` `type`, where its type is, and with `made`, where a
    /// trait's function is made.
    #[allow(clippy::needless_pass_by_value)]
    fn definition_at(
        &self,
        key: String,
        line: i64,
        column: i64,
        of: String,
    ) -> crate::buffers::language::CodePlace {
        self.parts.buffers.definition(&key, line, column, &of)
    }

    /// Where the name at the caret of document `key` is used.
    #[allow(clippy::needless_pass_by_value)]
    fn uses_of(&self, key: String) -> Result<crate::buffers::language::Uses, Failure> {
        self.parts.buffers.uses(&key)
    }

    /// The name at the caret of document `key`, when it can have another.
    #[allow(clippy::needless_pass_by_value)]
    fn name_to_change(&self, key: String) -> Result<String, Failure> {
        self.parts.buffers.name_to_change(&key)
    }

    /// Changes the name at the caret of document `key` to `name` everywhere it
    /// is used, and gives in how many files.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn change_name(&self, key: String, name: String) -> Result<i64, Failure> {
        self.parts.buffers.change_name(&key, name.trim())
    }

    /// What the language server offers to change at the caret of document
    /// `key`.
    #[allow(clippy::needless_pass_by_value)]
    fn fixes_at(&self, key: String) -> crate::buffers::language::Fixes {
        crate::buffers::language::Fixes {
            items: self.parts.buffers.fixes(&key),
        }
    }

    /// Makes the change `id` of those offered last for document `key`, and
    /// gives how many files it changed.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn make_fix(&self, key: String, id: i64) -> Result<i64, Failure> {
        self.parts.buffers.make_fix(&key, id)
    }

    /// The signature of the call the caret of document `key` is in.
    #[allow(clippy::needless_pass_by_value)]
    fn signature_at(&self, key: String) -> crate::buffers::language::Signature {
        self.parts.buffers.signature(&key)
    }

    /// Formats document `key`. False when nothing changed or no language
    /// server answers.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn format_document(&self, key: String) -> bool {
        self.parts.buffers.format(&key)
    }

    /// Writes document `key` to its file. False when the user's editor owns
    /// it and saves it there.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn save_document(&self, key: String) -> Result<bool, Failure> {
        let written = self.parts.buffers.save(&key)?;
        self.count("save");
        self.saved(Path::new(&key));
        Ok(written)
    }

    /// Writes document `key` over what its file says, whatever that is.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn overwrite_document(&self, key: String) -> Result<bool, Failure> {
        self.parts.buffers.overwrite(&key)
    }

    /// Puts what its file says in document `key`, as a step undo takes back.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn reload_document(&self, key: String) -> Result<(), Failure> {
        self.parts.buffers.reload(&key)
    }

    /// What changes in the project at `root` behind Iris.
    fn project_changes(&self, root: String) -> impl byard::Stream<Item = Changed> {
        let p = &self.parts;
        crate::watch::changes(
            PathBuf::from(root),
            Arc::downgrade(&p.buffers),
            Arc::clone(&p.settings),
        )
    }

    /// Writes every modified document of the project at `root`, and gives
    /// how many were written.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn save_documents(&self, root: String) -> Result<i64, Failure> {
        let buffers = &self.parts.buffers;
        let modified = buffers.modified();
        let written = buffers.save_all(&root);
        for (path, _) in modified {
            self.saved(&path);
        }
        written.map(|n| i64::try_from(n).unwrap_or(i64::MAX))
    }

    /// Closes the document of file `id` of the project at `root`, saved
    /// first when it is modified.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn close_document(&self, root: String, id: String) -> Result<(), Failure> {
        let key = self.parts.buffers.key_in(&root, &id)?;
        self.parts.buffers.close(&key)
    }

    /// Keeps the text of what is not saved for the next run, as the window is
    /// about to go.
    #[byard(complete)]
    fn keep_unsaved(&self) {
        self.parts.buffers.keep();
    }

    /// Closes the project at `root`: its documents, those modified saved, and
    /// its settings.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn close_project(&self, root: String) -> Result<(), Failure> {
        let closed = self.parts.buffers.close_all(&root);
        // They end even when a file could not be written.
        self.parts.buffers.servers().open_project(None);
        self.parts.debugger.open_project(None);
        self.parts.cargo.open_project(None);
        closed?;
        self.parts.settings.open_project(None);
        Ok(())
    }

    /// The Rust half of the open project, now and each time it changes: its
    /// language server, what `cargo` does and what is wrong in its files.
    fn rust(&self) -> impl byard::Stream<Item = RustNow> {
        let p = &self.parts;
        crate::rust::stream(Arc::downgrade(&p.buffers), Arc::downgrade(&p.cargo))
    }

    /// Lets the open project run what is its own from now on: its build
    /// scripts and its macros, which its language server needs, and its
    /// programs.
    #[byard(complete)]
    fn trust_project(&self) -> Result<(), Failure> {
        let servers = self.parts.buffers.servers();
        let kept = servers.trust();
        self.parts.buffers.begin_servers();
        self.parts.cargo.look();
        kept.map_err(|e| {
            let err = e.to_string();
            Failure::io(words::say(
                self.language(),
                "the project is trusted until Iris closes, as that cannot be kept: {error}",
                &[("error", Arg::from(err.as_str()))],
            ))
        })
    }

    /// Ends the language server and starts it again.
    #[byard(complete)]
    fn restart_server(&self) {
        self.parts.buffers.servers().restart();
        self.parts.buffers.begin_servers();
    }

    /// Has `cargo` do what `ask` says for the open project.
    #[byard(complete)]
    fn run_cargo(&self, ask: CargoAsk) -> Result<(), Failure> {
        self.trusted()?;
        self.parts.debugger.stop();
        // What there is to build may be another since it was read.
        self.parts.cargo.look();
        if ask.debug {
            return self.parts.debugger.start(ask).map_err(Failure::cargo);
        }
        self.parts.cargo.start(ask).map_err(Failure::cargo)
    }

    /// What is debugged of the open project, now and each time it changes: the
    /// calls it is in and what they know, and where it stops.
    fn debugging(&self) -> impl byard::Stream<Item = DebugNow> {
        crate::debug::stream(Arc::downgrade(&self.parts.debugger))
    }

    /// Has the program that is debugged go on (`go`), over a call (`over`),
    /// into it (`into`), out of the one it is in (`out`), stop where it is
    /// (`pause`) or end (`end`).
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn debug_step(&self, what: String) -> Result<(), Failure> {
        if what == "end" {
            self.parts.debugger.stop();
            return Ok(());
        }
        self.parts.debugger.step(&what).map_err(Failure::cargo)
    }

    /// Shows what the call `frame` knows, of those the program is in.
    #[byard(complete)]
    fn show_frame(&self, frame: i64) {
        self.parts.debugger.show_frame(frame);
    }

    /// Shows the calls that `thread` is in.
    #[byard(complete)]
    fn show_thread(&self, thread: i64) {
        self.parts.debugger.show_thread(thread);
    }

    /// Selects `line` of document `key`.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn select_line(&self, key: String, line: i64) {
        self.parts.buffers.select_line(&key, line);
    }

    /// Opens or closes the value at `path`, of those the program knows.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn open_value(&self, path: String) {
        self.parts.debugger.open(&path);
    }

    /// Shows what `expression` is each time the program stops, or with `on`
    /// false no more.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn watch_value(&self, expression: String, on: bool) {
        if on {
            self.parts.debugger.watch(&expression);
        } else {
            self.parts.debugger.unwatch(&expression);
        }
    }

    /// Changes where a program stops, at `line` of file `id` of the project at
    /// `root`: `toggle` puts it or takes it away, `switch` turns it on or off,
    /// and `when` has it stop only when `text` is so.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn change_stop(&self, root: String, id: String, line: i64, what: String, text: String) {
        // One of a library has the whole path for its id.
        let path = Path::new(&root).join(&id);
        let path = path.canonicalize().unwrap_or(path);
        self.parts
            .buffers
            .change_stops(&path, |stops| match &*what {
                "switch" => stops.switch(&path, line),
                "when" => stops.only_when(&path, line, &text),
                _ => stops.toggle(&path, line),
            });
        self.parts.debugger.follow_stops(&path);
    }

    /// Has the programs of the project stop nowhere.
    #[byard(complete)]
    fn clear_stops(&self) {
        for path in self.parts.buffers.stops().clear() {
            self.parts.buffers.change_stops(&path, |_| {});
            self.parts.debugger.follow_stops(&path);
        }
    }

    /// Does what `cargo` was asked for last again.
    #[byard(complete)]
    fn run_again(&self) -> Result<(), Failure> {
        self.trusted()?;
        if let Some(ask) = self.parts.cargo.last_debugged() {
            return self.parts.debugger.start(ask).map_err(Failure::cargo);
        }
        self.parts.debugger.stop();
        self.parts.cargo.again().map_err(Failure::cargo)
    }

    /// Runs the mark `name` of document `key`: a `test`, the `tests` of a module
    /// or its `main` program; with `debug`, in the debugger.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn run_mark(
        &self,
        key: String,
        kind: String,
        name: String,
        debug: bool,
    ) -> Result<(), Failure> {
        self.trusted()?;
        self.parts.debugger.stop();
        let cargo = &self.parts.cargo;
        let ask = cargo.ask_of(Path::new(&key), &kind, &name);
        let ask = ask.map_err(Failure::cargo)?;
        let started = if debug {
            self.parts.debugger.start(ask)
        } else {
            cargo.start(ask)
        };
        started.map_err(Failure::cargo)
    }

    /// What became of the tests of document `key` that were run last, by their
    /// names.
    #[allow(clippy::needless_pass_by_value)]
    fn outcomes_in(&self, key: String) -> BTreeMap<String, String> {
        let names = self.parts.buffers.runs_in(&key);
        let now = self.parts.cargo.now();
        let tests = now.tests.iter().filter(|t| names.contains(&t.name));
        tests
            .map(|t| (t.name.as_str().to_owned(), t.state.as_str().to_owned()))
            .collect()
    }

    /// Ends what `cargo` does, and the program it runs.
    #[byard(complete)]
    fn stop_cargo(&self) {
        self.parts.debugger.stop();
        self.parts.cargo.stop();
    }

    /// Gives the program that runs a line, as one typed in a terminal.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn say_to_program(&self, text: String) -> Result<(), Failure> {
        self.parts.cargo.say(&text).map_err(Failure::cargo)
    }

    /// The place that line `line` of the output names, for the project at
    /// `root`.
    #[allow(clippy::needless_pass_by_value)]
    fn output_place(&self, root: String, line: i64) -> crate::buffers::language::CodePlace {
        let place = self.parts.cargo.place(line);
        place.map_or_else(Default::default, |(path, line, column)| {
            crate::buffers::language::CodePlace {
                id: self.parts.buffers.id_in(Path::new(&root), &path),
                line,
                column,
            }
        })
    }

    /// The running apps, now and each time they change.
    fn running_apps(&self) -> impl byard::Stream<Item = Listing> {
        crate::running::listings(Arc::clone(&self.parts.apps))
    }

    /// Attaches to the running app `key` and streams what the Live tool
    /// window shows of it: its window, version and element tree, each time
    /// they change. Detaching is dropping the stream (the view that reads it
    /// goes away), which ends the session.
    #[byard(latest)]
    fn attach_app(&self, key: String) -> impl byard::Stream<Item = Live> {
        crate::live::stream(
            Arc::clone(&self.parts.apps),
            Arc::clone(&self.parts.sessions),
            key,
        )
    }

    /// Inspects the element `handle` of the attached app `key`: its layout
    /// and style come in the session's stream, and the app outlines it, its
    /// padding and gaps tinted when `layout`. Handle 0 stops inspecting.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn inspect_element(&self, key: String, handle: i64, layout: bool) -> Result<(), Failure> {
        let handle = u32::try_from(handle).map_err(|_| {
            Failure::inspect(words::say(
                self.language(),
                "{handle} is not an element",
                &[("handle", Arg::from(handle))],
            ))
        })?;
        self.parts
            .sessions
            .inspect(&key, handle, layout)
            .map_err(Failure::inspect)?;
        // The element is shown in the connected editor, which keeps the
        // focus where it is.
        if let (Some(link), Some((file, start, end))) =
            (&self.parts.link, self.parts.sessions.written_of(handle))
        {
            if let Some(root) = link.project() {
                let _ = link.reveal(&root.join(file), start, end, false, None);
            }
        }
        Ok(())
    }

    /// The user's editor as the window shows it, and what it asks of the
    /// window, each time either changes.
    fn editor_link(&self) -> impl byard::Stream<Item = LinkView> {
        crate::editor_link::view::stream(self.parts.link.as_ref().map(Arc::clone))
    }

    /// Turns picking in the attached app's window on or off.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn pick(&self, key: String, on: bool) -> Result<(), Failure> {
        self.parts
            .sessions
            .send(&key, |id| byard_inspect_protocol::ClientMessage::Pick {
                id,
                on,
            })
            .map(|_| ())
            .map_err(Failure::inspect)
    }

    /// Watches the state of view instance `inst` of the attached app `key`:
    /// it comes in the session's stream.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn watch_state(&self, key: String, inst: i64) -> Result<(), Failure> {
        let inst = u32::try_from(inst).map_err(|_| {
            Failure::inspect(words::say(
                self.language(),
                "{inst} is not a view instance",
                &[("inst", Arg::from(inst))],
            ))
        })?;
        self.parts
            .sessions
            .watch_state(&key, inst)
            .map_err(Failure::inspect)
    }

    /// Writes `text` to the `var` `name` of view instance `inst` of the
    /// attached app `key`: as JSON when it reads as JSON (`5`, `true`,
    /// `"text"`, `[1, 2]`), else as the text itself. Whether the app took it
    /// comes in the session's stream.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn write_var(&self, key: String, inst: i64, name: String, text: String) -> Result<(), Failure> {
        let instance = u32::try_from(inst).map_err(|_| {
            Failure::inspect(words::say(
                self.language(),
                "{inst} is not a view instance",
                &[("inst", Arg::from(inst))],
            ))
        })?;
        let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
        self.parts
            .sessions
            .send(&key, |id| byard_inspect_protocol::ClientMessage::WriteVar {
                id,
                instance,
                name,
                value,
            })
            .map(|_| ())
            .map_err(Failure::inspect)
    }

    /// Turns the attached app `key`'s call log on or off.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn watch_calls(&self, key: String, on: bool) -> Result<(), Failure> {
        let what = byard_inspect_protocol::Watch::Calls;
        self.parts
            .sessions
            .send(&key, |id| {
                if on {
                    byard_inspect_protocol::ClientMessage::Watch {
                        id,
                        what,
                        key: None,
                    }
                } else {
                    byard_inspect_protocol::ClientMessage::Unwatch {
                        id,
                        what,
                        key: None,
                    }
                }
            })
            .map(|_| ())
            .map_err(Failure::inspect)
    }

    /// Turns the attached app `key`'s telemetry on or off: its frames,
    /// reloads, faults and memory pressure come in the session's stream.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn watch_telemetry(&self, key: String, on: bool) -> Result<(), Failure> {
        crate::live::telemetry::watch(&self.parts.sessions, &key, on).map_err(Failure::inspect)
    }

    /// Starts or stops the attached app `key`'s trace; the file it writes
    /// comes in the session's stream.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn trace(&self, key: String, on: bool) -> Result<(), Failure> {
        crate::live::telemetry::trace(&self.parts.sessions, &key, on).map_err(Failure::inspect)
    }

    /// The attached app `key`'s Frames pane with its chart ending `back`
    /// seconds before now.
    #[allow(clippy::needless_pass_by_value)]
    fn telemetry_at(
        &self,
        key: String,
        back: i64,
    ) -> Result<crate::live::telemetry::LiveTelemetry, Failure> {
        crate::live::telemetry::view_at(&self.parts.sessions, &key, back).map_err(Failure::inspect)
    }

    /// Opens the attached app `key`'s trace at `path` with the system's
    /// handler for it, and says what it ran.
    #[allow(clippy::needless_pass_by_value)]
    fn open_trace(&self, key: String, path: String) -> Result<String, Failure> {
        crate::live::telemetry::open(&self.parts.sessions, &key, &path).map_err(Failure::open)
    }

    /// Opens byte `start` of the file `path` of the project at `root` (or of
    /// one of its packages, when not `editable`) in the user's editor, and
    /// says what it ran.
    #[allow(clippy::needless_pass_by_value)]
    fn reveal(
        &self,
        root: String,
        path: String,
        editable: bool,
        start: i64,
    ) -> Result<String, Failure> {
        let mut sources = crate::live::sources::Sources::new(Path::new(&root));
        let file = sources.locate(&path, editable).ok_or_else(|| {
            Failure::not_found(words::say(
                self.language(),
                "cannot find {path}",
                &[("path", Arg::from(path.as_str()))],
            ))
        })?;
        let at = u32::try_from(start).unwrap_or(0);
        let (line, column) = sources.position(&path, editable, at).unwrap_or((1, 1));
        self.parts
            .editor
            .reveal(&file, line, column)
            .map_err(Failure::editor)
    }

    /// What `byard check` says about the project at `root`.
    #[allow(clippy::needless_pass_by_value, clippy::unused_self)]
    fn problems(&self, root: String) -> Result<Vec<Problem>, Failure> {
        problems::check(Path::new(&root)).map_err(Failure::check)
    }

    /// Starts the project at `root` with `byard dev`, and gives its process
    /// id. With `trace`, the run writes a trace of every frame to a file in
    /// Iris's data folder, and the answer says where.
    #[allow(clippy::needless_pass_by_value)]
    #[byard(complete)]
    fn run_app(&self, root: String, trace: bool) -> Result<Started, Failure> {
        self.count("run");
        let root = PathBuf::from(&root);
        let trace_file = trace.then(|| self.parts.shelf.trace_file(&root));
        if let Some(parent) = trace_file.as_deref().and_then(Path::parent) {
            std::fs::create_dir_all(parent).map_err(|e| {
                let path = parent.display().to_string();
                let err = e.to_string();
                Failure::run(words::say(
                    self.language(),
                    "cannot make {path}: {error}",
                    &[
                        ("path", Arg::from(path.as_str())),
                        ("error", Arg::from(err.as_str())),
                    ],
                ))
            })?;
        }
        let argv = dev_argv(&root, trace_file.as_deref());
        // What is shown is the command as a person would write it.
        let program = programs::find("byard").ok_or_else(|| {
            Failure::run(words::tr(
                self.language(),
                "`byard` is not installed: `cargo install byard` gets it",
            ))
        })?;
        let child = self
            .parts
            .runs
            .start_in(self.language(), &program, &argv[1..], &root)
            .map_err(Failure::run)?;
        Ok(Started {
            pid: i64::from(child),
            command: argv.join(" "),
            trace: trace_file
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
    }

    /// Waits for the run `pid`, which Iris started, to end, and says how it
    /// did: a program that does not compile ends before it is an app.
    #[byard(read)]
    async fn run_ended(&self, pid: i64) -> Ended {
        match u32::try_from(pid) {
            Ok(pid) => self.parts.runs.ended(pid).await,
            Err(_) => Ended::default(),
        }
    }

    /// Asks the running app `pid` to stop. Only an app that is listed as
    /// running, or a run of Iris's that is going, is asked, so a stale id
    /// never reaches another process.
    #[byard(complete)]
    fn stop_app(&self, pid: i64) -> Result<(), Failure> {
        let listed = self.parts.apps.list();
        let pid = u32::try_from(pid)
            .ok()
            .filter(|pid| {
                self.parts.runs.is_going(*pid)
                    || listed.apps.iter().any(|a| a.pid == i64::from(*pid))
            })
            .ok_or_else(|| {
                Failure::stop(words::say(
                    self.language(),
                    "no running app has process {pid}",
                    &[("pid", Arg::from(pid))],
                ))
            })?;
        terminate(pid).map_err(Failure::stop)
    }

    /// Opens the file `id` of the project at `root` in the user's editor, at
    /// `line` and `column` (from 1), and says what it ran.
    #[allow(clippy::needless_pass_by_value)]
    fn open_in_editor(
        &self,
        root: String,
        id: String,
        line: i64,
        column: i64,
    ) -> Result<String, Failure> {
        let path = inside(Path::new(&root), &id)?;
        let at = |n: i64| u32::try_from(n.max(1)).unwrap_or(u32::MAX);
        self.parts
            .editor
            .reveal(&path, at(line), at(column))
            .map_err(Failure::editor)
    }
}

/// Has the editor's cursor outline the element written under it in the
/// attached app.
fn follow_cursor(link: &Arc<EditorLink>, sessions: &Arc<Sessions>) -> Subscription {
    let weak_link = Arc::downgrade(link);
    let sessions = Arc::downgrade(sessions);
    link.subscribe(Arc::new(move |heard| {
        let Heard::Cursor { path, offset, .. } = heard else {
            return;
        };
        let (Some(link), Some(sessions)) = (weak_link.upgrade(), sessions.upgrade()) else {
            return;
        };
        let file = link
            .project()
            .and_then(|root| crate::editor_link::canvas::id_in(&root, path));
        if let Some(file) = file {
            sessions.outline_written_at(&file, *offset);
        }
    }))
}

/// `byard dev` for the project at `root`, writing a trace to `trace` when
/// there is one.
#[must_use]
pub fn dev_argv(root: &Path, trace: Option<&Path>) -> Vec<String> {
    let mut argv = vec!["byard".to_string(), "dev".to_string()];
    if let Some(trace) = trace {
        argv.push("--trace".to_string());
        argv.push(trace.to_string_lossy().into_owned());
    }
    argv.push(root.to_string_lossy().into_owned());
    argv
}

/// Starts `argv` with no shell and nothing on its standard streams, and
/// gives its process id. The child is waited for on a thread of its own, so
/// one that ends leaves no zombie and keeps nothing waiting.
pub(crate) fn spawn(argv: &[String]) -> Result<u32, String> {
    let Some((program, rest)) = argv.split_first() else {
        return Err("there is no command to run".to_string());
    };
    let mut child = programs::with_no_console(&mut std::process::Command::new(program))
        .args(rest)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// Asks process `pid` to end, as closing its window would.
#[cfg(unix)]
fn terminate(pid: u32) -> Result<(), String> {
    let id = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| format!("{pid} is not a process id"))?;
    rustix::process::kill_process(id, rustix::process::Signal::TERM)
        .map_err(|e| format!("cannot stop process {pid}: {e}"))
}

/// Without signals, Iris cannot ask another process to end.
#[cfg(not(unix))]
fn terminate(pid: u32) -> Result<(), String> {
    Err(format!(
        "stopping process {pid} from Iris needs signals, which this system does not have"
    ))
}

/// The folder, name, entry file and manifest problem of the project at
/// `path`. A folder without a `byard.toml` opens as a plain folder.
pub(crate) fn describe(path: &Path) -> (PathBuf, String, Option<PathBuf>, String) {
    let folder_name = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project")
            .to_string()
    };
    match byard_project::manifest::Manifest::discover(Some(path)) {
        Ok(m) => (m.project_root, m.name, Some(m.entry), String::new()),
        Err(e) => {
            let root = if path.is_dir() {
                path.to_path_buf()
            } else {
                path.parent()
                    .map_or_else(|| path.to_path_buf(), Path::to_path_buf)
            };
            let problem = match e {
                byard_project::ProjectError::NoManifest { .. } => String::new(),
                other => other.to_string(),
            };
            // One in Rust alone begins with its program, or its library.
            let name = crate::cargo::name_of(&root).unwrap_or_else(|| folder_name(&root));
            let files = ["src/main.rs", "src/lib.rs"].map(|f| root.join(f));
            let first = files.into_iter().find(|f| f.is_file());
            let has_cargo = root.join(crate::cargo::FILE).is_file();
            (root, name, first.filter(|_| has_cargo), problem)
        }
    }
}

/// The path of tree id `id` under `root`, refusing an id that would leave
/// it (`..`, an absolute path): the view names files by id, and an id is
/// never a way out of the project.
pub(crate) fn inside(root: &Path, id: &str) -> Result<PathBuf, Failure> {
    let file = id.split('#').next().unwrap_or(id);
    let mut path = root.to_path_buf();
    for part in file.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains('\\')
            || part.contains(':')
        {
            return Err(Failure::not_found(format!(
                "`{id}` is not a file of the project"
            )));
        }
        path.push(part);
    }
    Ok(path)
}

/// The command that opens `file` at `line` and `column`: `template` with
/// `{file}`, `{line}` and `{column}` filled in, split at spaces and run
/// without a shell, or the system's opener when the template is empty.
#[must_use]
pub fn editor_argv(template: &str, file: &Path, line: i64, column: i64) -> Vec<String> {
    let file = tree::shown(file);
    if template.trim().is_empty() {
        let opener: &[&str] = if cfg!(target_os = "macos") {
            &["open"]
        } else if cfg!(windows) {
            &["explorer"]
        } else {
            &["xdg-open"]
        };
        return opener
            .iter()
            .map(|s| (*s).to_string())
            .chain(std::iter::once(file))
            .collect();
    }
    words(template)
        .iter()
        .map(|word| {
            word.replace("{file}", &file)
                .replace("{line}", &line.to_string())
                .replace("{column}", &column.to_string())
        })
        .collect()
}

/// The words of a command, apart at the spaces that are not between double
/// quotes: `"C:\Program Files\Code\code.exe" --goto` is two.
fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    for c in command.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// The folder of the repository holding `root`, where its `HEAD` is.
pub(crate) fn git_folder(root: &Path) -> Option<PathBuf> {
    let git = root
        .ancestors()
        .map(|d| d.join(".git"))
        .find(|g| g.exists())?;
    if !git.is_file() {
        return Some(git);
    }
    // A worktree's `.git` is a file naming the real directory.
    let text = std::fs::read_to_string(&git).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    Some(git.parent()?.join(target))
}

/// The branch the repository holding `root` has checked out: its name, the
/// first seven characters of the commit when none is, or the empty text
/// outside a repository. Read from `HEAD`, without running `git`.
#[must_use]
pub fn branch(root: &Path) -> String {
    let Some(dir) = git_folder(root) else {
        return String::new();
    };
    let Ok(head) = std::fs::read_to_string(dir.join("HEAD")) else {
        return String::new();
    };
    let head = head.trim();
    head.strip_prefix("ref: refs/heads/")
        .map_or_else(|| head.chars().take(7).collect(), str::to_string)
}

#[cfg(test)]
mod tests;
