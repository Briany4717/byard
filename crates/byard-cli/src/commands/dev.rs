//! `byard dev [file]`, the live-reload dev runner (RFC-0006 §3).
//!
//! Thread model:
//!   Main/winit thread → `on_resume` → `start_logic_from_view` (logic thread)
//!                     → `start_watcher` (OS notify thread)
//!   Logic thread: drain channel → `dispatch_events` → tick → render / error overlay
//!   Watcher thread: file change → re-resolve the module graph → `LatestWins::publish`
//!
//! RFC-0008: the watcher covers the whole project directory plus every `path`
//! dependency (cooperative dev, D-J); a change to any `.byd` or `byard.toml`
//! re-runs the module resolver, so package edits hot-reload like local ones.
//! Fetched, lock-pinned cache packages are immutable and not watched.

use byard_compiler::CompileError;
use byard_compiler::interp::eval::{Interpreter, RenderNode, StandIn};
use byard_compiler::interp::reload::{Gated, ViewReload};
use byard_compiler::interp::reload::{
    LatestWins, ParsedFile, ReloadKind, diff_program, gate, start_watcher,
};
use byard_compiler::interp::views::SharedViews;
use byard_compiler::parser::ast::ViewDecl;
use byard_core::bridge::Controller;
use byard_core::bridge::process::{
    DescriptorParser, ExpectedContract, HandshakeError, ProcessController, ProcessSpec, StartMode,
};
use byard_core::frame::{BoxInstance, RenderFrame, TargetId, TextLine};
use byard_core::{
    ByardError, Engine, LogicRuntime, PlatformHost, PointerButton, PointerState, WindowSize,
};
use byard_platform::WinitHost;
use byard_project::extension::{Extension as _, Parts, Setup};
use byard_project::live::Reader;
use byard_project::manifest::{ControllerStart, ProcessControllerConfig};

use crate::statusline::StatusLine;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::deps::resolve_project;
use crate::manifest::Manifest;

/// Everything `byard dev` was invoked with.
///
/// A struct rather than four positional parameters: three of them are optional
/// paths and strings, and a call site that swaps two of those compiles.
#[derive(Clone, Copy)]
pub struct Options<'a> {
    /// The `[file]` override.
    pub file: Option<&'a Path>,
    /// `--deep-link <url>` (RFC-0026).
    pub deep_link: Option<&'a str>,
    /// `--trace <path>` (RFC-0030 §V5).
    pub trace: Option<&'a Path>,
    /// `--profile` (RFC-0030 §V1).
    pub profile: bool,
    /// `--desktop <scene>` (RFC-0083 §15).
    pub desktop: Option<&'a str>,
}

#[allow(
    clippy::too_many_lines,
    reason = "wires the dev runner startup before opening the window"
)]
pub fn run(opts: Options<'_>) -> Result<(), String> {
    // First, before the watcher or the host start a thread (RFC-0072 §4).
    byard_core::telemetry::limit_heap_arenas();
    let started = std::time::Instant::now();
    let Options {
        file,
        deep_link,
        trace,
        profile,
        desktop,
    } = opts;
    let mut manifest = Manifest::discover(file).map_err(|e| e.to_string())?;
    manifest.require_app("run").map_err(|e| e.to_string())?;

    // Initial resolve on the main thread: catch errors before opening the
    // window. This covers the whole module graph (RFC-0008), not just the
    // entry file.
    let (program, provider) = resolve_project(&manifest).map_err(|e| e.to_string())?;
    let shape = byard_compiler::surfaces::surface_shape(&program.views);
    // Panels are layer surfaces, which the winit host cannot make: on a
    // Wayland session the program runs on the Wayland shell backend
    // (RFC-0068 §8), and elsewhere a program with one stops and says so.
    let panels = shape.has_panel;
    let multi = shape.is_multi();

    // The startup header is four facts, a rule, a result and a duration
    // (RFC-0030 §"Starting the dev runner"). Two of the facts, the adapter and
    // the frame budget, do not exist until the window and device do, so the
    // *whole* header is deferred to `on_resume` rather than half-printed here
    // and finished later, which would put "watching for changes" above the
    // facts it is meant to introduce.
    let title = format!("Byard dev, {}", manifest.name);
    let header = Header {
        project: manifest.name.clone(),
        entry: manifest.entry.display().to_string(),
        packages: program.packages[1..].join(", "),
        views: program.views.len(),
        errors: program.errors.clone(),
        source_map: program.source_map.clone(),
        inspect: None,
        started,
    };

    // Watch the whole project plus every resolved `path` dependency (D-J);
    // cache checkouts are pinned/immutable → not watched. The whole project,
    // not only the entry's directory: the manifest, a seed image and the
    // images `Image` draws usually live beside the sources (`assets/`), and
    // each changes what the app looks like. The watcher skips build output
    // and caches. A lone `.byd` is not a project: only its directory.
    let watch_paths = byard_project::live::watch_paths(&manifest, &provider);

    // Start process controllers before opening the window so startup failures
    // (bad command, handshake timeout, contract mismatch) report immediately.
    let (process_controllers, controller_watch_entries) = start_process_controllers(
        std::mem::take(&mut manifest.controllers),
        &program,
        &manifest.project_root,
        provider.resolved_roots(),
    )?;

    let asset_root = manifest.project_root.clone();
    let initial_views = SharedViews::from(program.views);
    let initial_errors = program.errors;
    let vector_cache_dir = manifest
        .project_root
        .join(".byard")
        .join("cache")
        .join("vectors");

    // Poll mode: the event loop spins continuously so file-change frames
    // appear without waiting for the next mouse event (RFC-0006 §3.2).
    // Opened before the window so a bad path fails immediately rather than
    // after the event loop has taken over the process.
    let trace = trace.map(trace_to).transpose()?;
    let desktop = Desktop::of(&manifest, file, desktop)?;

    // RFC-0030 §P6: the counters the statusline reads. `reloads` and
    // `reload_pending` are written by the logic thread and read by the render
    // thread, so they cross as atomics, the only way anything may.
    let reloads = Arc::new(AtomicU32::new(0));
    let faults = Arc::new(AtomicU32::new(0));
    let reload_pending = Arc::new(AtomicBool::new(false));
    // `Mod+Shift+D` (or `[dev] hud`): written by the render thread, read by
    // the logic thread, so it crosses as an atomic.
    let hud_visible = Arc::new(AtomicBool::new(manifest.dev.hud));

    let host = with_project_icon(
        WinitHost::new(&title, 1280, 720)
            .with_poll()
            .with_system_bridge(),
        manifest.icon.as_deref(),
    );
    let app = App {
        engine: None,
        project: manifest.name.clone(),
        http: manifest.http.clone(),
        system: manifest.system.clone(),
        header: Some(header),
        dev: manifest.dev.clone(),
        want_profile: profile,
        statusline: None,
        width_bits: None,
        height_bits: None,
        animating: None,
        sources: desktop.sources,
        watch_paths,
        watch_files: desktop.watch_files,
        vector_cache_dir,
        asset_root,
        initial_views,
        initial_errors,
        initial_source_map: program.source_map,
        initial_theme: manifest.theme.clone(),
        deep_link: deep_link.map(str::to_string),
        last_render_telemetry: byard_core::telemetry::SampleBlock::default(),
        last_telemetry_print: std::time::Instant::now(),
        trace,
        reloads,
        faults,
        reload_pending,
        hud_visible,
        hud_telemetry: None,
        last_frame: std::time::Instant::now(),
        mods: byard_core::KeyModifiers::default(),
        clicks: byard_core::ClickCount::default(),
        multi,
        panels,
        title: title.clone(),
        namespace: manifest.name.clone(),
        services: desktop.services,
        stands_in: desktop.stands_in,
        shared: desktop.shared,
        system_bridge: None,
        asked: Asked::default(),
        early: None,
        inspect_entry: Some(manifest.entry_from_root()),
        inspect_source_dir: manifest.source_dir(),
        inspect: None,
        tap: ToolTap::default(),
        file_override: file.map(Path::to_path_buf),
        process_controllers,
        controller_watch_entries,
        controller_watcher: None,
    };
    run_app(app, &title, panels, host)
}

/// The window with the app's icon, the project's or Byard's: `byard dev` is the
/// app's window too.
fn with_project_icon(host: WinitHost, icon: Option<&Path>) -> WinitHost {
    match icon.and_then(|path| std::fs::read(path).ok()) {
        Some(picture) => host.with_icon(picture),
        None => host.with_icon(byard_project::icon::WINDOW),
    }
}

/// Runs the dev runner's `app` on the backend this display server gives a
/// program of this shape: the Wayland shell backend in a Wayland session,
/// where a `Window`'s menus can be `xdg_popup`s of that window, winit otherwise
/// (RFC-0068 §8, RFC-0071 §3).
fn run_app(app: App, title: &str, panels: bool, host: WinitHost) -> Result<(), String> {
    match byard_platform::choose_backend(panels) {
        byard_platform::Backend::Shell {
            windows_only,
            connection,
        } => {
            let mut shell = byard_platform::ShellHost::new(title, "dev.byard.Byard")
                .with_size(1280, 720)
                .with_system_bridge();
            if windows_only {
                shell = shell.windows_only();
            }
            if let Some(conn) = connection {
                shell = shell.with_connection(conn);
            }
            return shell.run(app).map_err(|e| e.to_string());
        }
        byard_platform::Backend::PanelWithoutWayland => {
            // A `Panel` needs a Wayland session (RFC-0068 §3). On Linux the
            // shell backend is always built, so running it says what is
            // missing the way it always has; elsewhere there is no backend.
            #[cfg(target_os = "linux")]
            return byard_platform::ShellHost::new(title, "dev.byard.Byard")
                .with_system_bridge()
                .run(app)
                .map_err(|e| e.to_string());
            #[cfg(not(target_os = "linux"))]
            return Err(byard_platform::panels_not_built());
        }
        byard_platform::Backend::Winit => {}
    }
    host.run(app).map_err(|e| format!("event loop error: {e}"))
}

