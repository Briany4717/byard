//! A plugin's panel, running: a program of its own beside Iris's (RFC-0088).
//!
//! It has a thread, an interpreter and a loop, as an app has, so a panel that
//! is slow is slow alone. It is made of the views in the plugin's `src/` and of
//! the package `iris`, which are Iris's own pieces, and it wears what Iris
//! wears. What it can reach is `Json`, a `Store` of its own, the [`Editor`],
//! and `Http` and `System` once the person has said yes to the network: an
//! address that is opened takes words out as a request does.
//!
//! An edit to its files is in the panel at once and keeps its state, as in
//! `byard dev`. One with a mistake shows the mistake.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use byard::Wake;
use byard_compiler::edition::Edition;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::reload::apply_program;
use byard_compiler::interp::views::SharedViews;
use byard_compiler::parser::ast::{ViewDecl, root_view};
use byard_compiler::resolve::{
    Controllers, PackageProvider, ROOT_PACKAGE, Resolution, SourceFile, SourceMap, ViewDeclaration,
};
use byard_core::bridge::contract::Interface;
use byard_core::bridge::{Controller, ControllerRegistry, Dispatcher};
use byard_core::cap::{Http, Json, Store, System};
use byard_core::frame::{RenderFrame, TargetId};
use byard_core::relay::{IoResult, Relay};
use byard_core::render::TextureLost;
use byard_core::{InputEvent, LogicRuntime};
use byard_project::manifest::Manifest;
use tokio::sync::{broadcast, watch};

use super::editor::{Editor, PanelAsk};
use super::{PanelSource, Plugins};
use crate::buffers::Buffers;
use crate::canvas::props::quote;
use crate::languages::Language;
use crate::themes::Wardrobe;
use crate::words::{self, Arg, Language as UiLanguage};

/// Iris's own pieces, which a panel takes with `use iris`.
const PIECES: &str = include_str!("../parts.byd");
/// The package they are in.
const PACKAGE: &str = "iris";
/// Where the pieces' pictures are, from Iris's project.
const PICTURES: &str = "\"assets/";

/// The file in front of the person.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Front {
    /// The project's folder.
    pub root: String,
    /// The key the file is open under, or the empty text.
    pub file: String,
    /// The line of its caret, from 1.
    pub line: i64,
    /// Its column, from 1.
    pub column: i64,
}

/// What every panel is run with.
pub struct PanelHost {
    plugins: Arc<Plugins>,
    wardrobe: Arc<Wardrobe>,
    buffers: Arc<Buffers>,
    /// Where each plugin's panels keep what they save.
    data: PathBuf,
    /// Iris's own project.
    home: OnceLock<PathBuf>,
    front: watch::Sender<Front>,
    asks: broadcast::Sender<PanelAsk>,
}

impl PanelHost {
    /// The one of the panels of `plugins`, which save in `data` and wear what
    /// `wardrobe` has.
    #[must_use]
    pub fn new(
        plugins: Arc<Plugins>,
        wardrobe: Arc<Wardrobe>,
        buffers: Arc<Buffers>,
        data: PathBuf,
    ) -> Self {
        Self {
            plugins,
            wardrobe,
            buffers,
            data,
            home: OnceLock::new(),
            front: watch::Sender::default(),
            asks: broadcast::channel(16).0,
        }
    }

    /// Says where Iris's project is, whose theme and pictures the panels use.
    pub fn lives_in(&self, home: &Path) {
        let _ = self.home.set(home.to_owned());
    }

    fn home(&self) -> &Path {
        let home = self.home.get().map(PathBuf::as_path);
        home.unwrap_or(Path::new(env!("CARGO_MANIFEST_DIR")))
    }

    /// Says which file is in front, and where its caret is.
    pub fn in_front(&self, root: &str, file: &str, line: i64, column: i64) {
        self.front.send_if_modified(|front| {
            let same = front.root == root && front.file == file;
            if same && (front.line, front.column) == (line, column) {
                return false;
            }
            root.clone_into(&mut front.root);
            file.clone_into(&mut front.file);
            (front.line, front.column) = (line, column);
            true
        });
    }

