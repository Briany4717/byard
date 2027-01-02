//! Iris, driven the way it runs: the project is read from the crate, the
//! program goes through the interpreter with the real controller, and taps
//! land where a person would tap. The controller keeps its data, and reads
//! its running apps, in folders of the test's own.

#![allow(dead_code)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_core::SurfaceId;
use byard_core::bridge::Dispatcher;
use byard_core::encoder::vector_msdf::ATLAS_SIZE;
use byard_core::frame::RenderFrame;
use byard_core::platform::{EventKind, InputEvent, InputPayload};
use byard_core::relay::Relay;
use iris::running::DiscoverySource;
use iris::{Iris, Start};

/// The window the tests use unless they say otherwise: the `RustRover`
/// reference screenshot's size in logical pixels.
pub const W: f32 = 1280.0;
pub const H: f32 = 720.0;

/// The repository's root.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The inventory, the project most tests open.
pub fn inventory() -> PathBuf {
    repo()
        .join("crates/iris/tests/fixtures/stockroom")
        .canonicalize()
        .unwrap_or_else(|e| panic!("the inventory: {e}"))
}

/// A fresh folder of the test's own, empty, named after `name`.
pub fn scratch(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("iris-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds one of the programs beside this file, which take the place of one
/// that a computer may not have.
pub fn built(name: &str) -> PathBuf {
    let program = scratch(name).join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/common");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let built = std::process::Command::new(rustc)
        .args(["--edition", "2024", "-o"])
        .args([&program, &here.join(format!("{name}.rs"))])
        .status()
        .unwrap();
    assert!(built.success(), "{name}");
    program
}

/// A discovery directory of the test's own, made the way an app makes it:
/// only its user may open it.
pub fn run_dir(name: &str) -> PathBuf {
    let dir = scratch(name).join("run");
    std::fs::create_dir(&dir).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    dir
}

/// Writes the discovery file of an app called `app` with process `pid`, the
/// way an app writes it: under a temporary name, then renamed.
pub fn announce(run: &Path, app: &str, pid: u32, project: &Path) {
    let text = serde_json::json!({
        "protocol": [1, 0],
        "byard": "0.9.3",
        "app": app,
        "pid": pid,
        "project": project.to_string_lossy(),
        "entry": "src/main.byd",
        "endpoint": run.join(format!("{app}-{pid}.sock")).to_string_lossy(),
    })
    .to_string();
    let temp = run.join(format!(".{app}-{pid}.json.tmp"));
    std::fs::write(&temp, text).unwrap();
    std::fs::rename(&temp, run.join(format!("{app}-{pid}.json"))).unwrap();
}

/// Removes the discovery file `announce` wrote, as an app does when it exits.
pub fn withdraw(run: &Path, app: &str, pid: u32) {
    std::fs::remove_file(run.join(format!("{app}-{pid}.json"))).unwrap();
}

/// A process that runs until it is dropped, to stand for an app.
pub struct Sleeper(std::process::Child);

impl Sleeper {
    pub fn start() -> Self {
        Self(
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("sleep"),
        )
    }

    pub fn pid(&self) -> u32 {
        self.0.id()
    }

    /// Ends it and waits for it, so its process id names no process.
    pub fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        self.end();
    }
}

/// Registers the canvas's native view and the mark's, once for the process, as
/// `iris::with` does for the app.
pub fn register_canvas() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        byard_core::render::registry::register::<iris::canvas::view::PreviewCanvas>();
        byard_core::render::registry::register::<iris::plugins::view::PluginPanel>();
        byard_core::render::registry::register::<iris::aurora::Aurora>();
    });
}

/// Iris, running headless.
pub struct Glow {
    pub interp: Interpreter,
    tree: Vec<RenderNode>,
    /// What the window that is open drew last.
    pub frame: RenderFrame,
    /// The frame before, drawn into next.
    spare: RenderFrame,
    relay: Relay,
    now: u32,
    pub width: f32,
    pub height: f32,
    /// The controller's data folder.
    pub data: PathBuf,
    /// The discovery directory it reads.
    pub run: PathBuf,
    /// Every icon field uploaded so far, by layer and place in the atlas.
    fields: HashMap<AtlasPlace, Field>,
    /// The files open in Code mode, as the `CodeEditor` shows them.
    pub buffers: Arc<iris::buffers::Buffers>,
    dir: PathBuf,
    views: Vec<byard_compiler::parser::ast::ViewDecl>,
    words: Arc<byard::Words>,
    reloaded: Arc<std::sync::atomic::AtomicBool>,
}

/// Where an icon's field is in the atlas: its layer, x and y.
type AtlasPlace = (u32, u32, u32);

/// An icon's distance field: its width, height and RGBA bytes.
type Field = (u32, u32, Vec<u8>);

impl Glow {
    /// Iris started as `start`, with a data folder and a discovery
    /// directory of its own, at the default window size.
    pub fn start(name: &str, start: Start) -> Self {
        let data = scratch(name).join("data");
        let run = run_dir(name);
        Self::start_in(&data, &run, start, W, H)
    }

    /// Iris started as `start`, keeping its data in `data` and reading the
    /// running apps from `run`, in a window of `width` by `height`.
    pub fn start_in(data: &Path, run: &Path, start: Start, width: f32, height: f32) -> Self {
        Self::start_linked(data, run, start, (width, height), None)
    }