/// The file `--trace` writes.
fn trace_to(path: &Path) -> Result<byard_core::telemetry::trace::TraceWriter, String> {
    crate::style::fact("Trace", &path.display().to_string());
    byard_core::telemetry::trace::TraceWriter::create(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// What a session has of the desktop: the services the project declares
/// (RFC-0083 §3), or the scene that answers for them, and with it one more file
/// to follow.
struct Desktop {
    services: Vec<Arc<dyn Controller>>,
    stands_in: Option<Box<dyn StandIn>>,
    shared: byard_core::render::Shared,
    sources: Reader,
    watch_files: Vec<PathBuf>,
}

impl Desktop {
    fn of(manifest: &Manifest, file: Option<&Path>, scene: Option<&str>) -> Result<Self, String> {
        let scene = super::desktop::played(scene, &manifest.project_root)?;
        let mut setup = Setup::new(
            &manifest.name,
            &manifest.project_root,
            manifest.desktop.as_deref(),
        );
        let services = byard_desktop::services();
        match scene {
            Some(scene) => Box::new(services.playing(scene)).extend(&mut setup)?,
            None => Box::new(services).extend(&mut setup)?,
        }
        let Parts {
            controllers: services,
            stands_in,
            shared,
        } = setup.into_parts();
        let mut sources = Reader::new(file).since(manifest);
        let mut watch_files = Vec::from(&*manifest.watch_files);
        if let Some(one) = &stands_in {
            sources = sources.beside(one.file.as_deref(), &one.read_again);
            watch_files.extend(one.file.as_deref().map(PathBuf::from));
        }
        Ok(Self {
            services,
            stands_in: stands_in.map(|one| one.who),
            shared,
            sources,
            watch_files,
        })
    }
}

/// Applies a new program to a running interpreter and returns the root's
/// new tree when it had to be lowered again (RFC-0007 §5).
///
/// The rendered root is `Main`, or the first view when there is none
/// (`root_view`). Editing any view it transitively instantiates must re-derive
/// its tree, so the affected set (changed views and their transitive callers)
/// decides; siblings unrelated to the root keep their state.
///
/// `reload` starts the root's environment afresh, which is only right when
/// the root is lowered again straight after: names bound while lowering, an
/// `inject Theme as t` among them, live in that environment. A reload that
/// leaves the root alone (a manifest or seed-image edit, or a view the root
/// does not use) must not reset it, or every `t.token` in the existing tree
/// resolves to nothing and the app draws without its colours.
fn reload_views(
    interp: &mut Interpreter,
    old: &[ViewDecl],
    new: &SharedViews,
) -> Option<Vec<RenderNode>> {
    byard_compiler::interp::reload::apply_program(interp, old, new)
}

/// A window's size in logical pixels, which is what layout works in.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn logical_size(size: WindowSize) -> (f32, f32) {
    (
        size.width as f32 / size.scale_factor as f32,
        size.height as f32 / size.scale_factor as f32,
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() * 1000 + u64::from(d.subsec_millis()))
}

// ── The deferred-reload gate (RFC-0006 §3.5 / C1) ────────────────────────────

/// A structure-incompatible reload held until the in-flight gesture ends, and
/// the flag the statusline reads to say so.
///
/// The two live in one type because the failure they exist to prevent is the
/// two of them *disagreeing*. A developer holding a drag while a save waits
/// behind the gate sees an application that has silently stopped responding to
/// their edits, indistinguishable from a broken watcher, and the most alarming
/// thing a dev runner can do without saying anything. An indicator that can be
/// left on after the reload landed, or off while one waits, is worse than none.
///
/// Here the slot and the flag cannot drift: nothing sets one without the other,
/// because nothing can reach either directly.
struct PendingReload {
    slot: Option<(Vec<ViewDecl>, ReloadKind)>,
    /// Mirrored to the render thread as an `AtomicBool`, the only way state
    /// may cross between the threads.
    published: Arc<AtomicBool>,
}

impl PendingReload {
    fn new(published: Arc<AtomicBool>) -> Self {
        Self {
            slot: None,
            published,
        }
    }

    /// Holds `views` behind the gate. Returns `true` on the rising edge, so the
    /// caller can wake an idle render loop for the frame that shows the
    /// indicator, the wait has no input behind it and would otherwise not be
    /// drawn until something unrelated happened.
    fn defer(&mut self, views: Vec<ViewDecl>, kind: ReloadKind) -> bool {
        let was = self.published.swap(true, Ordering::Relaxed);
        // A newer save supersedes an older deferred one: applying the stale
        // views afterwards would undo an edit the developer already made.
        self.slot = Some((views, kind));
        !was
    }

    /// Whether a reload is held.
    fn is_waiting(&self) -> bool {
        self.slot.is_some()
    }

    /// Releases the held reload once the gesture is over, clearing the flag in
    /// the same step.
    fn take_if_released(&mut self, pointer_pressed: bool) -> Option<(Vec<ViewDecl>, ReloadKind)> {
        if pointer_pressed {
            return None;
        }
        let taken = self.slot.take();
        if taken.is_some() {
            self.published.store(false, Ordering::Relaxed);
        }
        taken
    }
}

// ── The reload flash (RFC-0030 §V6) ──────────────────────────────────────────

/// A 2 px inset border that pulses once when a hot reload lands.
///
/// Green for a reactive-compatible reload, amber for a deferred
/// structure-incompatible one that has just come out from behind the gate.
///
/// # Never suppressed on a no-visible-diff reload (§Q9)
///
/// That is its *only* justifying case. A save that changed a colour announces
/// itself; a save that changed a handler, a comment, or a value that happens to
/// render identically does not, and that is precisely the situation in which a
/// developer cannot tell whether hot reload is working at all. Suppressing the
/// flash there would remove the feature from the one case it exists for and
/// leave it firing only when it is redundant.
#[derive(Default)]
struct ReloadFlash {
    /// When the flash started, on the interpreter's animation clock, or `None`.
    started_ms: Option<u32>,
    /// Amber rather than green: a deferred, structure-incompatible reload.
    deferred: bool,
}

impl ReloadFlash {
    /// How long the pulse lasts.
    const DURATION_MS: u32 = 120;
    /// Peak alpha.
    const PEAK: f32 = 0.9;
    /// Border thickness in logical pixels.
    const WIDTH: f32 = 2.0;

    fn trigger(&mut self, now_ms: u32, deferred: bool) {
        self.started_ms = Some(now_ms);
        self.deferred = deferred;
    }

    /// Whether the flash still has frames to draw.
    fn is_active(&self, now_ms: u32) -> bool {
        self.started_ms
            .is_some_and(|start| now_ms.saturating_sub(start) < Self::DURATION_MS)
    }

    /// Alpha at `now_ms`: 0 → peak → 0, triangular over the duration.
    ///
    /// A triangle rather than an ease: the whole event is 120 ms, which is
    /// about seven frames, and the difference between a curve and a ramp is not
    /// perceivable across seven frames. Spending a `Motion` on it would add
    /// state to something whose entire lifetime is shorter than a keypress.
    fn alpha(&self, now_ms: u32) -> f32 {
        let Some(start) = self.started_ms else {
            return 0.0;
        };
        let elapsed = now_ms.saturating_sub(start);
        if elapsed >= Self::DURATION_MS {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let t = elapsed as f32 / Self::DURATION_MS as f32;
        let ramp = if t < 0.5 { t * 2.0 } else { (1.0 - t) * 2.0 };
        ramp * Self::PEAK
    }

    /// Draws the inset border, if the flash is running.
    ///
    /// One `DecoratedBox`, a transparent fill with a border, on top of
    /// everything else. No new pipeline, and no state beyond the trigger.
    fn render(&mut self, frame: &mut RenderFrame, w: f32, h: f32, now_ms: u32) {
        let alpha = self.alpha(now_ms);
        if alpha <= 0.0 {
            // Released rather than left set, so `is_active` stays a cheap
            // answer to "does this still need frames?".
            self.started_ms = None;
            return;
        }
        let colour = if self.deferred {
            [0.91, 0.73, 0.19, alpha] // warn amber
        } else {
            [0.49, 0.83, 0.66, alpha] // ok green
        };
        // Its own layer, above the app *and* the HUD: the flash is a statement
        // about the session, not about anything in the scene.
        frame.begin_layer();
        frame.push_decorated(byard_core::frame::DecoratedBox {
            base: BoxInstance {
                rect: [
                    Self::WIDTH * 0.5,
                    Self::WIDTH * 0.5,
                    (w - Self::WIDTH).max(0.0),
                    (h - Self::WIDTH).max(0.0),
                ],
                color: [0.0; 4],
                radii: [0.0; 4],
                transform: byard_core::frame::Transform::IDENTITY,
                smooth: 0.0,
            },
            border_width: Self::WIDTH,
            border_color: colour,
            opacity: 1.0,
            dirty: true,
            ..Default::default()
        });
    }
}

// ── Logic runtime ─────────────────────────────────────────────────────────────

struct ByldRuntime {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    current_views: SharedViews,
    reload_channel: Arc<LatestWins<ParsedFile>>,
    /// Changed `.svg` paths from the file watcher: each is invalidated in the
    /// vector JIT so the field regenerates live (RFC-0009 §3).
    asset_changes: crossbeam_channel::Receiver<std::path::PathBuf>,
    /// Where changed image files go: the render thread decodes them again.
    image_reloader: byard_core::engine::ImageReloader,
    /// A structure-incompatible reload held during an in-flight gesture (E5),
    /// together with the indicator that says so (RFC-0006 C1).
    pending_reload: PendingReload,
    /// Parse errors from the last file save (drives error overlay, RFC-0006 §3.4).
    error_state: Option<Vec<CompileError>>,
    width_bits: Arc<AtomicU32>,
    height_bits: Arc<AtomicU32>,
    /// The size the last frame was drawn at, as [`Self::size_bits`] has it.
    drawn: (u32, u32),
    /// Epoch for the animation clock (RFC-0010): `with` animations sample
    /// against ms elapsed since the logic runtime started.
    start: std::time::Instant,
    /// Performance diagnostics already reported to the terminal (RFC-0023,
    /// e.g. overlapping blurs), so each distinct warning prints once instead
    /// of every frame.
    reported_perf: std::collections::HashSet<String>,
    /// How many hot reloads have been applied this session, the statusline's
    /// `↻N` field, and the cheapest possible confirmation that the watcher is
    /// alive at all (RFC-0030 §P6). Published to the render thread through
    /// `reloads_pub`.
    reload_count: u32,
    /// The render thread's mirror of `reload_count`.
    reloads_pub: Arc<AtomicU32>,
    /// How many places the running program has faulted at, for the statusline
    /// and the HUD.
    faults_pub: Arc<AtomicU32>,
    /// The files the running program's spans point into, to show where a
    /// fault happened.
    source_map: byard_compiler::resolve::SourceMap,
    /// The files of a program that parsed and is not applied yet.
    next_source_map: Option<byard_compiler::resolve::SourceMap>,
    /// The project's source directory from its root, for the files an
    /// inspect tool is told about (RFC-0077 §2).
    inspect_source_dir: String,
    /// The RFC-0010 active-animation set, published for the render thread
    /// (`AtomicBool` because that is the only way it may cross).
    ///
    /// The logic thread writes it after every render; the event loop reads it to
    /// decide whether to keep spinning. Without this the accessor existed and
    /// nothing consulted it, so `byard dev` polled forever and a settled scene
    /// still cost a full core.
    animating: Arc<AtomicBool>,
    /// Wakes an idle (`Wait`-mode) render loop.
    ///
    /// The relay only wakes on an *input-bearing* tick, which is not enough once
    /// the loop is allowed to sleep: a hot reload and an animation that starts
    /// without input both change the frame with no input behind them. Fired on
    /// the rising edge only, so a steadily animating scene (already spinning)
    /// posts nothing.
    waker: byard_core::relay::FrameWaker,
    /// The reload flash (RFC-0030 §V6).
    flash: ReloadFlash,
    /// The in-window HUD (RFC-0030 §V3), or `None` if the embedded source
    /// failed to parse, which is a defect in this repository, reported once
    /// rather than taking a developer's session down with it.
    hud: Option<crate::hud::DevHud>,
    /// The render thread's `Mod+Shift+D` toggle.
    hud_visible: Arc<AtomicBool>,
    /// Fresh HUD readings from the render thread, latest wins.
    hud_telemetry: crossbeam_channel::Receiver<byard_core::telemetry::dev::DevTelemetry>,
    /// Whether the error overlay was up on the previous tick, so the two
    /// frames that change the composition wholesale can ask for a full redraw
    /// and no others do.
    overlay_was_up: bool,
    /// A `--deep-link <url>` waiting to be delivered (RFC-0026), applied after
    /// the first render. It waits because a navigation container only exists
    /// once the frame that mounts it has been reconciled, a stack nested in a
    /// tab is not there to receive anything before that.
    pending_deep_link: Option<String>,
    /// Whether the program writes `Window`, as it did at startup: a reload
    /// that changes it is not applied (it needs a restart).
    multi: bool,
    /// Whether the program has a `Panel`, which decided the backend it runs on.
    panels: bool,
    /// The window that has the keyboard, as the logic thread was told. The
    /// dev runner's own surfaces (the error overlay, the HUD, the reload
    /// flash) are drawn over it, since a window of several is where the
    /// developer is looking; with none focused, over the first window.
    focused: Option<byard_core::SurfaceId>,
    /// The window the dev surfaces were drawn over last tick.
    overlay_target: Option<byard_core::SurfaceId>,
    /// External process controllers declared in `byard.toml` `[controllers]`,
    /// checked against updated contracts on `.byd` hot reload without restarting.
    process_controllers: Vec<Arc<ProcessController>>,
    /// Project root directory for reading `controllers/<Name>.json` on reload.
    project_root: PathBuf,
    /// Optional `[file]` override passed to `byard dev`, for re-discovering
    /// the project on reload contract checks.
    file_override: Option<PathBuf>,
}

impl ByldRuntime {
    /// Publishes the active-animation set for the render thread, waking an idle
    /// loop on the **rising** edge (nothing moving → something moving). A loop
    /// that is already spinning needs no event, and a settled one must not be
    /// woken at all, that is the whole point of letting it sleep.
    fn publish_animating(&self, active: bool) {
        let was = self.animating.swap(active, Ordering::Relaxed);
        if active && !was {
            self.wake_render_loop();
        }
    }

    /// Asks the render loop to present the next frame, for the changes that have
    /// no input event behind them (a hot reload, a fresh error overlay, an
    /// animation that just started).
    fn wake_render_loop(&self) {
        (self.waker)();
    }

    fn apply_reload(&mut self, new_views: SharedViews, kind: ReloadKind, deferred: bool) {
        let started = std::time::Instant::now();
        // The flash is triggered here rather than at the call sites so it
        // cannot be forgotten by one of them, and so it fires on *every*
        // applied reload, including the ones that changed nothing visible,
        // which is the only case it exists for (§Q9).
        let now = u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.flash
            .trigger(now, kind == ReloadKind::StructureIncompatible);
        // The rendered root is `Main`, or the first view when there is none
        // (`root_view`). Editing any view it transitively instantiates must
        // re-derive its tree, so compute the affected set (changed views ∪
        // transitive callers, RFC-0007 §5) and re-lower only when the root is
        // in it, siblings unrelated to the root keep their state.
        // RFC-0077 §2: the new program's files, before it is lowered.
        if let Some(map) = &self.next_source_map {
            self.interp
                .set_inspect_sources(map, &self.inspect_source_dir);
        }
        if let Some(tree) = reload_views(&mut self.interp, &self.current_views, &new_views) {
            self.tree = tree;
        }
        // RFC-0077 §6: a tool that watches telemetry is told what changed.
        self.interp.inspect_note_reload(
            &self.current_views,
            &new_views,
            byard_compiler::interp::eval::AppliedReload { started, deferred },
        );
        self.error_state = None;
        // The new program's faults are its own.
        if let Some(map) = self.next_source_map.take() {
            self.source_map = map;
        }
        self.faults_pub.store(0, Ordering::Relaxed);
        self.reload_count = self.reload_count.saturating_add(1);
        self.reloads_pub.store(self.reload_count, Ordering::Relaxed);
        crate::style::reload(&format!("reloaded {} view(s)", new_views.len()));
        self.current_views = new_views;
    }
}

impl ByldRuntime {
    /// Milliseconds since the logic runtime started, the clock the animations
    /// go by (RFC-0010).
    fn elapsed_ms(&self) -> u32 {
        u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX)
    }

    /// Brings the interpreter's clock to now. Before anything that may start
    /// a motion or a press: after a rest it is behind by as long as the rest.
    fn set_clock(&mut self) {
        let elapsed = self.elapsed_ms();
        self.interp.set_now_ms(elapsed);
    }

    /// The window's size now, as the bits of its logical width and height.
    fn size_bits(&self) -> (u32, u32) {
        (
            self.width_bits.load(Ordering::Relaxed),
            self.height_bits.load(Ordering::Relaxed),
        )
    }
}

impl LogicRuntime for ByldRuntime {
    fn apply_io_results(&mut self, results: Vec<byard_core::relay::IoResult>) -> bool {
        // Tick step 0 (RFC-0028 §6): every controller reply and timer tick the
        // pool completed, applied before input and before the pull.
        self.set_clock();
        self.interp.apply_io_results(results)
    }

    fn on_texture_lost(&mut self, lost: &[byard_core::render::TextureLost]) {
        // The encoder evicted a view's persistent texture: the same hand-off
        // the app runtime does, so `byard dev` behaves like the app
        // (RFC-0069 §10a).
        self.interp.on_texture_lost(lost);
    }

    fn wants_another_frame(&self) -> bool {
        self.interp.needs_another_frame()
    }

    fn at_rest(&self) -> Option<std::time::Duration> {
        let resized = !self.multi && self.size_bits() != self.drawn;
        let news = resized || !self.reload_channel.is_empty() || !self.asset_changes.is_empty();
        // The HUD shows readings that change with every frame.
        let live = self.hud_visible.load(Ordering::Relaxed)
            || self.flash.is_active(self.elapsed_ms())
            || self.pending_reload.is_waiting()
            || self.pending_deep_link.is_some();
        (!news && !live && self.interp.is_at_rest()).then_some(std::time::Duration::MAX)
    }

    fn is_surface_hidden(&self) -> bool {
        self.interp.is_main_hidden()
    }

    fn multi_surface(&self) -> bool {
        self.multi
    }

    fn take_menu_changes(&mut self) -> Vec<byard_core::MenuChange> {
        self.interp.take_menu_changes()
    }

    fn take_drag_out(&mut self) -> Option<byard_core::DragOutRequest> {
        self.interp.take_drag_out()
    }

    fn evaluate_surfaces(
        &mut self,
        relay: &byard_core::relay::Relay,
        input_events: &[byard_core::platform::InputEvent],
    ) -> byard_core::relay::SurfaceTick {
        self.evaluate_windows(relay, input_events)
    }

    fn handles_wake(&self) -> bool {
        true
    }

    fn on_wake(&mut self, frame: bool, view: bool) {
        self.interp.on_wake(frame, view);
    }

    fn was_woken(&self) -> bool {
        self.interp.was_woken()
    }

    fn evaluate_tick(
        &mut self,
        frame: &mut RenderFrame,
        input_events: &[byard_core::platform::InputEvent],
        _dirty: &[TargetId],
    ) {
        self.reload_steps();
        self.set_clock();

        // ── Step 1: dispatch input events ─────────────────────────────────────
        self.interp.dispatch_events(input_events);

        // ── Step 2: reactive tick ─────────────────────────────────────────────
        self.interp.tick();

        // ── Step 3: render ────────────────────────────────────────────────────
        let elapsed = self.elapsed_ms();
        self.drawn = self.size_bits();
        let (w, h) = (f32::from_bits(self.drawn.0), f32::from_bits(self.drawn.1));

        // Mounting and dismissing the overlay both change the entire
        // composition at once, and the encoder's scissor union is derived from
        // what changed *between two frames*. On the mount frame the last-good
        // view underneath is being drawn again after a gap, so a union computed
        // from a clean previous frame would leave both it and the overlay
        // partially painted. Ask for a full redraw on exactly those two frames
        //, not on every frame the overlay is up, which would hand back the
        // incremental path for as long as a file stays broken.
        let overlay_now = self.error_state.is_some();
        if overlay_now != self.overlay_was_up {
            frame.request_full_redraw();
            self.overlay_was_up = overlay_now;
        }

        if let Some(errors) = &self.error_state {
            // RFC-0006 §3.4 promised the last successfully-rendered view stays
            // as a blurred background, and the original implementation
            // deliberately painted an opaque field instead. The comment
            // explaining why was honest and correct at the time: the flat
            // four-pass encoder drew all text in one global pass after every
            // box, so the app's text bled *over* the scrim.
            //
            // RFC-0017's z-layers and RFC-0023's backdrop blur removed that
            // constraint. The app renders normally, `begin_layer` closes it,
            // and the overlay composites after it, text included, so the
            // promise can finally be kept as written.
            self.interp.render(&self.tree, frame, w, h);
            frame.begin_layer();
            render_error_overlay(frame, errors, w, h);
            // An error overlay is static: nothing to animate, so the loop may
            // sleep until the next save, unless a flash is still running.
            self.publish_animating(self.flash.is_active(elapsed));
        } else {
            self.interp.render(&self.tree, frame, w, h);
            // RFC-0010/RFC-0025: publish whether anything is still in motion, so
            // the event loop can stop requesting frames once it all settles.
            self.publish_animating(
                self.interp.has_active_animations() || self.flash.is_active(elapsed),
            );
            self.report_faults();
            // RFC-0023 runtime perf diagnostics (e.g. ≥ 3 stacked frosted-glass
            // panes): surface each distinct warning once on the terminal.
            for warning in self.interp.perf_warnings() {
                let text = perf_warning_text(warning);
                if self.reported_perf.insert(text.clone()) {
                    crate::style::warn(&text);
                }
            }
            // RFC-0026 deep linking: the host's whole job is to hand the URL
            // over, from here it is an ordinary navigation, with the same
            // push, transition and `route_change` as a tap. `on open(item)`
            // hears the same item (RFC-0073 §6).
            if let Some(url) = self.pending_deep_link.take() {
                if self.interp.apply_open(Some(&url), None) {
                    self.interp.tick();
                    self.wake_render_loop();
                } else {
                    crate::style::warn(&format!(
                        "no route matches the deep link `{url}`, ignoring it"
                    ));
                }
            }
        }

        // ── Step 4: the dev-only surfaces (RFC-0030 §V3–§V4, §V6) ────────────
        self.render_dev_surfaces(frame, w, h, elapsed);
    }
}

impl ByldRuntime {
    /// One tick of a program with windows (RFC-0068): the steps of
    /// `evaluate_tick`, each window drawn only if something in it changed, and
    /// the dev surfaces over the window that has the keyboard.
    fn evaluate_windows(
        &mut self,
        relay: &byard_core::relay::Relay,
        input_events: &[byard_core::platform::InputEvent],
    ) -> byard_core::relay::SurfaceTick {
        use byard_core::platform::{EventKind, InputPayload};
        self.reload_steps();
        for ev in input_events {
            if ev.kind == EventKind::WindowFocus {
                if matches!(ev.payload, Some(InputPayload::Bool(true))) {
                    self.focused = Some(ev.surface);
                } else if self.focused == Some(ev.surface) {
                    self.focused = None;
                }
            }
        }
        self.set_clock();
        self.interp.dispatch_events(input_events);
        self.interp.tick();
        let elapsed = self.elapsed_ms();

        // Where the dev surfaces go this tick, and which windows have to be
        // drawn whole because they gained or lost them.
        let ids = self.interp.surface_ids();
        let target = self
            .focused
            .filter(|f| ids.contains(f))
            .or_else(|| ids.first().copied());
        let error_now = self.error_state.is_some();
        let live = self.hud_visible.load(Ordering::Relaxed) || self.flash.is_active(elapsed);
        let wanted = (error_now || live).then_some(target).flatten();
        let mut whole = Vec::new();
        if wanted != self.overlay_target || error_now != self.overlay_was_up {
            whole.extend(self.overlay_target);
            whole.extend(wanted);
            self.overlay_target = wanted;
            self.overlay_was_up = error_now;
        }
        for id in whole.iter().copied().chain(wanted.filter(|_| live)) {
            self.interp.request_surface_paint(id);
        }

        let mut out = Vec::new();
        self.interp
            .render_surfaces(&self.tree, &mut || relay.acquire_recycled(), &mut out);
        for (id, frame) in &mut out {
            if whole.contains(id) {
                frame.request_full_redraw();
            }
            if wanted == Some(*id) {
                let (w, h) = self.interp.surface_size(*id).unwrap_or((0.0, 0.0));
                if let Some(errors) = &self.error_state {
                    frame.begin_layer();
                    render_error_overlay(frame, errors, w, h);
                }
                self.render_dev_surfaces(frame, w, h, elapsed);
            }
        }
        self.publish_animating(
            self.interp.has_active_animations() || self.flash.is_active(elapsed),
        );
        if !error_now {
            self.report_faults();
            for warning in self.interp.perf_warnings() {
                let text = perf_warning_text(warning);
                if self.reported_perf.insert(text.clone()) {
                    crate::style::warn(&text);
                }
            }
            if let Some(url) = self.pending_deep_link.take() {
                if self.interp.apply_open(Some(&url), None) {
                    self.interp.tick();
                    self.wake_render_loop();
                } else {
                    crate::style::warn(&format!(
                        "no route matches the deep link `{url}`, ignoring it"
                    ));
                }
            }
        }
        let tick = self.interp.publish_surfaces(out, relay);
        if tick.painted > 0 {
            // A frame with no input behind it (a reload, an overlay) is news
            // for the render thread; a wake sent before it was published
            // could have been spent on nothing.
            self.wake_render_loop();
        }
        tick
    }
}

impl ByldRuntime {
    /// Steps 0 to 0c of a tick: what arrives from outside the program before
    /// its input is dispatched, a re-read program, a deferred reload, a
    /// changed asset.
    fn reload_steps(&mut self) {
        // ── Step 0: drain latest-wins reload channel (RFC-0006 §3.2 C3) ───────
        if let Some(parsed) = self.reload_channel.take() {
            // What was read again may be the scene, and not the program.
            self.interp.hear_stand_in();
            if parsed.errors.is_empty()
                && byard_compiler::surfaces::surface_shape(&parsed.views).has_panel != self.panels
            {
                // The backend that runs a program with panels is chosen when
                // it starts.
                crate::style::warn(
                    "the edit adds or removes the program's `Panel`s, which needs a restart; \
                     the running program is kept",
                );
            } else if parsed.errors.is_empty()
                && byard_compiler::surfaces::surface_shape(&parsed.views).is_multi() != self.multi
            {
                // The windows the program opens are decided when it starts.
                crate::style::warn(
                    "the edit adds or removes the program's `Window`s, which needs a restart; \
                     the running program is kept",
                );
            } else if parsed.errors.is_empty() {
                let contract_err = if self.process_controllers.is_empty() {
                    Ok(())
                } else {
                    check_process_controller_reload(
                        &self.process_controllers,
                        self.file_override.as_deref(),
                        &self.project_root,
                    )
                };
                if let Err(err_msg) = contract_err {
                    crate::style::err(&err_msg);
                    self.error_state = Some(vec![CompileError::Project {
                        span: byard_compiler::Span::new(0, 0),
                        message: err_msg,
                    }]);
                    self.wake_render_loop();
                } else {
                    self.next_source_map = Some(parsed.source_map);
                    // A `[theme]` edit or a new seed image (RFC-0022): replaced
                    // before the views are lowered again, so they resolve their
                    // tokens against it. Only when it changed, since replacing
                    // it re-registers fonts and rebuilds the layout. The scheme
                    // the app is showing is kept: its signal outlives the swap.
                    if let Some(mut theme) =
                        parsed.theme.filter(|t| !t.same_tokens(&self.interp.theme))
                    {
                        theme.active_dark = self.interp.theme.active_dark;
                        self.interp.set_theme(theme);
                        self.wake_render_loop();
                    }
                    let pointer_pressed = self.interp.router.is_pointer_pressed();
                    // Classify the worst-case kind across all changed views.
                    let diffs = diff_program(&self.current_views, &parsed.views);
                    let worst = diffs
                        .iter()
                        .fold(ReloadKind::ReactiveCompatible, |acc, (_, r)| match r {
                            ViewReload::Patch(ReloadKind::StructureIncompatible)
                            | ViewReload::Added
                            | ViewReload::Removed => ReloadKind::StructureIncompatible,
                            ViewReload::Patch(ReloadKind::ReactiveCompatible) => acc,
                        });
                    match gate(worst, pointer_pressed) {
                        Gated::Apply => {
                            self.apply_reload(parsed.views.into(), worst, false);
                            // A reload changes the frame with no input behind it, so
                            // an idle loop has to be told to present it.
                            self.wake_render_loop();
                        }
                        Gated::Defer => {
                            if self.pending_reload.defer(parsed.views, worst) {
                                // The indicator appearing is itself a frame change
                                // with no input behind it.
                                self.wake_render_loop();
                            }
                        }
                    }
                }
            } else {
                self.error_state = Some(parsed.errors);
                self.wake_render_loop();
            }
        }

        // ── Step 0b: apply deferred reload once pointer released ───────────────
        let pressed = self.interp.router.is_pointer_pressed();
        if let Some((new_views, kind)) = self.pending_reload.take_if_released(pressed) {
            self.apply_reload(new_views.into(), kind, true);
            self.wake_render_loop();
        }

        // ── Step 0c: invalidate hot-reloaded vector assets (RFC-0009 §3) ──────
        // Drain every `.svg` change the watcher reported since the last tick and
        // invalidate its MSDF field; the regenerated field reuses the same atlas
        // cell, so the icon updates in place without remounting its `View`.
        while let Ok(path) = self.asset_changes.try_recv() {
            // A raster image is decoded again on the render thread, which
            // owns the texture cache; a vector's field is regenerated here.
            if byard_compiler::interp::reload::is_raster(&path) {
                self.image_reloader.reload(path);
            } else {
                self.interp.invalidate_vector_asset(&path);
            }
        }
    }
}

impl ByldRuntime {
    /// Tells, once each, the places the program has just done something with
    /// no right answer, with the line that did it.
    fn report_faults(&mut self) {
        let faults = self.interp.take_faults();
        if faults.is_empty() {
            return;
        }
        let count = u32::try_from(faults.len()).unwrap_or(u32::MAX);
        self.faults_pub.fetch_add(count, Ordering::Relaxed);
        crate::commands::check::print_diagnostics(&faults, &self.source_map, false);
    }

    /// Draws the in-window HUD and the reload flash, above everything the app
    /// emitted.
    ///
    /// Both are dev-only overlays; neither may change what the app's own
    /// measurement says about it (see the HUD module docs: a dev tool must
    /// not slow down what it measures).
    fn render_dev_surfaces(&mut self, frame: &mut RenderFrame, w: f32, h: f32, elapsed: u32) {
        // Where the app's primitives end and the dev runner's begin, recorded
        // unconditionally, including on frames that emit no dev surface at
        // all, where it resolves to "the dev range is empty" rather than to
        // "unknown". The render thread reads it to charge the shaping of these
        // lines to the profiler rather than to the app (RFC-0030 §V4).
        let dev_base = frame.cursor();

        if self.hud_visible.load(Ordering::Relaxed) {
            // Captured *before* the HUD renders: the HUD runs its own
            // `LayoutAtlas` on this thread, so its layout activity lands in the
            // same thread-local counters the statusline reads. Without
            // restoring this, the HUD would report the app as rebuilding every
            // frame, the observer effect in its most embarrassing form.
            let app_paths = frame.atlas_paths();
            while let Ok(t) = self.hud_telemetry.try_recv() {
                if let Some(hud) = self.hud.as_mut() {
                    hud.accept(t);
                }
            }
            if let Some(hud) = self.hud.as_mut() {
                hud.render(frame, w, h);
            }
            frame.set_atlas_paths(app_paths);
        }

        // The flash is a dev surface too, it draws over the app and the app
        // never asked for it, so it sits inside the same partition. It emits
        // one `DecoratedBox` and no text, so in practice it contributes
        // nothing; recording it anyway keeps the rule "everything after this
        // cursor belongs to the dev runner" true without exceptions.
        self.flash.render(frame, w, h, elapsed);

        frame.set_dev_base(dev_base);
    }
}

/// Max errors listed in the overlay.
///
/// Three was a Phase-2 heuristic forced by the overlay having to fit in a
/// hand-placed column on an opaque field. It is now a real layer over a real
/// view, so the panel sizes itself to what it holds and the limit exists only
/// to stop a cascade of two hundred errors from running off the bottom of the
/// window, which is a different, much larger number.
const OVERLAY_MAX_ERRORS: usize = 12;
/// Max chars per headline before adding "…" (avoids horizontal overflow).
const OVERLAY_MAX_HEADLINE_CHARS: usize = 78;
/// Backdrop blur σ, in logical pixels (RFC-0023).
///
/// Enough that no word of the app underneath is readable, a legible
/// background competes with the error text for the same attention, and little
/// enough that the layout, the colours and *where you were* all survive, which
/// is the entire reason the last good view is shown at all.
const OVERLAY_BLUR: f32 = 18.0;

/// Renders the error overlay as an RFC-0017 layer over a blurred backdrop of
/// the last good view (RFC-0006 §3.4).
///
/// Truncates to [`OVERLAY_MAX_ERRORS`] errors and [`OVERLAY_MAX_HEADLINE_CHARS`]
/// chars per headline to keep the overlay bounded without needing Taffy layout
///, this path is deliberately independent of the interpreter, since the
/// interpreter is what just failed.
#[allow(clippy::too_many_lines)]
fn render_error_overlay(frame: &mut RenderFrame, errors: &[CompileError], w: f32, h: f32) {
    // The frosted pane: the whole viewport, blurred, with a dark tint over it.
    // Not an opaque fill, and not a plain translucent scrim either, a scrim
    // leaves the app's own contrast fighting the error text, while a blur
    // removes the detail and keeps the shape.
    frame.push_backdrop(byard_core::frame::BackdropInstance {
        rect: [0.0, 0.0, w, h],
        radii: [0.0; 4],
        blur: OVERLAY_BLUR,
        refract: 0.0,
        tint: [0.05, 0.05, 0.07, 0.82],
        saturation: 0.35,
        quality: byard_core::frame::BLUR_QUALITY_HIGH,
        opacity: 1.0,
        transform: byard_core::frame::Transform::IDENTITY,
        depth: 0.0,
        smooth: 0.0,
    });

    let padding = 32.0;
    let line_height = 22.0;
    let shown = errors.len().min(OVERLAY_MAX_ERRORS);
    let truncated = errors.len() > OVERLAY_MAX_ERRORS;

    // The panel is sized to its contents rather than filling the viewport, so
    // the blurred view is visible around it and the overlay reads as something
    // *in front of* the app rather than instead of it.
    let rows = 1.5
        + f32::from(u16::try_from(shown).unwrap_or(u16::MAX)) * 1.2
        + if truncated { 1.3 } else { 0.0 }
        + 1.6;
    let panel_h = (padding * 2.0 + line_height * rows).min(h - 32.0);
    let panel_w = (w - 64.0).clamp(240.0, 880.0);
    let panel_x = ((w - panel_w) / 2.0).max(0.0);
    let panel_y = ((h - panel_h) / 2.0).max(0.0);
    frame.push_instance(BoxInstance {
        rect: [panel_x, panel_y, panel_w, panel_h],
        color: [0.11, 0.11, 0.14, 0.96],
        radii: [14.0; 4],
        transform: byard_core::frame::Transform::IDENTITY,
        smooth: 0.0,
    });

    let x = panel_x + padding;
    let mut y = panel_y + padding + line_height;

    let title = if errors.len() == 1 {
        "Parse error".to_string()
    } else {
        format!("Parse errors ({})", errors.len())
    };
    frame.push_text(TextLine {
        align: byard_core::frame::TextAlign::Start,
        max_lines: 0,
        ellipsis: false,
        x,
        y,
        text: title,
        font_size: 18.0,
        weight: 400,
        family: None,
        variations: None,
        spacing: byard_core::text::TypeSpacing::default(),
        color: [1.0, 0.42, 0.42, 1.0],
        dirty: true,
    });
    y += line_height * 1.5;

    for err in &errors[..shown] {
        let headline = truncate_str(&err.headline(), OVERLAY_MAX_HEADLINE_CHARS);
        frame.push_text(TextLine {
            align: byard_core::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            x,
            y,
            text: headline,
            font_size: 15.0,
            weight: 400,
            family: None,
            variations: None,
            spacing: byard_core::text::TypeSpacing::default(),
            color: [1.0, 1.0, 1.0, 1.0],
            dirty: true,
        });
        y += line_height * 1.2;
    }

    if truncated {
        y += line_height * 0.3;
        frame.push_text(TextLine {
            align: byard_core::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            x,
            y,
            text: format!("… and {} more error(s)", errors.len() - OVERLAY_MAX_ERRORS),
            font_size: 13.0,
            weight: 400,
            family: None,
            variations: None,
            spacing: byard_core::text::TypeSpacing::default(),
            color: [0.6, 0.6, 0.6, 1.0],
            dirty: true,
        });
        y += line_height;
    }

    frame.push_text(TextLine {
        align: byard_core::frame::TextAlign::Start,
        max_lines: 0,
        ellipsis: false,
        x,
        y: y + line_height * 0.6,
        text: "Fix the file and save to dismiss, the last good view is behind this.".to_string(),
        font_size: 13.0,
        weight: 400,
        family: None,
        variations: None,
        spacing: byard_core::text::TypeSpacing::default(),
        color: [0.55, 0.55, 0.58, 1.0],
        dirty: true,
    });
}

/// Truncates `s` to at most `max_chars` Unicode scalar values, appending "…"
/// if truncated. Operates on chars to avoid splitting multi-byte sequences.
fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let mut out = String::with_capacity(s.len().min(max_chars + 3));
    let mut count = 0;
    loop {
        match chars.next() {
            Some(c) if count < max_chars => {
                out.push(c);
                count += 1;
            }
            Some(_) => {
                out.push('…');
                break;
            }
            None => break,
        }
    }
    out
}