    pub(super) fn with_front<T>(&self, read: impl FnOnce(&Front) -> T) -> T {
        read(&self.front.borrow())
    }

    pub(super) fn watch_front(&self) -> watch::Receiver<Front> {
        self.front.subscribe()
    }

    pub(super) fn buffers(&self) -> &Buffers {
        &self.buffers
    }

    pub(super) fn language_of(&self, key: &str) -> Arc<Language> {
        self.plugins.languages().of(Path::new(key))
    }

    pub(super) fn language(&self) -> UiLanguage {
        self.plugins.language()
    }

    pub(super) fn ask(&self, ask: PanelAsk) {
        // With no window to hear it there is nobody to ask.
        let _ = self.asks.send(ask);
    }

    pub(super) fn say(&self, says: String) {
        self.ask(PanelAsk {
            says,
            ..PanelAsk::default()
        });
    }

    /// What the panels ask of the window, from now on.
    #[must_use]
    pub fn asked(&self) -> broadcast::Receiver<PanelAsk> {
        self.asks.subscribe()
    }

    /// Runs the panel `id` as `wanted`, and wakes `wake` with each frame of it.
    /// `None` when there is no such panel.
    ///
    /// # Errors
    ///
    /// Why it cannot run.
    pub fn run(
        self: &Arc<Self>,
        id: &str,
        wanted: Wanted,
        wake: Wake,
    ) -> Result<Option<Running>, String> {
        // Before the panel is read: a change after this is told.
        let mut changes = self.plugins.changes();
        changes.mark_unchanged();
        let Some(source) = self.plugins.panel(id) else {
            return Ok(None);
        };
        let relay = Arc::new(Relay::new().map_err(|e| e.to_string())?);
        let wants = Arc::new(Wants::new(wanted));
        let wake = Arc::new(wake);
        let drawn = Arc::clone(&wake);
        relay.set_frame_waker(Arc::new(move || drawn.view()));

        let editor: Arc<dyn Controller> = Arc::new(Editor::new(
            Arc::clone(self),
            &source.folder,
            &source.programs,
        ));
        let registry = self.registry(&source, Arc::clone(&editor));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        relay.io_handle().spawn(follow(
            Arc::clone(self),
            id.to_owned(),
            changes,
            Arc::clone(&wants),
            relay.wake(),
            wake,
        ));
        let (host, asked) = (Arc::clone(self), Arc::clone(&wants));
        // Its thread ends by itself once it is told to, which is not waited
        // for: a call of the panel's may be running still.
        Relay::spawn_logic_from_view(&relay, move |_| {
            Box::new(Program::new(host, source, editor, asked, dispatcher))
        })
        .map_err(|e| e.to_string())?;
        Ok(Some(Running { relay, wants }))
    }

    /// What a panel of `source` can reach.
    fn registry(&self, source: &PanelSource, editor: Arc<dyn Controller>) -> ControllerRegistry {
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Json));
        registry.insert(Arc::new(Store::in_dir(&self.data.join(&source.id))));
        if source.network {
            registry.insert(Arc::new(Http::new()));
            registry.insert(Arc::new(System::new()));
        }
        registry.insert(editor);
        registry
    }
}

/// What is said to a panel that wants the network and may not have it.
const NO_NETWORK: &str =
    "Http and System need `network = true` in plugin.toml, and then your yes in Plugins.";

/// Tells the panel `id` when its files change, and its view when it is another
/// panel: one that may do more or less than the one that runs.
async fn follow(
    host: Arc<PanelHost>,
    id: String,
    mut changes: watch::Receiver<u64>,
    wants: Arc<Wants>,
    program: Wake,
    view: Arc<Wake>,
) {
    let runs = host.plugins.panel(&id);
    while changes.changed().await.is_ok() {
        if host.plugins.panel(&id) == runs {
            wants.change(|now| now.written += 1);
            program.frame();
        } else {
            wants.stale.store(true, Ordering::Release);
            view.view();
            return;
        }
    }
}