    /// Iris started as `start` in Spanish, with a data folder and a discovery
    /// directory of its own, at the default window size.
    #[allow(dead_code)]
    pub fn start_in_spanish(name: &str, start: Start) -> Self {
        Self::start_with_language(name, start, iris::words::Language::Es)
    }

    /// Iris started as `start` with system fallback `lang`, with a data folder
    /// and a discovery directory of its own, at the default window size.
    #[allow(dead_code)]
    pub fn start_with_language(name: &str, start: Start, lang: iris::words::Language) -> Self {
        let data = scratch(name).join("data");
        let run = run_dir(name);
        Self::start_linked_in(&data, &run, start, (W, H), None, lang)
    }

    /// [`start_in`](Self::start_in), in step with an editor through `link`
    /// when there is one, as `iris::app` runs it. Defaults the system locale
    /// fallback to English so tests do not depend on host `LANG`.
    pub fn start_linked(
        data: &Path,
        run: &Path,
        start: Start,
        size: (f32, f32),
        link: Option<Arc<iris::editor_link::EditorLink>>,
    ) -> Self {
        Self::start_linked_in(data, run, start, size, link, iris::words::Language::En)
    }

    /// [`start_linked`](Self::start_linked) with an explicit system language
    /// fallback.
    pub fn start_linked_in(
        data: &Path,
        run: &Path,
        start: Start,
        (width, height): (f32, f32),
        link: Option<Arc<iris::editor_link::EditorLink>>,
        system_lang: iris::words::Language,
    ) -> Self {
        let relay = Relay::new().unwrap();
        let mut registry = byard_core::cap::default_registry(iris::APP_ID);
        let mut iris = Iris::with_source_and_link(
            data,
            Arc::new(DiscoverySource::at(run)),
            start,
            link.as_ref().map(Arc::clone),
        )
        .with_system_language(system_lang);
        // The first steps are for the tests that say how many were seen.
        if data.join("first-steps.json").is_file() {
            iris = iris.guiding();
        }
        let words = iris.words();
        let is_spanish = iris.language_flag();
        let reloaded = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&reloaded);
        words.on_change(move || flag.store(true, std::sync::atomic::Ordering::Release));

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut manifest = byard_project::manifest::Manifest::discover(Some(dir)).unwrap();
        manifest.words = words.catalog();
        let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        let told: Vec<_> = program
            .errors
            .iter()
            .filter(|e| !manifest.allows(e))
            .collect();
        assert!(told.is_empty(), "{told:?}");