// ── Platform host (winit integration) ────────────────────────────────────────

/// What the person asked the system for, as the window last heard it.
#[derive(Clone, Copy, Default)]
struct Asked {
    /// A dark appearance, or a light one. `None` until the system says.
    dark: Option<bool>,
    /// Less motion.
    reduced_motion: bool,
}

impl Asked {
    /// Starts a program with it.
    fn tell(self, interp: &mut Interpreter) {
        if let Some(dark) = self.dark {
            interp.set_system_dark(dark);
        }
        interp.set_reduced_motion(self.reduced_motion);
    }
}

struct App {
    engine: Option<Engine>,
    /// The manifest's project name. Decides where the `Store` capability
    /// writes (RFC-0029 O5): keyed on the project rather than on the path, so
    /// a store does not move when the directory does.
    project: String,
    /// The manifest's `[http]` table (RFC-0029).
    http: byard_project::manifest::HttpConfig,
    /// The manifest's `[system]` table (RFC-0073 §5).
    system: byard_project::manifest::SystemConfig,
    width_bits: Option<Arc<AtomicU32>>,
    height_bits: Option<Arc<AtomicU32>>,
    /// Mirror of the logic thread's active-animation set (RFC-0010), read by the
    /// event loop to decide whether to keep spinning.
    animating: Option<Arc<AtomicBool>>,
    /// The project, as the watcher reads it again after a change.
    sources: Reader,
    /// Directories the watcher covers: project sources + `path` deps (D-J).
    watch_paths: Vec<PathBuf>,
    /// The manifest's files besides the sources (itself, a seed image), which
    /// the watcher matches by path.
    watch_files: Vec<PathBuf>,
    /// Persistent MSDF field cache (`.byard/cache/vectors/`, RFC-0009 §5),
    /// installed on the interpreter so cold starts skip regeneration.
    vector_cache_dir: PathBuf,
    /// The project's directory, where pictures and icons are looked for.
    asset_root: PathBuf,
    initial_views: SharedViews,
    initial_errors: Vec<CompileError>,
    /// The resolved design-token theme (RFC-0022), installed on the interpreter
    /// so `inject Theme as t` resolves and `t.token` references paint.
    initial_theme: byard_compiler::interp::theme::Theme,
    /// A `--deep-link <url>` handed in at startup (RFC-0026): delivered to the
    /// interpreter once the tree is lowered, exactly as an OS intent would be.
    deep_link: Option<String>,
    /// This (render/main) thread's telemetry ring, its own `encode.frame`
    /// scope (RFC-0030 §I1) plus the asynchronously-resolved `gpu.*` pass
    /// samples, drained on **every** redraw, not just when about to print,
    /// so it only ever holds samples produced since the *previous redraw*.
    /// `byard dev`'s Poll-mode loop redraws far more often than once a
    /// second; draining only at print time would let a whole second's worth
    /// of samples pile up into one inflated, unreadable dump (RFC-0013's
    /// overlay is meant to be a per-frame snapshot, not an accumulator).
    last_render_telemetry: byard_core::telemetry::SampleBlock,
    /// Last time the telemetry overlay was printed (RFC-0013 "Overlay
    /// format"), throttled to roughly once a second so `byard dev` doesn't
    /// spam a line for every redraw. Printing is throttled; draining
    /// `last_render_telemetry` (above) is not.
    last_telemetry_print: std::time::Instant,
    /// The startup header, taken and printed once the device exists so the
    /// adapter and the frame budget can be part of it.
    header: Option<Header>,
    /// The `[dev]` table (RFC-0030 §V2).
    dev: crate::manifest::DevConfig,
    /// Whether `--profile` asked for the expanded block up front.
    want_profile: bool,
    /// The anchored statusline (RFC-0030 §P5–P6). Inert when stderr is not a
    /// terminal, in which case the per-second summary below takes over.
    ///
    /// Built in `on_resume`, not before: the frame budget it charts against is
    /// the display's refresh interval, and there is no display until the window
    /// exists (§Q3).
    statusline: Option<crate::statusline::StatusLine>,
    /// The files the first program's spans point into.
    initial_source_map: byard_compiler::resolve::SourceMap,
    /// Hot reloads applied this session, published by the logic thread.
    reloads: Arc<AtomicU32>,
    /// Places the running program has faulted at, published by the logic
    /// thread.
    faults: Arc<AtomicU32>,
    /// A structure-incompatible reload held behind the gesture gate
    /// (RFC-0006 C1), published by the logic thread.
    reload_pending: Arc<AtomicBool>,
    /// The `Mod+Shift+D` toggle, mirrored to the logic thread.
    hud_visible: Arc<AtomicBool>,
    /// The sender half of the HUD's telemetry feed, taken in `on_resume`.
    hud_telemetry: Option<crossbeam_channel::Sender<byard_core::telemetry::dev::DevTelemetry>>,
    /// When the previous redraw happened, so the sparkline plots the frame
    /// *period*, which is what a developer sees, rather than the sum of the
    /// scopes that happened to be instrumented.
    last_frame: std::time::Instant,
    /// The `--trace <path>` writer (RFC-0030 §V5), or `None`.
    ///
    /// Both rings are streamed into it as they are drained, on the thread that
    /// drains them, nothing is held back, and the file on disk is a complete
    /// JSON array after every frame, so a session that is `Ctrl-C`'d still
    /// leaves a trace every viewer will open. That is usually the session you
    /// most want to look at.
    trace: Option<byard_core::telemetry::trace::TraceWriter>,
    /// The modifier keys held now, stamped onto the key and pointer events
    /// this host creates (RFC-0041 §2).
    mods: byard_core::KeyModifiers,
    /// Consecutive presses, so every pointer event carries its click count
    /// (RFC-0069 §10c).
    clicks: byard_core::ClickCount,
    /// Whether the program writes `Window` (RFC-0068): each window is a surface
    /// of the engine, drawn and fed input on its own.
    multi: bool,
    /// Whether the program has a `Panel`: it runs on the Wayland shell backend,
    /// chosen when it starts and not changed by an edit.
    panels: bool,
    /// The title a window with no `title` has.
    title: String,
    /// The namespace of a panel that names none: the project's name.
    namespace: String,
    /// The desktop's services the project declares.
    services: Vec<Arc<dyn Controller>>,
    /// The scene that answers for them, until the program starts.
    stands_in: Option<Box<dyn StandIn>>,
    /// What the desktop's services share with its views, until then too.
    shared: byard_core::render::Shared,
    /// The platform bridge for notifications, badges, progress and native
    /// panels, handed over by the window host before the program starts
    /// (RFC-0073 §5).
    system_bridge: Option<Arc<dyn byard_core::cap::system::SystemBridge>>,
    /// The system's appearance and whether it moves less, which the first frame
    /// is drawn in.
    asked: Asked,
    /// The engine, from when its pool was first needed until it begins.
    early: Option<Engine>,
    /// The entry from the project's directory (`src/main.byd`), for the
    /// inspect server (RFC-0077), until it starts with the engine.
    inspect_entry: Option<String>,
    /// The project's source directory from its root (`src`), which the
    /// interpreter puts in front of the resolver's file names.
    inspect_source_dir: String,
    /// The running inspect server. Dropped with the runner, which tells every
    /// client `bye` and removes the endpoint and the discovery file.
    inspect: Option<byard_inspect::InspectServer>,
    /// What a tool that watches telemetry is fed (RFC-0077 §6).
    tap: ToolTap,
    /// Optional `[file]` override passed to `byard dev`.
    file_override: Option<PathBuf>,
    /// External process controllers declared in `byard.toml` `[controllers]`.
    process_controllers: Vec<Arc<ProcessController>>,
    /// Controller watch entries handed to [`ControllerWatcher`] in [`Self::begin`].
    controller_watch_entries: Vec<ControllerWatchEntry>,
    /// Live watcher restarting process controllers when their watched paths change.
    controller_watcher: Option<ControllerWatcher>,
}