/// How a panel is to be drawn.
#[derive(Debug, Default, PartialEq)]
pub struct Wanted {
    /// Its size in logical pixels.
    pub size: (f32, f32),
    /// Whether Iris is dark.
    pub dark: bool,
    /// The names of the themes Iris wears in light and in dark.
    pub themes: [String; 2],
    /// Counts the times Iris put a theme on: the file of one may be another.
    pub worn: i64,
    /// Whether the keyboard is the panel's.
    pub focused: bool,
    /// Counts the changes of its files.
    written: u64,
}

/// What the view and the thread of a panel say to each other.
struct Wants {
    now: Mutex<Wanted>,
    /// Counts the changes of `now`.
    turn: AtomicU64,
    /// Whether the panel is another now, and this one is to be ended.
    stale: AtomicBool,
    /// Whether Tab, and Shift+Tab, go on past the panel.
    leaves: [AtomicBool; 2],
}

impl Wants {
    fn new(now: Wanted) -> Self {
        Self {
            now: Mutex::new(now),
            turn: AtomicU64::new(1),
            stale: AtomicBool::new(false),
            leaves: [AtomicBool::new(true), AtomicBool::new(true)],
        }
    }

    fn now(&self) -> MutexGuard<'_, Wanted> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, make: impl FnOnce(&mut Wanted)) {
        make(&mut self.now());
        self.turn.fetch_add(1, Ordering::Release);
    }
}

/// A panel that runs. Dropped, it ends.
pub struct Running {
    relay: Arc<Relay>,
    wants: Arc<Wants>,
}

impl Running {
    /// Whether the panel is another now, so this one is to be run again.
    #[must_use]
    pub fn is_stale(&self) -> bool {
        self.wants.stale.load(Ordering::Acquire)
    }

    /// Whether Tab, or Shift+Tab when `reverse`, goes on past the panel.
    #[must_use]
    pub fn leaves_by_tab(&self, reverse: bool) -> bool {
        self.wants.leaves[usize::from(reverse)].load(Ordering::Relaxed)
    }

    /// Draws it as `make` says from now on, when that is another way.
    pub fn want(&self, differs: impl FnOnce(&Wanted) -> bool, make: impl FnOnce(&mut Wanted)) {
        if differs(&self.wants.now()) {
            self.wants.change(make);
            self.relay.wake().frame();
        }
    }

    /// Gives it an event, whose place is from its top left.
    pub fn input(&self, event: InputEvent) {
        self.relay.push_input(event);
    }

    /// The frame it drew last.
    #[must_use]
    pub fn frame(&self) -> Option<Arc<RenderFrame>> {
        self.relay.current()
    }

    /// Says that the frame of `version` is on its way to the screen, which one
    /// that moves waits for.
    pub fn drew(&self, version: u64) {
        self.relay.mark_rendered(version);
    }

    /// Says that a screen reader listens, so each frame says what is in it.
    pub fn is_read(&self) {
        self.relay.set_access_active(true);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.relay.request_shutdown();
    }
}

/// The program of a panel, on its thread.
struct Program {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    views: SharedViews,
    /// The text of what runs, which its mistakes are in.
    sources: SourceMap,
    host: Arc<PanelHost>,
    source: PanelSource,
    editor: Arc<dyn Controller>,
    /// The elements Iris's pieces draw with a shader of their own.
    declared: Vec<ViewDeclaration>,
    wants: Arc<Wants>,
    /// The turn of `wants` it follows.
    turn: u64,
    /// What it follows of them.
    is: Wanted,
    start: Instant,
}

impl Program {
    fn new(
        host: Arc<PanelHost>,
        source: PanelSource,
        editor: Arc<dyn Controller>,
        wants: Arc<Wants>,
        dispatcher: Dispatcher,
    ) -> Self {
        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.set_asset_root(&source.folder);
        // An edit keeps what the panel holds, which is in the view it calls.
        interp.keep_instance_state(true);
        interp.set_clipboard(Box::new(byard_platform::SystemClipboard::new()));
        let mut declared = Vec::new();
        // Without it a panel is plain, and still there.
        if let Ok(manifest) = Manifest::discover(Some(host.home())) {
            interp.set_theme(manifest.theme);
            declared = manifest.native_views;
        }
        let mut program = Self {
            interp,
            tree: Vec::new(),
            views: SharedViews::from(Vec::new()),
            sources: SourceMap::default(),
            host,
            source,
            editor,
            declared,
            wants,
            turn: 0,
            is: Wanted::default(),
            start: Instant::now(),
        };
        program.follow(true);
        program.interp.tick();
        program
    }

