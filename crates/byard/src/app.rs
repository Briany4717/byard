//! [`App`], the shipped-application entry point (RFC-0028 §2 registration).
//!
//! An app is a crate whose `main.rs` builds its controllers, hands them to the
//! engine, and points it at the `.byd` entry:
//!
//! ```no_run
//! # use byard::bridge::HostValue;
//! # #[byard::byard_controller]
//! # #[derive(Clone)]
//! # struct WeatherApi;
//! # #[byard::byard_controller]
//! # impl WeatherApi {
//! #     async fn forecast(&self, city: String) -> Result<HostValue, HostValue> {
//! #         Ok(HostValue::Str(city))
//! #     }
//! # }
//! # impl WeatherApi {
//! #     fn new() -> Self { Self }
//! # }
//! fn main() -> Result<(), byard::ByardError> {
//!     byard::App::new("src/main.byd")
//!         .title("Weather")
//!         .provide(WeatherApi::new())
//!         .run()
//! }
//! ```
//!
//! ## Why this is not `byard dev`
//!
//! `byard dev` exists to make a *change* visible: it watches the filesystem,
//! re-resolves the module graph on every save, paints an error overlay instead
//! of dying, and spins the event loop continuously so a file change appears
//! without the developer having to move the mouse. Every one of those is a
//! cost a shipped application should not pay, and the last one is a
//! battery-drain bug in a released app.
//!
//! `App` is the other half: read the entry once, open a window, and run the
//! loop in `Wait` mode so a static scene costs exactly zero frames. It is also
//! the only path that can register controllers at all, since the ones a given
//! app provides are Rust types the CLI binary has never heard of.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::interp::views::SharedViews;
use byard_compiler::parser::ast::ViewDecl;
use byard_core::RegistrationError;
use byard_core::bridge::{Controller, ControllerRegistry};
use byard_core::frame::{RenderFrame, TargetId};
use byard_core::relay::IoResult;
use byard_core::telemetry::trace::TraceWriter;
use byard_core::window::WindowViews;
use byard_project::ProjectError;
use byard_project::desktop::DesktopConfig;
use byard_project::extension::StandsIn;
use byard_project::words::Words;

use crate::report::{ByardErrorExt as _, CompileReport, Fault, FaultHook, FaultLog};
use byard_core::{
    ByardError, Engine, InputEvent, LogicRuntime, MemoryPressure, PlatformHost, PointerButton,
    PointerState, WindowSize,
};

/// Callback registered with [`App::on_memory_pressure`].
pub(crate) type MemoryPressureHook = Box<dyn FnMut(MemoryPressure) + Send + 'static>;

/// The size of the window of an app that gives none, in logical pixels.
pub(crate) const DEFAULT_SIZE: (u32, u32) = (1280, 720);

/// A Byard application: a `.byd` entry view, the controllers it may `inject`,
/// and the window it runs in.
pub struct App {
    pub(crate) entry: PathBuf,
    /// The stable identity this app's persistent state is filed under
    /// (RFC-0029 O5).
    ///
    /// Deliberately not the window title (presentation, and translated) and
    /// deliberately not the entry file's stem, which is `main` for almost
    /// every app and would file every shipped Byard app's `Store` in one
    /// directory. Defaults to the executable's own name, which is as stable as
    /// the binary itself, and is overridable with [`App::app_id`] for an app
    /// whose binary is renamed or shipped under several names.
    #[allow(
        clippy::struct_field_names,
        reason = "`app_id` is the domain term an app author writes; bare `id` would read as a handle"
    )]
    pub(crate) app_id: String,
    /// Where the saved data is, when not in the identity's own directory.
    data_dir: Option<PathBuf>,
    pub(crate) title: String,
    /// The window's, when the program said it.
    pub(crate) size: Option<(u32, u32)>,
    /// Whether the framework's own capabilities are registered
    /// ([`without_default_capabilities`](App::without_default_capabilities)).
    defaults: bool,
    /// The controllers the app provided, in the order it provided them.
    ///
    /// Kept apart from the framework's capabilities and combined only when the
    /// app runs ([`registry`](App::registry)). Building the registry as the
    /// chain went made every method that touched it (`app_id`, which re-keys
    /// `Store`; `without_default_capabilities`) discard whatever an earlier
    /// call had put there, so the chain's order changed what ran.
    pub(crate) provided: Vec<Arc<dyn Controller>>,
    /// What the app was given with [`App::with`], until it runs.
    pub(crate) extensions: Vec<Box<dyn byard_project::extension::Extension>>,
    /// What answers for controllers in their place, once an extension has said.
    pub(crate) stands_in: Option<StandsIn>,
    /// Controllers rejected for taking a reserved capability name (RFC-0029
    /// §7), reported by [`App::run`].
    ///
    /// Collected rather than returned from `provide`, because `provide` is a
    /// builder step and making it fallible would put a `?` in the middle of
    /// every app's `main` for a mistake almost no app makes. The failure still
    /// has to be loud, so it is held here and fails the run.
    reserved: Vec<&'static str>,
    /// Native views refused because their name was already registered
    /// (RFC-0039), reported by [`run`](App::run) for the same reason
    /// [`reserved`](Self::reserved) is: a builder step that returns `Self`
    /// cannot fail, and a name collision is too consequential to drop.
    duplicate_views: Vec<&'static str>,
    /// What the app shares with its native views ([`App::share`]).
    pub(crate) shared: byard_core::render::Shared,
    /// Whether the running app follows its project's files: see
    /// [`hot_reload`](App::hot_reload).
    hot_reload: bool,
    /// The language the program is in: see [`words`](App::words).
    pub(crate) words: Option<Arc<Words>>,
    /// Whether a tool may attach to the running app: see
    /// [`inspect`](App::inspect).
    #[cfg(feature = "inspect")]
    inspect: bool,
    /// Where to write a trace of every frame: see [`trace`](App::trace).
    trace: Option<PathBuf>,
    /// What else to do with a fault: see [`on_fault`](App::on_fault).
    pub(crate) on_fault: Option<FaultHook>,
    /// What the Rust half frees when memory is short: see
    /// [`on_memory_pressure`](App::on_memory_pressure).
    pub(crate) on_memory_pressure: Option<MemoryPressureHook>,
    /// The native half of `System`, for the apps that have it.
    pub(crate) system: Option<crate::system::Parts>,
    /// What `byard run` says of the project it is the program of.
    pub(crate) runs_as: Option<crate::command::RunsAs>,
    /// The views this app tells about its windows (RFC-0069 §1).
    views: WindowViews,
    #[cfg(all(target_os = "linux", feature = "wayland"))]
    on_wayland: crate::wayland::Extensions,
    /// The platform-view presenter, once the app registers a platform view
    /// (RFC-0069 §2). `None` is every app that uses none, and costs nothing:
    /// `byard_platform::views` is only instantiated inside `platform_view`.
    platform: Option<Box<dyn byard_core::render::PlatformPresenter>>,
}

/// The program a running app reloads into, and the watcher that sends it.
type Reloads =
    Arc<byard_compiler::interp::reload::LatestWins<byard_compiler::interp::reload::ParsedFile>>;

impl App {
    /// Register a main-thread Wayland extension (Linux, feature `wayland`).
    /// Startup fails if the app would run on winit.
    #[cfg(all(target_os = "linux", feature = "wayland"))]
    #[must_use]
    pub fn wayland(mut self, extension: impl crate::wayland::WaylandExtension) -> Self {
        self.on_wayland.push(extension);
        self
    }

    /// Starts an app rooted at `entry`: a project (its directory or its
    /// `byard.toml`), or a lone `.byd` file.
    ///
    /// A project runs exactly as `byard dev` runs it: its `[theme]` and
    /// declared fonts, every `.byd` beside the entry, and its packages. A lone
    /// file runs by itself in the built-in theme.
    ///
    /// When `entry` is not there, which is the case for an app built on one
    /// machine and run on another (its `CARGO_MANIFEST_DIR` stays behind),
    /// the project is looked for beside the executable, where `byard bundle`
    /// puts it: `project/` next to it, `../Resources/project/` inside a
    /// macOS `.app`, or `../share/<executable name>/project/` in a Linux
    /// prefix.
    #[must_use]
    pub fn new(entry: impl AsRef<Path>) -> Self {
        let entry = locate_project(entry.as_ref(), std::env::current_exe().ok().as_deref());
        let title = entry
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Byard")
            .to_string();
        let app_id = executable_name().unwrap_or_else(|| title.clone());
        Self {
            entry,
            // The framework's own capabilities (RFC-0029 §7) are on, so
            // `inject Http as http` works in an app that provided nothing.
            defaults: true,
            provided: Vec::new(),
            extensions: Vec::new(),
            stands_in: None,
            app_id,
            data_dir: None,
            title,
            size: None,
            reserved: Vec::new(),
            duplicate_views: Vec::new(),
            shared: byard_core::render::Shared::new(),
            hot_reload: false,
            words: None,
            #[cfg(feature = "inspect")]
            inspect: false,
            trace: None,
            on_fault: None,
            on_memory_pressure: None,
            system: crate::system::OF_AN_APP,
            runs_as: None,
            views: WindowViews::new(),
            #[cfg(all(target_os = "linux", feature = "wayland"))]
            on_wayland: crate::wayland::Extensions::default(),
            platform: None,
        }
    }

    /// Writes a trace of every frame to `path`: the logic thread's scopes,
    /// the render thread's and the GPU's passes, as `byard dev --trace`
    /// does. Open it in Perfetto, `chrome://tracing` or speedscope. The file
    /// is valid at every instant, so a run that is killed keeps its trace.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), byard::ByardError> {
    /// let trace = std::env::var_os("APP_TRACE");
    /// let app = byard::App::new(env!("CARGO_MANIFEST_DIR"));
    /// match trace { Some(path) => app.trace(path), None => app }.run()
    /// # }
    /// ```
    #[must_use]
    pub fn trace(mut self, path: impl Into<PathBuf>) -> Self {
        self.trace = Some(path.into());
        self
    }

    /// Calls `hook` for each [`Fault`] of the running program: something it
    /// did that has no right answer, such as a division by zero or an index
    /// past the end of a list. The program carries on either way, and the
    /// fault is printed to stderr either way; the hook is for an app that
    /// also wants to count them or send them somewhere. Each place in the
    /// source faults once until the program is reloaded.
    ///
    /// The hook runs on the thread that runs the program, between two frames,
    /// so it must not block.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), byard::ByardError> {
    /// byard::App::new(env!("CARGO_MANIFEST_DIR"))
    ///     .on_fault(|fault| eprintln!("report: {fault}"))
    ///     .run()
    /// # }
    /// ```
    #[must_use]
    pub fn on_fault(mut self, hook: impl FnMut(&Fault) + Send + 'static) -> Self {
        self.on_fault = Some(Box::new(hook));
        self
    }

    /// Registers a Rust callback to run when the operating system reports
    /// memory pressure (`Moderate` or `Critical`), after the engine trims its
    /// internal caches and mounted `on memory_pressure` view handlers run.
    ///
    /// Use it to evict or shrink Rust-side caches that the view tree does not
    /// own directly.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), byard::ByardError> {
    /// byard::App::new(env!("CARGO_MANIFEST_DIR"))
    ///     .on_memory_pressure(|level| eprintln!("pressure: {level}"))
    ///     .run()
    /// # }
    /// ```
    #[must_use]
    pub fn on_memory_pressure(mut self, hook: impl FnMut(MemoryPressure) + Send + 'static) -> Self {
        self.on_memory_pressure = Some(Box::new(hook));
        self
    }

    /// Follows the project's files while the app runs: editing a `.byd`, the
    /// manifest or its theme applies to the open window, as under
    /// `byard dev`, with the app's own Rust (its controllers, native views
    /// and shaders) linked in. A program that stops compiling is reported on
    /// standard error and the last one that compiled keeps running.
    ///
    /// For development: a shipped app has no project beside it to follow.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), byard::ByardError> {
    /// let dev = std::env::args().any(|a| a == "--dev");
    /// byard::App::new(env!("CARGO_MANIFEST_DIR")).hot_reload(dev).run()
    /// # }
    /// ```
    #[must_use]
    pub const fn hot_reload(mut self, on: bool) -> Self {
        self.hot_reload = on;
        self
    }

    /// Lets a tool attach to the running app (RFC-0077): Iris, a test or a
    /// script sees what the app draws, where each element is written and
    /// which view instance drew it, and what changes from frame to frame.
    /// The app listens on a local endpoint only the user who started it can
    /// open, and lists itself where those tools look.
    ///
    /// Until a tool watches, the app records nothing and its logic thread is
    /// never woken for it. For development: a shipped app should leave it
    /// off. Needs the `inspect` feature, which is what keeps every app that
    /// does not use it free of the server.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), byard::ByardError> {
    /// let dev = cfg!(debug_assertions);
    /// byard::App::new(env!("CARGO_MANIFEST_DIR"))
    ///     .hot_reload(dev)
    ///     .inspect(dev)
    ///     .run()
    /// # }
    /// ```
    #[cfg(feature = "inspect")]
    #[must_use]
    pub const fn inspect(mut self, on: bool) -> Self {
        self.inspect = on;
        self
    }

    /// Drops the framework's built-in capabilities, so a view can `inject`
    /// only what the app provides (RFC-0029 §7 opt-out).
    ///
    /// For an app that owns its whole I/O story, or one auditing exactly what
    /// its views can reach. It does **not** free up the reserved names:
    /// [`provide`](Self::provide) still refuses them, so an app replacing the
    /// built-in HTTP stack names its own controller something else. What this
    /// buys is that `inject Http as http` then fails loudly as unresolved,
    /// rather than silently reaching a capability the app meant to remove.
    #[must_use]
    pub fn without_default_capabilities(mut self) -> Self {
        self.defaults = false;
        self
    }