/// The channel a watching tool is sent telemetry and its trace through,
/// while the server runs, and the meter of the frames it is sent: one
/// relaxed load a frame while no tool watches (RFC-0077 §6).
struct ToolTap {
    channel: Option<Arc<byard_core::inspect::InspectChannel>>,
    meter: byard_core::inspect::TelemetryMeter,
}

impl Default for ToolTap {
    fn default() -> Self {
        Self {
            channel: None,
            meter: byard_core::inspect::TelemetryMeter::new(DEFAULT_FRAME_BUDGET_NS),
        }
    }
}

impl App {
    /// The capabilities a `.byd` file may `inject`, with the project's
    /// `[http]` origins applied.
    fn capabilities(&self) -> byard_core::bridge::ControllerRegistry {
        let mut registry = crate::capabilities::registry(
            &self.project,
            &self.http,
            &self.system,
            self.system_bridge.clone(),
        );
        for service in &self.services {
            registry.insert(Arc::clone(service));
        }
        for pc in &self.process_controllers {
            let controller = Arc::clone(pc);
            registry.insert(controller);
        }
        registry
    }

    /// Starts the file watcher and returns the two channels the logic thread
    /// drains: the latest-wins reload channel and the vector-asset changes.
    ///
    /// Extracted from `on_resume` to keep it under the line-count lint, and
    /// because it is the one part of resume that has nothing to do with the
    /// GPU.
    fn start_file_watcher(
        &self,
    ) -> Result<
        (
            Arc<LatestWins<ParsedFile>>,
            crossbeam_channel::Receiver<std::path::PathBuf>,
        ),
        ByardError,
    > {
        // Hot-reload channel (RFC-0006 §3.5, D10).
        let reload_channel = Arc::new(LatestWins::<ParsedFile>::new());
        // Watcher lifetime tied to App; Arc shared with logic thread (C5).
        let watcher_channel = Arc::clone(&reload_channel);
        // Vector-asset (`.svg`) change channel: the watcher forwards changed
        // paths, the logic thread drains them each tick and invalidates the
        // matching MSDF field so it regenerates live (RFC-0009 §3).
        let (asset_tx, asset_rx) = crossbeam_channel::unbounded::<std::path::PathBuf>();
        let mut project = Reader::clone(&self.sources);
        let watcher = start_watcher(
            &self.watch_paths,
            &self.watch_files,
            watcher_channel,
            asset_tx,
            move || project.read(),
        )
        .map_err(|e| ByardError::RenderSurface(format!("file watcher error: {e}")))?;
        // Keep the watcher alive for the entire process lifetime. Intentional:
        // file watching must persist even if the logic thread is restarted by
        // a structure-incompatible reload.
        std::mem::forget(watcher);
        Ok((reload_channel, asset_rx))
    }

    /// The engine, with no surface yet: the one whose pool is at work already,
    /// or a new one.
    fn make_engine(&mut self) -> Result<Engine, ByardError> {
        self.early.take().map_or_else(Engine::without_surface, Ok)
    }