    /// Takes what is wanted now. At `first`, all of it.
    fn follow(&mut self, first: bool) {
        let turn = self.wants.turn.load(Ordering::Acquire);
        if turn == self.turn {
            return;
        }
        self.turn = turn;
        let (mut wears, mut reads, mut let_go) = (first, first, false);
        {
            let now = self.wants.now();
            if first || self.is.dark != now.dark {
                self.interp.set_theme_dark(now.dark);
            }
            wears |= self.is.worn != now.worn || self.is.themes != now.themes;
            reads |= self.is.written != now.written;
            let_go |= self.is.focused && !now.focused;
            for (is, name) in self.is.themes.iter_mut().zip(&now.themes) {
                name.clone_into(is);
            }
            self.is = Wanted {
                themes: std::mem::take(&mut self.is.themes),
                ..*now
            };
        }
        if wears {
            let [light, dark] = &self.is.themes;
            let worn = self.host.wardrobe.worn(light, dark);
            self.interp.set_theme_colors(worn.light, worn.dark);
        }
        if let_go {
            self.interp.release_focus();
        }
        if reads {
            self.read();
        }
    }

    /// Reads the panel's files and runs what they say, or shows what is wrong
    /// with them.
    fn read(&mut self) {
        let mistake = match self.resolve(None) {
            Ok(views) => self.show(views),
            Err(why) => Some(why),
        };
        let shown = mistake.map(|mut why| {
            let asks = |name| why.contains(&format!("`{name}` is provided"));
            if !self.source.network && (asks("Http") || asks("System")) {
                why.push('\n');
                why.push_str(words::tr(self.host.language(), NO_NETWORK));
            }
            self.resolve(Some(&why))
        });
        if let Some(Ok(views)) = shown {
            self.show(views);
        }
    }

    /// Runs `views`, keeping the state of those that are still there. Gives the
    /// mistake that shows only then.
    fn show(&mut self, views: Vec<ViewDecl>) -> Option<String> {
        let views = SharedViews::from(views);
        let told = self.interp.errors().len();
        if self.views.is_empty() {
            self.interp.load_views(&views);
            let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
            let root = root_view(&views)?;
            self.tree = self.interp.lower_view(root, &known);
        } else if let Some(tree) = apply_program(&mut self.interp, &self.views, &views) {
            self.tree = tree;
        }
        self.views = views;
        let errors = self.interp.errors();
        let new = errors.get(told..).unwrap_or(errors);
        let mistake = new.iter().find(|e| !e.is_warning());
        mistake.map(|e| self.sources.render_line(e))
    }

    /// The views of the panel, or of one that shows a mistake `instead`.
    fn resolve(&mut self, instead: Option<&str>) -> Result<Vec<ViewDecl>, String> {
        let view = &self.source.view;
        let mut files = Vec::new();
        let lang = self.host.language();
        let root = if let Some(mistake) = instead {
            let title = quote(&words::say(
                lang,
                "{title} has a mistake",
                &[("title", Arg::from(self.source.title.as_str()))],
            ));
            let detail = quote(mistake);
            format!(
                "use iris\nView Main() {{ \
                 iris.Nothing(title: {title}, detail: {detail}) #[grow: 1] {{}} }}\n"
            )
        } else {
            let folder = self.source.folder.join("src");
            for path in super::files(&folder, |e| e == "byd") {
                let name = super::name_of(&path);
                let source = std::fs::read_to_string(&path).map_err(|e| {
                    let file = format!("src/{name}");
                    let err = e.to_string();
                    words::say(
                        lang,
                        "{file} cannot be read: {error}",
                        &[
                            ("file", Arg::from(file.as_str())),
                            ("error", Arg::from(err.as_str())),
                        ],
                    )
                })?;
                files.push(SourceFile {
                    name: format!("src/{name}"),
                    source,
                });
            }
            format!("View Main() {{ {view}() #[grow: 1] }}\n")
        };
        if instead.is_some() || view != "Main" {
            files.push(SourceFile {
                name: super::manifest::FILE.to_owned(),
                source: root,
            });
        }
        let mut packages = Shelf {
            home: self.host.home(),
            declared: &self.declared,
            editor: &*self.editor,
        };
        let resolution = Resolution::program(Edition::LATEST).without_lints();
        let mut program = resolution.resolve(files, &mut packages);
        self.sources = std::mem::take(&mut program.source_map);
        let has = |view: &str| program.views.iter().any(|v| v.name.as_str() == view);
        let mistake = program.errors.iter().find(|e| !e.is_warning());
        match mistake {
            Some(_) if instead.is_none() && !has(view) => Err(words::say(
                lang,
                "There is no view {view} in src/.",
                &[("view", Arg::from(view.as_str()))],
            )),
            Some(e) => Err(self.sources.render_line(e)),
            None => Ok(program.views),
        }
    }