    /// Sets the identity this app's persistent state is filed under
    /// (RFC-0029 O5), defaulting to the executable's name.
    ///
    /// Set it when the binary may be renamed, or shipped under more than one
    /// name, and its saved state should follow the *app* rather than the file.
    /// Changing it points the app at a different store, so it is a decision
    /// about data, not about presentation, which is why it is separate from
    /// [`title`](Self::title).
    #[must_use]
    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.app_id = app_id.into();
        self
    }

    /// Keeps what `Store` saves in `dir`, and not in the directory of the app's
    /// identity ([`data_dir`](crate::data_dir)).
    ///
    /// For an app that travels with its data, and for a test or a shot, which
    /// then neither reads what the user saved nor leaves anything behind.
    #[must_use]
    pub fn data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(dir.into());
        self
    }

    /// Where the project is: what [`new`](Self::new) was given, or the copy
    /// `byard bundle` put beside the executable when that is not there. For an
    /// app whose Rust half reads files of its own project.
    #[must_use]
    pub fn project_dir(&self) -> &Path {
        &self.entry
    }

    /// Sets the window title (defaults to the entry file's stem).
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the initial window size in logical pixels.
    #[must_use]
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = Some((width, height));
        self
    }

    /// Registers `controller` as an ambient provider, so `inject T as x`
    /// inside the view resolves a handle to it (RFC-0028 §3).
    ///
    /// A controller whose `type_name()` is one of the framework's reserved
    /// capability names (`Http`, `Json`, `Store`, `Timer`, RFC-0029 §7) is
    /// **rejected**, and [`run`](Self::run) fails saying so. Allowing the
    /// shadow would mean `inject Http as http` meaning different things in
    /// different apps, and a `byld` file that reads correctly against the
    /// documentation while doing something else entirely.
    ///
    /// The rejection is unconditional, and in particular
    /// [`without_default_capabilities`](Self::without_default_capabilities)
    /// does **not** lift it: that method controls which built-ins are
    /// *registered*, not which names exist. An app that wants its own HTTP
    /// stack gives it a name of its own (`MyHttp`) and injects that.
    #[must_use]
    pub fn provide<C: Controller + 'static>(mut self, controller: C) -> Self {
        let name = controller.type_name();
        if byard_core::cap::is_reserved(name) {
            self.reserved.push(name);
            return self;
        }
        self.provided.push(Arc::new(controller));
        self
    }

    /// Shares `value` with the app's native views: a view takes it in
    /// [`NativeView::attach`](byard_core::render::NativeView::attach) with
    /// `cx.shared::<T>()` (RFC-0077 §7). One value per type; sharing a type
    /// again replaces the first.
    ///
    /// For a view that draws what another part of the app computes, such as
    /// frames rendered on a thread of the app's own. A view's data still
    /// comes from byld through its props, and its I/O through a controller.
    #[must_use]
    pub fn share<T: std::any::Any + Send + Sync>(mut self, value: Arc<T>) -> Self {
        self.shared.insert(value);
        self
    }

    /// Shows the program in the language `words` says, now and each time that
    /// changes, with its state kept.
    ///
    /// The views are written in one language, and a [`Catalog`] has what each
    /// of their texts is in another. A text it does not have stays as it is
    /// written, and so do those of packages. What the Rust half says is its own
    /// to translate: [`Catalog::get`] has the same words for it.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), byard::ByardError> {
    /// use std::sync::Arc;
    ///
    /// let spanish = [
    ///     ("Save", "Guardar"),
    ///     ("{files.len} files", "{files.len} archivos"),
    /// ];
    /// let words = Arc::new(byard::Words::new(Some(Arc::new(
    ///     spanish.into_iter().collect(),
    /// ))));
    /// byard::App::new("src/main.byd").words(&words).run()
    /// # }
    /// ```
    ///
    /// [`Catalog`]: crate::Catalog
    /// [`Catalog::get`]: crate::Catalog::get
    #[must_use]
    pub fn words(mut self, words: &Arc<Words>) -> Self {
        self.words = Some(Arc::clone(words));
        self
    }

    /// Registers a native view so `byld` can name it as an element
    /// (RFC-0039).
    ///
    /// ```no_run
    /// # use byard::render::{Layout, NativeView, RenderCtx};
    /// # #[byard::native_view(name = "Sparkline")]
    /// # #[derive(Default)]
    /// # struct Sparkline {
    /// #     #[prop]
    /// #     data: Vec<f32>,
    /// # }
    /// # impl NativeView for Sparkline {
    /// #     fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
    /// # }
    /// # fn main() -> Result<(), byard::ByardError> {
    /// byard::App::new("src/main.byd")
    ///     .native_view::<Sparkline>()
    ///     .run()
    /// # }
    /// ```
    ///
    /// The view is compiled into this binary, so the call site in `byld` is a
    /// direct one and the widget draws at intrinsic speed. Registering two
    /// views under one name is refused and [`run`](Self::run) says so: which
    /// widget appears must not depend on the order two `register` calls
    /// happened to run in.
    #[must_use]
    pub fn native_view<V: byard_core::render::NativeViewMeta>(mut self) -> Self {
        if !byard_core::render::registry::register::<V>() {
            self.duplicate_views.push(V::INFO.name);
        }
        self
    }

    /// Registers a platform view so `byld` can name it as an element
    /// (RFC-0069 §2): the Rust half of an OS view Byard places but never
    /// draws.
    ///
    /// Declared in `byard.toml` under `[platform_views]`, with the same keys
    /// `[native_views]` takes, so `byard check` and the editor know it without
    /// linking the Rust. Registering two views under one name is refused and
    /// [`run`](Self::run) says so, as for native views.
    ///
    /// ```no_run
    /// # use byard::render::{Host, PlatformView, PlatformViewError};
    /// # #[byard::platform_view(name = "WebView")]
    /// # #[derive(Default)]
    /// # struct WebView {}
    /// # impl PlatformView for WebView {
    /// #     fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
    /// #         Ok(())
    /// #     }
    /// # }
    /// # fn main() -> Result<(), byard::ByardError> {
    /// byard::App::new("src/main.byd")
    ///     .platform_view::<WebView>()
    ///     .run()
    /// # }
    /// ```
    #[must_use]
    pub fn platform_view<V: byard_core::render::PlatformViewMeta>(mut self) -> Self {
        if !byard_core::render::platform::register::<V>() {
            self.duplicate_views.push(V::INFO.name);
        }
        if self.platform.is_none() {
            let shared = byard_platform::PlatformViewsShared::new();
            self.views
                .add(byard_platform::PlatformViews::new(shared.clone()));
            self.platform = Some(Box::new(shared));
        }
        self
    }

    /// Registers a view that is told about the window it is drawn in
    /// (RFC-0069 §1).
    ///
    /// A view that draws through the engine is told of its window through the
    /// frame. A view that draws in the window itself (the Rust half of an
    /// embedded OS view, a video layer, a map SDK) or a controller that wants
    /// to place something in it needs the window's handle: to share a texture
    /// with it, anchor a share sheet to it, ask the platform for its own view
    /// of the world. This registers such a view, which [`run`](App::run) then
    /// tells, when its window is made, and tells it is going, before the
    /// window is dropped.
    ///
    /// The view is not `Send`: it is told on the thread that owns the window,
    /// the main thread, which is the thread a [`WindowContext`](byard_core::window::WindowContext)
    /// is borrowed on. A controller reaches a window by its `as` name with
    /// [`byard::on_main`](crate::on_main) instead. The view is `Default`, and
    /// the app makes one when it registers it.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), byard::ByardError> {
    /// #[derive(Default)]
    /// struct WebView;
    /// impl byard::WindowView for WebView {
    ///     fn window_attached(&mut self, _window: &byard::WindowContext<'_>) {}
    ///     fn window_destroyed(&mut self, _window: &byard::WindowContext<'_>) {}
    /// }
    /// byard::App::new("src/main.byd")
    ///     .window_view::<WebView>()
    ///     .run()
    /// # }
    /// ```
    #[must_use]
    pub fn window_view<V: byard_core::window::WindowView + Default + 'static>(mut self) -> Self {
        self.views.add(V::default());
        self
    }

    /// Registers a shader of the app's own, so a native view can draw
    /// through it (RFC-0039).
    ///
    /// ```no_run
    /// # use byard::render::{Layout, NativeView, RenderCtx, Shader, Lane};
    /// # struct MapTiles;
    /// # impl Shader for MapTiles {
    /// #     const NAME: &'static str = "MapTiles";
    /// #     type Instance = [f32; 4];
    /// #     fn lanes() -> &'static [Lane] { &[] }
    /// #     fn wgsl() -> &'static str { "" }
    /// # }
    /// # #[byard::native_view(name = "Map")]
    /// # #[derive(Default)]
    /// # struct Map {
    /// #     #[prop]
    /// #     zoom: f32,
    /// # }
    /// # impl NativeView for Map {
    /// #     fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
    /// # }
    /// # fn main() -> Result<(), byard::ByardError> {
    /// byard::App::new("src/main.byd")
    ///     .shader::<MapTiles>()
    ///     .native_view::<Map>()
    ///     .run()
    /// # }
    /// ```
    ///
    /// The engine builds the pipeline when the window opens. A shader that
    /// does not compile is reported there, by name.
    #[must_use]
    pub fn shader<S: byard_core::render::Shader>(self) -> Self {
        byard_core::render::register_shader::<S>();
        self
    }

    /// What `inject` resolves against: the framework's capabilities (unless
    /// dropped), keyed to the app's identity, then the app's own controllers.
    /// A provided controller of a name already there replaces it, so the last
    /// provider wins.
    pub(crate) fn registry(&self) -> ControllerRegistry {
        let registry = if self.defaults {
            byard_core::cap::default_registry(&self.app_id)
        } else {
            ControllerRegistry::new()
        };
        self.register_controllers(registry)
    }

    fn register_controllers(&self, mut registry: ControllerRegistry) -> ControllerRegistry {
        if let Some(dir) = self.data_dir.as_deref().filter(|_| self.defaults) {
            registry.insert(Arc::new(byard_core::cap::Store::in_dir(dir)));
        }
        for controller in &self.provided {
            registry.insert(Arc::clone(controller));
        }
        registry
    }

    fn compiled_shared_with_words(
        words: Option<&Arc<Words>>,
        mut shared: byard_core::render::Shared,
    ) -> byard_core::render::Shared {
        fn table_from(words: &Words) -> Option<Arc<byard_platform::aot::words::Table>> {
            let catalog = words.catalog()?;
            let mut table = byard_platform::aot::words::Table::from_entries(catalog.iter());
            if let Some(locale) = catalog
                .locale()
                .and_then(|l| byard_core::i18n::Locale::parse(&l.to_tag()))
            {
                table = table.with_locale(locale);
            }
            for (key, forms) in catalog.plurals() {
                let mut rebuilt = byard_core::i18n::PluralForms::new(forms.other());
                if let Some(t) = forms.zero() {
                    rebuilt = rebuilt.with_zero(t);
                }
                if let Some(t) = forms.one() {
                    rebuilt = rebuilt.with_one(t);
                }
                if let Some(t) = forms.two() {
                    rebuilt = rebuilt.with_two(t);
                }
                if let Some(t) = forms.few() {
                    rebuilt = rebuilt.with_few(t);
                }
                if let Some(t) = forms.many() {
                    rebuilt = rebuilt.with_many(t);
                }
                table = table.with_plural(key, rebuilt);
            }
            Some(Arc::new(table))
        }
        if let Some(words) = words {
            let slot = Arc::new(byard_platform::aot::words::Slot::new(table_from(words)));
            let weak = Arc::downgrade(words);
            let target = Arc::clone(&slot);
            words.on_change(move || {
                let next = weak.upgrade().and_then(|w| table_from(&w));
                target.replace(next);
            });
            shared.insert(slot);
        }
        shared
    }

    /// Builds a headless runtime for a compiled window model with the
    /// controllers and shared native resources registered on this builder.
    /// Contract checks run before the runtime or any surface is created.
    ///
    /// # Errors
    ///
    /// Returns a registration or contract error if startup validation fails.
    pub fn compiled_windows_runtime<P: byard_platform::aot::WindowProgram>(
        self,
        program: P,
        services: ControllerRegistry,
        relay: &byard_core::relay::Relay,
    ) -> Result<byard_platform::aot::WindowRuntime<P>, ByardError> {
        self.check_registrations()?;
        let registry = self.register_controllers(if self.defaults {
            services
        } else {
            ControllerRegistry::new()
        });
        byard_platform::aot::check_contracts(program.contracts(), &registry)?;
        let shared = Self::compiled_shared_with_words(self.words.as_ref(), self.shared);
        let dispatcher = byard_core::bridge::Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        );
        Ok(
            byard_platform::aot::WindowRuntime::new_with_shared(program, shared)
                .with_dispatcher(dispatcher),
        )
    }

    /// Runs a compiled window model with the controllers and shared native
    /// resources registered on this builder. Pass the generated module's
    /// `APP`, `program()` and `services()`. The module supplies the window
    /// declarations, service permissions and assets. Interpreter hooks and
    /// source watching are not used; [`App::words`](Self::words) is applied
    /// to translatable views at startup and on live changes.
    ///
    /// # Errors
    ///
    /// Returns a registration, contract or platform error if startup fails.
    pub fn run_compiled_windows<P: byard_platform::aot::WindowProgram + Send + 'static>(
        self,
        mut app: byard_platform::aot::App,
        program: P,
        services: ControllerRegistry,
    ) -> Result<(), ByardError> {
        self.check_registrations()?;
        let registry = self.register_controllers(if self.defaults {
            services
        } else {
            ControllerRegistry::new()
        });
        if let Some(size) = self.size {
            app.size = size;
        }
        let shared = Self::compiled_shared_with_words(self.words.as_ref(), self.shared);
        app.run_windows_with_shared(program, registry, shared)
    }

    /// Refuses a set of registrations [`run`](Self::run) could not honour: a
    /// controller under a reserved name, or two native views under one name.
    pub(crate) fn check_registrations(&self) -> Result<(), ByardError> {
        if !self.reserved.is_empty() {
            // Deduplicated, because two controllers rejected for the same name
            // is one problem stated twice, and sorted so the message does not
            // depend on registration order.
            let mut reserved = self.reserved.clone();
            reserved.sort_unstable();
            reserved.dedup();
            return Err(ByardError::Registration(
                RegistrationError::ReservedControllers(
                    reserved.into_iter().map(str::to_string).collect(),
                ),
            ));
        }
        if !self.duplicate_views.is_empty() {
            let mut names = self.duplicate_views.clone();
            names.sort_unstable();
            names.dedup();
            return Err(ByardError::Registration(RegistrationError::DuplicateViews(
                names.into_iter().map(str::to_string).collect(),
            )));
        }
        Ok(())
    }

    /// Opens the window and runs until it closes.
    ///
    /// # Errors
    ///
    /// - [`ByardError::Project`] if the project cannot be read: no manifest,
    ///   one that does not parse, a dependency that cannot be resolved.
    /// - [`ByardError::Compile`] if its views do not compile. The diagnostics
    ///   are printed to stderr first, as `byard check` prints them, with the
    ///   source line and the suggestion, and the error is the one-line
    ///   summary under them.
    /// - [`ByardError::Registration`] if a controller or a native view was
    ///   registered under a name it may not have.
    /// - [`ByardError::Io`] if the trace file cannot be created.
    /// - Whatever engine/platform error initialisation or the event loop
    ///   produces; [`ByardError::Platform`] means the window, the surface or
    ///   the event loop failed, and little else.
    pub fn run(mut self) -> Result<(), ByardError> {
        let inside = crate::is_inside();
        #[cfg(not(all(unix, feature = "inside")))]
        if inside {
            return Err(ByardError::Platform(
                "this program was built without the `inside` feature of `byard`, and so is not \
                 shown in the panel of another"
                    .into(),
            ));
        }
        #[cfg(all(unix, feature = "inside"))]
        if let Some(entry) = crate::inside::project().filter(|_| inside && self.runs_as.is_none()) {
            self = self.guest(entry);
        }
        if !inside {
            self.answer_arguments();
        }
        // First, before the watcher, the relays or the host start a thread
        // (RFC-0072 §4).
        byard_core::telemetry::limit_heap_arenas();
        self.check_registrations()?;
        if crate::controllers::maybe_describe(&self.provided)? {
            return Ok(());
        }
        let words = self.words.as_deref();
        let provided = Some(self.provided.as_slice());
        let program = load_program_and_previews(&self.entry, words, provided, self.check())
            .map(|(program, _)| program)
            .map_err(announced)?;
        self.extend(&program.assets, program.desktop.as_deref())?;
        self.run_program(program, None)
    }

    /// What finds the errors that keep the project from running, besides those
    /// that keep it from being read.
    fn check(&self) -> Option<byard_project::live::Check> {
        self.runs_as.as_ref().map(|project| project.check)
    }

    /// Runs an already loaded program, optionally selecting a generated root.
    pub(crate) fn run_program(
        self,
        program: Program,
        root_name: Option<String>,
    ) -> Result<(), ByardError> {
        match self.prepare(program, root_name)? {
            #[cfg(all(unix, feature = "inside"))]
            Some((_, host)) if crate::is_inside() => crate::inside::serve(host),
            Some((launch, host)) => launch.run(host),
            None => Ok(()),
        }
    }

    /// Everything before a window: how to open it, and what runs in it. `None`
    /// when a running instance of the app took this launch.
    fn prepare(
        self,
        program: Program,
        root_name: Option<String>,
    ) -> Result<Option<(Launch, Host)>, ByardError> {
        let Program {
            views,
            theme,
            http,
            system,
            desktop: _,
            opens,
            click,
            icon,
            bundle_id,
            single_instance,
            assets,
            source_map,
            #[cfg(feature = "inspect")]
            place,
            #[cfg(feature = "process-controllers")]
            process_controllers,
        } = program;
        let executable = executable_name();
        let project = self.runs_as.as_ref().map(|project| project.name.as_str());
        let name = project.or(executable.as_deref());
        let window_id = window_id(bundle_id.as_deref(), name);
        // Only with `system`: an app that did not ask for it forwards nothing,
        // and a second launch simply starts a second window.
        // In a panel it is as many as there are panels.
        let alone = single_instance && !crate::is_inside();
        let lock = match self.system.filter(|_| alone) {
            Some(parts) => match parts.claim(&window_id) {
                None => return Ok(None),
                lock => lock,
            },
            None => None,
        };
        let reloads = self.follow_changes()?;
        let mut registry = self.registry();
        #[cfg(feature = "process-controllers")]
        for pc in process_controllers {
            registry.insert(pc);
        }
        byard_core::cap::configure_http(&mut registry, http.base_url.as_deref(), &http.hosts);
        byard_core::cap::configure_system(&mut registry, &system.open_schemes);
        let trace = self.trace.as_deref().map(trace_to).transpose()?;

        let (width, height) = self.size.unwrap_or(DEFAULT_SIZE);
        // Wait mode: a shipped app redraws when something changed, and the
        // frame waker is what tells it that something did, including a
        // controller reply arriving with no input behind it (RFC-0029 §2).
        #[allow(clippy::cast_precision_loss)]
        let (w0, h0) = (width as f32, height as f32);
        let shape = root_name
            .as_deref()
            .and_then(|name| views.iter().find(|v| v.name.as_str() == name))
            .map_or_else(
                || byard_compiler::surfaces::surface_shape(&views),
                |root| byard_compiler::surfaces::surface_shape_of(&views, root),
            );
        let host = Host {
            root_name,
            engine: None,
            views,
            theme: Some(theme),
            assets,
            registry,
            stands_in: self.stands_in.map(|one| one.who),
            width_bits: Arc::new(AtomicU32::new(w0.to_bits())),
            height_bits: Arc::new(AtomicU32::new(h0.to_bits())),
            reloads,
            words: self.words.as_ref().map(Arc::clone),
            trace,
            faults: FaultLog {
                source_map,
                hook: self.on_fault,
            },
            on_memory_pressure: self.on_memory_pressure,
            shared: self.shared,
            #[cfg(feature = "inspect")]
            inspect: self.inspect.then(|| crate::inspect::Inspect::new(place)),
            #[cfg(feature = "inspect")]
            tap: crate::inspect::Tap::default(),
            mods: byard_core::KeyModifiers::default(),
            clicks: byard_core::ClickCount::default(),
            multi: shape.is_multi(),
            title: self.title.clone(),
            app_id: window_id.clone(),
            open_schemes: system.open_schemes,
            initial_open: opens,
            pending_notification_clicks: click.into_iter().collect(),
            platform: self.platform,
            system_dark: None,
            reduced_motion: false,
            early: None,
            clipboard: None,
            icons_drawn: None,
        };
        let launch = Launch {
            title: self.title.clone(),
            window_id,
            size: (width, height),
            has_panel: shape.has_panel,
            icon,
            // The views this app told about windows, so the host can hand the
            // window a view is drawn in when its window is made (RFC-0069 §1).
            views: self.views,
            #[cfg(all(target_os = "linux", feature = "wayland"))]
            extensions: self.on_wayland,
            system: self.system,
            lock,
        };
        Ok(Some((launch, host)))
    }

    /// Project edits and language switches publish to the same reload queue.
    fn follow_changes(&self) -> Result<Option<Reloads>, ByardError> {
        let reloads = if self.hot_reload {
            Some(self.follow_project()?)
        } else {
            self.words.as_ref().map(|_| Reloads::default())
        };
        if let (Some(words), Some(reloads)) = (&self.words, &reloads) {
            self.follow_words(words, reloads)?;
        }
        Ok(reloads)
    }

    /// Starts watching the project, and returns where its re-read program
    /// arrives. The watcher lives as long as the process, as under
    /// `byard dev`.
    fn follow_project(&self) -> Result<Reloads, ByardError> {
        let manifest = byard_project::manifest::Manifest::discover(Some(&self.entry))?;
        let (_, provider) = byard_project::deps::resolve_project(&manifest)?;
        let paths = byard_project::live::watch_paths(&manifest, &provider);
        let reloads: Reloads = Arc::default();
        // Images the app draws are decoded by the engine, which a running app
        // already re-reads when they change; only the program is followed here.
        let (assets, _ignored) = crossbeam_channel::unbounded();
        let mut project = self.reader(&manifest);
        let mut files = manifest.watch_files;
        if let Some(one) = &self.stands_in {
            project = project.beside(one.file.as_deref(), &one.read_again);
            files.extend(one.file.as_deref().map(PathBuf::from));
        }
        let watcher = byard_compiler::interp::reload::start_watcher(
            &paths,
            &files,
            Arc::clone(&reloads),
            assets,
            move || project.read(),
        )
        .map_err(|e| ByardError::Platform(format!("hot reload: {e}")))?;
        std::mem::forget(watcher);
        Ok(reloads)
    }

    /// What reads the project of `manifest` again while the app runs.
    fn reader(&self, manifest: &byard_project::manifest::Manifest) -> byard_project::live::Reader {
        byard_project::live::Reader::new(Some(&self.entry))
            .since(manifest)
            .checked(self.check())
            .in_words(self.words.as_ref())
    }

    /// Sends the program to `reloads` each time `words` changes, in the new ones.
    fn follow_words(&self, words: &Words, reloads: &Reloads) -> Result<(), ByardError> {
        let manifest = byard_project::manifest::Manifest::discover(Some(&self.entry))?;
        let project = std::sync::Mutex::new(self.reader(&manifest));
        let reloads = Arc::clone(reloads);
        words.on_change(move || {
            let mut project = project
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            reloads.publish(project.read());
        });
        Ok(())
    }
}