    /// Everything that follows making the engine except the startup header:
    /// the watcher, the logic thread, the counters. The same for a program of
    /// one window and for one of several, which has no surface yet.
    #[allow(clippy::too_many_lines, reason = "the whole start of a dev session")]
    fn begin(
        &mut self,
        mut engine: Engine,
        waker: byard_core::relay::FrameWaker,
        logical: (f32, f32),
    ) -> Result<(), ByardError> {
        let (w, h) = logical;
        let width_bits = Arc::new(AtomicU32::new(w.to_bits()));
        let height_bits = Arc::new(AtomicU32::new(h.to_bits()));
        let w_clone = Arc::clone(&width_bits);
        let h_clone = Arc::clone(&height_bits);
        // Seeded `true` so the first frames are always drawn; the logic thread
        // takes over the moment it has rendered once.
        let animating = Arc::new(AtomicBool::new(true));
        let animating_logic = Arc::clone(&animating);
        let reloads_logic = Arc::clone(&self.reloads);
        let faults_logic = Arc::clone(&self.faults);
        let initial_source_map = self.initial_source_map.clone();
        let reload_pending_logic = Arc::clone(&self.reload_pending);
        let hud_visible_logic = Arc::clone(&self.hud_visible);
        // Bounded at one, latest-wins: the HUD wants the newest reading, and a
        // queue of stale ones would only delay it.
        let (hud_tx, hud_rx) = crossbeam_channel::bounded(1);
        self.hud_telemetry = Some(hud_tx);

        let (reload_channel, asset_rx) = self.start_file_watcher()?;
        reload_channel.wake_on_change(engine.input_sender());

        let initial_views = SharedViews::from(&self.initial_views);
        let initial_theme = self.initial_theme.clone();
        let initial_errors = if self.initial_errors.is_empty() {
            None
        } else {
            Some(self.initial_errors.clone())
        };
        // Seeded to match, so a session that starts broken does not spend its
        // first frame asking for a redraw it does not need, and a session that
        // starts clean still gets one the moment it breaks.
        let initial_errors_present = initial_errors.is_some();

        // `byard dev` runs in Poll mode (redraws every iteration for hot-reload),
        // so the waker is not strictly required, installing it is still correct
        // and makes input-driven redraws prompt if the mode ever changes.
        // The logic thread keeps its own handle: the relay only wakes on an
        // input-bearing tick, and a hot reload (or an animation starting from a
        // non-input source) also has to reach a sleeping loop.
        let waker_for_logic = waker.clone();
        engine.set_frame_waker(waker);

        // RFC-0009 §2-C: the render thread reports which vector-atlas
        // uploads it actually applied through this channel, so the dev JIT
        // cache (on the logic thread) knows when to stop re-sending one.
        let (vector_ack_tx, vector_ack_rx) = crossbeam_channel::unbounded();
        engine.set_vector_ack_sender(vector_ack_tx);
        let vector_cache_dir = self.vector_cache_dir.clone();
        let asset_root = self.asset_root.clone();
        let deep_link = self.deep_link.clone();
        // RFC-0028 §3: the capabilities a `.byd` file may `inject`, bundled
        // with the pool that runs them and the channel their replies come back
        // on. Built here, on the main thread, because it has to be `Send` into
        // the logic-thread factory below and cannot be built inside it.
        let dispatcher = engine.dispatcher(self.capabilities());
        let watch_entries = std::mem::take(&mut self.controller_watch_entries);
        if !watch_entries.is_empty() {
            match ControllerWatcher::start(watch_entries) {
                Ok(watcher) => self.controller_watcher = Some(watcher),
                Err(e) => crate::style::warn(&format!("controller file watcher unavailable: {e}")),
            }
        }
        let runtime_process_controllers: Vec<Arc<ProcessController>> =
            self.process_controllers.iter().map(Arc::clone).collect();
        let runtime_file_override = self.file_override.as_deref().map(Path::to_path_buf);
        let stands_in = self.stands_in.take();
        let shared = std::mem::take(&mut self.shared);
        let image_reloader = engine.image_reloader();
        let (multi, panels, title) = (self.multi, self.panels, self.title.clone());
        let namespace = self.namespace.clone();
        let inspect_channel = engine.inspect_channel();
        self.start_inspect(&inspect_channel);
        let inspect_source_dir = self.inspect_source_dir.clone();
        let asked = self.asked;

        engine.start_logic_from_view(move |_arena| {
            let (mut interp, tree, current_views) = if initial_views.is_empty() {
                let mut interp = Interpreter::new();
                interp.enable_inspect(inspect_channel);
                interp.set_inspect_sources(&initial_source_map, &inspect_source_dir);
                interp.set_native_menus(cfg!(any(target_os = "macos", target_os = "windows")));
                interp.set_dispatcher(dispatcher);
                if let Some(who) = stands_in {
                    interp.use_stand_in(who);
                }
                interp.set_native_shared(shared);
                interp.set_theme(initial_theme);
                asked.tell(&mut interp);
                if multi {
                    interp.enable_surfaces();
                    interp.set_default_window_title(&title);
                    interp.set_default_namespace(&namespace);
                }
                (interp, vec![], initial_views)
            } else {
                let mut interp = Interpreter::new();
                // Before lowering, so every element lowered is noted
                // (RFC-0077 §2).
                interp.enable_inspect(inspect_channel);
                interp.set_inspect_sources(&initial_source_map, &inspect_source_dir);
                interp.set_native_menus(cfg!(any(target_os = "macos", target_os = "windows")));
                // Both of these provide ambient values, and both must land
                // before lowering: `inject` resolves against the ambient chain
                // at lower time, so anything provided afterwards is invisible
                // to the view that asked for it (RFC-0022, RFC-0028 §3).
                interp.set_dispatcher(dispatcher);
                if let Some(who) = stands_in {
                    interp.use_stand_in(who);
                }
                interp.set_native_shared(shared);
                interp.set_theme(initial_theme);
                asked.tell(&mut interp);
                interp.load_views(&initial_views);
                if multi {
                    interp.enable_surfaces();
                    interp.set_default_window_title(&title);
                    interp.set_default_namespace(&namespace);
                }
                let known: Vec<&str> = initial_views.iter().map(|v| v.name.as_str()).collect();
                let tree = root_of(&initial_views)
                    .map_or_else(Vec::new, |root| interp.lower_view(root, &known));
                interp.tick();
                (interp, tree, initial_views)
            };
            // Copy, cut and paste in a `TextField` (RFC-0041 §3). Opens nothing
            // until the first of them is used.
            interp.set_clipboard(Box::new(byard_platform::SystemClipboard::new()));
            interp.set_vector_ack_receiver(vector_ack_rx);
            interp.set_vector_cache_dir(vector_cache_dir);
            interp.set_asset_root(&asset_root);

            Box::new(ByldRuntime {
                interp,
                tree,
                current_views,
                reload_channel,
                asset_changes: asset_rx,
                image_reloader,
                pending_reload: PendingReload::new(reload_pending_logic),
                error_state: initial_errors,
                width_bits: w_clone,
                height_bits: h_clone,
                drawn: (0, 0),
                start: std::time::Instant::now(),
                reported_perf: std::collections::HashSet::new(),
                reload_count: 0,
                reloads_pub: reloads_logic,
                faults_pub: faults_logic,
                source_map: initial_source_map,
                next_source_map: None,
                inspect_source_dir,
                animating: animating_logic,
                waker: waker_for_logic,
                flash: ReloadFlash::default(),
                // Built here rather than handed in: the HUD owns an
                // `Interpreter`, which is `!Send` by design (RFC-0001 §5), so
                // it is constructed on the thread that will drive it. A HUD
                // that fails to parse is a defect in *this* repository, so it
                // is reported once and the session continues without it, a
                // developer should never lose their dev runner to a broken
                // diagnostic.
                hud: match crate::hud::DevHud::new() {
                    Ok(hud) => Some(hud),
                    Err(e) => {
                        crate::style::warn(&format!("the in-window HUD is unavailable: {e}"));
                        None
                    }
                },
                hud_visible: hud_visible_logic,
                hud_telemetry: hud_rx,
                overlay_was_up: initial_errors_present,
                pending_deep_link: deep_link,
                multi,
                panels,
                focused: None,
                overlay_target: None,
                process_controllers: runtime_process_controllers,
                project_root: asset_root,
                file_override: runtime_file_override,
            })
        })?;

        self.engine = Some(engine);
        self.width_bits = Some(width_bits);
        self.height_bits = Some(height_bits);
        self.animating = Some(animating);
        Ok(())
    }

    /// The startup header and the statusline, which need the display's
    /// refresh rate and so the first window (RFC-0030 §Q3).
    fn finish(&mut self, refresh_rate_mhz: Option<u32>) {
        // RFC-0030 §Q3/§V2: the budget is the display's refresh interval unless
        // `[dev] frame_budget` pinned one, and it is printed in the startup
        // header so it is never ambiguous which number a bar is drawn against.
        let (budget_ns, budget_source) = resolve_budget(&self.dev, refresh_rate_mhz);
        if let Some(header) = self.header.take() {
            if let Some(engine) = self.engine.as_ref() {
                header.print(budget_ns, budget_source, engine);
            }
        }

        self.tap.meter.set_budget(budget_ns);
        let mut statusline = StatusLine::new(self.dev.statusline, budget_ns);
        if self.want_profile {
            statusline.set_profile(true);
        }
        self.statusline = Some(statusline);
    }

    /// The non-TTY fallback for the statusline: **one plain line** per second
    /// (RFC-0030 §"The statusline").
    ///
    /// `byard dev 2>&1 | tee log` has to produce a readable log, and the
    /// multi-line block this replaces did the opposite, three hundred blocks
    /// in a five-minute session, whose practical effect was to bury the parse
    /// errors a developer actually needed to read. One line per second is
    /// greppable, diffable, and still carries the split that matters.
    ///
    /// The full per-scope breakdown is not gone; it moves behind `--profile`.
    fn print_plain_summary(
        engine: &Engine,
        logic: &byard_core::telemetry::SampleBlock,
        render: &byard_core::telemetry::SampleBlock,
        frame_ns: u64,
        last_print: &mut std::time::Instant,
    ) {
        if last_print.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        *last_print = std::time::Instant::now();
        let census = engine.latest_census();
        let atlas = engine.latest_atlas_paths();
        let idle_ns = crate::statusline::idle_ns(logic, render);
        crate::style::info(&format!(
            "frame {:.1}ms · work {:.1}ms · idle {:.1}ms · {} boxes · layout {}",
            ns_ms(frame_ns),
            ns_ms(crate::statusline::work_ns(logic, render, idle_ns)),
            ns_ms(idle_ns),
            census.instances,
            if atlas.populate_calls == 0 {
                "idle"
            } else if atlas.clears > 0 {
                "rebuild"
            } else {
                "retained"
            },
        ));
    }
}

/// Builds one HUD reading from the frame that just presented (RFC-0030 §V4).
///
/// # The subtraction, in one place
///
/// The HUD's cost is **not** the inclusive time of the `hud.render` scope. That
/// scope bounds the HUD's work on the logic thread and cannot bound its work on
/// the render thread, where its text is shaped, it has been dropped by then.
/// Reporting it as the HUD's cost under-reported by most of the real figure and
/// let §V4's own 5 % gate read as comfortably passed.
///
/// So the cost is `owner_total_ns(DevTools)` across **both** threads: every
/// nanosecond any scope spent on the dev runner's behalf, wherever in the scope
/// forest it landed. And, symmetrically, every figure the HUD publishes about
/// the *app* is built from `Owner::App` samples only, so the app's rows do not
/// silently absorb the profiler's second interpreter.
///
/// The reading is one frame behind, which is what §V4 specifies: the cost of
/// drawing the HUD is not known until it has been drawn.
fn hud_reading(
    logic: &byard_core::telemetry::SampleBlock,
    render: &byard_core::telemetry::SampleBlock,
    statusline: &StatusLine,
    engine: &Engine,
    frame_ns: u64,
    faults: u32,
) -> byard_core::telemetry::dev::DevTelemetry {
    // The per-scope figures come from the one function every surface uses,
    // an attached tool's included, so they cannot disagree for a frame.
    let scopes = byard_core::telemetry::dev::scopes(logic, render);
    let census = engine.latest_census();
    let (retained, window, fps, spark) = statusline.hud_fields();
    byard_core::telemetry::dev::DevTelemetry {
        fps,
        frame_ns,
        budget_ns: statusline.budget_ns(),
        boxes: census.instances,
        texts: census.texts,
        vectors: census.vectors,
        retained,
        window,
        spark,
        faults,
        ..scopes
    }
}

/// Nanoseconds as milliseconds. Frame times never approach `f64`'s limit.
#[allow(clippy::cast_precision_loss)]
fn ns_ms(ns: u64) -> f64 {
    ns as f64 / 1_000_000.0
}

/// The frame budget when nothing better is known: 60 Hz.
const DEFAULT_FRAME_BUDGET_NS: u64 = 16_667_000;

/// Resolves the frame budget and says where it came from (RFC-0030 §Q3).
///
/// A pinned `[dev] frame_budget` wins, that is what pinning is for, and CI
/// needs a value that does not depend on the runner's panel. Otherwise the
/// display's refresh interval, because the budget answers "will this app drop
/// frames on *this* machine". The 60 Hz fallback is last and says so, so a
/// developer on a 120 Hz panel whose platform could not report the rate is not
/// quietly told their 12 ms frame is comfortable.
fn resolve_budget(
    dev: &crate::manifest::DevConfig,
    refresh_mhz: Option<u32>,
) -> (u64, &'static str) {
    if let Some(ns) = dev.frame_budget_ns {
        return (ns, "byard.toml [dev] frame_budget");
    }
    match refresh_mhz {
        // millihertz → nanoseconds per frame.
        Some(mhz) if mhz > 0 => (1_000_000_000_000 / u64::from(mhz), "display refresh"),
        _ => (DEFAULT_FRAME_BUDGET_NS, "60Hz assumed, display unknown"),
    }
}

/// Everything the startup header says, held until the device exists.
struct Header {
    project: String,
    entry: String,
    /// Comma-joined package names, empty when there are none.
    packages: String,
    views: usize,
    /// Pre-rendered diagnostic first lines (RFC-0006 **C7**), if the initial
    /// resolve failed.
    errors: Vec<CompileError>,
    /// The source map they point into, so the header can draw caret blocks.
    source_map: byard_compiler::resolve::SourceMap,
    /// Where a tool connects to inspect the app (RFC-0077 §1), once the
    /// server listens.
    inspect: Option<String>,
    started: std::time::Instant,
}

impl Header {
    /// Four facts, a result and a duration (RFC-0030 §"Starting the dev
    /// runner").
    ///
    /// The `gpu` fact answers up front the question a developer would otherwise
    /// ask twenty minutes in, *why is there no GPU timing?*, instead of
    /// printing "GPU timing unavailable" on every subsequent readout. The
    /// `budget` fact removes any ambiguity about which number the bars and the
    /// sparkline are drawn against. The `keys` fact makes the dev chords
    /// discoverable without documentation.
    fn print(self, budget_ns: u64, budget_source: &str, engine: &Engine) {
        crate::style::fact("project", &self.project);
        crate::style::fact("entry", &self.entry);
        if !self.packages.is_empty() {
            crate::style::fact("packages", &self.packages);
        }
        if let Some(endpoint) = &self.inspect {
            crate::style::fact("inspect", endpoint);
        }
        let gpu = if engine.gpu_timing_available() {
            "timestamp-query ✓".to_string()
        } else {
            "timestamp-query unavailable, gpu rows read `unknown`, never `0`".to_string()
        };
        crate::style::fact("gpu", &gpu);
        crate::style::fact(
            "budget",
            &format!("{:.1}ms  ({budget_source})", ns_ms(budget_ns)),
        );
        crate::style::fact(
            "keys",
            "Mod+Shift+D  in-window HUD  ·  Mod+Shift+P  expanded profile block",
        );

        if self.errors.is_empty() {
            crate::style::ok(
                &format!("{} view(s), 0 errors", self.views),
                Some(self.started.elapsed()),
            );
        } else {
            crate::commands::check::print_diagnostics(&self.errors, &self.source_map, false);
            crate::style::err(&format!(
                "{} error(s), see the overlay in the window",
                self.errors.len()
            ));
        }
        crate::style::action("watching for changes");
    }
}

impl App {
    /// Starts the inspect server on the engine's channel (RFC-0077 §1): `byard
    /// dev` is always inspectable. Names its endpoint in the startup header.
    /// A server that cannot start is said once; the session runs on without
    /// it.
    fn start_inspect(&mut self, channel: &Arc<byard_core::inspect::InspectChannel>) {
        let Some(entry) = self.inspect_entry.take() else {
            return;
        };
        // The runner keeps the name and the directory for the `Store`
        // capability and the assets; the server keeps copies of its own.
        let config =
            byard_inspect::ServerConfig::new(self.project.clone(), self.asset_root.clone(), entry);
        match byard_inspect::InspectServer::start(config, Arc::clone(channel)) {
            Ok(server) => {
                if let Some(header) = self.header.as_mut() {
                    header.inspect = Some(server.endpoint().to_owned());
                }
                self.inspect = Some(server);
                self.tap.channel = Some(Arc::clone(channel));
            }
            Err(e) => crate::style::warn(&format!("inspect is off for this session: {e}")),
        }
    }

    /// Tells the program the size a window now has, in logical pixels.
    fn push_resized(&self, surface: byard_core::SurfaceId, size: WindowSize) {
        if let Some(engine) = &self.engine {
            let (w, h) = logical_size(size);
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::SurfaceResized,
                pos: (w, h),
                delta: (0.0, 0.0),
                payload: None,
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    /// Forwards one OS input event to the engine, stamped with the modifiers
    /// held and the clock.
    fn push_input(
        &self,
        surface: byard_core::SurfaceId,
        kind: byard_core::platform::EventKind,
        pos: (f32, f32),
        delta: (f32, f32),
        payload: Option<byard_core::platform::InputPayload>,
    ) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind,
                pos,
                delta,
                payload,
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::platform::InputEvent::default()
            });
        }
    }

    /// Passes a drop on to the program (RFC-0073 §2), as a hover or a release.
    fn push_drop(
        &self,
        surface: byard_core::SurfaceId,
        kind: byard_core::platform::EventKind,
        data: byard_core::DropData,
    ) {
        if let Some(engine) = &self.engine {
            let at = data.at;
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind,
                pos: at,
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::Drop(data)),
                time_ms: now_ms(),
                mods: self.mods,
                ..Default::default()
            });
        }
    }

    /// What follows every presented frame: the telemetry, the statusline, the
    /// trace and the HUD's reading.
    fn after_render(&mut self) {
        if let Some(e) = self.engine.as_mut() {
            // The statusline, the HUD and a trace show what the GPU took.
            e.time_gpu(true);
            // Drained every redraw (see `last_render_telemetry`'s doc comment),
            // independent of any print throttle.
            self.last_render_telemetry = byard_core::telemetry::drain_samples();
            let logic = e.latest_cpu_telemetry().unwrap_or_default();
            // RFC-0030 §V5: stream both rings into the trace as they are
            // drained. The logic thread's block rides in on the frame it was
            // captured with, so it is written from here too, the writer is a
            // plain file handle and the render thread is the only one holding
            // it, which is what keeps this off any lock.
            if let Some(trace) = self.trace.as_mut() {
                trace.write_frame(Some(&logic), &self.last_render_telemetry);
            }

            // The frame *period*, which is what a developer perceives, not the
            // sum of whichever scopes happen to be instrumented, which would
            // quietly shrink every time a scope was removed.
            let frame_ns = u64::try_from(self.last_frame.elapsed().as_nanos()).unwrap_or(u64::MAX);
            self.last_frame = std::time::Instant::now();

            let animating = self
                .animating
                .as_ref()
                .is_none_or(|f| f.load(Ordering::Relaxed));
            if let Some(sl) = self.statusline.as_mut() {
                sl.on_frame(crate::statusline::FrameInputs {
                    frame_ns,
                    logic: &logic,
                    render: &self.last_render_telemetry,
                    census: e.latest_census(),
                    atlas: e.latest_atlas_paths(),
                    animating,
                    reloads: self.reloads.load(Ordering::Relaxed),
                    faults: self.faults.load(Ordering::Relaxed),
                    reload_pending: self.reload_pending.load(Ordering::Relaxed),
                    gpu_available: e.gpu_timing_available(),
                    text_reshapes: e.last_text_reshapes(),
                });
            }

            // RFC-0077 §6: a tool that watches telemetry is sent the same
            // figures, and the frame goes into the trace it started. One
            // relaxed load each while no tool does.
            if let Some(channel) = self.tap.channel.as_deref() {
                channel
                    .telemetry()
                    .write_trace(Some(&logic), &self.last_render_telemetry);
                self.tap.meter.on_frame(
                    channel,
                    &byard_core::inspect::FrameInput {
                        frame_ns,
                        logic: &logic,
                        render: &self.last_render_telemetry,
                        census: e.latest_census(),
                        atlas: e.latest_atlas_paths(),
                        faults: self.faults.load(Ordering::Relaxed),
                    },
                );
            }

            if self.hud_visible.load(Ordering::Relaxed) {
                if let (Some(tx), Some(sl)) =
                    (self.hud_telemetry.as_ref(), self.statusline.as_ref())
                {
                    // `try_send` on a bounded(1) channel: if the logic thread
                    // has not taken the previous reading yet, this one is
                    // dropped rather than queued. The HUD wants the newest
                    // number, and a backlog of stale ones would only delay it.
                    let _ = tx.try_send(hud_reading(
                        &logic,
                        &self.last_render_telemetry,
                        sl,
                        e,
                        frame_ns,
                        self.faults.load(Ordering::Relaxed),
                    ));
                }
            }

            if !self.statusline.as_ref().is_some_and(StatusLine::is_enabled) {
                App::print_plain_summary(
                    e,
                    &logic,
                    &self.last_render_telemetry,
                    frame_ns,
                    &mut self.last_telemetry_print,
                );
            }
        }
    }
}