    fn set_clock(&mut self) {
        let elapsed = u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.interp.set_now_ms(elapsed);
    }
}

impl LogicRuntime for Program {
    fn evaluate_tick(&mut self, frame: &mut RenderFrame, inputs: &[InputEvent], _: &[TargetId]) {
        self.set_clock();
        self.follow(false);
        self.interp.dispatch_events(inputs);
        self.interp.tick();
        // It is drawn whole into a texture, and one may be missed.
        frame.request_full_redraw();
        let (width, height) = self.is.size;
        self.interp.render(&self.tree, frame, width, height);
        for (reverse, leaves) in self.wants.leaves.iter().enumerate() {
            leaves.store(self.interp.tab_leaves(reverse == 1), Ordering::Relaxed);
        }
        if let Some(fault) = self.interp.take_faults().first() {
            let line = self.sources.render_line(fault);
            self.host.say(format!("{}: {line}", self.source.title));
        }
    }

    fn apply_io_results(&mut self, results: Vec<IoResult>) -> bool {
        self.set_clock();
        self.interp.apply_io_results(results)
    }

    fn on_texture_lost(&mut self, lost: &[TextureLost]) {
        self.interp.on_texture_lost(lost);
    }

    fn wants_another_frame(&self) -> bool {
        self.interp.needs_another_frame()
    }

    fn at_rest(&self) -> Option<Duration> {
        let news = self.wants.turn.load(Ordering::Acquire) != self.turn;
        (!news && self.interp.is_at_rest()).then_some(Duration::MAX)
    }

    fn on_wake(&mut self, frame: bool, view: bool) {
        self.interp.on_wake(frame, view);
    }
}

/// What a panel's program is resolved against: the package `iris`, and what the
/// panel can reach.
struct Shelf<'a> {
    home: &'a Path,
    declared: &'a [ViewDeclaration],
    editor: &'a dyn Controller,
}

impl PackageProvider for Shelf<'_> {
    fn controllers(&mut self, package: &str) -> Result<Controllers, String> {
        let mut offered = Controllers::new();
        if let Some(described) = self.editor.descriptor().filter(|_| package == ROOT_PACKAGE) {
            let editor = Interface::of(described).map_err(|e| e.to_string())?;
            offered.insert(described.name.to_owned(), editor);
        }
        Ok(offered)
    }

    fn declarations(&self) -> &[ViewDeclaration] {
        self.declared
    }

    fn package_files(&mut self, _: &str, package: &str) -> Result<Vec<SourceFile>, String> {
        if package != PACKAGE {
            return Err(format!("a panel has one package, `{PACKAGE}`"));
        }
        // A picture is looked for in the plugin, unless it says where it is.
        let pictures = quote(&format!("{}/assets/", self.home.display()));
        Ok(vec![SourceFile {
            name: "iris/parts.byd".to_owned(),
            source: PIECES.replace(PICTURES, pictures.trim_end_matches('"')),
        }])
    }

    fn package_edition(&mut self, _: &str) -> Result<Edition, String> {
        Ok(Edition::LATEST)
    }
}