/// The trace file at `path`, or which file could not be made and why.
pub(crate) fn trace_to(path: &Path) -> Result<TraceWriter, ByardError> {
    TraceWriter::create(path).map_err(|source| ByardError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// How [`App::run`] starts the window host, once the program is loaded.
struct Launch {
    title: String,
    window_id: String,
    size: (u32, u32),
    has_panel: bool,
    icon: Cow<'static, [u8]>,
    views: WindowViews,
    #[cfg(all(target_os = "linux", feature = "wayland"))]
    extensions: crate::wayland::Extensions,
    /// The native half of `System`, and with it what a later launch of the app
    /// finds.
    system: Option<crate::system::Parts>,
    lock: Option<crate::system::Lock>,
}

impl Launch {
    /// Runs `host` on the backend this session gives the program: the Wayland
    /// shell backend in a Wayland session, winit otherwise (RFC-0068 §8).
    fn run(self, host: Host) -> Result<(), ByardError> {
        let (width, height) = self.size;
        if let byard_platform::Backend::Shell {
            windows_only,
            connection,
        } = byard_platform::choose_backend(self.has_panel)
        {
            // On a Wayland session every surface of the program runs on the
            // Wayland shell backend (RFC-0068 §8): windows are xdg_toplevels,
            // and a menu of a window is an xdg_popup of it, which winit cannot
            // make. Without one (X11) the program runs on winit as before.
            let mut shell = byard_platform::ShellHost::new(self.title, self.window_id)
                .with_size(width, height)
                .with_window_views(self.views);
            #[cfg(all(target_os = "linux", feature = "wayland"))]
            {
                shell = shell.with_extensions(self.extensions);
            }
            if windows_only {
                shell = shell.windows_only();
            }
            if let Some(conn) = connection {
                shell = shell.with_connection(conn);
            }
            // The same `System` the winit host is given below: on a Wayland
            // session this is the only host the program runs on.
            if let Some(parts) = self.system {
                shell = parts.shell(shell, self.lock);
            }
            return shell.run(host);
        }
        if self.has_panel {
            // A `Panel` needs a Wayland session (RFC-0068 §3). On Linux the
            // shell backend is always built, so running it says what is
            // missing the way it always has; elsewhere the build has no shell
            // backend at all.
            #[cfg(target_os = "linux")]
            {
                let shell = byard_platform::ShellHost::new(self.title, self.window_id)
                    .with_window_views(self.views);
                #[cfg(feature = "wayland")]
                let shell = shell.with_extensions(self.extensions);
                return shell.run(host);
            }
            #[cfg(not(target_os = "linux"))]
            {
                drop(host);
                return Err(ByardError::Platform(byard_platform::panels_not_built()));
            }
        }
        #[cfg(all(target_os = "linux", feature = "wayland"))]
        if !self.extensions.is_empty() {
            return Err(ByardError::Platform("App::wayland needs a Wayland session. This program has no Panel and would run on winit.".into()));
        }
        let mut window = byard_platform::WinitHost::new(self.title, width, height)
            .with_app_id(self.window_id)
            .with_icon(self.icon)
            .with_window_views(self.views);
        if let Some(parts) = self.system {
            window = parts.window(window, self.lock);
        }
        window.run(host)
    }
}

/// The id the app's window carries, which a Linux desktop matches to the
/// app's `.desktop` file, icon and window rules (RFC-0045): `[bundle] id`
/// when the manifest sets one, or else `dev.byard.<executable name>`, so two
/// apps that are not bundled still differ.
fn window_id(bundle_id: Option<&str>, exe: Option<&str>) -> String {
    match (bundle_id, exe) {
        (Some(id), _) => id.to_string(),
        (None, Some(exe)) => format!("dev.byard.{exe}"),
        (None, None) => "dev.byard.Byard".to_string(),
    }
}

/// Where the project an app runs is: `entry` when it is there, or else the
/// copy `byard bundle` put beside the executable `exe`.
fn locate_project(entry: &Path, exe: Option<&Path>) -> PathBuf {
    if entry.exists() {
        return entry.to_path_buf();
    }
    let Some(dir) = exe.and_then(Path::parent) else {
        return entry.to_path_buf();
    };
    // The Linux layout keeps it under `share/<executable name>/`, so that
    // place is the one that needs the name; it is last, after the two that
    // do not.
    let shared = exe
        .and_then(Path::file_name)
        .map(|name| Path::new("../share").join(name).join("project"));
    [dir.join("project"), dir.join("../Resources/project")]
        .into_iter()
        .chain(shared.map(|rel| dir.join(rel)))
        .find(|candidate| candidate.join("byard.toml").is_file())
        .unwrap_or_else(|| entry.to_path_buf())
}

/// The picture at `path` as its file has it, once its header says it is one: its
/// pixels are the window's to make.
fn read_icon(path: &Path) -> image::ImageResult<Vec<u8>> {
    let picture = std::fs::read(path)?;
    image::ImageReader::new(std::io::Cursor::new(&picture))
        .with_guessed_format()?
        .into_dimensions()?;
    Ok(picture)
}

/// What [`load_program`] reads from a project.
pub(crate) struct Program {
    /// The app's icon as its file has it: the project's, or Byard's when it names none.
    pub(crate) icon: Cow<'static, [u8]>,
    pub(crate) views: Vec<ViewDecl>,
    pub(crate) theme: byard_compiler::interp::theme::Theme,
    /// The `[http]` origins, for the built-in `Http` (RFC-0029).
    pub(crate) http: byard_project::manifest::HttpConfig,
    /// The `[system]` schemes, for the built-in `System` (RFC-0073 §5).
    pub(crate) system: byard_project::manifest::SystemConfig,
    /// The `[desktop]` table, for the app's extensions (RFC-0083 §3).
    pub(crate) desktop: Option<Arc<DesktopConfig>>,
    /// URLs and files the system started the app with (RFC-0073 §6), when the
    /// bundle handles any: the arguments of a launch from a link or a file.
    pub(crate) opens: Vec<byard_core::OpenItem>,
    /// The id of a notification whose click started the app (RFC-0073 §5),
    /// from the launch argument Windows gives a toast.
    pub(crate) click: Option<String>,
    /// `[bundle] id`, the id the app's window carries when it names one.
    pub(crate) bundle_id: Option<String>,
    /// Whether a second launch forwards its arguments to the running instance.
    pub(crate) single_instance: bool,
    /// The project's directory, where a relative path to a picture or an icon
    /// is looked for; a lone file's own directory.
    pub(crate) assets: PathBuf,
    /// The files the program's spans point into, for a diagnostic found after
    /// loading (a view that lowers with errors) to be drawn with its source.
    pub(crate) source_map: byard_compiler::resolve::SourceMap,
    /// Where the project is, for an inspect server (RFC-0077 §1).
    #[cfg(feature = "inspect")]
    pub(crate) place: crate::inspect::Place,
    /// Process controllers started from `byard.toml` `[controllers]`
    /// (RFC-0080 §14).
    #[cfg(feature = "process-controllers")]
    pub(crate) process_controllers: Vec<Arc<byard_core::bridge::process::ProcessController>>,
}

/// Prints a [`ByardError::Compile`]'s diagnostics, as `byard check` would, and
/// returns the error unchanged; any other error passes through.
///
/// What `run` and `shot` map their load through, so the report is printed once,
/// at the edge, and the error that travels up is the one line that goes under
/// it (RFC-0043 Q2).
pub(crate) fn announced(error: ByardError) -> ByardError {
    if let Some(report) = error.as_compile() {
        report.eprint();
    }
    error
}

/// Reads the program an app runs and the theme it runs in, the same way
/// `byard dev` does (RFC-0008, RFC-0022).
///
/// `entry` is a `.byd` file, or a project: its directory or its `byard.toml`.
/// A project brings its `[theme]`, its declared fonts, every `.byd` beside the
/// entry, and its packages; a lone file brings itself and the built-in theme,
/// exactly as it always did.
///
/// A shipped app with a broken view has nothing to fall back on, so a program
/// that does not compile fails here with its diagnostics rather than opening
/// a window onto nothing. (`byard dev` is the one that keeps going.)
pub(crate) fn load_program(entry: &Path) -> Result<Program, ByardError> {
    // A running app draws no preview (RFC-0077 §7): they are dropped here,
    // right after the program is read.
    load_program_and_previews(entry, None, None, None).map(|(program, _)| program)
}

/// [`load_program`], with the project's previews (RFC-0077 §7), for a shot of
/// one of them. One in which `check` finds an error is not loaded.
pub(crate) fn load_program_and_previews(
    entry: &Path,
    words: Option<&Words>,
    provided: Option<&[Arc<dyn Controller>]>,
    check: Option<byard_project::live::Check>,
) -> Result<(Program, Vec<byard_compiler::preview::Preview>), ByardError> {
    let mut manifest = byard_project::manifest::Manifest::discover(Some(entry))?;
    manifest.words = words.and_then(Words::catalog);
    let (mut program, packages) = byard_project::deps::resolve_project(&manifest)?;
    if let Some(check) = check {
        program.errors = check(&program, &manifest);
    }
    // A warning is told by `byard check`; it does not stop an app from opening.
    if program.errors.iter().any(|e| !e.is_warning()) {
        return Err(ByardError::compile(CompileReport::new(
            program.errors,
            program.source_map,
        )));
    }
    if program.views.is_empty() {
        return Err(ByardError::compile(declares_no_view(program.source_map)));
    }
    let manifest_path = manifest.project_root.join("byard.toml");
    check_declared_views(&manifest.native_views, &manifest_path, false)?;
    check_declared_views(&manifest.platform_views, &manifest_path, true)?;
    #[cfg(feature = "process-controllers")]
    let process_controllers = if let Some(provided) = provided {
        prepare_controllers(
            provided,
            std::mem::take(&mut manifest.controllers),
            &program,
            &manifest.project_root,
            packages.resolved_roots(),
        )?
    } else {
        Vec::new()
    };
    #[cfg(not(feature = "process-controllers"))]
    if let Some(provided) = provided {
        prepare_controllers(
            provided,
            std::mem::take(&mut manifest.controllers),
            &program,
            &manifest.project_root,
            packages.resolved_roots(),
        )?;
    }
    let icon = match &manifest.icon {
        Some(path) => Cow::Owned(read_icon(path).map_err(|e| {
            ByardError::project(ProjectError::Manifest {
                path: manifest_path,
                line: None,
                message: format!(
                    "byard.toml: [project] `icon` {} could not be read as an image: {e}",
                    path.display()
                ),
            })
        })?),
        None => Cow::Borrowed(byard_project::icon::WINDOW),
    };
    // Where a tool finds the project (RFC-0077 §1). Its directory is also
    // where assets are looked for, so the place keeps a copy of its own.
    #[cfg(feature = "inspect")]
    let place = {
        let (entry, source_dir) = (manifest.entry_from_root(), manifest.source_dir());
        crate::inspect::Place::new(
            manifest.name,
            manifest.project_root.clone(),
            entry,
            source_dir,
        )
    };
    let program_previews = program.previews;
    let loaded = Program {
        #[cfg(feature = "inspect")]
        place,
        #[cfg(feature = "process-controllers")]
        process_controllers,
        icon,
        views: program.views,
        theme: manifest.theme,
        assets: manifest.project_root,
        http: manifest.http,
        system: manifest.system,
        desktop: manifest.desktop,
        opens: if manifest.bundle.handles_anything() {
            open_items_from_arguments()
        } else {
            Vec::new()
        },
        click: notification_click_from_arguments(),
        single_instance: manifest.bundle.is_single_instance(),
        bundle_id: manifest.bundle.id,
        source_map: program.source_map,
    };
    Ok((loaded, program_previews))
}

/// Validates controller conflicts and contracts and starts any configured
/// process controllers (RFC-0080 §4, §14).
#[cfg(feature = "process-controllers")]
fn prepare_controllers(
    provided: &[Arc<dyn Controller>],
    configured: Vec<byard_project::manifest::ProcessControllerConfig>,
    program: &byard_compiler::resolve::ResolvedProgram,
    project_root: &Path,
    package_roots: &std::collections::BTreeMap<String, PathBuf>,
) -> Result<Vec<Arc<byard_core::bridge::process::ProcessController>>, ByardError> {
    crate::controllers::check_no_conflicts(provided, &configured)?;
    crate::controllers::check_contracts(provided, program, project_root, package_roots)?;
    if configured.is_empty() {
        return Ok(Vec::new());
    }
    crate::controllers::start_process_controllers(configured, program, project_root, package_roots)
}

/// Validates controller conflicts and contracts and rejects `[controllers]`
/// when the `process-controllers` feature is disabled (RFC-0080 §4, §14).
#[cfg(not(feature = "process-controllers"))]
fn prepare_controllers(
    provided: &[Arc<dyn Controller>],
    configured: Vec<byard_project::manifest::ProcessControllerConfig>,
    program: &byard_compiler::resolve::ResolvedProgram,
    project_root: &Path,
    package_roots: &std::collections::BTreeMap<String, PathBuf>,
) -> Result<(), ByardError> {
    crate::controllers::check_no_conflicts(provided, &configured)?;
    crate::controllers::check_contracts(provided, program, project_root, package_roots)?;
    if let Some(first) = configured.into_iter().next() {
        let message = format!(
            "byard.toml declares [controllers.{}], but this binary was built without \
             the `process-controllers` feature; add \
             `features = [\"process-controllers\"]` to `byard` in Cargo.toml",
            first.name
        );
        return Err(ByardError::Registration(
            RegistrationError::ProcessController(Box::new(byard_core::ProcessControllerError {
                name: first.name,
                message,
            })),
        ));
    }
    Ok(())
}

/// The URLs and files in this process's arguments: a link with a scheme, or an
/// existing path, which is how a system starts an app for a double-clicked file
/// or a clicked link on Windows and Linux (RFC-0073 §6). Flags are left alone.
fn open_items_from_arguments() -> Vec<byard_core::OpenItem> {
    byard_core::OpenItem::from_args(std::env::args().skip(1))
}

/// The prefix Windows puts before the id in a toast's launch text (RFC-0073
/// §5), so a click that starts the app is found again in its arguments.
const NOTIFICATION_CLICK_PREFIX: &str = "byard-notification:";

/// The id of the notification whose click started this app, if one did.
fn notification_click_from_arguments() -> Option<String> {
    notification_click_from_args(std::env::args().skip(1))
}

/// [`notification_click_from_arguments`] over any arguments, so a test can
/// say them.
fn notification_click_from_args(args: impl IntoIterator<Item = String>) -> Option<String> {
    args.into_iter()
        .filter(|arg| !arg.starts_with('-'))
        .find_map(|arg| {
            arg.strip_prefix(NOTIFICATION_CLICK_PREFIX)
                .map(str::to_string)
        })
}

/// A program with nothing to run, as a diagnostic: it is anchored to the start
/// of the entry file (the first one in the map), so it names the file like any
/// other, rather than being a message with nowhere to point (RFC-0043 §3).
pub(crate) fn declares_no_view(source_map: byard_compiler::resolve::SourceMap) -> CompileReport {
    CompileReport::new(
        vec![byard_compiler::CompileError::Project {
            span: byard_compiler::Span::new(0, 0),
            message: "the program declares no `View`".to_string(),
        }],
        source_map,
    )
}

/// The `PlatformHost` half: owns the `Engine`, forwards OS input, and starts
/// the logic thread once the surface exists.
pub(crate) struct Host {
    root_name: Option<String>,
    engine: Option<Engine>,
    views: Vec<ViewDecl>,
    /// The project's theme, fonts included (RFC-0022, RFC-0034): taken by the
    /// logic thread when it starts.
    theme: Option<byard_compiler::interp::theme::Theme>,
    /// The project's directory (see [`Program::assets`]).
    assets: PathBuf,
    registry: ControllerRegistry,
    /// What answers for controllers in their place, until the program starts.
    stands_in: Option<Box<dyn byard_compiler::interp::eval::StandIn>>,
    width_bits: Arc<AtomicU32>,
    height_bits: Arc<AtomicU32>,
    /// Where a re-read program arrives, when the app follows its project.
    reloads: Option<Reloads>,
    /// Active translation catalog shared with the logic thread for RTL direction.
    words: Option<Arc<Words>>,
    /// The trace every frame is written to, when the app was asked for one.
    trace: Option<byard_core::telemetry::trace::TraceWriter>,
    /// What to do with the program's faults: taken by the logic thread when it
    /// starts.
    faults: FaultLog,
    /// Optional Rust memory-pressure callback: taken by the logic thread when
    /// it starts.
    on_memory_pressure: Option<MemoryPressureHook>,
    /// What the app shares with its native views: taken by the logic thread
    /// when it starts.
    shared: byard_core::render::Shared,
    /// The inspect server, when the app asked for one (RFC-0077): started with
    /// the engine, dropped when the app exits, which tells every tool `bye`.
    #[cfg(feature = "inspect")]
    inspect: Option<crate::inspect::Inspect>,
    /// What a tool that watches telemetry is fed (RFC-0077 §6): the
    /// channel, the meter of presented frames, and when the last one was.
    #[cfg(feature = "inspect")]
    tap: crate::inspect::Tap,
    /// The modifier keys held now, stamped onto the events this host creates
    /// (RFC-0041 §2).
    mods: byard_core::KeyModifiers,
    /// Consecutive presses, so every pointer event carries its click count
    /// (RFC-0069 §10c).
    clicks: byard_core::ClickCount,
    /// Whether the program writes `Window` (RFC-0068): it opens its windows as
    /// the program asks, each a surface of the engine.
    multi: bool,
    /// The title a window with no `title` has: the app's.
    title: String,
    /// The id the app's windows carry, which is also the namespace of a panel
    /// that names none (RFC-0068 §3).
    app_id: String,
    /// URLs and files this launch was started with (RFC-0073 §6), delivered
    /// once the engine is up.
    initial_open: Vec<byard_core::OpenItem>,
    /// `[system] open_schemes`, kept so a bridge arriving after the registry
    /// was configured reconfigures `System` with both.
    open_schemes: Vec<String>,
    /// Notification clicks that arrived before the engine was up (a click
    /// that relaunched the app, RFC-0073 §5), delivered once it is.
    pending_notification_clicks: Vec<String>,
    /// The platform-view presenter, when the app registered a platform view
    /// (RFC-0069 §2).
    platform: Option<Box<dyn byard_core::render::PlatformPresenter>>,
    /// Whether the system is dark, when it has said so: the first frame is
    /// drawn in it.
    system_dark: Option<bool>,
    /// Whether the person asked the system for less motion.
    reduced_motion: bool,
    /// The engine, from when its pool was first needed until it begins.
    early: Option<Engine>,
    /// The clipboard the program has in place of the system's: taken by the
    /// logic thread when it starts.
    clipboard: Option<Box<dyn byard_core::Clipboard>>,
    /// Who is told which icons are on the graphics card, for a host with none.
    icons_drawn: Option<crossbeam_channel::Sender<u64>>,
}

impl PlatformHost for Host {
    fn on_exit(&mut self) {
        // The tools are told `bye` while the engine still runs.
        #[cfg(feature = "inspect")]
        {
            self.inspect = None;
        }
        self.engine = None;
        self.early = None;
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
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let logical = (
            size.width as f32 / size.scale_factor as f32,
            size.height as f32 / size.scale_factor as f32,
        );
        self.begin(engine, waker, logical)?;
        Ok(())
    }

    fn on_start(&mut self, waker: byard_core::relay::FrameWaker) -> Result<(), ByardError> {
        let engine = self.make_engine()?;
        self.begin(engine, waker, (0.0, 0.0))?;
        Ok(())
    }

    fn on_resize(&mut self, surface: byard_core::SurfaceId, size: WindowSize) {
        if self.multi {
            if let Some(engine) = self.engine.as_mut() {
                engine.resize_surface(surface, size.width, size.height, size.scale_factor);
            }
            self.push_resized(surface, size);
            return;
        }
        if let Some(engine) = self.engine.as_mut() {
            engine.on_resize(size.width, size.height, size.scale_factor);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let w = size.width as f32 / size.scale_factor as f32;
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let h = size.height as f32 / size.scale_factor as f32;
            self.width_bits.store(w.to_bits(), Ordering::Relaxed);
            self.height_bits.store(h.to_bits(), Ordering::Relaxed);
            engine.wake_logic();
        }
    }

    fn on_safe_insets(&mut self, surface: byard_core::SurfaceId, insets: byard_core::SafeInsets) {
        self.push_on(
            surface,
            byard_core::EventKind::SafeInsets,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Insets(insets)),
        );
    }

    fn window_drag_at(&self, surface: byard_core::SurfaceId, x: f32, y: f32) -> bool {
        self.engine
            .as_ref()
            .and_then(|engine| engine.latest_frame_for(surface))
            .is_some_and(|frame| frame.starts_window_drag(x, y))
    }

    fn on_redraw_round(&mut self, surfaces: &[byard_core::SurfaceId]) -> Result<(), ByardError> {
        // The first frame has mounted the tree, so its `on open` and
        // `on notification_click` handlers can take what this launch was
        // started with.
        self.deliver_initial_events();
        match self.engine.as_mut() {
            Some(engine) => engine.render_surfaces(surfaces),
            None => Ok(()),
        }
    }

    #[cfg(all(target_os = "linux", feature = "wayland"))]
    fn redraw_with_hook(
        &mut self,
        ids: &[byard_core::SurfaceId],
        hook: &mut dyn FnMut(byard_core::SurfaceId),
    ) -> Result<(), ByardError> {
        self.deliver_initial_events();
        if let Some(engine) = self.engine.as_mut() {
            engine.render_with_hook(ids, hook)?;
        }
        Ok(())
    }
    fn on_screens(&mut self, screens: Vec<byard_core::ScreenInfo>) {
        self.push_on(
            byard_core::SurfaceId::MAIN,
            byard_core::EventKind::Screens,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Screens(screens)),
        );
    }

    fn take_presented(&mut self) -> Option<Vec<byard_core::SurfaceId>> {
        self.engine.as_mut().map(Engine::take_presented)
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
        self.push_on(
            surface,
            byard_core::EventKind::MenuCommand,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Menu(command)),
        );
    }

    fn on_surface_created(
        &mut self,
        instance: &wgpu::Instance,
        surface: byard_core::SurfaceId,
        wgpu_surface: wgpu::Surface<'static>,
        size: WindowSize,
        transparent: bool,
    ) -> Result<(), ByardError> {
        let Some(engine) = self.engine.as_mut() else {
            return Ok(());
        };
        if engine.has_surface() {
            engine.add_surface(
                surface,
                wgpu_surface,
                size.width,
                size.height,
                size.scale_factor,
                transparent,
            )?;
        } else {
            // The first window of the program is the engine's first surface.
            pollster::block_on(engine.attach_first_surface(
                instance,
                surface,
                wgpu_surface,
                (size.width, size.height, size.scale_factor),
                transparent,
            ))?;
        }
        // The size the platform gave it, which the program draws it at.
        self.push_resized(surface, size);
        Ok(())
    }

    fn on_surface_destroyed(&mut self, surface: byard_core::SurfaceId) {
        if let Some(engine) = self.engine.as_mut() {
            engine.drop_surface(surface);
        }
    }

    fn frame_version(&self, surface: byard_core::SurfaceId) -> Option<u64> {
        self.engine
            .as_ref()?
            .latest_frame_for(surface)
            .map(|f| f.version())
    }

    fn on_surface_visibility(
        &mut self,
        surface: byard_core::SurfaceId,
        visibility: byard_core::SurfaceVisibility,
    ) {
        if let Some(engine) = self.engine.as_mut() {
            engine.set_surface_visibility(surface, visibility);
        }
    }

    fn next_release_deadline(&self) -> Option<std::time::Instant> {
        self.engine.as_ref()?.next_release_deadline()
    }

    fn release_idle_surfaces(&mut self, now: std::time::Instant) {
        if let Some(engine) = self.engine.as_mut() {
            engine.release_idle_surfaces(now);
        }
    }

    fn on_surface_close(&mut self, surface: byard_core::SurfaceId) {
        self.push_on(
            surface,
            byard_core::EventKind::CloseRequest,
            (0.0, 0.0),
            (0.0, 0.0),
            None,
        );
    }

    fn on_popup_done(&mut self, surface: byard_core::SurfaceId) {
        self.push_on(
            surface,
            byard_core::EventKind::PopupDone,
            (0.0, 0.0),
            (0.0, 0.0),
            None,
        );
    }

    fn on_redraw(&mut self, surface: byard_core::SurfaceId) -> Result<(), ByardError> {
        self.deliver_initial_events();
        let Some(engine) = self.engine.as_mut() else {
            return Ok(());
        };
        if self.multi {
            return engine.render_surface(surface);
        }
        engine.render_latest()?;
        #[cfg(feature = "inspect")]
        let tapped = self.tap.wants_frames();
        #[cfg(not(feature = "inspect"))]
        let tapped = false;
        if self.trace.is_none() && !tapped {
            return Ok(());
        }
        let render = byard_core::telemetry::drain_samples();
        let logic = engine.latest_cpu_telemetry();
        if let Some(trace) = self.trace.as_mut() {
            trace.write_frame(logic.as_ref(), &render);
        }
        #[cfg(feature = "inspect")]
        if tapped {
            self.tap.on_frame(engine, logic.as_ref(), &render);
        }
        Ok(())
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
        let kind = match state {
            PointerState::Pressed => byard_core::EventKind::PointerDown,
            PointerState::Released => byard_core::EventKind::PointerUp,
        };
        let payload =
            (button == PointerButton::Right).then_some(byard_core::InputPayload::Bool(true));
        let time = now_ms();
        let clicks = match state {
            PointerState::Pressed => self.clicks.press(time, (x, y)),
            PointerState::Released => self.clicks.count(),
        };
        let mut event = byard_core::InputEvent::new(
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
        self.push_event(event);
    }

    fn on_open(&mut self, item: byard_core::OpenItem) {
        self.push_on(
            byard_core::SurfaceId::MAIN,
            byard_core::EventKind::Open,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Open(item)),
        );
    }

    fn on_system_bridge(&mut self, bridge: Arc<dyn byard_core::cap::system::SystemBridge>) {
        byard_core::cap::configure_system_with(
            &mut self.registry,
            &self.open_schemes,
            Some(bridge),
        );
    }

    fn on_notification_click(&mut self, id: String) {
        if self.engine.is_none() {
            self.pending_notification_clicks.push(id);
            return;
        }
        self.push_notification_click(&id);
    }

    fn follow_system_settings(&mut self, work: byard_core::bridge::BoxFuture<'static, ()>) {
        // The engine's pool, before there is a window for the engine to draw
        // in. When it cannot be made, making the engine again says why.
        if let Ok(engine) = Engine::without_surface() {
            engine.io_handle().spawn(work);
            self.early = Some(engine);
        }
    }

    fn on_reduced_motion(&mut self, reduced: bool) {
        // Asked again each time a window comes to the front, so most answers
        // are the one there was.
        if std::mem::replace(&mut self.reduced_motion, reduced) == reduced {
            return;
        }
        self.push(
            byard_core::EventKind::ReducedMotion,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Bool(reduced)),
        );
    }

    fn on_system_scheme(&mut self, dark: bool) {
        self.system_dark = Some(dark);
        self.push(
            byard_core::EventKind::SystemScheme,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Bool(dark)),
        );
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
        self.push_event(event);
    }

    fn on_cursor_moved(&mut self, surface: byard_core::SurfaceId, x: f32, y: f32) {
        self.push_on(
            surface,
            byard_core::EventKind::PointerMove,
            (x, y),
            (0.0, 0.0),
            None,
        );
    }

    fn on_modifiers(&mut self, mods: byard_core::KeyModifiers) {
        self.mods = mods;
    }

    fn on_window_focus(&mut self, surface: byard_core::SurfaceId, focused: bool) {
        self.push_on(
            surface,
            byard_core::EventKind::WindowFocus,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Bool(focused)),
        );
    }

    fn on_key(
        &mut self,
        surface: byard_core::SurfaceId,
        key: &str,
        pressed: bool,
        physical: byard_core::PhysicalKey,
        repeat: bool,
    ) {
        let kind = if pressed {
            byard_core::EventKind::KeyDown
        } else {
            byard_core::EventKind::KeyUp
        };
        let payload = Some(byard_core::InputPayload::Key(key.to_string()));
        let mut event = byard_core::InputEvent::new(
            surface,
            kind,
            (0.0, 0.0),
            (0.0, 0.0),
            payload,
            now_ms(),
            self.mods,
        );
        event.physical = physical;
        event.repeat = repeat;
        self.push_event(event);
    }

    fn on_unnamed_key(
        &mut self,
        surface: byard_core::SurfaceId,
        pressed: bool,
        physical: byard_core::PhysicalKey,
        repeat: bool,
    ) {
        let kind = if pressed {
            byard_core::EventKind::KeyDown
        } else {
            byard_core::EventKind::KeyUp
        };
        let mut event = byard_core::InputEvent::new(
            surface,
            kind,
            (0.0, 0.0),
            (0.0, 0.0),
            None,
            now_ms(),
            self.mods,
        );
        event.physical = physical;
        event.repeat = repeat;
        self.push_event(event);
    }

    fn on_text(&mut self, surface: byard_core::SurfaceId, text: &str) {
        let payload = Some(byard_core::InputPayload::Key(text.to_string()));
        self.push_on(
            surface,
            byard_core::EventKind::TextInput,
            (0.0, 0.0),
            (0.0, 0.0),
            payload,
        );
    }

    fn on_ime(&mut self, surface: byard_core::SurfaceId, event: byard_core::ImeEvent) {
        if let (Some(engine), Some(mut input)) = (self.engine.as_ref(), event.into_input(now_ms()))
        {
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
        if let Some(engine) = self.engine.as_ref() {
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
        if let Some(engine) = self.engine.as_ref() {
            engine.push_access_request_for(surface, &request, now_ms());
        }
    }

    fn on_scroll(&mut self, surface: byard_core::SurfaceId, dx: f32, dy: f32, x: f32, y: f32) {
        self.push_on(
            surface,
            byard_core::EventKind::Scroll,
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
        self.push_on(
            surface,
            byard_core::EventKind::Wheel,
            (x, y),
            (dx, dy),
            Some(byard_core::InputPayload::Wheel { phase, precise }),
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
        self.push_on(
            surface,
            byard_core::EventKind::Pinch,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Pinch { scale, phase }),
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
        self.push_on(
            surface,
            byard_core::EventKind::Rotate,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Rotate { angle, phase }),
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
        self.push_on(
            surface,
            byard_core::EventKind::Swipe,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::InputPayload::Swipe {
                direction,
                phase,
                progress,
            }),
        );
    }

    fn on_smart_zoom(&mut self, surface: byard_core::SurfaceId, x: f32, y: f32) {
        self.push_on(
            surface,
            byard_core::EventKind::SmartZoom,
            (x, y),
            (0.0, 0.0),
            Some(byard_core::InputPayload::SmartZoom { at: (x, y) }),
        );
    }

    fn on_drag_entered(&mut self, surface: byard_core::SurfaceId, data: byard_core::DropData) {
        let at = data.at;
        self.push_on(
            surface,
            byard_core::EventKind::DragOver,
            at,
            (0.0, 0.0),
            Some(byard_core::InputPayload::Drop(data)),
        );
    }

    fn on_drag_left(&mut self, surface: byard_core::SurfaceId) {
        self.push_on(
            surface,
            byard_core::EventKind::DragLeave,
            (0.0, 0.0),
            (0.0, 0.0),
            None,
        );
    }

    fn on_drop(&mut self, surface: byard_core::SurfaceId, data: byard_core::DropData) {
        let at = data.at;
        self.push_on(
            surface,
            byard_core::EventKind::Drop,
            at,
            (0.0, 0.0),
            Some(byard_core::InputPayload::Drop(data)),
        );
    }

    fn on_window_moved(&mut self, surface: byard_core::SurfaceId, x: f64, y: f64) {
        #[allow(clippy::cast_possible_truncation)]
        let at = (x as f32, y as f32);
        self.push_on(
            surface,
            byard_core::EventKind::WindowPosition,
            at,
            (0.0, 0.0),
            None,
        );
    }

    fn take_drag_out(&mut self) -> Option<byard_core::DragOutRequest> {
        self.engine.as_ref().and_then(Engine::take_drag_out)
    }

    fn on_memory_pressure(&mut self, level: MemoryPressure) {
        if let Some(engine) = self.engine.as_mut() {
            engine.on_memory_pressure(level);
        }
    }
}

impl Host {
    /// The engine, with no surface yet: the one whose pool is at work already,
    /// or a new one.
    fn make_engine(&mut self) -> Result<Engine, ByardError> {
        self.early.take().map_or_else(Engine::without_surface, Ok)
    }

    /// Everything that follows making the engine: the waker, the controllers,
    /// the logic thread. The same for a program of one window, which has its
    /// surface already, and for one of several, which has none yet.
    #[allow(clippy::too_many_lines, reason = "one step after another of a start")]
    fn begin(
        &mut self,
        mut engine: Engine,
        waker: byard_core::relay::FrameWaker,
        logical: (f32, f32),
    ) -> Result<(), ByardError> {
        engine.set_frame_waker(waker);
        // RFC-0069 §3: the OS views are moved inside the transaction that
        // presents the frame. Without a platform view there is no presenter
        // and the engine presents exactly as before.
        let has_platform = self.platform.is_some();
        if let Some(presenter) = self.platform.take() {
            engine.set_platform_presenter(presenter);
        }
        self.width_bits
            .store(logical.0.to_bits(), Ordering::Relaxed);
        self.height_bits
            .store(logical.1.to_bits(), Ordering::Relaxed);

        // Built before the logic thread starts, because `inject` resolves at
        // lower time: a handle provided after the view was lowered would be
        // invisible to the view that asked for it (RFC-0028 §3).
        let dispatcher = engine.dispatcher(std::mem::take(&mut self.registry));
        let stands_in = self.stands_in.take();
        let views = std::mem::take(&mut self.views);
        let root_name = self.root_name.take();
        let theme = self.theme.take();
        let assets = std::mem::take(&mut self.assets);
        let width_bits = Arc::clone(&self.width_bits);
        let height_bits = Arc::clone(&self.height_bits);
        let reloads = self.reloads.take();
        let words = self.words.take();
        if let Some(queue) = &reloads {
            queue.wake_on_change(engine.input_sender());
        }
        let title = self.title.clone();
        let app_id = self.app_id.clone();
        let clipboard = self.clipboard.take();
        // An icon goes with each frame until it is known to have arrived.
        let (drawn, icons) = crossbeam_channel::unbounded();
        engine.set_vector_ack_sender(crossbeam_channel::Sender::clone(&drawn));
        self.icons_drawn = Some(drawn);
        let faults = std::mem::take(&mut self.faults);
        let on_memory_pressure = self.on_memory_pressure.take();
        let shared = std::mem::take(&mut self.shared);
        let system_dark = self.system_dark;
        let reduced_motion = self.reduced_motion;

        // Without a host the views stay placeholders, drawn by the window.
        let platform_channels = (has_platform && byard_platform::HOSTS_PLATFORM_VIEWS)
            .then(|| (engine.platform_change_sender(), engine.input_sender()));
        #[cfg(feature = "inspect")]
        let inspected = self
            .inspect
            .as_mut()
            .and_then(|inspect| inspect.start(&engine));
        #[cfg(feature = "inspect")]
        if let Some((channel, _)) = &inspected {
            self.tap.attach(channel);
        }

        engine.start_logic_from_view(move |_arena| {
            let mut interp = Interpreter::new();
            // Apps that reload live (hot reload or language changes) keep
            // child-view vars across compatible reloads as well as the root's.
            if reloads.is_some() {
                interp.keep_instance_state(true);
            }
            // macOS has a real menu bar; elsewhere Byard draws it in the
            // window (RFC-0071 §3).
            interp.set_native_menus(cfg!(any(target_os = "macos", target_os = "windows")));
            if let Some((changes, input)) = platform_channels {
                interp.set_platform_channels(changes, input);
            }
            if let Some(hook) = on_memory_pressure {
                interp.set_memory_pressure_hook(hook);
            }
            interp.set_dispatcher(dispatcher);
            if let Some(who) = stands_in {
                interp.use_stand_in(who);
            }
            interp.set_native_shared(shared);
            interp.set_asset_root(assets);
            // Copy, cut and paste in a `TextField` (RFC-0041 §3). Opens
            // nothing until the first of them is used.
            interp.set_clipboard(
                clipboard.unwrap_or_else(|| Box::new(byard_platform::SystemClipboard::new())),
            );
            interp.set_vector_ack_receiver(icons);
            // Before lowering, as `byard dev` does: `inject Theme` resolves
            // against the ambient chain at lower time.
            if let Some(theme) = theme {
                interp.set_theme(theme);
            }
            if let Some(dark) = system_dark {
                interp.set_system_dark(dark);
            }
            interp.set_reduced_motion(reduced_motion);
            if let Some(words) = &words {
                let dir = words
                    .catalog()
                    .map_or(byard_core::i18n::LayoutDirection::Ltr, |catalog| {
                        catalog.direction()
                    });
                interp.set_layout_direction(dir);
            }
            // RFC-0077 §2: before lowering, so every element lowered is noted.
            #[cfg(feature = "inspect")]
            let inspect_source_dir = inspected.map(|(channel, source_dir)| {
                interp.enable_inspect(channel);
                interp.set_inspect_sources(&faults.source_map, &source_dir);
                source_dir
            });
            let views = SharedViews::from(views);
            interp.load_views(&views);
            let (tree, errors_told, has_panel) = if let Some(root) = root_name
                .as_deref()
                .and_then(|name| views.iter().find(|v| v.name.as_str() == name))
                .or_else(|| byard_compiler::parser::ast::root_view(&views))
            {
                let shape = byard_compiler::surfaces::surface_shape_of(&views, root);
                if shape.is_multi() {
                    interp.enable_surfaces();
                    interp.set_default_window_title(&title);
                    interp.set_default_namespace(&app_id);
                }
                let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
                let tree = interp.lower_view(root, &known);
                // The program resolved, and lowering can still refuse part of it
                // (an attribute an element does not take). A shipped app has no
                // overlay to show that in, so it says it where it will be read.
                for error in interp.errors() {
                    eprintln!("  {}", error.headline());
                }
                let errors_told = interp.errors().len();
                let has_panel = shape.has_panel;
                (tree, errors_told, has_panel)
            } else {
                eprintln!("byard: this project has no views");
                (Vec::new(), 0, false)
            };
            interp.tick();
            Box::new(AppRuntime {
                interp,
                tree,
                start: std::time::Instant::now(),
                width_bits,
                height_bits,
                drawn: (0, 0),
                views,
                reloads,
                words,
                reloaded: std::cell::Cell::new(false),
                errors_told,
                faults,
                has_panel,
                #[cfg(feature = "inspect")]
                inspect_source_dir,
            })
        })?;

        self.engine = Some(engine);
        Ok(())
    }

    /// Forwards one OS event of the main surface to the logic thread's queue.
    fn push(
        &self,
        kind: byard_core::EventKind,
        pos: (f32, f32),
        delta: (f32, f32),
        payload: Option<byard_core::InputPayload>,
    ) {
        self.push_on(byard_core::SurfaceId::MAIN, kind, pos, delta, payload);
    }

    /// Tells the program the size a surface now has, in logical pixels.
    fn push_resized(&self, surface: byard_core::SurfaceId, size: WindowSize) {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let logical = (
            size.width as f32 / size.scale_factor as f32,
            size.height as f32 / size.scale_factor as f32,
        );
        self.push_on(
            surface,
            byard_core::EventKind::SurfaceResized,
            logical,
            (0.0, 0.0),
            None,
        );
    }

    /// Forwards one OS event of `surface` to the logic thread's queue.
    /// Hands the engine the URLs, files and notification clicks this launch
    /// was started with, once it is up (their handlers are mounted by then).
    fn deliver_initial_events(&mut self) {
        for item in std::mem::take(&mut self.initial_open) {
            self.on_open(item);
        }
        for id in std::mem::take(&mut self.pending_notification_clicks) {
            self.push_notification_click(&id);
        }
    }

    /// Queues one notification click for the logic thread.
    fn push_notification_click(&self, id: &str) {
        self.push_on(
            byard_core::SurfaceId::MAIN,
            byard_core::EventKind::NotificationClick,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(byard_core::InputPayload::NotificationClick(id.to_string())),
        );
    }

    fn push_on(
        &self,
        surface: byard_core::SurfaceId,
        kind: byard_core::EventKind,
        pos: (f32, f32),
        delta: (f32, f32),
        payload: Option<byard_core::InputPayload>,
    ) {
        if let Some(engine) = self.engine.as_ref() {
            engine.push_input(InputEvent {
                surface,
                kind,
                pos,
                delta,
                payload,
                time_ms: now_ms(),
                mods: self.mods,
                ..byard_core::InputEvent::default()
            });
        }
    }

    /// Forwards one already-built event to the logic thread's queue.
    pub(crate) fn push_event(&self, event: byard_core::InputEvent) {
        if let Some(engine) = self.engine.as_ref() {
            engine.push_input(event);
        }
    }
}

/// What the host of a program in a panel needs of it (RFC-0097).
#[cfg(all(unix, feature = "inside"))]
impl Host {
    /// Gives the program `clipboard` in place of the system's, before it
    /// starts.
    pub(crate) fn lend_clipboard(&mut self, clipboard: Box<dyn byard_core::Clipboard>) {
        self.clipboard = Some(clipboard);
    }

    /// Starts it, `logical` pixels large, with nothing to draw on.
    pub(crate) fn start_inside(
        &mut self,
        waker: byard_core::relay::FrameWaker,
        logical: (f32, f32),
    ) -> Result<(), ByardError> {
        let engine = self.make_engine()?;
        self.begin(engine, waker, logical)
    }

    /// Tells it that `surface` is `logical` pixels large now, each of `scale`
    /// of a screen's.
    pub(crate) fn resize_inside(
        &mut self,
        surface: byard_core::SurfaceId,
        logical: (f32, f32),
        scale: f32,
    ) {
        let mut screen = byard_core::ScreenInfo::new("panel", logical.0, logical.1);
        screen.scale = scale;
        self.on_screens(vec![screen]);
        if self.multi {
            let resized = byard_core::EventKind::SurfaceResized;
            self.push_on(surface, resized, logical, (0.0, 0.0), None);
        } else {
            let (width, height) = (logical.0.to_bits(), logical.1.to_bits());
            self.width_bits.store(width, Ordering::Relaxed);
            self.height_bits.store(height, Ordering::Relaxed);
        }
        if let Some(engine) = &self.engine {
            engine.wake_logic();
        }
    }

    /// The last frame of `surface`, when it has not been drawn.
    pub(crate) fn undrawn(&self, surface: byard_core::SurfaceId) -> Option<Arc<RenderFrame>> {
        self.engine.as_ref()?.undrawn_frame(surface)
    }

    /// Counts the frame `version` of `surface` as drawn.
    pub(crate) fn mark_drawn(&self, surface: byard_core::SurfaceId, version: u64) {
        if let Some(engine) = &self.engine {
            engine.mark_drawn(surface, version);
        }
    }

    /// Counts the icons of `frame` as arrived.
    pub(crate) fn icons_taken(&self, frame: &RenderFrame) {
        if let Some(drawn) = &self.icons_drawn {
            for upload in frame.atlas_uploads() {
                // One that nobody waits for any more is no news.
                let _ = drawn.send(upload.id);
            }
        }
    }

    /// Tells a view that the texture it keeps as `key` was lost.
    pub(crate) fn lose_texture(&self, view: u64, key: u64) {
        if let Some(engine) = &self.engine {
            engine.lose_texture(byard_core::render::TextureLost {
                view: byard_core::render::NativeViewId::new(view),
                key: byard_core::render::TextureKey::new(key),
            });
        }
    }
}

/// The running executable's file stem, if the OS will say.
///
/// `None` under a harness that reports no path; the caller falls back to the
/// entry stem, which is worse but never nothing.
fn executable_name() -> Option<String> {
    std::env::current_exe()
        .ok()?
        .file_stem()?
        .to_str()
        .map(str::to_string)
}

/// Milliseconds since the Unix epoch, the clock the router's tap/double-tap
/// thresholds are measured against.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() * 1000 + u64::from(d.subsec_millis()))
}

/// The logic-thread half: dispatch input, tick, render, and apply whatever the
/// async pool completed.
struct AppRuntime {
    interp: Interpreter,
    tree: Vec<byard_compiler::interp::eval::RenderNode>,
    start: std::time::Instant,
    width_bits: Arc<AtomicU32>,
    height_bits: Arc<AtomicU32>,
    /// The size the last frame was drawn at, as [`Self::size_bits`] has it.
    drawn: (u32, u32),
    /// The program running now, which a reload is diffed against.
    views: SharedViews,
    /// Where a re-read program arrives, when the app follows its project.
    reloads: Option<Reloads>,
    /// Active translation catalog for refreshing RTL container direction on reload.
    words: Option<Arc<Words>>,
    /// Whether a reload changed the frame since it was last asked for, with
    /// no input behind it to ask for the next one.
    reloaded: std::cell::Cell<bool>,
    /// How many of the interpreter's errors have been printed.
    errors_told: usize,
    /// Where the program's faults go.
    faults: FaultLog,
    /// Whether the program has a `Panel`, which decided the backend it runs on.
    has_panel: bool,
    /// The directory project files are named from, while a tool may inspect
    /// the app (RFC-0077 §2): a reload tells the interpreter the new files.
    #[cfg(feature = "inspect")]
    inspect_source_dir: Option<String>,
}

impl AppRuntime {
    /// Brings the interpreter's clock to now. Before anything that may start
    /// a motion or a press: after a rest it is behind by as long as the rest.
    fn set_clock(&mut self) {
        let elapsed = u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.interp.set_now_ms(elapsed);
    }

    /// The window's size now, as the bits of its logical width and height.
    fn size_bits(&self) -> (u32, u32) {
        (
            self.width_bits.load(Ordering::Relaxed),
            self.height_bits.load(Ordering::Relaxed),
        )
    }

    /// Prints what the program reported since the last frame: a reply that
    /// did not match its record type, a reload's lowering errors, a fault. A
    /// shipped app has no overlay, so standard error is where it can be read.
    fn tell_new_errors(&mut self) {
        self.faults.tell(self.interp.take_faults());
        let errors = self.interp.errors();
        for error in errors.iter().skip(self.errors_told) {
            eprintln!("  {}", error.headline());
        }
        self.errors_told = errors.len();
    }

    /// Applies a re-read program, if one arrived: the theme if it changed,
    /// then the views. A program that does not compile is reported and the
    /// running one is kept.
    fn follow(&mut self) {
        let Some(parsed) = self.reloads.as_ref().and_then(|r| r.take()) else {
            return;
        };
        // What was read again may be what the stand-in says, and not the program.
        self.interp.hear_stand_in();
        if !parsed.errors.is_empty() {
            eprintln!("  the edit does not compile; the app keeps the last program that did:");
            for error in &parsed.errors {
                eprintln!("    {}", parsed.source_map.render_line(error));
            }
            return;
        }
        let shape = byard_compiler::surfaces::surface_shape(&parsed.views);
        if shape.has_panel != self.has_panel {
            // The backend that runs a program with panels is chosen when it
            // starts (RFC-0068 §8, Q5).
            eprintln!(
                "  the edit adds or removes the program's `Panel`s, which needs a restart; \
                 the app keeps running the last program"
            );
            return;
        }
        if shape.is_multi() != self.interp.has_surfaces() {
            // The windows a program opens are decided when it starts.
            eprintln!(
                "  the edit adds or removes the program's `Window`s, which needs a restart; \
                 the app keeps running the last program"
            );
            return;
        }
        if let Some(mut theme) = parsed.theme.filter(|t| !t.same_tokens(&self.interp.theme)) {
            theme.active_dark = self.interp.theme.active_dark;
            self.interp.set_theme(theme);
        }
        #[cfg(feature = "inspect")]
        if let Some(dir) = &self.inspect_source_dir {
            self.interp.set_inspect_sources(&parsed.source_map, dir);
        }
        if let Some(words) = &self.words {
            let dir = words
                .catalog()
                .map_or(byard_core::i18n::LayoutDirection::Ltr, |catalog| {
                    catalog.direction()
                });
            self.interp.set_layout_direction(dir);
        }
        let started = std::time::Instant::now();
        let views = SharedViews::from(parsed.views);
        if let Some(tree) =
            byard_compiler::interp::reload::apply_program(&mut self.interp, &self.views, &views)
        {
            self.tree = tree;
        }
        // RFC-0077 §6: a tool that watches telemetry is told what changed.
        self.interp.inspect_note_reload(
            &self.views,
            &views,
            byard_compiler::interp::eval::AppliedReload {
                started,
                deferred: false,
            },
        );
        self.views = views;
        self.faults.source_map = parsed.source_map;
        self.reloaded.set(true);
    }
}

impl LogicRuntime for AppRuntime {
    fn evaluate_tick(
        &mut self,
        frame: &mut RenderFrame,
        input_events: &[InputEvent],
        _dirty: &[TargetId],
    ) {
        self.follow();
        self.set_clock();
        self.interp.dispatch_events(input_events);
        self.interp.tick();
        self.drawn = self.size_bits();
        let (w, h) = (f32::from_bits(self.drawn.0), f32::from_bits(self.drawn.1));
        self.interp.render(&self.tree, frame, w, h);
        self.tell_new_errors();
    }

    fn apply_io_results(&mut self, results: Vec<IoResult>) -> bool {
        self.set_clock();
        self.interp.apply_io_results(results)
    }

    fn on_texture_lost(&mut self, lost: &[byard_core::render::TextureLost]) {
        self.interp.on_texture_lost(lost);
    }

    fn wants_another_frame(&self) -> bool {
        self.interp.needs_another_frame() || self.reloaded.take()
    }

    fn at_rest(&self) -> Option<std::time::Duration> {
        let news = self.reloads.as_ref().is_some_and(|r| !r.is_empty());
        let resized = !self.interp.has_surfaces() && self.size_bits() != self.drawn;
        if news || resized || !self.interp.is_at_rest() {
            return None;
        }
        Some(std::time::Duration::MAX)
    }

    fn is_surface_hidden(&self) -> bool {
        self.interp.is_main_hidden()
    }

    fn multi_surface(&self) -> bool {
        self.interp.has_surfaces()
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
        input_events: &[InputEvent],
    ) -> byard_core::relay::SurfaceTick {
        self.follow();
        self.set_clock();
        self.interp.dispatch_events(input_events);
        self.interp.tick();
        let tick = self.interp.render_surfaces_to(&self.tree, relay);
        self.tell_new_errors();
        tick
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
}

/// Refuses a manifest whose `[native_views]` or `[platform_views]` describes
/// an element differently from the view the app registered under that name.
///
/// The declaration is what `byard check` and the editor go by, and the
/// registered view is what runs. If the two disagree, a program that checks
/// clean can fail in the app, or the other way round, so the app says which
/// property is off instead of starting. `platform` picks which registry, and
/// which table the message names.
fn check_declared_views(
    declared: &[byard_project::manifest::ViewDeclaration],
    manifest: &Path,
    platform: bool,
) -> Result<(), ByardError> {
    use byard_core::render::registry;
    let table = if platform {
        "platform_views"
    } else {
        "native_views"
    };
    for view in declared {
        let found: Option<(
            &[byard_core::render::NativeProp],
            &[&str],
            &[registry::NativeCommand],
        )> = if platform {
            byard_core::render::platform::info(&view.name).map(|i| (i.props, i.events, i.commands))
        } else {
            registry::info(&view.name).map(|i| (i.props, i.events, i.commands))
        };
        let Some((props, events, commands)) = found else {
            continue;
        };
        let registered: Vec<registry::DeclaredProp> = props
            .iter()
            .map(|p| registry::DeclaredProp {
                name: p.name.to_string(),
                ty: p.ty,
                layout: p.layout,
            })
            .collect();
        let describe = |props: &[registry::DeclaredProp]| {
            let mut all: Vec<String> = props
                .iter()
                .map(|p| {
                    format!(
                        "{}: {:?}{}",
                        p.name,
                        p.ty,
                        if p.layout { " (layout)" } else { "" }
                    )
                })
                .collect();
            all.sort();
            all
        };
        let (written, real) = (describe(&view.props), describe(&registered));
        if written != real {
            return Err(ByardError::project(ProjectError::Manifest {
                path: manifest.to_path_buf(),
                line: None,
                message: format!(
                    "byard.toml declares `{}` with the properties [{}], and the view registered \
                     under that name has [{}]. `[{table}.{}]` is what `byard check` and the \
                     editor go by, so it has to say what the view takes.",
                    view.name,
                    written.join(", "),
                    real.join(", "),
                    view.name
                ),
            }));
        }
        let mut written_events: Vec<&str> = view.events.iter().map(String::as_str).collect();
        let mut real_events: Vec<&str> = events.to_vec();
        written_events.sort_unstable();
        real_events.sort_unstable();
        if written_events != real_events {
            return Err(ByardError::project(ProjectError::Manifest {
                path: manifest.to_path_buf(),
                line: None,
                message: format!(
                    "byard.toml declares `{}` with the events [{}], and the view registered \
                     under that name raises [{}]. `[{table}.{}]` is what `byard check` and the \
                     editor go by, so it has to say what the view raises.",
                    view.name,
                    written_events.join(", "),
                    real_events.join(", "),
                    view.name
                ),
            }));
        }
        // The commands, checked the same way: a declaration is what the
        // checker resolves a call against, and the Rust type is what runs it.
        check_declared_commands(view, commands, manifest, table)?;
    }
    Ok(())
}

/// Checks that the `commands` table byard.toml declares for `view` says what
/// the registered view's commands are (RFC-0070 §4).
fn check_declared_commands(
    view: &byard_project::manifest::NativeViewDecl,
    commands: &[byard_core::render::registry::NativeCommand],
    manifest: &Path,
    table: &str,
) -> Result<(), ByardError> {
    use byard_core::render::registry;
    let registered_commands: Vec<registry::DeclaredCommand> = commands
        .iter()
        .map(|c| registry::DeclaredCommand {
            name: c.name.to_string(),
            args: c.args.to_vec(),
            returns: c.returns,
        })
        .collect();
    let describe_commands = |commands: &[registry::DeclaredCommand]| {
        let mut all: Vec<String> = commands
            .iter()
            .map(|c| {
                let args: Vec<String> = c.args.iter().map(|a| format!("{a:?}")).collect();
                format!(
                    "{}({}) -> {}",
                    c.name,
                    args.join(", "),
                    c.returns
                        .map_or_else(|| "unit".to_string(), |r| format!("{r:?}"))
                )
            })
            .collect();
        all.sort();
        all
    };
    let (written, real) = (
        describe_commands(&view.commands),
        describe_commands(&registered_commands),
    );
    if written != real {
        return Err(ByardError::project(ProjectError::Manifest {
            path: manifest.to_path_buf(),
            line: None,
            message: format!(
                "byard.toml declares `{}` with the commands [{}], and the view registered \
                 under that name has [{}]. `[{table}.{}.commands]` is what \
                 `byard check` and the editor go by, so it has to say what the view \
                 exposes.",
                view.name,
                written.join(", "),
                real.join(", "),
                view.name
            ),
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program of windows loads: the host opens each of them (RFC-0068 §2),
    /// where it used to stop with a diagnostic.
    #[test]
    fn a_program_of_windows_is_loaded_not_refused() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../byard-cli/examples/windows");
        let program = load_program(&dir).expect("a program of windows loads");
        assert!(byard_compiler::surfaces::surface_shape(&program.views).has_window);
    }

    /// An app has the icon its project names, and Byard's when it names none. One that
    /// is no picture is told, with the line of the manifest that asked for it.
    #[test]
    fn an_app_has_its_icon_or_byards() {
        let dir = std::env::temp_dir().join(format!("byard-icon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Text(\"x\") }").unwrap();
        let manifest = |more: &str| {
            let text = format!("[project]\nname = \"x\"\nentry = \"main.byd\"\n{more}");
            std::fs::write(dir.join("byard.toml"), text).unwrap();
        };

        manifest("");
        let ours = load_program(&dir).unwrap().icon;
        assert_eq!(&*ours, byard_project::icon::WINDOW);
        let size = image::load_from_memory(&ours).unwrap();
        assert_eq!((size.width(), size.height()), (256, 256));

        manifest("icon = \"icon.png\"\n");
        std::fs::write(dir.join("icon.png"), byard_project::icon::BUNDLE).unwrap();
        let theirs = load_program(&dir).unwrap().icon;
        assert_eq!(&*theirs, byard_project::icon::BUNDLE);

        std::fs::write(dir.join("icon.png"), "words").unwrap();
        let Err(why) = load_program(&dir) else {
            panic!("words are not a picture");
        };
        assert!(why.to_string().contains("could not be read as an image"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A built app run where its sources are not finds the project
    /// `byard bundle` put beside its executable.
    #[test]
    fn the_project_is_found_beside_the_executable_when_its_path_is_gone() {
        let root = std::env::temp_dir().join(format!("byard-locate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let flat = root.join("flat");
        std::fs::create_dir_all(flat.join("project")).unwrap();
        std::fs::write(flat.join("project/byard.toml"), "[project]\nname = \"x\"\n").unwrap();
        let mac = root.join("X.app/Contents");
        std::fs::create_dir_all(mac.join("MacOS")).unwrap();
        std::fs::create_dir_all(mac.join("Resources/project")).unwrap();
        std::fs::write(
            mac.join("Resources/project/byard.toml"),
            "[project]\nname = \"x\"\n",
        )
        .unwrap();
        // A Linux prefix: `bin/app` with its project under `share/app/`.
        let prefix = root.join("prefix");
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("share/app/project")).unwrap();
        std::fs::write(
            prefix.join("share/app/project/byard.toml"),
            "[project]\nname = \"x\"\n",
        )
        .unwrap();
        let gone = Path::new("/a/build/machine/that/is/not/here");

        let found = locate_project(gone, Some(&prefix.join("bin/app")));
        assert!(found.join("byard.toml").is_file(), "{}", found.display());
        assert!(found.ends_with("share/app/project"), "{}", found.display());
        // Another executable's directory under `share/` is not this one's.
        let found = locate_project(gone, Some(&prefix.join("bin/other")));
        assert_eq!(found, gone);

        let found = locate_project(gone, Some(&flat.join("app")));
        assert_eq!(found, flat.join("project"));
        let found = locate_project(gone, Some(&mac.join("MacOS/app")));
        assert!(found.join("byard.toml").is_file(), "{}", found.display());
        // Where the sources are, they win.
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(locate_project(here, Some(&flat.join("app"))), here);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The window's id is the manifest's `[bundle] id`, or else
    /// `dev.byard.<executable>` so unbundled apps differ too (RFC-0045).
    #[test]
    fn the_window_id_is_the_bundle_id_then_the_executable() {
        assert_eq!(
            window_id(Some("dev.byard.aura-weather"), Some("aura-weather")),
            "dev.byard.aura-weather"
        );
        assert_eq!(window_id(Some("com.example.x"), None), "com.example.x");
        assert_eq!(
            window_id(None, Some("controller-demo")),
            "dev.byard.controller-demo"
        );
        assert_ne!(window_id(None, Some("a")), window_id(None, Some("b")));
        assert_eq!(window_id(None, None), "dev.byard.Byard");
    }

    /// The manifest's `[bundle] id` reaches `load_program`, for the window.
    #[test]
    fn a_projects_bundle_id_is_read_with_its_program() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/aura_weather");
        let program = load_program(&dir).unwrap();
        assert_eq!(program.bundle_id.as_deref(), Some("dev.byard.aura-weather"));
    }

    /// A project in a fresh directory: `main.byd` holding `body`.
    fn hot_project(name: &str, body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("byard-hot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"hot\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/main.byd"), body).unwrap();
        dir
    }

    /// The first frame is in the system's scheme when the platform says it
    /// before the window opens, and later changes arrive too.
    #[test]
    fn the_first_frame_is_in_the_scheme_the_system_has() {
        let view = "View Main() {\n    inject Theme as t\n    \
                    Text(t.dark ? \"dark\" : \"light\")\n}";
        let dir = hot_project("first-scheme", view);
        for (dark, said) in [(true, "dark"), (false, "light")] {
            let mut program = load_program(&dir).unwrap();
            program.theme.follows_system = true;
            let app = App::new(&dir);
            let (_, mut host) = app.prepare(program, None).unwrap().unwrap();
            let (published, frames) = std::sync::mpsc::channel();
            let waker = Arc::new(move || {
                let _ = published.send(());
            });
            host.on_system_scheme(dark);
            host.begin(Engine::without_surface().unwrap(), waker, (200.0, 100.0))
                .unwrap();
            let next = |host: &Host| {
                let limit = std::time::Duration::from_secs(20);
                loop {
                    let main = byard_core::SurfaceId::MAIN;
                    let engine = host.engine.as_ref().unwrap();
                    if let Some(frame) = engine.latest_frame_for(main) {
                        if let Some(text) = frame.texts().first() {
                            return String::from(&*text.text);
                        }
                    }
                    frames.recv_timeout(limit).unwrap();
                }
            };
            assert_eq!(next(&host), said);
            host.on_exit();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An app runs the work of following the system's settings on the pool of
    /// the engine it then starts with. One whose theme has a scheme of its own
    /// does too: whether to move less is the person's to say.
    #[test]
    fn an_app_follows_the_system_on_the_engine_it_starts_with() {
        let dir = hot_project("asks-settings", "View Main() {\n    Text(\"a\")\n}");
        for follows in [true, false] {
            let mut program = load_program(&dir).unwrap();
            program.theme.follows_system = follows;
            let app = App::new(&dir);
            let (_, mut host) = app.prepare(program, None).unwrap().unwrap();
            let (ran, heard) = std::sync::mpsc::channel();
            host.follow_system_settings(Box::pin(async move { ran.send(()).unwrap() }));
            // The sender goes with the work, so a dropped one ends the wait.
            assert!(heard.recv().is_ok());
            assert!(host.early.is_some());
            host.on_start(Arc::new(|| {})).unwrap();
            assert!(host.early.is_none());
            host.on_exit();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app's logic runtime over `dir`, as `run` builds it, following a
    /// channel the test fills.
    fn runtime(dir: &Path, reloads: &Reloads) -> AppRuntime {
        runtime_with(dir, reloads, |_| {})
    }

    fn runtime_with(
        dir: &Path,
        reloads: &Reloads,
        prepare: impl FnOnce(&mut Interpreter),
    ) -> AppRuntime {
        let Program { views, theme, .. } = load_program(dir).unwrap();
        let mut interp = Interpreter::new();
        prepare(&mut interp);
        interp.set_theme(theme);
        interp.load_views(&views);
        let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&views).unwrap();
        let tree = interp.lower_view(root, &known);
        AppRuntime {
            interp,
            tree,
            start: std::time::Instant::now(),
            width_bits: Arc::new(AtomicU32::new(400.0_f32.to_bits())),
            height_bits: Arc::new(AtomicU32::new(300.0_f32.to_bits())),
            drawn: (0, 0),
            views: views.into(),
            reloads: Some(Arc::clone(reloads)),
            words: None,
            reloaded: std::cell::Cell::new(false),
            errors_told: 0,
            faults: FaultLog::default(),
            has_panel: false,
            #[cfg(feature = "inspect")]
            inspect_source_dir: None,
        }
    }

    #[test]
    fn idle_budget_counts_returns_from_park() {
        for following in [false, true] {
            measure_idle_wakes(following);
        }
    }

    fn measure_idle_wakes(following: bool) {
        use byard_core::relay::Relay;
        use std::time::Duration;
        let dir = hot_project("park", r#"View Main() { Text("Still") }"#);
        let relay = Arc::new(Relay::new().unwrap());
        let reloads: Reloads = Arc::default();
        reloads.wake_on_change(relay.input_sender());
        let next = byard_project::live::Reader::new(Some(&dir)).read();
        let watched = Arc::clone(&reloads);
        let thread = Relay::spawn_logic_from_view(&relay, move |_| {
            let mut app = runtime(&dir, &watched);
            if !following {
                app.reloads = None;
            }
            std::fs::remove_dir_all(dir).unwrap();
            Box::new(app)
        })
        .unwrap();
        let start = std::time::Instant::now();
        while relay.logic_wakes() == 0 {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));
        let before = relay.logic_wakes();
        std::thread::sleep(Duration::from_secs(1));
        let wakes = relay.logic_wakes() - before;
        if following {
            reloads.publish(next);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !reloads.is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let consumed = reloads.is_empty();
        relay.request_shutdown();
        thread.join().unwrap();
        let limit: u64 = include_str!("../../../ci/budgets.toml")
            .split("[idle]")
            .nth(1)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("logic_wakes_per_second = "))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        eprintln!("{wakes} wakes in one second, ceiling {limit}");
        assert!(wakes <= limit, "{wakes} wakes in one second");
        assert!(consumed, "publishing a reload must wake a sleeping app");
    }

    fn texts(app: &mut AppRuntime) -> Vec<String> {
        let mut frame = RenderFrame::new();
        app.evaluate_tick(&mut frame, &[], &[]);
        frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    /// A fault of the running program reaches the app's hook once per place,
    /// pointing into the program that is running after an edit too.
    #[test]
    fn a_fault_reaches_the_apps_hook_once_with_its_line() {
        let dir = hot_project(
            "fault",
            "View Main() {\n    var n = 0\n    Text(\"{10 / n}\")\n}",
        );
        let reloads: Reloads = Arc::default();
        let mut app = runtime(&dir, &reloads);
        let told: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let sink = Arc::clone(&told);
        app.faults = FaultLog {
            source_map: load_program(&dir).unwrap().source_map,
            hook: Some(Box::new(move |fault| {
                sink.lock().unwrap().push(fault.render());
            })),
        };
        texts(&mut app);
        texts(&mut app);
        {
            let told = told.lock().unwrap();
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].contains("main.byd:3:"), "{}", told[0]);
        }

        std::fs::write(
            dir.join("src/main.byd"),
            "View Main() {\n    var n = 0\n    let more = 1\n    Text(\"{more % n}\")\n}",
        )
        .unwrap();
        reloads.publish(byard_project::live::Reader::new(Some(&dir)).read());
        texts(&mut app);
        let told = told.lock().unwrap();
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[1].contains("main.byd:4:"), "{}", told[1]);
    }

    /// An edit to a view reaches the running app, and asks for the frame that
    /// shows it.
    #[test]
    fn an_edit_reaches_the_running_app() {
        let dir = hot_project("edit", "View Main() { Text(\"before\") }");
        let reloads: Reloads = Arc::default();
        let mut app = runtime(&dir, &reloads);
        assert_eq!(texts(&mut app), ["before"]);
        assert!(!app.wants_another_frame());

        std::fs::write(dir.join("src/main.byd"), "View Main() { Text(\"after\") }").unwrap();
        reloads.publish(byard_project::live::Reader::new(Some(&dir)).read());
        assert_eq!(texts(&mut app), ["after"]);
        assert!(app.wants_another_frame(), "the reload asks for its frame");
        assert!(!app.wants_another_frame(), "once");
    }

    /// What stands in for controllers says something new when its file is read
    /// again, though the program itself did not change.
    #[test]
    fn a_scene_that_is_saved_reaches_the_running_app() {
        use byard_compiler::interp::eval::{Reader, Said, StandIn};
        use byard_core::bridge::HostValue;
        use byard_core::bridge::contract::MethodRef;

        struct Station(Arc<std::sync::atomic::AtomicBool>);
        impl StandIn for Station {
            fn controllers(&self) -> Vec<&str> {
                vec!["Station"]
            }
            fn call(&mut self, _: &str, _: &str, _: &[HostValue]) -> Said {
                Said::Items(vec![HostValue::Str("before".into())])
            }
            fn described(&self, _: &str, _: &str) -> Option<&'static MethodRef> {
                None
            }
            fn news(&mut self, readers: &[Reader]) -> Vec<(usize, HostValue)> {
                let saved = self.0.load(Ordering::Relaxed);
                let all = 0..readers.len();
                all.filter(|_| saved)
                    .map(|reader| (reader, HostValue::Str("after".into())))
                    .collect()
            }
        }

        let dir = hot_project(
            "scene",
            "View Main() {\n    inject Station as station\n    var song = \"-\"\n    \
             on mount => station.song() each s => song = s\n    Text(song)\n}",
        );
        let reloads: Reloads = Arc::default();
        let saved = Arc::default();
        let mut app = runtime_with(&dir, &reloads, |interp| {
            interp.use_virtual_timers();
            interp.use_stand_in(Box::new(Station(Arc::clone(&saved))));
        });
        texts(&mut app);
        assert_eq!(texts(&mut app), ["before"]);
        saved.store(true, Ordering::Relaxed);
        assert_eq!(texts(&mut app), ["before"], "nobody was told yet");
        reloads.publish(byard_project::live::Reader::new(Some(&dir)).read());
        texts(&mut app);
        assert_eq!(texts(&mut app), ["after"]);
    }

    /// An edit that does not compile leaves the running program alone.
    #[test]
    fn an_edit_that_does_not_compile_keeps_the_last_good_program() {
        let dir = hot_project("broken", "View Main() { Text(\"good\") }");
        let reloads: Reloads = Arc::default();
        let mut app = runtime(&dir, &reloads);
        std::fs::write(dir.join("src/main.byd"), "View Main() { Text(\"good\" }").unwrap();
        reloads.publish(byard_project::live::Reader::new(Some(&dir)).read());
        assert_eq!(texts(&mut app), ["good"]);
    }

    /// The backend that runs a program with panels is chosen when it starts
    /// (RFC-0068 Q5): an edit that adds the first `Panel` to a program of
    /// windows says it needs a restart, and the app keeps the program it is
    /// running.
    #[test]
    fn an_edit_that_adds_the_first_panel_keeps_the_running_program() {
        let dir = hot_project(
            "first-panel",
            "View Main() { Window #[title: \"a\"] { Text(\"plain\") } }",
        );
        let reloads: Reloads = Arc::default();
        let mut app = runtime(&dir, &reloads);
        app.interp.enable_surfaces();
        assert!(!app.has_panel);
        std::fs::write(
            dir.join("src/main.byd"),
            "View Main() { Window #[title: \"a\"] { Text(\"plain\") }\n\
             Panel #[edge: top] { Text(\"bar\") } }",
        )
        .unwrap();
        reloads.publish(byard_project::live::Reader::new(Some(&dir)).read());
        app.follow();
        assert!(
            !byard_compiler::surfaces::surface_shape(&app.views).has_panel,
            "the running program is kept"
        );
        assert!(
            app.reloads.as_ref().unwrap().take().is_none(),
            "the edit was taken and refused"
        );
    }

    /// State survives a reload that only changes how it is shown.
    #[test]
    fn state_survives_an_edit_to_how_it_is_shown() {
        let dir = hot_project(
            "state",
            "View Main() { var n: Int = 0\n Button(\"add\") => n++\n Text(\"n {n}\") }",
        );
        let reloads: Reloads = Arc::default();
        let mut app = runtime(&dir, &reloads);
        assert!(texts(&mut app).contains(&"n 0".to_string()));
        app.interp.dispatch_events(&[]);
        let n = app
            .interp
            .var_signal(&byard_compiler::Symbol::intern("n"))
            .unwrap();
        app.interp
            .write_var(n, byard_compiler::interp::env::Value::Int(5));
        assert!(texts(&mut app).contains(&"n 5".to_string()));

        std::fs::write(
            dir.join("src/main.byd"),
            "View Main() { var n: Int = 0\n Button(\"add\") => n++\n Text(\"count {n}\") }",
        )
        .unwrap();
        reloads.publish(byard_project::live::Reader::new(Some(&dir)).read());
        assert!(
            texts(&mut app).contains(&"count 5".to_string()),
            "{:?}",
            texts(&mut app)
        );
    }

    /// The watcher an app starts sends the re-read program when a file
    /// changes.
    #[test]
    fn the_app_watches_its_project() {
        let dir = hot_project("watch", "View Main() { Text(\"one\") }");
        let app = App::new(&dir).hot_reload(true);
        let reloads = app.follow_project().unwrap();
        // Give the watcher a moment to register before the edit.
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::write(dir.join("src/main.byd"), "View Main() { Text(\"two\") }").unwrap();
        // macOS can still report the files being created, just before the
        // edit, so a reload of the old text may come first. Every reload must
        // be a complete read, never one between the truncate and the write,
        // and one of them must be the edit.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(parsed) = reloads.take() {
                assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
                assert_eq!(parsed.views.len(), 1);
                if format!("{:?}", parsed.views[0]).contains("two") {
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no reload of the edit within 5 s"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Creates a `AppRuntime` from an already-loaded program and reload queue.
    fn runtime_from(program: Program, reloads: &Reloads) -> AppRuntime {
        let Program { views, theme, .. } = program;
        let mut interp = Interpreter::new();
        interp.keep_instance_state(true);
        interp.set_theme(theme);
        interp.load_views(&views);
        let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&views).unwrap();
        let tree = interp.lower_view(root, &known);
        AppRuntime {
            interp,
            tree,
            start: std::time::Instant::now(),
            width_bits: Arc::new(AtomicU32::new(400.0_f32.to_bits())),
            height_bits: Arc::new(AtomicU32::new(300.0_f32.to_bits())),
            drawn: (0, 0),
            views: views.into(),
            reloads: Some(Arc::clone(reloads)),
            words: None,
            reloaded: std::cell::Cell::new(false),
            errors_told: 0,
            faults: FaultLog::default(),
            has_panel: false,
            #[cfg(feature = "inspect")]
            inspect_source_dir: None,
        }
    }

    #[test]
    fn words_translates_from_the_first_frame_and_keeps_unknown_and_package_texts() {
        let dir = std::env::temp_dir().join(format!("byard-words-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app_dir = dir.join("app");
        let kit_dir = dir.join("kit");
        std::fs::create_dir_all(app_dir.join("src")).unwrap();
        std::fs::create_dir_all(kit_dir.join("src")).unwrap();
        std::fs::write(
            app_dir.join("byard.toml"),
            "[project]\nname = \"app\"\nentry = \"src/main.byd\"\n\n\
             [dependencies]\nkit = { path = \"../kit\" }\n",
        )
        .unwrap();
        std::fs::write(
            app_dir.join("src/main.byd"),
            "use kit as k\nView Main() { Text(\"Save\")\n Text(\"Other\")\n k.Chip() }",
        )
        .unwrap();
        std::fs::write(kit_dir.join("byard.toml"), "[package]\nname = \"kit\"\n").unwrap();
        std::fs::write(
            kit_dir.join("src/chip.byd"),
            "View Chip() { Text(\"Save\") }",
        )
        .unwrap();

        let catalog = Arc::new(crate::Catalog::from_iter([("Save", "Guardar")]));
        let words = Words::new(Some(catalog));
        let (program, _) = load_program_and_previews(&app_dir, Some(&words), None, None).unwrap();
        let reloads: Reloads = Arc::default();
        let mut app = runtime_from(program, &reloads);
        assert_eq!(texts(&mut app), ["Guardar", "Other", "Save"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn words_speak_changes_running_app_and_keeps_state() {
        let dir = hot_project(
            "words-state",
            "View LanguagePane() {\n\
                 var section: Str = \"general\"\n\
                 Text(\"Section: {section}\")\n\
             }\n\
             View Main() {\n\
                 var count: Int = 0\n\
                 Text(\"Save\")\n\
                 Text(\"{count} files\")\n\
                 LanguagePane()\n\
             }",
        );
        let words = Arc::new(Words::default());
        let (program, _) = load_program_and_previews(&dir, Some(&words), None, None).unwrap();
        let reloads: Reloads = Arc::default();
        App::new(&dir)
            .words(&words)
            .follow_words(&words, &reloads)
            .unwrap();
        let mut app = runtime_from(program, &reloads);

        let initial = texts(&mut app);
        assert!(initial.iter().any(|t| t == "Save"), "{initial:?}");
        assert!(initial.iter().any(|t| t == "0 files"), "{initial:?}");

        let count = app
            .interp
            .var_signal(&byard_compiler::Symbol::intern("count"))
            .unwrap();
        app.interp
            .write_var(count, byard_compiler::interp::env::Value::Int(5));
        assert!(texts(&mut app).iter().any(|t| t == "5 files"));

        let section = app
            .interp
            .var_signal(&byard_compiler::Symbol::intern("section"))
            .unwrap();
        app.interp.write_var(
            section,
            byard_compiler::interp::env::Value::Str(String::from("editor")),
        );
        assert!(texts(&mut app).iter().any(|t| t == "Section: editor"));

        let spanish = Arc::new(crate::Catalog::from_iter([
            ("Save", "Guardar"),
            ("{count} files", "{count} archivos"),
            ("Section: {section}", "Sección: {section}"),
        ]));
        words.speak(Some(spanish));
        let after = texts(&mut app);
        assert!(after.iter().any(|t| t == "Guardar"), "{after:?}");
        assert!(after.iter().any(|t| t == "5 archivos"), "{after:?}");
        assert!(after.iter().any(|t| t == "Sección: editor"), "{after:?}");

        words.speak(None);
        let back = texts(&mut app);
        assert!(back.iter().any(|t| t == "Save"), "{back:?}");
        assert!(back.iter().any(|t| t == "5 files"), "{back:?}");
        assert!(back.iter().any(|t| t == "Section: editor"), "{back:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn words_works_with_hot_reload_on_and_off() {
        for hot_reload in [false, true] {
            let dir = hot_project(
                if hot_reload {
                    "words-hot-on"
                } else {
                    "words-hot-off"
                },
                "View Main() { Text(\"Save\") }",
            );
            let words = Arc::new(Words::default());
            let program = load_program(&dir).unwrap();
            let (_, mut host) = App::new(&dir)
                .hot_reload(hot_reload)
                .words(&words)
                .prepare(program, None)
                .unwrap()
                .unwrap();
            let reloads = host.reloads.take().unwrap();
            let spanish = Arc::new(crate::Catalog::from_iter([("Save", "Guardar")]));
            words.speak(Some(spanish));
            let parsed = reloads.take().unwrap();
            assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
            assert!(
                format!("{:?}", parsed.views[0]).contains("Guardar"),
                "hot_reload={hot_reload}: {:?}",
                parsed.views[0]
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn words_speak_wakes_a_sleeping_app() {
        use byard_core::relay::Relay;
        use std::time::Duration;

        let dir = hot_project("words-wake", "View Main() { Text(\"Save\") }");
        let words = Arc::new(Words::default());
        let (program, _) = load_program_and_previews(&dir, Some(&words), None, None).unwrap();
        let relay = Arc::new(Relay::new().unwrap());
        let reloads: Reloads = Arc::default();
        reloads.wake_on_change(relay.input_sender());
        App::new(&dir)
            .words(&words)
            .follow_words(&words, &reloads)
            .unwrap();
        let watched = Arc::clone(&reloads);
        let thread = Relay::spawn_logic_from_view(&relay, move |_| {
            Box::new(runtime_from(program, &watched))
        })
        .unwrap();

        let start = std::time::Instant::now();
        while relay.logic_wakes() == 0 {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));

        let spanish = Arc::new(crate::Catalog::from_iter([("Save", "Guardar")]));
        words.speak(Some(spanish));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !reloads.is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let consumed = reloads.is_empty();
        relay.request_shutdown();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(consumed, "Words::speak must wake a sleeping app");
    }

    struct DriftGauge;
    impl byard_core::render::NativeProps for DriftGauge {}
    impl byard_core::render::NativeView for DriftGauge {
        fn render(
            &mut self,
            _: byard_core::render::Layout,
            _: &mut byard_core::render::RenderCtx<'_>,
        ) {
        }
        fn commands() -> &'static [byard_core::render::NativeCommand] {
            &[byard_core::render::NativeCommand {
                name: "reset",
                args: &[],
                returns: Some(byard_core::render::NativePropType::Int),
            }]
        }
    }
    impl byard_core::render::NativeViewMeta for DriftGauge {
        const INFO: byard_core::render::NativeViewInfo = byard_core::render::NativeViewInfo {
            name: "DriftGauge",
            props: &[byard_core::render::NativeProp {
                name: "value",
                ty: byard_core::render::NativePropType::Float,
                layout: false,
            }],
            events: &[],
            commands: &[],
        };
        fn create() -> Box<dyn byard_core::render::NativeView> {
            Box::new(Self)
        }
    }

    /// A declaration that has drifted from the view registered under its name
    /// stops the app, naming both sides.
    #[test]
    fn a_declaration_that_does_not_match_its_view_is_refused() {
        use byard_core::render::registry::{self, DeclaredProp, NativePropType};
        use byard_project::manifest::NativeViewDecl;

        registry::register::<DriftGauge>();
        let declared = |props: Vec<DeclaredProp>| {
            vec![std::sync::Arc::new(NativeViewDecl {
                platform: false,
                name: "DriftGauge".into(),
                props,
                events: Vec::new(),
                commands: vec![registry::DeclaredCommand {
                    name: "reset".into(),
                    args: vec![],
                    returns: Some(NativePropType::Int),
                }],
            })]
        };
        let prop = |name: &str, ty| DeclaredProp {
            name: name.into(),
            ty,
            layout: false,
        };
        let manifest = Path::new("byard.toml");

        assert!(
            check_declared_views(
                &declared(vec![prop("value", NativePropType::Float)]),
                manifest,
                false
            )
            .is_ok()
        );
        let renamed = check_declared_views(
            &declared(vec![prop("level", NativePropType::Float)]),
            manifest,
            false,
        )
        .unwrap_err();
        assert!(
            renamed.as_project().is_some(),
            "a declaration in byard.toml is a project problem: {renamed:?}"
        );
        let renamed = renamed.to_string();
        assert!(
            renamed.contains("DriftGauge")
                && renamed.contains("level")
                && renamed.contains("value"),
            "{renamed}"
        );
        let drifted = declared(vec![prop("value", NativePropType::Color)]);
        let entry = byard_compiler::interp::intrinsics::lookup_in(&drifted, "DriftGauge").unwrap();
        assert_eq!(
            entry.property_type("value"),
            Some(byard_compiler::interp::intrinsics::PropType::Float)
        );
        let retyped = check_declared_views(&drifted, manifest, false);
        assert!(retyped.is_err(), "a different type is a different property");
        // A name nothing registered is not this check's business.
        let other = vec![std::sync::Arc::new(NativeViewDecl {
            platform: false,
            name: "NobodyRegisteredThis".into(),
            props: Vec::new(),
            events: Vec::new(),
            commands: Vec::new(),
        })];
        assert!(check_declared_views(&other, manifest, false).is_ok());
    }

    /// A command declaration that has drifted from the view registered under
    /// its name stops the app too: `byard check` resolves calls against the
    /// declaration and the app runs the Rust type.
    #[test]
    fn a_command_declaration_that_does_not_match_its_view_is_refused() {
        use byard_core::render::registry::{self, DeclaredCommand, NativePropType};
        use byard_project::manifest::NativeViewDecl;

        registry::register::<DriftGauge>();
        let declared = |commands: Vec<DeclaredCommand>| {
            vec![std::sync::Arc::new(NativeViewDecl {
                platform: false,
                name: "DriftGauge".into(),
                props: vec![registry::DeclaredProp {
                    name: "value".into(),
                    ty: NativePropType::Float,
                    layout: false,
                }],
                events: Vec::new(),
                commands,
            })]
        };
        let command = |name: &str, returns| DeclaredCommand {
            name: name.into(),
            args: Vec::new(),
            returns,
        };
        let manifest = Path::new("byard.toml");

        assert!(
            check_declared_views(
                &declared(vec![command("reset", Some(NativePropType::Int))]),
                manifest,
                false,
            )
            .is_ok()
        );
        let unknown = check_declared_views(
            &declared(vec![command("reload", Some(NativePropType::Int))]),
            manifest,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(
            unknown.contains("DriftGauge")
                && unknown.contains("reload")
                && unknown.contains("reset"),
            "{unknown}"
        );
        let retyped = check_declared_views(
            &declared(vec![command("reset", Some(NativePropType::Str))]),
            manifest,
            false,
        );
        assert!(retyped.is_err(), "a different type is a different command");
    }

    #[test]
    fn a_platform_view_command_declaration_that_does_not_match_its_view_is_refused() {
        use byard_core::render::registry::{DeclaredCommand, NativeCommand, NativePropType};
        use byard_core::render::{
            Host, NativeProps, PlatformView, PlatformViewError, PlatformViewInfo, PlatformViewMeta,
        };
        use byard_project::manifest::NativeViewDecl;

        #[derive(Default)]
        struct DriftPlatformBrowser;

        impl NativeProps for DriftPlatformBrowser {}

        impl PlatformView for DriftPlatformBrowser {
            fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
                Ok(())
            }

            fn commands() -> &'static [NativeCommand]
            where
                Self: Sized,
            {
                &[
                    NativeCommand {
                        name: "goBack",
                        args: &[],
                        returns: None,
                    },
                    NativeCommand {
                        name: "find",
                        args: &[NativePropType::Str],
                        returns: None,
                    },
                ]
            }
        }

        impl PlatformViewMeta for DriftPlatformBrowser {
            const INFO: PlatformViewInfo = PlatformViewInfo {
                name: "DriftPlatformBrowser",
                props: &[],
                events: &[],
                commands: &[],
            };

            fn create() -> Box<dyn PlatformView> {
                Box::new(Self)
            }
        }

        byard_core::render::platform::register::<DriftPlatformBrowser>();

        let declared = |commands: Vec<DeclaredCommand>| {
            vec![std::sync::Arc::new(NativeViewDecl {
                platform: true,
                name: "DriftPlatformBrowser".into(),
                props: Vec::new(),
                events: Vec::new(),
                commands,
            })]
        };
        let cmd = |name: &str, args: Vec<NativePropType>| DeclaredCommand {
            name: name.into(),
            args,
            returns: None,
        };
        let manifest = Path::new("byard.toml");

        assert!(
            check_declared_views(
                &declared(vec![
                    cmd("goBack", vec![]),
                    cmd("find", vec![NativePropType::Str]),
                ]),
                manifest,
                true,
            )
            .is_ok()
        );

        let missing = check_declared_views(&declared(vec![cmd("goBack", vec![])]), manifest, true)
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("platform_views.DriftPlatformBrowser.commands")
                && missing.contains("find"),
            "{missing}"
        );

        let wrong_arg = check_declared_views(
            &declared(vec![
                cmd("goBack", vec![]),
                cmd("find", vec![NativePropType::Int]),
            ]),
            manifest,
            true,
        );
        assert!(
            wrong_arg.is_err(),
            "a different argument type is a different command"
        );
    }

    /// A shipped app reads its project as `byard dev` does: the theme's
    /// tokens and declared fonts arrive, and a view in a sibling file is part
    /// of the program. It used to read the entry file alone, so a project's
    /// theme, fonts, other files and packages were all silently absent from
    /// the shipped build.
    #[test]
    fn a_project_brings_its_theme_fonts_and_sibling_views() {
        let dir = std::env::temp_dir().join(format!("byard-app-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../byard-cli/examples/assets/fonts/Manrope-Variable.ttf"),
            dir.join("fonts/Body.ttf"),
        )
        .unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"shipped\"\nentry = \"main.byd\"\n\
             [assets.fonts]\nBody = \"fonts/Body.ttf\"\n\
             [theme.color.light]\nprimary = \"#123456\"\n\
             [http]\nbase_url = \"https://api.example.com\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Card() }\n").unwrap();
        std::fs::write(
            dir.join("card.byd"),
            "View Card() { Text(\"card\") #[font: \"Body\"] }\n",
        )
        .unwrap();

        let Program {
            views, theme, http, ..
        } = load_program(&dir).expect("the project loads");
        assert_eq!(http.base_url.as_deref(), Some("https://api.example.com"));
        let names: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        assert!(names.contains(&"Card"), "the sibling view: {names:?}");
        assert_eq!(theme.color("primary", false), Some(0x0012_3456));
        assert!(theme.font("Body").is_some(), "the declared font");

        // A lone file still runs by itself, in the built-in theme.
        let Program { views, theme, .. } =
            load_program(&dir.join("card.byd")).expect("a lone file loads");
        assert_eq!(views.len(), 1);
        assert!(theme.font("Body").is_none());

        // And a program that does not compile fails with its diagnostics.
        std::fs::write(dir.join("main.byd"), "View Main( {").unwrap();
        let Err(err) = load_program(&dir) else {
            panic!("a broken program must not load");
        };
        assert!(err.as_compile().is_some(), "{err:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A scratch project holding one `main.byd`.
    fn project_with(tag: &str, source: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("byard-app-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"scratch\"\nentry = \"main.byd\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("main.byd"), source).unwrap();
        dir
    }

    /// RFC-0043 acceptance: a misspelt name is `Compile`, not `Platform`,
    /// and the text it renders is `byard check`'s: the file, the line, the
    /// source with a caret under the name, and the suggestion.
    #[test]
    fn a_misspelt_name_is_a_compile_error_with_the_caret_block() {
        let dir = project_with(
            "misspelt",
            "View Main() {\n    var count = 1\n    Text(\"{cuont}\")\n}\n",
        );
        let Err(err) = load_program(&dir) else {
            panic!("a misspelt name must not load");
        };
        assert!(matches!(err, ByardError::Compile(_)), "{err:?}");
        let report = err.as_compile().expect("a CompileReport behind Compile");
        let text = report.render();
        assert!(text.contains("main.byd:3:12: error[UnknownName]"), "{text}");
        assert!(text.contains("did you mean `count`?"), "{text}");
        assert!(text.contains("3 |     Text(\"{cuont}\")"), "{text}");
        assert!(
            text.contains("  |            ^^^^^"),
            "the caret sits under the name: {text}"
        );
        // What `fn main() -> Result<(), ByardError>` prints under it.
        assert_eq!(
            format!("{err:?}"),
            "1 error in the project's views (shown above)"
        );
        assert_eq!(
            err.to_string(),
            "1 error in the project's views (shown above)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RFC-0043 acceptance: no manifest is `Project`, and says where it
    /// looked.
    #[test]
    fn a_missing_manifest_is_a_project_error_naming_the_directory() {
        let dir = std::env::temp_dir().join(format!("byard-app-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let Err(err) = load_program(&dir) else {
            panic!("an empty directory is not a project");
        };
        assert!(matches!(err, ByardError::Project(_)), "{err:?}");
        let searched = dir.canonicalize().unwrap().display().to_string();
        match err.as_project() {
            Some(ProjectError::NoManifest { searched_from }) => {
                assert_eq!(searched_from.display().to_string(), searched);
            }
            other => panic!("expected NoManifest, got {other:?}"),
        }
        assert!(err.to_string().contains(&searched), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A program with no `View` has a diagnostic like any other: it names the
    /// entry file instead of being a message with nowhere to point.
    #[test]
    fn a_program_with_no_view_is_a_compile_diagnostic_in_the_entry_file() {
        let dir = project_with("noview", "// nothing here yet\n");
        let Err(err) = load_program(&dir) else {
            panic!("a program with no view must not load");
        };
        let text = err.as_compile().expect("Compile").render();
        assert!(
            text.starts_with("main.byd:1:1: error[Project]: the program declares no `View`"),
            "{text}"
        );
        assert!(text.contains("1 | // nothing here yet"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only a project or a compile problem is `Project` or `Compile`; the
    /// ones in the window's own path stay `Platform`.
    #[test]
    fn platform_is_not_what_a_broken_project_reports() {
        let dir = project_with("kinds", "View Main( {");
        let Err(err) = load_program(&dir) else {
            panic!("must not load");
        };
        assert!(!matches!(err, ByardError::Platform(_)), "{err:?}");
        assert!(err.as_project().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_store_identity_does_not_come_from_the_entry_file_name() {
        // Almost every app's entry is `src/main.byd`, so keying persistent
        // state on its stem would file every shipped Byard app's store in one
        // directory called `main`, and two unrelated apps would share their
        // settings. The default is the executable, which is as stable as the
        // binary itself.
        let app = App::new("src/main.byd");
        assert_ne!(app.app_id, "main");
        assert_eq!(
            app.app_id,
            executable_name().expect("a test binary has a path")
        );
    }

    #[test]
    fn the_window_title_and_the_store_identity_are_separate() {
        // A title is presentation and may be translated; a store identity is
        // where data lives. Rewording one must not move the other.
        let app = App::new("src/main.byd").title("Weather, translated");
        assert_eq!(app.title, "Weather, translated");
        assert_ne!(app.app_id, "Weather, translated");
    }

    #[test]
    fn app_id_overrides_the_default_and_rebuilds_the_registry() {
        let app = App::new("src/main.byd").app_id("dev.example.weather");
        assert_eq!(app.app_id, "dev.example.weather");
        assert!(app.registry().contains("Store"));
    }

    #[test]
    fn a_launch_argument_is_an_open_item_when_it_is_a_link_or_a_file() {
        let dir = std::env::temp_dir().join(format!("byard-open-args-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, "x").unwrap();
        let items = byard_core::OpenItem::from_args([
            "--flag".to_string(),
            "myapp://doc/1".to_string(),
            file.display().to_string(),
            "1bad://x".to_string(),
            "no-scheme".to_string(),
        ]);
        assert_eq!(
            items,
            [
                byard_core::OpenItem::url("myapp://doc/1"),
                byard_core::OpenItem::path(file.display().to_string())
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_panels_are_unsupported_without_a_bridge_and_bridge_preserves_open_schemes() {
        use byard_core::bridge::BoxFuture;
        use byard_core::cap::system::{
            Notification, PanelKind, PanelOptions, SystemBridge, SystemError,
        };

        struct SpyBridge;
        impl SystemBridge for SpyBridge {
            fn notify(&self, _: Notification) -> BoxFuture<'static, Result<(), SystemError>> {
                Box::pin(async { Ok(()) })
            }
            fn set_badge(&self, _: Option<String>) -> BoxFuture<'static, Result<(), SystemError>> {
                Box::pin(async { Ok(()) })
            }
            fn set_progress(&self, _: Option<f64>) -> BoxFuture<'static, Result<(), SystemError>> {
                Box::pin(async { Ok(()) })
            }
            fn panel(
                &self,
                _: PanelKind,
                _: PanelOptions,
            ) -> BoxFuture<'static, Result<Vec<String>, SystemError>> {
                Box::pin(async { Ok(vec!["/tmp/picked.txt".to_string()]) })
            }
        }

        let mut registry = App::new("src/main.byd").registry();
        let schemes = vec!["myapp".to_string()];
        byard_core::cap::configure_system(&mut registry, &schemes);
        let id = registry.id_of("System").expect("System");
        let err = pollster::block_on(registry.get(id).unwrap().invoke("openFile", vec![]))
            .expect_err("panels need a bridge");
        assert_eq!(
            err.field("kind"),
            Some(&byard_core::bridge::HostValue::Str("unsupported".into()))
        );

        byard_core::cap::configure_system_with(&mut registry, &schemes, Some(Arc::new(SpyBridge)));
        let picked = pollster::block_on(registry.get(id).unwrap().invoke("openFile", vec![]))
            .expect("bridge answered");
        assert_eq!(
            picked,
            byard_core::bridge::HostValue::List(vec![byard_core::bridge::HostValue::Str(
                "/tmp/picked.txt".into()
            )])
        );
        // Attaching the bridge preserved `[system] open_schemes`.
        let refused = pollster::block_on(registry.get(id).unwrap().invoke(
            "openUrl",
            vec![byard_core::bridge::HostValue::Str("file:///x".into())],
        ))
        .expect_err("file: refused");
        assert_eq!(
            refused.field("kind"),
            Some(&byard_core::bridge::HostValue::Str(
                "scheme_not_allowed".into()
            ))
        );
    }

    #[test]
    fn a_toast_launch_argument_is_a_notification_click() {
        assert_eq!(
            notification_click_from_args([
                "--flag".to_string(),
                "byard-notification:dl-1".to_string()
            ]),
            Some("dl-1".to_string())
        );
        assert_eq!(
            notification_click_from_args(["myapp://doc/1".to_string()]),
            None
        );
        // A flag is never the launch text, even if it looks like one.
        assert_eq!(
            notification_click_from_args(["--byard-notification:x".to_string()]),
            None
        );
    }

    /// A controller the app provides, under a name of its own.
    #[derive(Clone)]
    struct Room;
    impl byard_core::bridge::Controller for Room {
        fn type_name(&self) -> &'static str {
            "Room"
        }
        fn invoke(
            &self,
            _method: &str,
            _args: Vec<byard_core::bridge::HostValue>,
        ) -> byard_core::bridge::BoxFuture<
            'static,
            Result<byard_core::bridge::HostValue, byard_core::bridge::HostValue>,
        > {
            Box::pin(async { Ok(byard_core::bridge::HostValue::Unit) })
        }
    }

    #[test]
    fn app_id_after_provide_keeps_the_controller() {
        let app = App::new("src/main.byd")
            .provide(Room)
            .app_id("dev.example.x");
        assert!(app.registry().contains("Room"), "provided before app_id");
        assert!(app.registry().contains("Store"));
        let app = App::new("src/main.byd")
            .app_id("dev.example.x")
            .provide(Room);
        assert!(app.registry().contains("Room"), "provided after app_id");
    }

    #[test]
    fn the_builder_methods_that_touch_the_registry_commute() {
        // Every order of provide, app_id and without_default_capabilities
        // gives the same registry: the controller, and the built-ins unless
        // dropped, and never the built-ins back after they were dropped.
        let steps: [fn(App) -> App; 3] = [
            |a| a.provide(Room),
            |a| a.app_id("dev.example.x"),
            App::without_default_capabilities,
        ];
        let orders = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for order in orders {
            let app = order
                .iter()
                .fold(App::new("src/main.byd"), |app, &i| steps[i](app));
            let registry = app.registry();
            assert!(registry.contains("Room"), "{order:?} lost the controller");
            assert!(!registry.contains("Store"), "{order:?} brought Store back");
            assert!(!registry.contains("Http"), "{order:?} brought Http back");
            assert_eq!(app.app_id, "dev.example.x", "{order:?}");
        }
    }

    #[test]
    fn the_other_builder_methods_leave_the_registry_alone() {
        let app = App::new("src/main.byd")
            .provide(Room)
            .title("T")
            .size(10, 10)
            .hot_reload(true)
            .trace("t.json");
        let registry = app.registry();
        assert!(registry.contains("Room") && registry.contains("Store"));
    }

    #[test]
    fn dropping_the_built_ins_still_does_not_free_up_their_names() {
        // The message used to point at this method as the way to provide your
        // own `Http`. It is not, and a suggestion that does not work is worse
        // than none.
        struct Impostor;
        impl byard_core::bridge::Controller for Impostor {
            fn type_name(&self) -> &'static str {
                "Http"
            }
            fn invoke(
                &self,
                _method: &str,
                _args: Vec<byard_core::bridge::HostValue>,
            ) -> byard_core::bridge::BoxFuture<
                'static,
                Result<byard_core::bridge::HostValue, byard_core::bridge::HostValue>,
            > {
                Box::pin(async { Ok(byard_core::bridge::HostValue::Unit) })
            }
        }
        let app = App::new("src/main.byd")
            .without_default_capabilities()
            .provide(Impostor);
        assert_eq!(app.reserved, vec!["Http"]);
        assert!(
            !app.registry().contains("Http"),
            "the built-in really is gone"
        );
    }

    #[test]
    fn the_reserved_name_report_says_each_name_once() {
        // Two controllers rejected for one name is one problem, and the
        // message should not repeat it.
        struct A;
        struct B;
        macro_rules! http_impostor {
            ($t:ty) => {
                impl byard_core::bridge::Controller for $t {
                    fn type_name(&self) -> &'static str {
                        "Http"
                    }
                    fn invoke(
                        &self,
                        _method: &str,
                        _args: Vec<byard_core::bridge::HostValue>,
                    ) -> byard_core::bridge::BoxFuture<
                        'static,
                        Result<byard_core::bridge::HostValue, byard_core::bridge::HostValue>,
                    > {
                        Box::pin(async { Ok(byard_core::bridge::HostValue::Unit) })
                    }
                }
            };
        }
        http_impostor!(A);
        http_impostor!(B);
        let app = App::new("src/main.byd").provide(A).provide(B);
        let error = app.run().expect_err("a reserved name fails the run");
        assert!(
            matches!(
                &error,
                ByardError::Registration(RegistrationError::ReservedControllers(names))
                    if names == &["Http"]
            ),
            "{error:?}"
        );
        let message = error.to_string();
        // Count within the list itself: the advice that follows names
        // `MyHttp`, which contains `Http` and would make a whole-message count
        // meaningless.
        let list = message
            .split("§7): ")
            .nth(1)
            .and_then(|rest| rest.split('.').next())
            .expect("the message lists the offending names");
        assert_eq!(
            list.matches("Http").count(),
            1,
            "one name, said once: {list}"
        );
        assert!(
            !message.contains("without_default_capabilities"),
            "the message must not offer a door that does not open: {message}"
        );
    }

    #[test]
    fn a_reserved_name_is_rejected_rather_than_shadowing_the_built_in() {
        // RFC-0029 §7. `run()` fails naming it; the check is here because
        // opening a window in a unit test is not an option.
        struct Impostor;
        impl byard_core::bridge::Controller for Impostor {
            fn type_name(&self) -> &'static str {
                "Http"
            }
            fn invoke(
                &self,
                _method: &str,
                _args: Vec<byard_core::bridge::HostValue>,
            ) -> byard_core::bridge::BoxFuture<
                'static,
                Result<byard_core::bridge::HostValue, byard_core::bridge::HostValue>,
            > {
                Box::pin(async { Ok(byard_core::bridge::HostValue::Unit) })
            }
        }
        let app = App::new("src/main.byd").provide(Impostor);
        assert_eq!(app.reserved, vec!["Http"]);
    }

    #[test]
    fn compiled_shared_words_preserves_locale_and_plurals() {
        let ar = byard_core::i18n::Locale::parse("ar-SA").unwrap();
        let forms = byard_core::i18n::PluralForms::new("{n} ملفات")
            .with_zero("لا ملفات")
            .with_one("ملف واحد")
            .with_two("ملفان");
        let catalog = Arc::new(
            crate::Catalog::from_iter([("Save", "حفظ")])
                .with_locale(ar)
                .with_plural("files", forms),
        );
        let words = Arc::new(Words::new(Some(catalog)));
        let shared =
            App::compiled_shared_with_words(Some(&words), byard_core::render::Shared::new());
        let slot = shared.get::<byard_platform::aot::words::Slot>().unwrap();
        let table = slot.table().unwrap();
        assert_eq!(table.direction(), byard_core::i18n::LayoutDirection::Rtl);
        assert_eq!(
            table.locale().map(byard_core::i18n::Locale::to_tag),
            Some("ar-SA".to_string())
        );
        assert_eq!(table.plural("files", 0).as_deref(), Some("لا ملفات"));
        assert_eq!(table.plural("files", 1).as_deref(), Some("ملف واحد"));
        assert_eq!(table.plural("files", 2).as_deref(), Some("ملفان"));
        assert_eq!(table.plural("files", 5).as_deref(), Some("5 ملفات"));
    }
}