impl PlatformHost for App {
    fn on_exit(&mut self) {
        self.controller_watcher = None;
        self.engine = None;
        self.early = None;
        for pc in &self.process_controllers {
            pc.shutdown();
        }
    }

    fn is_multi_surface(&self) -> bool {
        self.multi
    }

    fn on_resume(
        &mut self,
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        size: WindowSize,
        waker: byard_core::relay::FrameWaker,
    ) -> Result<(), ByardError> {
        let mut engine = self.make_engine()?;
        pollster::block_on(engine.attach_first_surface(
            instance,
            byard_core::SurfaceId::MAIN,
            surface,
            (size.width, size.height, size.scale_factor),
            false,
        ))?;
        self.begin(engine, waker, logical_size(size))?;
        self.finish(size.refresh_rate_mhz);
        Ok(())
    }

    fn on_start(&mut self, waker: byard_core::relay::FrameWaker) -> Result<(), ByardError> {
        let engine = self.make_engine()?;
        self.begin(engine, waker, (0.0, 0.0))
    }

    /// RFC-0010's active set, read from the logic thread's published flag: while
    /// something is animating the loop keeps requesting frames, and once
    /// everything has settled it sleeps until the next input, file save or
    /// published frame. Before the first render (`None`) it keeps spinning.
    fn wants_frames(&self) -> bool {
        self.animating
            .as_ref()
            .is_none_or(|flag| flag.load(Ordering::Relaxed))
    }

    fn on_resize(&mut self, surface: byard_core::SurfaceId, size: WindowSize) {
        if self.multi {
            if let Some(e) = self.engine.as_mut() {
                e.resize_surface(surface, size.width, size.height, size.scale_factor);
            }
            self.push_resized(surface, size);
            return;
        }
        if let Some(e) = self.engine.as_mut() {
            e.on_resize(size.width, size.height, size.scale_factor);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let w = size.width as f32 / size.scale_factor as f32;
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let h = size.height as f32 / size.scale_factor as f32;
            if let Some(b) = &self.width_bits {
                b.store(w.to_bits(), Ordering::Relaxed);
            }
            if let Some(b) = &self.height_bits {
                b.store(h.to_bits(), Ordering::Relaxed);
            }
            e.wake_logic();
        }
    }

    fn on_safe_insets(&mut self, surface: byard_core::SurfaceId, insets: byard_core::SafeInsets) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::SafeInsets,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::Insets(insets)),
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::platform::InputEvent::default()
            });
        }
    }

    fn window_drag_at(&self, surface: byard_core::SurfaceId, x: f32, y: f32) -> bool {
        self.engine
            .as_ref()
            .and_then(|engine| engine.latest_frame_for(surface))
            .is_some_and(|frame| frame.starts_window_drag(x, y))
    }

    fn on_redraw(&mut self, surface: byard_core::SurfaceId) -> Result<(), ByardError> {
        if self.multi {
            return self.on_redraw_round(&[surface]);
        }
        if let Some(e) = self.engine.as_mut() {
            e.render_latest()?;
        }
        self.after_render();
        Ok(())
    }

    fn on_redraw_round(&mut self, surfaces: &[byard_core::SurfaceId]) -> Result<(), ByardError> {
        if let Some(e) = self.engine.as_mut() {
            e.render_surfaces(surfaces)?;
        }
        self.after_render();
        Ok(())
    }

    fn take_surface_changes(&mut self) -> Vec<byard_core::SurfaceChange> {
        self.engine
            .as_ref()
            .map(|e| e.drain_surface_changes().collect())
            .unwrap_or_default()
    }

    fn take_menu_changes(&mut self) -> Vec<byard_core::MenuChange> {
        self.engine
            .as_ref()
            .map(|e| e.drain_menu_changes().collect())
            .unwrap_or_default()
    }

    fn on_menu_command(
        &mut self,
        surface: byard_core::SurfaceId,
        command: byard_core::MenuCommand,
    ) {
        if let Some(engine) = self.engine.as_ref() {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::EventKind::MenuCommand,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::InputPayload::Menu(command)),
                time_ms: now_ms(),
                mods: byard_core::KeyModifiers::default(),
                ..byard_core::platform::InputEvent::default()
            });
        }
    }

    fn on_surface_visibility(
        &mut self,
        surface: byard_core::SurfaceId,
        visibility: byard_core::SurfaceVisibility,
    ) {
        if let Some(e) = self.engine.as_mut() {
            e.set_surface_visibility(surface, visibility);
        }
    }

    fn next_release_deadline(&self) -> Option<std::time::Instant> {
        self.engine.as_ref()?.next_release_deadline()
    }

    fn release_idle_surfaces(&mut self, now: std::time::Instant) {
        if let Some(e) = self.engine.as_mut() {
            e.release_idle_surfaces(now);
        }
    }

    fn on_memory_pressure(&mut self, level: byard_core::MemoryPressure) {
        if let Some(e) = self.engine.as_mut() {
            e.on_memory_pressure(level);
        }
    }

    fn on_surface_created(
        &mut self,
        instance: &wgpu::Instance,
        surface: byard_core::SurfaceId,
        wgpu_surface: wgpu::Surface<'static>,
        size: WindowSize,
        transparent: bool,
    ) -> Result<(), ByardError> {
        let mut first = false;
        if let Some(e) = self.engine.as_mut() {
            if e.has_surface() {
                e.add_surface(
                    surface,
                    wgpu_surface,
                    size.width,
                    size.height,
                    size.scale_factor,
                    transparent,
                )?;
            } else {
                // The first window of the program is the engine's first
                // surface, and what the header can say about the device.
                pollster::block_on(e.attach_first_surface(
                    instance,
                    surface,
                    wgpu_surface,
                    (size.width, size.height, size.scale_factor),
                    transparent,
                ))?;
                first = true;
            }
        }
        if first {
            self.finish(size.refresh_rate_mhz);
        }
        self.push_resized(surface, size);
        Ok(())
    }

    fn on_surface_destroyed(&mut self, surface: byard_core::SurfaceId) {
        if let Some(e) = self.engine.as_mut() {
            e.drop_surface(surface);
        }
    }

    fn on_screens(&mut self, screens: Vec<byard_core::ScreenInfo>) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind: byard_core::platform::EventKind::Screens,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::InputPayload::Screens(screens)),
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    fn take_presented(&mut self) -> Option<Vec<byard_core::SurfaceId>> {
        self.engine.as_mut().map(Engine::take_presented)
    }

    fn frame_version(&self, surface: byard_core::SurfaceId) -> Option<u64> {
        self.engine
            .as_ref()?
            .latest_frame_for(surface)
            .map(|f| f.version())
    }

    fn on_surface_close(&mut self, surface: byard_core::SurfaceId) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::CloseRequest,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: None,
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    fn on_popup_done(&mut self, surface: byard_core::SurfaceId) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::PopupDone,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: None,
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    /// Dev chords, consumed before the router ever sees them (RFC-0030 §V3).
    ///
    /// A chord that reached `dispatch_events` would be indistinguishable from
    /// the user typing into the app under test, which is exactly why it is a
    /// `Mod+Shift` chord and not a bare function key (§Q1).
    fn on_chord(
        &mut self,
        surface: byard_core::SurfaceId,
        key: &str,
        pressed: bool,
        mods: byard_core::KeyModifiers,
    ) -> bool {
        if !mods.is_dev_chord() {
            return false;
        }
        // Matched case-insensitively: `Shift` is part of the chord, so the
        // platform reports the character as `P` on some layouts and `p` on
        // others, and a chord that works on one keyboard and not another is
        // worse than no chord.
        let Some(sl) = self.statusline.as_mut() else {
            return false;
        };
        if key.eq_ignore_ascii_case("p") {
            // Only on press: acting on the release too would toggle twice and
            // land back where it started, which reads as the chord not working.
            if pressed {
                sl.set_profile(!sl.is_profiling());
            }
            return true;
        }
        if key.eq_ignore_ascii_case("d") {
            if pressed {
                let now = !self.hud_visible.load(Ordering::Relaxed);
                self.hud_visible.store(now, Ordering::Relaxed);
                // The logic thread may be parked with nothing to animate, and
                // the chord is not an input event it will ever see, so the
                // frame that mounts or dismisses the HUD has to be asked for.
                if let Some(e) = self.engine.as_ref() {
                    e.push_input(byard_core::platform::InputEvent {
                        surface,
                        kind: byard_core::platform::EventKind::PointerMove,
                        pos: (-1.0, -1.0),
                        delta: (0.0, 0.0),
                        payload: None,
                        time_ms: now_ms(),
                        mods: byard_core::KeyModifiers::default(),
                        ..byard_core::InputEvent::default()
                    });
                }
            }
            return true;
        }
        false
    }

    fn on_pointer_input(
        &mut self,
        surface: byard_core::SurfaceId,
        button: PointerButton,
        state: PointerState,
        x: f32,
        y: f32,
        pointer: byard_core::PointerId,
    ) {
        if let Some(engine) = &self.engine {
            let kind = match state {
                PointerState::Pressed => byard_core::platform::EventKind::PointerDown,
                PointerState::Released => byard_core::platform::EventKind::PointerUp,
            };
            // The router only consults this on `PointerDown` (RFC-0012
            // `secondary`): a right-button press flags the whole down→up
            // gesture as `secondary` instead of `tap`. Without it every
            // button reports as a plain left-click.
            let payload = (button == PointerButton::Right)
                .then_some(byard_core::platform::InputPayload::Bool(true));
            let time = now_ms();
            let clicks = match state {
                PointerState::Pressed => self.clicks.press(time, (x, y)),
                PointerState::Released => self.clicks.count(),
            };
            let mut event = byard_core::platform::InputEvent::new(
                surface,
                kind,
                (x, y),
                (0.0, 0.0),
                payload,
                time,
                self.mods,
            );
            event.button = Some(button);
            event.pointer = pointer;
            event.clicks = clicks;
            engine.push_input(event);
        }
    }

    fn on_pointer_moved(
        &mut self,
        surface: byard_core::SurfaceId,
        x: f32,
        y: f32,
        pointer: byard_core::PointerId,
    ) {
        let mut event = byard_core::InputEvent::new(
            surface,
            byard_core::EventKind::PointerMove,
            (x, y),
            (0., 0.),
            None,
            now_ms(),
            self.mods,
        );
        event.pointer = pointer;
        if let Some(engine) = &self.engine {
            engine.push_input(event);
        }
    }

    fn on_cursor_moved(&mut self, surface: byard_core::SurfaceId, x: f32, y: f32) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::PointerMove,
                pos: (x, y),
                delta: (0.0, 0.0),
                payload: None,
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    fn on_modifiers(&mut self, mods: byard_core::KeyModifiers) {
        self.mods = mods;
    }

    fn on_window_focus(&mut self, surface: byard_core::SurfaceId, focused: bool) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::WindowFocus,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::Bool(focused)),
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    fn on_open(&mut self, item: byard_core::OpenItem) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind: byard_core::platform::EventKind::Open,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::Open(item)),
                time_ms: now_ms(),
                mods: byard_core::KeyModifiers::default(),
                ..byard_core::platform::InputEvent::default()
            });
        }
    }

    fn on_system_bridge(&mut self, bridge: Arc<dyn byard_core::cap::system::SystemBridge>) {
        self.system_bridge = Some(bridge);
    }

    fn on_notification_click(&mut self, id: String) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind: byard_core::platform::EventKind::NotificationClick,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::NotificationClick(id)),
                time_ms: now_ms(),
                mods: byard_core::KeyModifiers::default(),
                ..byard_core::platform::InputEvent::default()
            });
        }
    }

    fn follow_system_settings(&mut self, work: byard_core::bridge::BoxFuture<'static, ()>) {
        // When the pool cannot be made, making the engine again says why.
        if let Ok(engine) = Engine::without_surface() {
            engine.io_handle().spawn(work);
            self.early = Some(engine);
        }
    }

    fn on_reduced_motion(&mut self, reduced: bool) {
        if std::mem::replace(&mut self.asked.reduced_motion, reduced) == reduced {
            return;
        }
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind: byard_core::platform::EventKind::ReducedMotion,
                payload: Some(byard_core::platform::InputPayload::Bool(reduced)),
                time_ms: now_ms(),
                ..byard_core::platform::InputEvent::default()
            });
        }
    }

    fn on_system_scheme(&mut self, dark: bool) {
        self.asked.dark = Some(dark);
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind: byard_core::platform::EventKind::SystemScheme,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::Bool(dark)),
                time_ms: now_ms(),
                mods: byard_core::KeyModifiers::default(),
                ..byard_core::InputEvent::default()
            });
        }
    }

    fn on_key(
        &mut self,
        surface: byard_core::SurfaceId,
        key: &str,
        pressed: bool,
        physical: byard_core::PhysicalKey,
        repeat: bool,
    ) {
        if let Some(engine) = &self.engine {
            let kind = if pressed {
                byard_core::platform::EventKind::KeyDown
            } else {
                byard_core::platform::EventKind::KeyUp
            };
            // The router keys `Tab` traversal and `Backspace`/edit
            // handling off this payload, dropping it here silently
            // breaks both, since every key would otherwise look identical.
            let mut event = byard_core::platform::InputEvent::new(
                surface,
                kind,
                (0.0, 0.0),
                (0.0, 0.0),
                Some(byard_core::platform::InputPayload::Key(key.to_string())),
                now_ms(),
                self.mods,
            );
            event.physical = physical;
            event.repeat = repeat;
            engine.push_input(event);
        }
    }

    fn on_text(&mut self, surface: byard_core::SurfaceId, text: &str) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::TextInput,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: Some(byard_core::platform::InputPayload::Key(text.to_string())),
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    fn on_ime(&mut self, surface: byard_core::SurfaceId, event: byard_core::platform::ImeEvent) {
        if let (Some(engine), Some(mut input)) = (&self.engine, event.into_input(now_ms())) {
            input.surface = surface;
            engine.push_input(input);
        }
    }

    fn text_input(
        &self,
        surface: byard_core::SurfaceId,
    ) -> Option<byard_core::frame::TextInputState> {
        let engine = self.engine.as_ref()?;
        if self.multi {
            engine.latest_frame_for(surface)?.text_input()
        } else {
            engine.text_input()
        }
    }

    fn surrounding_text(
        &self,
        surface: byard_core::SurfaceId,
    ) -> Option<std::sync::Arc<byard_core::frame::SurroundingText>> {
        let engine = self.engine.as_ref()?;
        if self.multi {
            engine.latest_frame_for(surface)?.surrounding()
        } else {
            engine.surrounding_text()
        }
    }

    fn cursor(&self, surface: byard_core::SurfaceId) -> byard_core::CursorIcon {
        let Some(engine) = self.engine.as_ref() else {
            return byard_core::CursorIcon::Default;
        };
        if self.multi {
            engine
                .latest_frame_for(surface)
                .map_or(byard_core::CursorIcon::Default, |f| f.pointer_cursor())
        } else {
            engine.cursor()
        }
    }

    fn on_access_active(&mut self, active: bool) {
        if let Some(engine) = &self.engine {
            engine.set_access_active(active);
        }
    }

    fn access_frame(
        &self,
        surface: byard_core::SurfaceId,
    ) -> Option<Arc<byard_core::frame::RenderFrame>> {
        self.engine.as_ref()?.latest_frame_for(surface)
    }

    fn on_access_request(
        &mut self,
        surface: byard_core::SurfaceId,
        request: byard_core::access::AccessRequest,
    ) {
        if let Some(engine) = &self.engine {
            engine.push_access_request_for(surface, &request, now_ms());
        }
    }

    fn on_scroll(&mut self, surface: byard_core::SurfaceId, dx: f32, dy: f32, x: f32, y: f32) {
        self.push_input(
            surface,
            byard_core::platform::EventKind::Scroll,
            (x, y),
            (dx, dy),
            None,
        );
    }

    fn on_wheel(
        &mut self,
        surface: byard_core::SurfaceId,
        dx: f32,
        dy: f32,
        x: f32,
        y: f32,
        phase: byard_core::GesturePhase,
        precise: bool,
    ) {
        self.push_input(
            surface,
            byard_core::platform::EventKind::Wheel,
            (x, y),
            (dx, dy),
            Some(byard_core::platform::InputPayload::Wheel { phase, precise }),
        );
    }

    fn on_pinch(
        &mut self,
        surface: byard_core::SurfaceId,
        scale: f64,
        phase: byard_core::GesturePhase,
        x: f32,
        y: f32,
    ) {
        self.push_input(
            surface,
            byard_core::platform::EventKind::Pinch,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::platform::InputPayload::Pinch { scale, phase }),
        );
    }

    fn on_rotate(
        &mut self,
        surface: byard_core::SurfaceId,
        angle: f64,
        phase: byard_core::GesturePhase,
        x: f32,
        y: f32,
    ) {
        self.push_input(
            surface,
            byard_core::platform::EventKind::Rotate,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::platform::InputPayload::Rotate { angle, phase }),
        );
    }

    fn on_swipe(
        &mut self,
        surface: byard_core::SurfaceId,
        direction: byard_core::SwipeDirection,
        phase: byard_core::GesturePhase,
        progress: f64,
        x: f32,
        y: f32,
    ) {
        self.push_input(
            surface,
            byard_core::platform::EventKind::Swipe,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::platform::InputPayload::Swipe {
                direction,
                phase,
                progress,
            }),
        );
    }

    fn on_smart_zoom(&mut self, surface: byard_core::SurfaceId, x: f32, y: f32) {
        self.push_input(
            surface,
            byard_core::platform::EventKind::SmartZoom,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::platform::InputPayload::SmartZoom { at: (x, y) }),
        );
    }

    fn on_drag_entered(&mut self, surface: byard_core::SurfaceId, data: byard_core::DropData) {
        self.push_drop(surface, byard_core::platform::EventKind::DragOver, data);
    }

    fn on_drag_left(&mut self, surface: byard_core::SurfaceId) {
        if let Some(engine) = &self.engine {
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::DragLeave,
                pos: (0.0, 0.0),
                delta: (0.0, 0.0),
                payload: None,
                time_ms: now_ms(),
                mods: self.mods,
                ..Default::default()
            });
        }
    }

    fn on_drop(&mut self, surface: byard_core::SurfaceId, data: byard_core::DropData) {
        self.push_drop(surface, byard_core::platform::EventKind::Drop, data);
    }

    fn on_window_moved(&mut self, surface: byard_core::SurfaceId, x: f64, y: f64) {
        if let Some(engine) = &self.engine {
            #[allow(clippy::cast_possible_truncation)]
            let at = (x as f32, y as f32);
            engine.push_input(byard_core::platform::InputEvent {
                surface,
                kind: byard_core::platform::EventKind::WindowPosition,
                pos: at,
                delta: (0.0, 0.0),
                payload: None,
                time_ms: now_ms(),
                mods: self.mods,
                ..Default::default()
            });
        }
    }

    fn take_drag_out(&mut self) -> Option<byard_core::DragOutRequest> {
        self.engine.as_ref().and_then(Engine::take_drag_out)
    }
}