        let buffers = iris.buffers();
        let settings = iris.settings_held();
        let plugins = iris.plugins_held();
        let panels = iris.panels_held();
        registry.insert(Arc::new(iris));
        // As `iris::with` does: the canvas's controller, its preview
        // thread shared with the canvas's native views.
        let clipboard = Box::new(byard_core::clipboard::MemoryClipboard::new());
        let designer = match link {
            Some(link) => iris::Designer::linked_with_clipboard(link, clipboard),
            None => iris::Designer::with_clipboard(clipboard),
        };
        // As `iris::with_parts` does: the files in Code mode, edited by the
        // canvas in place and shared with the `CodeEditor`.
        designer.edit_buffers_of(Arc::clone(&buffers));
        designer.follow_language(Arc::clone(&is_spanish));
        let mut shared = byard_core::render::Shared::new();
        shared.insert(buffers.documents());
        shared.insert(panels);
        if let Some(host) = designer.host() {
            shared.insert(host);
        }
        shared.insert(designer.selection());
        // As `iris::with_parts` does: Search Everywhere and Recent
        // Locations, whose places the canvas's edits are noted in.
        let finder = iris::Finder::in_memory();
        designer.note_edits_in(finder.locations());
        finder.go_by(settings, plugins);
        finder.follow_language(is_spanish);
        registry.insert(Arc::new(finder));
        registry.insert(Arc::new(designer));
        register_canvas();
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());

        let mut interp = Interpreter::new();
        interp.keep_instance_state(true);
        interp.set_native_shared(shared);
        interp.set_asset_root(&manifest.project_root);
        interp.set_theme(manifest.theme);
        // Iris follows the system, whose appearance is the dark one here.
        interp.set_system_dark(true);
        interp.set_dispatcher(dispatcher);
        interp.enable_surfaces();
        interp.load_views(&program.views);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut glow = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            spare: RenderFrame::new(),
            relay,
            now: 0,
            width,
            height,
            data: data.to_path_buf(),
            run: run.to_path_buf(),
            fields: HashMap::new(),
            buffers,
            dir: dir.to_path_buf(),
            views: program.views,
            words,
            reloaded,
        };
        glow.step(&[]);
        glow.answer_all();
        glow
    }

    fn apply_word_reload(&mut self) {
        if !self
            .reloaded
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let mut manifest = byard_project::manifest::Manifest::discover(Some(&self.dir)).unwrap();
        manifest.words = self.words.catalog();
        let (next, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        if let Some(lowered) = byard_compiler::interp::reload::apply_program(
            &mut self.interp,
            &self.views,
            &next.views,
        ) {
            self.tree = lowered;
        }
        self.views = next.views;
    }

    /// The window that is open: the start window or the project's, one at a
    /// time, or the one that opens first when there is none yet.
    pub fn window(&self) -> SurfaceId {
        self.interp
            .surface_ids()
            .last()
            .copied()
            .unwrap_or(SurfaceId::MAIN)
    }

    /// Draws the window that is open at the test's size, whether or not it has
    /// something new, with its accessibility tree when `access` asks for it.
    fn draw(&mut self, access: bool) {
        self.apply_word_reload();
        // A window that opens in a frame has the size it was written with, and
        // the test's from the next one.
        for fresh in [true, false] {
            let id = self.window();
            let sized = self.interp.surface_size(id) == Some((self.width, self.height));
            if !fresh && sized {
                break;
            }
            self.interp.set_surface_size(id, (self.width, self.height));
            self.interp.request_surface_paint(id);
            let mut drawn = Vec::new();
            let spare = &mut self.spare;
            self.interp.render_surfaces(
                &self.tree,
                &mut || {
                    let mut frame = std::mem::take(spare);
                    frame.clear();
                    frame.set_access_wanted(access);
                    frame
                },
                &mut drawn,
            );
            // Nobody opens or closes the windows here, so nobody asks.
            drop(self.interp.take_surface_changes());
            let id = self.window();
            for (surface, frame) in drawn {
                self.spare = if surface == id {
                    std::mem::replace(&mut self.frame, frame)
                } else {
                    frame
                };
            }
        }
    }

    /// One frame: the events, a tick, and the picture. A fault fails the
    /// test.
    pub fn step(&mut self, events: &[InputEvent]) {
        self.apply_word_reload();
        self.interp.set_now_ms(self.now);
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.draw(false);
        self.now += 16;
        for up in self.frame.atlas_uploads() {
            self.fields.insert(
                (up.layer, up.x, up.y),
                (up.width, up.height, up.bytes.clone()),
            );
        }
        let faults = self.interp.take_faults();
        assert!(faults.is_empty(), "faults: {faults:?}");
    }

    /// Runs a few frames, so a layout that depends on a measure settles.
    pub fn settle(&mut self) {
        for _ in 0..6 {
            self.step(&[]);
        }
    }

    /// Applies every answer that has arrived, then settles. Says whether
    /// there was one.
    pub fn apply(&mut self) -> bool {
        let any = self.drain_answers();
        self.settle();
        any
    }

    fn drain_answers(&mut self) -> bool {
        self.apply_word_reload();
        let mut results = Vec::new();
        while let Some(result) = self.relay.try_recv_io_result() {
            results.push(result);
        }
        let any = !results.is_empty();
        if any {
            let _ = self.interp.apply_io_results(results);
        }
        any
    }

    /// Whether the design canvas is on screen: the bar over it draws the
    /// previews light or dark.
    pub fn canvas_shown(&self) -> bool {
        self.shows("Light") && self.shows("Dark")
    }

    /// A native canvas submitted a preview or reused its texture.
    /// The toolbar and the empty palette appear before that happens.
    pub fn preview_drawn(&self) -> bool {
        use byard_core::render::OwnedTextureSource;
        self.frame.native_textures().iter().any(|request| {
            matches!(
                request.source,
                OwnedTextureSource::Frame { .. } | OwnedTextureSource::Touch { .. }
            )
        })
    }

    /// Waits until every call the views made has been answered. The streams
    /// (the running apps, the project's changes, an attached app's session, the
    /// canvas's previews) stay open for as long as what they feed is shown.
    pub fn answer_all(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        // A stream may have something to say every time round, as the blink of
        // a caret does on a machine slower than it, so silence is not needed
        // for ever once every call is answered.
        let mut answered = 0;
        loop {
            // Read replies every frame. Settling the whole layout between
            // batches can spend the deadline drawing while replies wait.
            let applied = self.drain_answers();
            self.step(&[]);
            if self.calls_answered() {
                answered += 1;
                if !applied || answered >= 5 {
                    self.settle();
                    if self.calls_answered() {
                        return;
                    }
                    answered = 0;
                }
            } else {
                answered = 0;
            }
            assert!(
                Instant::now() < deadline,
                "calls still unanswered after 20 s: {}",
                self.interp.outstanding_replies()
            );
            if !applied {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn calls_answered(&self) -> bool {
        self.interp.outstanding_replies() == 0
    }

    /// Applies answers as they arrive until `done` holds, or panics after
    /// `within` saying what it waited for. Gives how long it took.
    pub fn wait_until(
        &mut self,
        what: &str,
        within: Duration,
        mut done: impl FnMut(&mut Self) -> bool,
    ) -> Duration {
        let started = Instant::now();
        loop {
            self.apply();
            if done(self) {
                return started.elapsed();
            }
            assert!(
                started.elapsed() < within,
                "{what} did not happen within {within:?}; errors: {:?}; on screen: {:?}",
                self.interp.errors(),
                self.texts()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whatever would wake the logic thread now, applied as the logic thread
    /// would, and how many wakes that was: each answer the pool delivered,
    /// and a tick the interpreter asked for because something animates.
    pub fn wakes(&mut self) -> usize {
        let mut results = Vec::new();
        while let Some(result) = self.relay.try_recv_io_result() {
            results.push(result);
        }
        let mut wakes = results.len();
        if !results.is_empty() {
            let _ = self.interp.apply_io_results(results);
            self.step(&[]);
        } else if self.interp.needs_another_frame() {
            wakes += 1;
            self.step(&[]);
        }
        wakes
    }

    /// Waits until nothing wakes it for a quarter of a second: what was asked
    /// for has come and what moved has settled, however long a busy machine
    /// takes. Something that polls, or moves for ever, never gets there.
    pub fn rest(&mut self) {
        let started = Instant::now();
        let mut last = started;
        while last.elapsed() < Duration::from_millis(250) {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "it still wakes 20 s after it started"
            );
            if self.wakes() > 0 {
                last = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A frame drawn with its accessibility tree, and the nodes of it that
    /// `keep` keeps: each one's name and bounds.
    pub fn controls(
        &mut self,
        keep: impl Fn(&byard_core::access::AccessNode) -> bool,
    ) -> Vec<(String, byard_core::frame::Rect)> {
        self.interp.set_now_ms(self.now);
        self.interp.tick();
        self.draw(true);
        self.now += 16;
        self.frame
            .access()
            .map(|tree| {
                tree.nodes
                    .iter()
                    .filter(|n| keep(n))
                    .filter_map(|n| n.name.clone().map(|name| (name, n.bounds)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The names the accessibility tree gives the nodes whose name starts
    /// with `start`.
    pub fn named(&mut self, start: &str) -> Vec<String> {
        self.controls(|n| {
            n.name
                .as_deref()
                .is_some_and(|name| name.starts_with(start))
        })
        .into_iter()
        .map(|(name, _)| name)
        .collect()
    }

    /// Whether the accessibility tree has something named `name`: an icon's
    /// button, or a tab with changes that are not saved.
    pub fn has(&mut self, name: &str) -> bool {
        !self
            .controls(|n| n.name.as_deref() == Some(name))
            .is_empty()
    }

    /// Where the caret is, as the status bar tells it: its line and column.
    pub fn caret(&mut self) -> Option<(u32, u32)> {
        self.named("Line ").into_iter().find_map(|name| {
            let (line, rest) = name.strip_prefix("Line ")?.split_once(", column ")?;
            let (column, _) = rest.split_once('.')?;
            Some((line.parse().ok()?, column.parse().ok()?))
        })
    }

    /// The middle of the line of the Live window's element tree named
    /// `line`: the rightmost list item of that name, since the Live tool
    /// window is docked on the right.
    pub fn line_centre(&mut self, line: &str) -> (f32, f32) {
        let found = self.controls(|n| {
            n.role == byard_core::access::AccessRole::ListItem && n.name.as_deref() == Some(line)
        });
        let Some((_, at)) = found.iter().max_by(|a, b| a.1.x.total_cmp(&b.1.x)) else {
            panic!("no line {line:?} in the element tree");
        };
        (at.x + at.width * 0.5, at.y + at.height * 0.5)
    }

    /// Taps the control the accessibility tree names `name`: a button that
    /// shows an icon and no text.
    pub fn tap_control(&mut self, name: &str) {
        let found = self.controls(|n| n.name.as_deref() == Some(name));
        let Some((_, at)) = found.last() else {
            panic!("no control named {name:?}");
        };
        let centre = (at.x + at.width * 0.5, at.y + at.height * 0.5);
        self.tap_at(centre);
    }

    /// Attaches to the app listed last.
    pub fn attach(&mut self) {
        self.tap("Attach");
    }

    /// Does `what` from the menu of the attached app `app`.
    pub fn app_menu(&mut self, app: &str, what: &str) {
        self.tap_control(&format!("What to do with {app}"));
        self.tap(what);
    }

    pub fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    pub fn shows(&self, text: &str) -> bool {
        self.frame.texts().iter().any(|t| t.text == text)
    }

    pub fn shows_containing(&self, part: &str) -> bool {
        self.frame.texts().iter().any(|t| t.text.contains(part))
    }

    /// A point inside the last text drawn as `label`.
    pub fn place_of(&self, label: &str) -> (f32, f32) {
        let line = self
            .frame
            .texts()
            .iter()
            .rev()
            .find(|t| t.text == label)
            .unwrap_or_else(|| panic!("no text {label:?}: {:?}", self.texts()));
        (line.x + 4.0, line.y + line.font_size * 0.5)
    }

    /// A point inside each text drawn as `label`, in drawing order.
    pub fn places_of(&self, label: &str) -> Vec<(f32, f32)> {
        self.frame
            .texts()
            .iter()
            .filter(|t| t.text == label)
            .map(|t| (t.x + 4.0, t.y + t.font_size * 0.5))
            .collect()
    }

    /// Taps the last text drawn as `label`, wherever the layout put it.
    pub fn tap(&mut self, label: &str) {
        let pos = self.place_of(label);
        self.tap_at(pos);
    }

    /// Turns the wheel over a point of the window, `lines` up or, below zero,
    /// down.
    pub fn wheel_at(&mut self, pos: (f32, f32), lines: f32) {
        let surface = self.window();
        self.step(&[InputEvent {
            surface,
            kind: EventKind::Wheel,
            pos,
            delta: (0.0, lines),
            time_ms: u64::from(self.now),
            ..InputEvent::default()
        }]);
        self.settle();
    }

    /// Presses and releases at a point of the window, then lets the answers
    /// the tap asked for arrive.
    pub fn tap_at(&mut self, pos: (f32, f32)) {
        self.press_at(pos);
        self.answer_all();
    }

    /// Presses and releases at a point of the window, without waiting for what
    /// it asks for: a notice goes away by itself, and that is waited for too.
    pub fn press_at(&mut self, pos: (f32, f32)) {
        let surface = self.window();
        let at = |kind, t| InputEvent {
            surface,
            kind,
            pos,
            time_ms: t,
            ..InputEvent::default()
        };
        let t = u64::from(self.now);
        self.step(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ]);
    }

    /// Presses the right button at `pos`, then lets the answers arrive.
    pub fn right_tap_at(&mut self, pos: (f32, f32)) {
        let surface = self.window();
        let at = |kind, t| InputEvent {
            surface,
            kind,
            pos,
            button: Some(byard_core::PointerButton::Right),
            payload: Some(InputPayload::Bool(true)),
            time_ms: t,
            ..InputEvent::default()
        };
        let t = u64::from(self.now);
        self.step(&[
            at(EventKind::PointerDown, t),
            at(EventKind::PointerUp, t + 8),
        ]);
        self.answer_all();
    }

    /// Clicks twice at `pos`, as a double click: the second press counts
    /// two clicks.
    pub fn double_tap_at(&mut self, pos: (f32, f32)) {
        let surface = self.window();
        let at = |kind, t, clicks| InputEvent {
            surface,
            kind,
            pos,
            time_ms: t,
            clicks,
            ..InputEvent::default()
        };
        let t = u64::from(self.now);
        self.step(&[
            at(EventKind::PointerDown, t, 1),
            at(EventKind::PointerUp, t + 8, 1),
            at(EventKind::PointerDown, t + 120, 2),
            at(EventKind::PointerUp, t + 128, 2),
        ]);
        self.answer_all();
    }

    /// The text of `file` (a path) as it is open in Code mode, saved or not.
    pub fn document_text(&self, file: &Path) -> Option<String> {
        let file = file.canonicalize().ok()?;
        let key = iris::buffers::Buffers::key_of(&file);
        self.buffers
            .documents()
            .get(&key)
            .map(|doc| doc.snapshot().text)
    }

    /// What `cargo` and the program it runs wrote.
    pub fn output(&self) -> String {
        let doc = self.buffers.documents().get(iris::cargo::output::KEY);
        doc.map(|doc| doc.snapshot().text).unwrap_or_default()
    }

    /// Asks the window that is open to close, as its close button does.
    pub fn close_window(&mut self) {
        let event = InputEvent {
            surface: self.window(),
            kind: EventKind::CloseRequest,
            time_ms: u64::from(self.now),
            ..InputEvent::default()
        };
        self.step(&[event]);
        self.answer_all();
    }

    /// Presses and lets go of a key chord, `mod+7`, then lets the answers it
    /// asked for arrive.
    pub fn key(&mut self, chord: &str) {
        self.press_key(chord);
        self.answer_all();
    }

    /// Presses and lets go of a key chord in one frame, without waiting for
    /// what it asks for.
    pub fn press_key(&mut self, chord: &str) {
        let (mods, name) = byard_core::KeyModifiers::parse_chord(chord).unwrap();
        let down = InputEvent {
            surface: self.window(),
            kind: EventKind::KeyDown,
            payload: Some(InputPayload::Key(name)),
            time_ms: u64::from(self.now),
            mods,
            ..InputEvent::default()
        };
        let mut up = down.clone();
        up.kind = EventKind::KeyUp;
        up.time_ms += 8;
        self.step(&[down, up]);
    }

    /// Types `text` into whatever has the focus.
    pub fn type_text(&mut self, text: &str) {
        let typed = InputEvent {
            surface: self.window(),
            kind: EventKind::TextInput,
            payload: Some(InputPayload::Key(text.to_owned())),
            time_ms: u64::from(self.now),
            ..InputEvent::default()
        };
        self.step(&[typed]);
    }

    /// Presses at `from`, moves to `to` in a few steps, and lets go.
    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.hold_and_move(from, to);
        self.release_at(to);
    }

    /// Presses at `from` and moves to `to` in eight steps without letting
    /// go, so a test can look at the screen in the middle of a drag.
    pub fn hold_and_move(&mut self, from: (f32, f32), to: (f32, f32)) {
        let t = u64::from(self.now);
        let event = self.pointer(EventKind::PointerDown, from, t);
        self.step(&[event]);
        for i in 1..=8u8 {
            let k = f32::from(i) / 8.0;
            let pos = (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k);
            let t = u64::from(self.now);
            let event = self.pointer(EventKind::PointerMove, pos, t);
            self.step(&[event]);
        }
    }

    /// Lets go of the pointer at `at`, then applies the answers.
    pub fn release_at(&mut self, at: (f32, f32)) {
        let t = u64::from(self.now);
        let event = self.pointer(EventKind::PointerUp, at, t);
        self.step(&[event]);
        self.answer_all();
    }

    fn pointer(&self, kind: EventKind, pos: (f32, f32), time_ms: u64) -> InputEvent {
        InputEvent {
            surface: self.window(),
            kind,
            pos,
            time_ms,
            ..InputEvent::default()
        }
    }

    /// Where the text `label` drawn between `top` and `bottom` is, its x and
    /// baseline y.
    pub fn text_at(&self, label: &str, top: f32, bottom: f32) -> (f32, f32) {
        self.frame
            .texts()
            .iter()
            .find(|t| t.text == label && t.y >= top && t.y < bottom)
            .map_or_else(
                || panic!("no text {label:?} between {top} and {bottom}"),
                |t| (t.x, t.y),
            )
    }

    /// Waits for the icons in view to be generated and drawn.
    pub fn icons_ready(&mut self) {
        for _ in 0..20 {
            if !self.interp.has_background_work() {
                break;
            }
            self.interp
                .wait_for_background_work(Duration::from_millis(500));
            self.settle();
        }
        self.settle();
    }

    /// Writes what this frame draws as JSON, for a picture to be made from it
    /// where there is no GPU to take a shot: every box, text and icon in
    /// logical pixels with its paint depth and clip, colours in sRGB, and
    /// each icon's distance field.
    // Atlas coordinates are small whole numbers kept in `f32`.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub fn dump(&self, file: &Path) {
        use serde_json::{Value, json};
        let f = &self.frame;
        let clip = |c: Option<&Option<u16>>| -> Value {
            match c.copied().flatten() {
                Some(i) => f.clips().get(usize::from(i)).map_or(Value::Null, |r| {
                    json!([r.rect.x, r.rect.y, r.rect.width, r.rect.height])
                }),
                None => Value::Null,
            }
        };
        let place = |b: &byard_core::frame::BoxInstance| {
            [
                b.rect[0] + b.transform.translate[0],
                b.rect[1] + b.transform.translate[1],
                b.rect[2],
                b.rect[3],
            ]
        };
        let mut items = Vec::new();
        for (i, b) in f.instances().iter().enumerate() {
            items.push(json!({
                "kind": "box", "rect": place(b), "color": srgb(b.color), "radii": b.radii,
                "depth": f.solid_depths().get(i), "clip": clip(f.solid_clips().get(i)),
            }));
        }
        for (i, d) in f.decorated().iter().enumerate() {
            let gradient = d.gradient.as_ref().map(|g| {
                json!({
                    "kind": g.kind as u32, "angle": g.angle, "center": g.center,
                    "radius": g.radius, "from": srgb(g.stops.color(0)),
                    "to": srgb(g.stops.color(byard_core::frame::MAX_STOPS - 1)),
                })
            });
            items.push(json!({
                "kind": "box", "rect": place(&d.base), "color": srgb(d.base.color),
                "radii": d.base.radii, "opacity": d.opacity,
                "border": d.border_width, "border_color": srgb(d.border_color),
                "shadow": [d.shadow_dx, d.shadow_dy, d.shadow_blur, d.shadow_spread],
                "shadow_color": srgb(d.shadow_color), "gradient": gradient,
                "depth": f.decorated_depths().get(i), "clip": clip(f.decorated_clips().get(i)),
            }));
        }
        for (i, t) in f.texts().iter().enumerate() {
            items.push(json!({
                "kind": "text", "x": t.x, "y": t.y, "text": t.text, "size": t.font_size,
                "weight": t.weight, "family": t.family.as_deref(), "color": srgb(t.color),
                "align": format!("{:?}", t.align), "wrap": f.text_wraps().get(i).copied().flatten(),
                "max_lines": t.max_lines,
                "depth": f.text_depths().get(i), "clip": clip(f.text_clips().get(i)),
            }));
        }
        let atlas = ATLAS_SIZE as f32;
        for (i, v) in f.vector_instances().iter().enumerate() {
            let key = (
                v.atlas_layer,
                (v.atlas_uv_rect[0] * atlas).round() as u32,
                (v.atlas_uv_rect[1] * atlas).round() as u32,
            );
            let field = self.fields.get(&key).map(|(w, h, bytes)| {
                let mut hex = String::with_capacity(bytes.len() * 2);
                for b in bytes {
                    let _ = write!(hex, "{b:02x}");
                }
                json!({ "width": w, "height": h, "rgba": hex })
            });
            items.push(json!({
                "kind": "icon", "rect": v.screen_rect, "color": srgb(v.color),
                "range": v.px_range, "field": field,
                "depth": v.depth, "clip": clip(f.vector_clips().get(i)),
            }));
        }
        let doc = json!({ "width": self.width, "height": self.height, "items": items });
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_string(&doc).unwrap()).unwrap();
    }
}

/// A linear colour in sRGB bytes.
// Each channel is clamped to 0..=1 before it is scaled to a byte.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn srgb(c: [f32; 4]) -> [u8; 4] {
    let enc = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        let s = if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round() as u8
    };
    [
        enc(c[0]),
        enc(c[1]),
        enc(c[2]),
        (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// One integer of `ci/budgets.toml`. A missing file, section or key fails
/// the test and says which.
pub fn ceiling(section: &str, key: &str) -> u64 {
    let path = repo().join("ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read the budgets file {}: {e}", path.display()));
    let budgets: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    budgets
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| {
            panic!(
                "{} has no non-negative integer `{key}` under [{section}]",
                path.display()
            )
        })
}

/// A small program like Stockroom's product list: a view instance, a `for`
/// and a view called for each of its rows.
pub const SHOP: &str = "View Main() {
    Column #[p: 10, gap: 8] {
        Text(\"Products\")
        ProductList(names: [\"9V battery\", \"Cable\", \"Fuse\"])
    }
}

View ProductList(names: List<Str>) {
    Column #[gap: 4] {
        for n in names {
            ProductRow(name: n)
        }
    }
}

View ProductRow(name: Str) {
    Row #[p: 4] {
        Text(name)
    }
}
";

/// An app that can be inspected, run headless as `byard dev` runs one: its
/// program on a logic thread of its own at `width` by `height`, with an
/// inspect server listing it in a discovery directory of the test's. The
/// thread sleeps until something wakes it, as the engine's does: the inspect
/// server, input the test sends, a reload, or a frame the program asks for.
pub struct InspectedApp {
    pub server: byard_inspect::InspectServer,
    /// The channel the server reads, which telemetry is handed to.
    pub channel: Arc<byard_core::inspect::InspectChannel>,
    pub root: PathBuf,
    shared: Arc<AppShared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// What the test and the app's logic thread share.
#[derive(Default)]
struct AppShared {
    inbox: std::sync::Mutex<AppInbox>,
    bell: std::sync::Condvar,
    /// How many times the inspect channel woke the logic thread.
    wakes: std::sync::atomic::AtomicUsize,
    /// How many frames the logic thread drew.
    frames: std::sync::atomic::AtomicUsize,
    /// What the last frame drew.
    drawn: std::sync::Mutex<AppDrawn>,
}

#[derive(Default)]
struct AppInbox {
    stop: bool,
    woken: bool,
    events: Vec<InputEvent>,
    /// A new `src/main.byd` to reload.
    reload: Option<String>,
}

/// What a frame of the app drew, as far as the tests look at it.
#[derive(Clone, Debug, Default)]
pub struct AppDrawn {
    /// Each text and a point inside it.
    pub texts: Vec<(String, f32, f32)>,
    /// Each decorated box: its rect and its border width.
    pub boxes: Vec<([f32; 4], f32)>,
    /// How many plain boxes it drew.
    pub plain: usize,
}

impl AppShared {
    fn post(&self, f: impl FnOnce(&mut AppInbox)) {
        let mut inbox = self.inbox.lock().unwrap();
        f(&mut inbox);
        self.bell.notify_one();
    }
}

impl InspectedApp {
    /// Writes a project called `app` holding `main` into a folder of the
    /// test's own, and runs it with a server in `run`.
    pub fn start(run: &Path, app: &str, main: &str, width: f32, height: f32) -> Self {
        Self::start_with(run, app, main, (width, height), None)
    }

    /// [`start`](Self::start) with `controllers` provided to the program, as
    /// `App::provide` provides them.
    pub fn start_with(
        run: &Path,
        app: &str,
        main: &str,
        (width, height): (f32, f32),
        controllers: Option<byard_core::bridge::ControllerRegistry>,
    ) -> Self {
        use std::sync::atomic::Ordering;
        let root = scratch(app).join(app);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("byard.toml"),
            format!("[project]\nname = \"{app}\"\nentry = \"src/main.byd\"\n"),
        )
        .unwrap();
        std::fs::write(root.join("src/main.byd"), main).unwrap();
        let shared = Arc::new(AppShared::default());
        let waker_shared = Arc::clone(&shared);
        let channel = Arc::new(byard_core::inspect::InspectChannel::new(Arc::new(
            move || {
                waker_shared.wakes.fetch_add(1, Ordering::Relaxed);
                waker_shared.post(|inbox| inbox.woken = true);
            },
        )));
        let server = byard_inspect::InspectServer::start(
            byard_inspect::ServerConfig::new(app, &root, "src/main.byd").in_dir(run),
            Arc::clone(&channel),
        )
        .unwrap();
        let thread_shared = Arc::clone(&shared);
        let project = root.clone();
        let app_channel = Arc::clone(&channel);
        let thread = std::thread::spawn(move || {
            logic(
                &project,
                &app_channel,
                &thread_shared,
                (width, height),
                controllers,
            );
        });
        Self {
            server,
            channel,
            root,
            shared,
            thread: Some(thread),
        }
    }

    /// The key Iris lists it under.
    pub fn key(&self) -> String {
        self.server
            .discovery_file()
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap()
            .to_owned()
    }

    /// Sends `events` to the app's window.
    pub fn send(&self, events: Vec<InputEvent>) {
        self.shared.post(|inbox| inbox.events.extend(events));
    }

    /// Moves the pointer to `pos` in the app's window and presses there.
    pub fn press(&self, pos: (f32, f32)) {
        let at = |kind| InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos,
            ..InputEvent::default()
        };
        self.send(vec![
            at(EventKind::PointerMove),
            at(EventKind::PointerDown),
            at(EventKind::PointerUp),
        ]);
    }

    /// Saves `main` as the app's `src/main.byd` and reloads it, as `byard
    /// dev` does when the file changes.
    pub fn reload(&self, main: &str) {
        std::fs::write(self.root.join("src/main.byd"), main).unwrap();
        let main = main.to_owned();
        self.shared.post(|inbox| inbox.reload = Some(main));
    }

    /// How many times the inspect channel has woken the logic thread.
    pub fn wakes(&self) -> usize {
        self.shared.wakes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many frames the app has drawn.
    pub fn frames(&self) -> usize {
        self.shared
            .frames
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What the app's last frame drew.
    pub fn drawn(&self) -> AppDrawn {
        self.shared.drawn.lock().unwrap().clone()
    }

    /// Where the app drew the text `text`: a point inside it.
    pub fn place_of(&self, text: &str) -> (f32, f32) {
        let drawn = self.drawn();
        drawn.texts.iter().find(|(t, _, _)| t == text).map_or_else(
            || panic!("the app drew no {text:?}: {:?}", drawn.texts),
            |(_, x, y)| (*x, *y),
        )
    }
}

/// The app's logic thread: a frame whenever something woke it, until told to
/// stop.
fn logic(
    project: &Path,
    channel: &Arc<byard_core::inspect::InspectChannel>,
    shared: &AppShared,
    (width, height): (f32, f32),
    controllers: Option<byard_core::bridge::ControllerRegistry>,
) {
    use std::sync::atomic::Ordering;
    // The pool the controllers answer on, when there are some.
    let relay = Relay::new().expect("relay");
    let manifest = byard_project::manifest::Manifest::discover(Some(project)).unwrap();
    let source_dir = manifest.source_dir();
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    let mut interp = Interpreter::new();
    if let Some(registry) = controllers {
        interp.set_dispatcher(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
    }
    interp.enable_inspect(Arc::clone(channel));
    interp.set_inspect_sources(&program.source_map, &source_dir);
    interp.load_views(&program.views);
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let root_view = byard_compiler::parser::ast::root_view(&program.views).unwrap();
    let mut tree = interp.lower_view(root_view, &known);
    let mut views = program.views;
    let mut frame = RenderFrame::new();
    let mut again = true;
    let mut measured = Measured::default();
    loop {
        let (events, reload) = {
            let mut inbox = shared.inbox.lock().unwrap();
            while !inbox.stop
                && !again
                && !inbox.woken
                && inbox.events.is_empty()
                && inbox.reload.is_none()
            {
                // A call in flight is answered on the relay, which has no
                // bell of its own here: draw again every few milliseconds
                // while one is.
                if interp.outstanding_continuations() == 0 {
                    inbox = shared.bell.wait(inbox).unwrap();
                } else {
                    let (next, _) = shared
                        .bell
                        .wait_timeout(inbox, Duration::from_millis(5))
                        .unwrap();
                    inbox = next;
                    break;
                }
            }
            if inbox.stop {
                return;
            }
            inbox.woken = false;
            (std::mem::take(&mut inbox.events), inbox.reload.take())
        };
        if reload.is_some() {
            let (next, _) = byard_project::deps::resolve_project(&manifest).unwrap();
            interp.set_inspect_sources(&next.source_map, &source_dir);
            let started = std::time::Instant::now();
            if let Some(lowered) =
                byard_compiler::interp::reload::apply_program(&mut interp, &views, &next.views)
            {
                tree = lowered;
            }
            interp.inspect_note_reload(
                &views,
                &next.views,
                byard_compiler::interp::eval::AppliedReload {
                    started,
                    deferred: false,
                },
            );
            views = next.views;
        }
        let mut results = Vec::new();
        while let Some(result) = relay.try_recv_io_result() {
            results.push(result);
        }
        if !results.is_empty() {
            let _ = interp.apply_io_results(results);
        }
        interp.dispatch_events(&events);
        interp.tick();
        frame.clear();
        // What `Relay::acquire_recycled` stamps on every frame.
        frame.set_inspect_wanted(channel.is_active());
        interp.render(&tree, &mut frame, width, height);
        let faults = u32::try_from(interp.take_faults().len()).unwrap_or(u32::MAX);
        channel.note_presented();
        measured.frame(channel, faults);
        shared.frames.fetch_add(1, Ordering::Relaxed);
        *shared.drawn.lock().unwrap() = AppDrawn {
            texts: frame
                .texts()
                .iter()
                .map(|t| (t.text.clone(), t.x + 2.0, t.y + t.font_size * 0.5))
                .collect(),
            boxes: frame
                .decorated()
                .iter()
                .map(|d| (d.base.rect, d.border_width))
                .collect(),
            plain: frame.instances().len(),
        };
        again = interp.needs_another_frame();
    }
}

/// What `byard dev` measures for a tool that watches telemetry: here one
/// thread both evaluates and draws, so its samples are the frame's.
struct Measured {
    meter: byard_core::inspect::TelemetryMeter,
    render: byard_core::telemetry::SampleBlock,
    last: Instant,
}

impl Default for Measured {
    fn default() -> Self {
        Self {
            meter: byard_core::inspect::TelemetryMeter::new(16_667_000),
            render: byard_core::telemetry::SampleBlock::default(),
            last: Instant::now(),
        }
    }
}

impl Measured {
    fn frame(&mut self, channel: &byard_core::inspect::InspectChannel, faults: u32) {
        let logic = byard_core::telemetry::drain_samples();
        let now = Instant::now();
        self.meter.on_frame(
            channel,
            &byard_core::inspect::FrameInput {
                frame_ns: u64::try_from(now.duration_since(self.last).as_nanos()).unwrap_or(0),
                logic: &logic,
                render: &self.render,
                census: byard_core::Census::default(),
                atlas: byard_core::atlas::layout::path_counters::Counts::default(),
                faults,
            },
        );
        self.last = now;
    }
}

impl Drop for InspectedApp {
    fn drop(&mut self) {
        self.shared.post(|inbox| inbox.stop = true);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// Integration tests use a fresh graphics device per shot. Keep one
/// device's teardown from racing another's creation or submissions.
/// Take the turn before starting any threads that drive the picture.
///
/// A test that takes it is ignored on Windows: CI's machine there has no GPU,
/// and drew each picture in three to four minutes, one after another. What
/// Direct3D draws is checked by `byard-platform`'s own readback tests.
pub fn shot_turn() -> std::sync::MutexGuard<'static, ()> {
    static SHOT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SHOT.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