/// One runtime perf diagnostic, as the terminal says it.
///
/// Extracted from the tick so the loop stays readable: a diagnostic's wording
/// is the only thing here that grows every time the engine learns to notice
/// something new.
fn perf_warning_text(warning: &byard_compiler::interp::eval::PerfWarning) -> String {
    use byard_compiler::interp::eval::PerfWarning;
    match warning {
        PerfWarning::OverlappingBlurs { count } => format!(
            "perf: {count} overlapping backdrop-blur panes in one frame, \
             each pane re-blurs the ones below it (RFC-0023)"
        ),
        // RFC-0026: a navigation stack that keeps growing is almost always a
        // push that never pops.
        PerfWarning::DeepNavStack { depth, path } => format!(
            "perf: `NavStack` is {depth} deep, refused to push `{path}`; \
             every entry below the top stays in memory (RFC-0026)"
        ),
        // RFC-0038: a rect that keeps flipping between two sizes is an
        // `on measure` feeding its own layout. Bounded to one fire per frame,
        // so the app runs; named here, because a layout that twitches explains
        // nothing by itself.
        PerfWarning::MeasureFeedback { span } => format!(
            "perf: the `on measure` at byte {} alternates between two sizes, \
             so its own layout depends on what it measured (RFC-0038)",
            span.start
        ),
        // RFC-0039: a native view asked a controller the app never provided.
        // Nothing will ever answer it, and a widget waiting for an answer
        // looks exactly like a widget with nothing to show.
        PerfWarning::UnprovidedNativeCall { controller, method } => format!(
            "a native view called `{controller}.{method}`, and no controller named \
             `{controller}` is provided; register it with `App::provide` (RFC-0039)"
        ),
        // RFC-0069 §4: the OS view cannot follow this exactly, so it follows
        // the closest rectangle. Said once per view and attribute.
        PerfWarning::PlatformViewApproximated {
            view,
            attribute,
            platform,
        } => format!(
            "`{view}` is inside `{attribute}`, which an OS view cannot follow exactly on \
             {platform}; it is placed by the transformed bounds (RFC-0069 §4)"
        ),
        // RFC-0069 §6: an OS view sits above Byard's surface, so a non-overlay
        // element drawn where one is is not visible, however it got there.
        PerfWarning::DrawnUnderPlatformView { element, view } => format!(
            "`{element}` is drawn where the platform view `{view}` already is, so the \
             OS view covers it; only an `Overlay` is drawn above a platform view \
             (RFC-0069 §6)"
        ),
        // RFC-0084 §4: past the cap, a child's background is drawn on its own,
        // which shows as a seam where a join was meant to be.
        PerfWarning::TooManyFusedElements { found, max } => format!(
            "a `fuse` container has {found} children with a background to fuse and \
             fuses {max}; the rest are drawn apart (RFC-0084)"
        ),
    }
}

/// The view the runner renders (`root_view`). The caller has already handled
/// a program with no views, so there is always one.
fn root_of(
    views: &[byard_compiler::parser::ast::ViewDecl],
) -> Option<&byard_compiler::parser::ast::ViewDecl> {
    byard_compiler::parser::ast::root_view(views)
}

/// Outcome of starting one process controller paired with its watch paths.
type StartOutcome = (Result<Arc<ProcessController>, HandshakeError>, Vec<PathBuf>);

/// Groups static controller call sites in `program` by controller name and
/// method name, formatting each call site as `file:line:col`.
fn group_controller_calls(
    program: &byard_compiler::resolve::ResolvedProgram,
) -> BTreeMap<String, Vec<(String, Vec<String>)>> {
    let mut grouped: BTreeMap<String, Vec<(String, Vec<String>)>> = BTreeMap::new();
    for site in byard_compiler::resolve::controller_calls(program) {
        let location = program.source_map.locate(site.span).map(|(entry, local)| {
            let (line, col) =
                byard_compiler::resolve::line_col(&entry.source, local.start as usize);
            format!("{}:{line}:{col}", entry.file)
        });
        let methods = grouped.entry(site.controller).or_default();
        if let Some((_, locs)) = methods.iter_mut().find(|(m, _)| *m == site.method) {
            if let Some(loc) = location {
                locs.push(loc);
            }
        } else {
            let mut locs = Vec::new();
            if let Some(loc) = location {
                locs.push(loc);
            }
            methods.push((site.method, locs));
        }
    }
    grouped
}

/// Builds the [`ExpectedContract`] for `controller_name` from
/// `controllers/<Name>.json` (checking the root project first, then resolved
/// package roots) and attaches matching call sites from `grouped_calls`.
fn expected_contract_for(
    controller_name: &str,
    grouped_calls: &mut BTreeMap<String, Vec<(String, Vec<String>)>>,
    project_root: &Path,
    package_roots: &BTreeMap<String, PathBuf>,
) -> Result<Option<ExpectedContract>, String> {
    let root_path = byard_project::controllers::path(project_root, controller_name);
    let found = match byard_project::controllers::read(&root_path) {
        Ok(Some(iface)) => Some((iface, None)),
        Ok(None) => {
            let mut pkg_found = None;
            for (pkg_name, pkg_root) in package_roots {
                let pkg_path = byard_project::controllers::path(pkg_root, controller_name);
                match byard_project::controllers::read(&pkg_path) {
                    Ok(Some(iface)) => {
                        let mut owned_pkg = String::with_capacity(pkg_name.len());
                        owned_pkg.push_str(pkg_name);
                        pkg_found = Some((iface, Some(owned_pkg)));
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => return Err(format!("{e}")),
                }
            }
            pkg_found
        }
        Err(e) => return Err(format!("{e}")),
    };
    let Some((interface, package)) = found else {
        return Ok(None);
    };
    let digest = byard_project::controllers::digest(&interface);
    let file = format!("{}/{controller_name}.json", byard_project::controllers::DIR);
    let calls = grouped_calls.remove(controller_name).unwrap_or_default();
    Ok(Some(ExpectedContract {
        interface,
        digest,
        file,
        package,
        calls,
    }))
}

/// Starts `"first"` process controllers (in parallel when there are several)
/// and constructs `"lazy"` ones before the window opens (RFC-0080 §14).
fn start_process_controllers(
    configs: Vec<ProcessControllerConfig>,
    program: &byard_compiler::resolve::ResolvedProgram,
    project_root: &Path,
    package_roots: &BTreeMap<String, PathBuf>,
) -> Result<(Vec<Arc<ProcessController>>, Vec<ControllerWatchEntry>), String> {
    if configs.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut grouped_calls = group_controller_calls(program);
    let parse_descriptor: DescriptorParser = Arc::new(byard_project::controllers::parse_json);
    let mut specs = Vec::with_capacity(configs.len());
    for cfg in configs {
        let expected =
            expected_contract_for(&cfg.name, &mut grouped_calls, project_root, package_roots)?;
        let start = match cfg.start {
            ControllerStart::First => StartMode::First,
            ControllerStart::Lazy => StartMode::Lazy,
        };
        let spec = ProcessSpec::new(
            cfg.name,
            cfg.run,
            project_root.to_path_buf(),
            start,
            env!("CARGO_PKG_VERSION").to_owned(),
            expected,
            Arc::clone(&parse_descriptor),
        );
        specs.push((spec, cfg.watch));
    }

    let first_count = specs
        .iter()
        .filter(|(spec, _)| spec.start == StartMode::First)
        .count();

    let results: Vec<StartOutcome> = if first_count > 1 {
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(specs.len());
            for (spec, watch) in specs {
                if spec.start == StartMode::First {
                    let handle = scope.spawn(move || ProcessController::start(spec));
                    handles.push((Ok(handle), watch));
                } else {
                    handles.push((Err(ProcessController::start(spec)), watch));
                }
            }
            handles
                .into_iter()
                .map(|(handle, watch)| {
                    let res = match handle {
                        Ok(h) => match h.join() {
                            Ok(r) => r,
                            Err(_) => Err(HandshakeError::Spawn(
                                "controller starter thread panicked".to_owned(),
                            )),
                        },
                        Err(r) => r,
                    };
                    (res, watch)
                })
                .collect()
        })
    } else {
        specs
            .into_iter()
            .map(|(spec, watch)| (ProcessController::start(spec), watch))
            .collect()
    };

    let mut controllers = Vec::with_capacity(results.len());
    let mut watch_entries = Vec::new();
    let mut first_err: Option<String> = None;
    for (res, watch) in results {
        match res {
            Ok(controller) => {
                if first_err.is_some() {
                    controller.shutdown();
                } else {
                    if !watch.is_empty() {
                        watch_entries.push(ControllerWatchEntry {
                            controller: Arc::clone(&controller),
                            watch,
                        });
                    }
                    controllers.push(controller);
                }
            }
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(format!("{err}"));
                }
            }
        }
    }
    if let Some(err) = first_err {
        for pc in &controllers {
            pc.shutdown();
        }
        return Err(err);
    }
    Ok((controllers, watch_entries))
}

/// Checks updated `.byd` views and `controllers/<Name>.json` contracts against
/// each live process controller without restarting any child process.
fn check_process_controller_reload(
    controllers: &[Arc<ProcessController>],
    file_override: Option<&Path>,
    project_root: &Path,
) -> Result<(), String> {
    let discover_target = file_override.unwrap_or(project_root);
    let (program, provider) = Manifest::discover(Some(discover_target))
        .and_then(|manifest| resolve_project(&manifest))
        .map_err(|e| format!("{e}"))?;
    let mut grouped_calls = group_controller_calls(&program);
    for pc in controllers {
        let expected = expected_contract_for(
            pc.name(),
            &mut grouped_calls,
            project_root,
            provider.resolved_roots(),
        )?;
        if let Err(mismatch) = pc.update_expected(expected) {
            return Err(format!("{mismatch}"));
        }
    }
    Ok(())
}

/// Debounce window for `[controllers.<Name>].watch` file events.
const CONTROLLER_WATCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(50);

/// One process controller and the paths watched to trigger its live restart.
struct ControllerWatchEntry {
    controller: Arc<ProcessController>,
    watch: Vec<PathBuf>,
}

/// Dedicated `notify` watcher for `[controllers.<Name>].watch` paths.
///
/// Dropping this handle stops the OS watcher, closes the event channel, and
/// joins the debounce thread cleanly.
struct ControllerWatcher {
    watcher: Option<notify::RecommendedWatcher>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ControllerWatcher {
    fn start(mut entries: Vec<ControllerWatchEntry>) -> Result<Self, notify::Error> {
        use notify::{EventKind, RecursiveMode};

        let (tx, rx) = crossbeam_channel::unbounded::<Vec<PathBuf>>();
        let mut watcher =
            notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
                if let Ok(event) = res
                    && matches!(
                        event.kind,
                        EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_)
                    )
                {
                    let paths: Vec<PathBuf> = event
                        .paths
                        .into_iter()
                        .filter(|p| !is_ignored_controller_path(p))
                        .collect();
                    if !paths.is_empty() {
                        let _ = tx.send(paths);
                    }
                }
            })?;

        let mut watched_targets: Vec<(PathBuf, RecursiveMode)> = Vec::new();
        for entry in &mut entries {
            for path in &mut entry.watch {
                if path.is_dir() {
                    register_watch_target(
                        &mut watcher,
                        &mut watched_targets,
                        path,
                        RecursiveMode::Recursive,
                    )?;
                } else if path.is_file() {
                    register_watch_target(
                        &mut watcher,
                        &mut watched_targets,
                        path,
                        RecursiveMode::NonRecursive,
                    )?;
                    if let Some(parent) = path.parent()
                        && parent.is_dir()
                    {
                        let _ = register_watch_target(
                            &mut watcher,
                            &mut watched_targets,
                            parent,
                            RecursiveMode::NonRecursive,
                        );
                    }
                } else if let Some(parent) = path.parent()
                    && parent.exists()
                {
                    let _ = register_watch_target(
                        &mut watcher,
                        &mut watched_targets,
                        parent,
                        RecursiveMode::NonRecursive,
                    );
                }
                *path = normalize_watch_path(path);
            }
        }

        let thread = std::thread::Builder::new()
            .name("byard-ctrl-watch".to_owned())
            .spawn(move || controller_watch_loop(&entries, &rx))
            .ok();

        Ok(Self {
            watcher: Some(watcher),
            thread,
        })
    }
}

impl Drop for ControllerWatcher {
    fn drop(&mut self) {
        // Drop the OS watcher first so its callback drops the channel sender
        // and wakes the debounce thread immediately.
        self.watcher = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn register_watch_target(
    watcher: &mut notify::RecommendedWatcher,
    registered: &mut Vec<(PathBuf, notify::RecursiveMode)>,
    path: &Path,
    mode: notify::RecursiveMode,
) -> Result<(), notify::Error> {
    use notify::Watcher as _;

    let norm = normalize_watch_path(path);
    if registered.iter().any(|(p, m)| *p == norm && *m == mode) {
        return Ok(());
    }
    watcher.watch(path, mode)?;
    registered.push((norm, mode));
    Ok(())
}

fn controller_watch_loop(
    entries: &[ControllerWatchEntry],
    rx: &crossbeam_channel::Receiver<Vec<PathBuf>>,
) {
    while let Ok(first_paths) = rx.recv() {
        let mut dirty = vec![false; entries.len()];
        if !mark_matching_controllers(entries, &first_paths, &mut dirty) {
            continue;
        }

        let mut deadline = std::time::Instant::now() + CONTROLLER_WATCH_DEBOUNCE;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(more_paths) => {
                    if mark_matching_controllers(entries, &more_paths, &mut dirty) {
                        deadline = std::time::Instant::now() + CONTROLLER_WATCH_DEBOUNCE;
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => break,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
            }
        }

        for (entry, changed) in entries.iter().zip(dirty) {
            if changed {
                entry.controller.restart();
            }
        }
    }
}

fn is_ignored_controller_path(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            std::path::Component::Normal(name)
                if name == ".byard"
                    || name == "target"
                    || name == ".git"
                    || name == "node_modules"
                    || name == "__pycache__"
        )
    })
}

fn normalize_watch_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    path.to_path_buf()
}

fn mark_matching_controllers(
    entries: &[ControllerWatchEntry],
    paths: &[PathBuf],
    dirty: &mut [bool],
) -> bool {
    let mut any = false;
    for raw in paths {
        if is_ignored_controller_path(raw) {
            continue;
        }
        let event_path = normalize_watch_path(raw);
        if is_ignored_controller_path(&event_path) {
            continue;
        }
        for (idx, entry) in entries.iter().enumerate() {
            if !dirty[idx] && entry.watch.iter().any(|w| event_path.starts_with(w)) {
                dirty[idx] = true;
                any = true;
            }
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reload that leaves the root alone (a manifest or seed-image edit, or
    /// here a change to a view the root never uses) keeps the root's theme
    /// tokens. It used to reset the environment `inject Theme as t` had bound
    /// `t` in without lowering the root again, and every `t.token` then
    /// resolved to nothing: the app drew without its colours.
    #[test]
    fn a_reload_that_leaves_the_root_alone_keeps_its_theme_tokens() {
        let parse = |src: &str| byard_compiler::parser::parse(src).views;
        let main = "View Main() {\n inject Theme as t\n \
                    Box #[bg: t.primary, width: 40, height: 40] {} }\n";
        let old = parse(&format!("{main}View Unused() {{ Text(\"a\") }}"));
        let new = parse(&format!("{main}View Unused() {{ Text(\"b\") }}"));
        let mut interp = Interpreter::new();
        interp.set_theme(byard_compiler::interp::theme::Theme::byard_base());
        interp.load_views(&old);
        let known: Vec<&str> = old.iter().map(|v| v.name.as_str()).collect();
        let mut tree = interp.lower_view(
            byard_compiler::parser::ast::root_view(&old).unwrap(),
            &known,
        );
        let paint = |interp: &mut Interpreter, tree: &[RenderNode]| {
            interp.tick();
            let mut frame = RenderFrame::new();
            interp.render(tree, &mut frame, 300.0, 200.0);
            frame
                .instances()
                .iter()
                .map(|b| b.color)
                .chain(frame.decorated().iter().map(|d| d.base.color))
                .collect::<Vec<_>>()
        };
        let before = paint(&mut interp, &tree);
        assert_eq!(before.len(), 1, "the primary box");
        if let Some(t) = reload_views(&mut interp, &old, &new.into()) {
            tree = t;
        }
        assert_eq!(paint(&mut interp, &tree), before);
    }

    fn views(name: &str) -> Vec<ViewDecl> {
        vec![ViewDecl {
            editions: std::sync::Arc::default(),
            helpers: std::sync::Arc::default(),
            records: std::sync::Arc::default(),
            consts: std::sync::Arc::default(),
            enums: std::sync::Arc::default(),
            private: false,
            name: byard_compiler::Symbol::intern(name),
            params: Vec::new(),
            body: Vec::new(),
            span: byard_compiler::Span::new(0, 0),
        }]
    }

    /// RFC-0006 **C1**. The indicator and the gate are one type precisely so
    /// they cannot disagree; these are the transitions that would let them.
    #[test]
    fn the_pending_flag_is_set_and_cleared_around_a_gated_reload() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut gate = PendingReload::new(Arc::clone(&flag));

        // Nothing waiting: no flag, nothing to take.
        assert!(!flag.load(Ordering::Relaxed));
        assert!(gate.take_if_released(false).is_none());
        assert!(!flag.load(Ordering::Relaxed));

        // A save lands mid-gesture.
        assert!(
            gate.defer(views("A"), ReloadKind::StructureIncompatible),
            "the first defer is a rising edge and must wake an idle loop"
        );
        assert!(flag.load(Ordering::Relaxed));

        // Still holding the pointer: the reload stays behind the gate and the
        // indicator stays up.
        assert!(gate.take_if_released(true).is_none());
        assert!(
            flag.load(Ordering::Relaxed),
            "the indicator must not clear while the reload is still waiting"
        );

        // Released: the reload comes out and the indicator goes down in the
        // same step.
        let taken = gate.take_if_released(false).expect("the deferred reload");
        assert_eq!(taken.0[0].name.as_str(), "A");
        assert!(
            !flag.load(Ordering::Relaxed),
            "the indicator must clear exactly where the reload is consumed"
        );
        assert!(gate.take_if_released(false).is_none());
    }

    #[test]
    fn a_second_defer_supersedes_the_first_and_is_not_a_second_rising_edge() {
        // Applying the older views afterwards would undo an edit the developer
        // has already made, the gate holds the *latest* save, like the
        // latest-wins channel feeding it.
        let flag = Arc::new(AtomicBool::new(false));
        let mut gate = PendingReload::new(Arc::clone(&flag));
        assert!(gate.defer(views("old"), ReloadKind::StructureIncompatible));
        assert!(
            !gate.defer(views("new"), ReloadKind::StructureIncompatible),
            "the indicator is already up; waking the loop again is noise"
        );
        let taken = gate.take_if_released(false).expect("the deferred reload");
        assert_eq!(taken.0[0].name.as_str(), "new");
        assert!(!flag.load(Ordering::Relaxed));
    }

    /// RFC-0030 §Q3. The budget is what every bar is drawn against, so where it
    /// came from has to be unambiguous, and a pinned value has to win, or
    /// pinning it in CI would do nothing.
    #[test]
    fn the_frame_budget_prefers_a_pin_then_the_display_then_says_it_guessed() {
        let pinned = crate::manifest::DevConfig {
            frame_budget_ns: Some(8_000_000),
            ..Default::default()
        };
        assert_eq!(
            resolve_budget(&pinned, Some(120_000)),
            (8_000_000, "byard.toml [dev] frame_budget")
        );

        // 120 Hz is 8.33ms. A tool that drew bars against 16.7ms here would
        // report a comfortable frame for one that visibly stutters.
        let (ns, source) = resolve_budget(&crate::manifest::DevConfig::default(), Some(120_000));
        assert_eq!(ns, 8_333_333);
        assert_eq!(source, "display refresh");

        let (ns, source) = resolve_budget(&crate::manifest::DevConfig::default(), Some(60_000));
        assert_eq!(ns, 16_666_666);
        assert_eq!(source, "display refresh");

        // No refresh rate reported: fall back, and *say so*, so a developer on
        // a 120 Hz panel is not quietly told their 12ms frame is comfortable.
        let (ns, source) = resolve_budget(&crate::manifest::DevConfig::default(), None);
        assert_eq!(ns, DEFAULT_FRAME_BUDGET_NS);
        assert!(source.contains("assumed"), "{source}");
        assert_eq!(
            resolve_budget(&crate::manifest::DevConfig::default(), Some(0)).0,
            DEFAULT_FRAME_BUDGET_NS,
            "a zero refresh rate is not a budget of infinity"
        );
    }

    fn dev_test_controller_bin() -> &'static Path {
        static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        BIN.get_or_init(|| {
            let exe_name = format!("byard-test-controller{}", std::env::consts::EXE_SUFFIX);
            if let Ok(exe) = std::env::current_exe()
                && let Some(dir) = exe.parent()
            {
                let direct = dir.join(&exe_name);
                if direct.is_file() {
                    return direct;
                }
                if let Some(parent) = dir.parent() {
                    let up = parent.join(&exe_name);
                    if up.is_file() {
                        return up;
                    }
                }
            }
            let status = match std::process::Command::new("cargo")
                .args(["build", "--locked", "-p", "byard-test-controller"])
                .status()
            {
                Ok(s) => s,
                Err(e) => panic!("failed to run cargo build for byard-test-controller: {e}"),
            };
            assert!(
                status.success(),
                "cargo build --locked -p byard-test-controller failed with {status}"
            );
            if let Ok(exe) = std::env::current_exe()
                && let Some(parent) = exe.parent().and_then(Path::parent)
            {
                let candidate = parent.join(&exe_name);
                if candidate.is_file() {
                    return candidate;
                }
            }
            panic!("built byard-test-controller but could not locate binary");
        })
        .as_path()
    }

    fn wait_for_stream_text(
        relay: &byard_core::relay::Relay,
        expected: &str,
        timeout: std::time::Duration,
    ) {
        let deadline = std::time::Instant::now() + timeout;
        let mut seen = Vec::new();
        loop {
            while let Some(msg) = relay.try_recv_io_result() {
                if let Ok(item) = msg.downcast::<byard_core::bridge::StreamItem>()
                    && let byard_core::bridge::HostValue::Str(text) = item.item
                {
                    if text == expected {
                        return;
                    }
                    seen.push(text);
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for stream item `{expected}`; saw {seen:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn dev_controller_watcher_restarts_on_watched_file_change() {
        let bin = dev_test_controller_bin();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir_name = format!("byard-dev-watch-{pid}-{nanos}");
        let dir = std::env::temp_dir().join(&dir_name);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            panic!("failed to create temp dir {}: {e}", dir.display());
        }
        let watched = dir.join("watched.txt");
        let unrelated = dir.join("unrelated.byd");
        let boot_counter = dir.join("boot.counter");
        if let Err(e) = std::fs::write(&watched, b"v1\n") {
            panic!("failed to write {}: {e}", watched.display());
        }
        if let Err(e) = std::fs::write(&unrelated, b"View Main() { Text(\"a\") }\n") {
            panic!("failed to write {}: {e}", unrelated.display());
        }

        let parse_descriptor: DescriptorParser = Arc::new(byard_project::controllers::parse_json);
        let spec = ProcessSpec::new(
            "TestCtrl".to_owned(),
            vec![
                format!("{}", bin.display()),
                "--boot-counter".to_owned(),
                format!("{}", boot_counter.display()),
            ],
            std::env::temp_dir().join(&dir_name),
            StartMode::First,
            env!("CARGO_PKG_VERSION").to_owned(),
            None,
            parse_descriptor,
        );
        let controller = match ProcessController::start(spec) {
            Ok(c) => c,
            Err(e) => panic!("failed to start ProcessController: {e}"),
        };

        let relay = match byard_core::relay::Relay::new() {
            Ok(r) => r,
            Err(e) => panic!("failed to create Relay: {e}"),
        };
        let handle = relay.io_handle();
        let tx = relay.io_result_sender();
        controller.attach(&handle, &tx);
        let ctx = byard_core::bridge::DispatchContext {
            handle: &handle,
            tx: &tx,
            continuation_id: 1,
            timed: false,
        };
        let mut args = Vec::new();
        let _stream_guard = controller.dispatch_stream(ctx, "status", &mut args);

        wait_for_stream_text(&relay, "boot-1", std::time::Duration::from_secs(10));

        let watch_entry = ControllerWatchEntry {
            controller: Arc::clone(&controller),
            watch: vec![normalize_watch_path(&watched)],
        };
        let mut dirty = [false];
        assert!(
            !mark_matching_controllers(
                std::slice::from_ref(&watch_entry),
                &[dir.join("unrelated.byd")],
                &mut dirty
            ),
            "unrelated .byd file must not match the controller watch list"
        );
        assert!(!dirty[0]);

        let file_monitor = match ControllerWatcher::start(vec![watch_entry]) {
            Ok(w) => w,
            Err(e) => panic!("failed to start ControllerWatcher: {e}"),
        };

        // Modify an unrelated .byd file first; it must not trigger a restart.
        if let Err(e) = std::fs::write(&unrelated, b"View Main() { Text(\"b\") }\n") {
            panic!("failed to update {}: {e}", unrelated.display());
        }
        // Now modify the watched file; the controller must restart once to boot-2.
        if let Err(e) = std::fs::write(&watched, b"v2\n") {
            panic!("failed to update {}: {e}", watched.display());
        }

        wait_for_stream_text(&relay, "boot-2", std::time::Duration::from_secs(10));

        let boot_text = match std::fs::read_to_string(&boot_counter) {
            Ok(t) => t,
            Err(e) => panic!("failed to read {}: {e}", boot_counter.display()),
        };
        assert_eq!(
            boot_text.trim(),
            "2",
            "expected exactly one restart after watched file change"
        );

        drop(file_monitor);
        controller.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
