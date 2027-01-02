//! # byard-core
//!
//! The engine core of the Byard UI framework.
//!
//! This crate contains the four subsystems that compose the rendering engine:
//!
//! - [`evaluator`], Reactive state (`Signal<T>`), per-view memory arenas (`ViewArena`),
//!   and dirty-flag collection.
//! - [`atlas`], Layout computation via Taffy and spatial hit-testing via a hash grid.
//! - [`encoder`], Multi-pipeline `wgpu` command dispatch. It draws `SolidBox`,
//!   `DecoratedBox` (gradients, shadows, borders), `Ripple`, `CanvasShape`,
//!   `CanvasFill` (filled paths), `TextureSampler` (images), `VectorMSDF`
//!   (icons and vector glyphs) and `TextGlyph` (text) in one UI pass, plus the
//!   backdrop blur and opacity-group passes, and any pipeline an app registers
//!   through [`render`] (RFC-0039).
//! - [`relay`], Thread management, double-buffered frame swap, and async I/O pool.
//!
//! Cross-subsystem communication goes exclusively through the types defined in
//! [`frame`]. No subsystem module imports from another subsystem directly.
//!
//! ```text
//! encoder  ──┐
//! atlas    ──┤─→  frame  ←─  relay
//! evaluator ─┘
//! ```

pub mod access;
pub mod atlas;
pub mod bridge;
pub mod canvas;
pub mod cap;
pub mod clipboard;
#[cfg(feature = "code-editor")]
pub mod code;
pub mod color;
pub mod console;
pub mod controls;
pub mod edit;
pub mod encoder;
pub mod engine;
pub mod evaluator;
#[cfg(target_family = "wasm")]
pub mod fetch;
pub mod frame;
pub mod gpu;
pub mod i18n;
#[cfg_attr(target_family = "wasm", path = "imaging/page.rs")]
pub mod imaging;
pub mod inspect;
pub mod keyboard;
pub mod light;
pub mod menu;
pub mod motion;
pub mod platform;
pub mod relay;
pub mod render;
#[cfg(feature = "scene")]
pub mod scene;
pub mod surface;
#[doc(hidden)]
pub mod syntax;
pub mod task;
pub mod telemetry;
pub mod text;
pub mod time;
pub mod window;

/// The borrowed-handle traits [`window::WindowContext`] implements, so an app
/// can name `HasWindowHandle` without a dependency of its own (RFC-0069 §1).
pub use raw_window_handle;

pub use clipboard::{Clipboard, MemoryClipboard, SharedClipboard};
pub use encoder::BoxInstance;
pub use encoder::text_glyph::TextLine;
pub use engine::{Census, Engine, Gpu, SurfaceTarget};
pub use menu::{
    ContextMenuDesc, EditCommand, MenuBarDesc, MenuChange, MenuCommand, MenuDesc, MenuEntry,
    MenuId, MenuItemDesc, MenuItemId, MenuRole,
};
pub use platform::{
    ChordKeys, ClickCount, CursorIcon, DragOutKind, DragOutRequest, DropData, DropKind, EventKind,
    GesturePhase, ImeEvent, InputEvent, InputPayload, KeyChord, KeyModifiers, MemoryPressure,
    OpenItem, PhysicalKey, PlatformFocusChange, PlatformHost, PointerButton, PointerId,
    PointerState, SwipeDirection, WindowSize, only_char,
};
pub use relay::Wake;
pub use surface::{
    HIDDEN_GRACE, PerSurface, REST_GRACE, SafeInsets, ScreenInfo, SurfaceChange, SurfaceId,
    SurfaceKind, SurfaceSpec, SurfaceVisibility, Titlebar,
};
pub use window::{
    WindowContext, WindowEntry, WindowHandleSource, WindowView, WindowViews, Windows,
};

/// Trait representing a logic tick execution runner.
pub trait LogicRuntime {
    /// Evaluates a single logic tick, updating the `RenderFrame` and processing dirty target IDs.
    fn evaluate_tick(
        &mut self,
        frame: &mut frame::RenderFrame,
        input_events: &[InputEvent],
        dirty_targets: &[frame::TargetId],
    );

    /// Applies everything the async I/O pool completed since the last tick,
    /// **before** input is processed and before the pull (tick step 0,
    /// RFC-0028 §6). Each payload is type-erased; the implementation downcasts
    /// the shapes it understands and drops the rest (never a panic).
    ///
    /// Returns whether any result actually changed state. The relay uses that
    /// answer to decide whether to wake a `Wait`-mode render loop: a reply
    /// nobody was waiting for should not cost a repaint, and one that wrote a
    /// `var` must not go unseen (RFC-0029 §2).
    ///
    /// Defaulted to "nothing applied" so a runtime with no controllers, every
    /// existing one, is unaffected.
    fn apply_io_results(&mut self, _results: Vec<relay::IoResult>) -> bool {
        false
    }

    /// The menu changes the tick made, in order (RFC-0071 §3): what the relay
    /// hands the main thread so it can install a menu bar or open a context
    /// menu. Drained after every tick, so nothing piles up.
    ///
    /// Defaulted to none, so a runtime with no menus, every existing one, is
    /// unaffected.
    fn take_menu_changes(&mut self) -> Vec<crate::menu::MenuChange> {
        Vec::new()
    }

    /// The render thread evicted persistent textures this runtime's views
    /// owned (RFC-0069 §10a), so each view can upload again when it has the
    /// pixels. Called on the logic thread before the tick that follows the
    /// eviction.
    ///
    /// Defaulted to nothing, so a runtime with no native views, every
    /// existing one, is unaffected.
    fn on_texture_lost(&mut self, _lost: &[render::TextureLost]) {}

    /// Whether the frame just produced is not the last word: something is
    /// still moving, or this tick changed state that only the next tick can
    /// show (an `on measure` that wrote a `var` after layout). The relay then
    /// wakes a `Wait`-mode render loop and ticks again without parking, as
    /// it does for input, so the change appears without the user having to
    /// move the mouse.
    ///
    /// Defaulted to `false`, so a runtime that never animates idles as
    /// before.
    fn wants_another_frame(&self) -> bool {
        false
    }

    /// Whether the single surface of a single-surface program is currently
    /// hidden (RFC-0072 §3). While hidden, the logic loop skips painting and
    /// publishing frames and wakes nothing until an event, timer or reveal
    /// arrives.
    ///
    /// Defaulted to `false`.
    fn is_surface_hidden(&self) -> bool {
        false
    }

    /// Whether the program draws more than one surface (RFC-0068 §1): it has a
    /// `Window`. The relay then drives it through
    /// [`evaluate_surfaces`](Self::evaluate_surfaces) and never calls
    /// [`evaluate_tick`](Self::evaluate_tick), so a single-surface program,
    /// every one there was, runs exactly the loop it always did.
    ///
    /// Defaulted to `false`.
    fn multi_surface(&self) -> bool {
        false
    }

    /// One logic tick of a multi-surface program: routes `input_events` by
    /// their [`InputEvent::surface`], then paints each surface that has
    /// something new into a frame of its own and publishes it with
    /// [`Relay::publish_to`](relay::Relay::publish_to). A surface that was
    /// mounted, reconfigured or unmounted is queued with
    /// [`Relay::push_surface_change`](relay::Relay::push_surface_change)
    /// (RFC-0068 §5).
    ///
    /// Defaulted to a tick that does nothing.
    fn evaluate_surfaces(
        &mut self,
        _relay: &relay::Relay,
        _input_events: &[InputEvent],
    ) -> relay::SurfaceTick {
        relay::SurfaceTick::default()
    }

    /// Takes a pending OS drag-out request produced during the last tick
    /// (RFC-0073 §2).
    ///
    /// Defaulted to `None`.
    fn take_drag_out(&mut self) -> Option<DragOutRequest> {
        None
    }

    /// Whether this runtime tracks [`Wake`] resolution itself through
    /// [`was_woken`](Self::was_woken) (for instance, ignoring wakes for
    /// unmounted or hidden native views). Defaults to `false`, meaning any
    /// wake asks the renderer for a frame.
    fn handles_wake(&self) -> bool {
        false
    }

    /// Notifies the runtime that a [`Wake`] fired before this tick.
    fn on_wake(&mut self, _frame: bool, _view: bool) {}

    /// Whether the tick that just ran should wake the renderer because of a
    /// [`Wake`].
    fn was_woken(&self) -> bool {
        false
    }

    /// Earliest monotonic instant at which this runtime needs a tick with no
    /// input (for example, a compiled view's next timer deadline).
    ///
    /// Defaulted to `None` so runtimes without scheduled wakes remain unaffected.
    fn next_wake(&self) -> Option<time::Instant> {
        None
    }

    /// Runs scheduled work due by `now` (such as a compiled view's timers)
    /// before input is handled. Returns whether state changed.
    fn advance_timers(&mut self, _now: time::Instant) -> bool {
        false
    }

    /// Whether another tick with nothing queued would give the frame already
    /// published, and if so how long the logic thread may sleep before it
    /// asks again. `Some(Duration::MAX)` waits indefinitely for a signal.
    ///
    /// Input, async results, wakes and lost textures end the sleep by
    /// themselves; the answer has to cover what the runtime learns some other
    /// way: a flag another thread sets, a field being made on another thread,
    /// a press that is being held. `None`, the default, ticks on.
    fn at_rest(&self) -> Option<std::time::Duration> {
        None
    }
}

use std::fmt;

/// Errors produced by the Byard engine.
///
/// This enum is `#[non_exhaustive]`, new variants may be added in future
/// releases without breaking downstream code.
#[non_exhaustive]
pub enum ByardError {
    /// A render pipeline failed to compile during initialisation.
    PipelineCompilation {
        /// Name of the pipeline that failed (e.g. `"SolidBox"`).
        pipeline: String,
        /// The underlying error message from `wgpu`.
        reason: String,
    },

    /// The GPU backend does not meet Byard's minimum requirements.
    UnsupportedBackend,

    /// An error from the Atlas subsystem (layout, hit-testing).
    Layout(crate::atlas::AtlasError),

    /// An unrecoverable error occurred while acquiring or presenting a surface texture.
    ///
    /// Transient surface losses (e.g. window minimise/restore) are handled
    /// transparently by [`Engine::render_latest`] and never produce this variant.
    RenderSurface(String),

    /// [`glyphon`] failed to upload shaped glyphs to the GPU atlas.
    ///
    /// The inner string is the original [`glyphon::PrepareError`] message.
    TextPrepare(String),

    /// [`glyphon`] failed to record text draw calls into the render pass.
    ///
    /// The inner string is the original [`glyphon::RenderError`] message.
    TextRender(String),

    /// The OS refused to spawn a thread (e.g. [`relay::Relay`]'s logic thread).
    ///
    /// The inner string is the original [`std::io::Error`] message. Per
    /// RFC-0001 §8, thread-spawn failure is a recoverable condition, not a
    /// panic, the caller decides whether to retry or abort startup.
    ThreadSpawn(String),

    /// The async I/O Tokio runtime failed to initialise.
    ///
    /// The inner string is the original [`std::io::Error`] message produced
    /// by [`tokio::runtime::Builder::build`].
    RuntimeCreation(String),

    /// A [`platform::PlatformHost`] implementation failed to create its
    /// window, `wgpu` surface, or event loop.
    ///
    /// The inner string is the original platform-specific error message
    /// (e.g. from `winit::event_loop::EventLoop::new` or
    /// `wgpu::Instance::create_surface`). `byard-core` never constructs this
    /// variant itself, it exists so host crates (e.g. `byard-platform`)
    /// have a `ByardError` to return from [`platform::PlatformHost::on_resume`]
    /// without inventing their own error type.
    Platform(String),

    /// The project on disk cannot be used: no `byard.toml`, one that does not
    /// parse, a dependency that cannot be resolved or fetched (RFC-0043).
    ///
    /// Boxed because the type behind it, `byard_project::ProjectError`, is
    /// defined in a crate that depends on this one. The `byard` crate's
    /// `ByardErrorExt::as_project` gives it back by name, so code can tell a
    /// broken project from a broken GPU without matching on text.
    Project(Box<dyn std::error::Error + Send + Sync>),

    /// The project's views do not compile (RFC-0043).
    ///
    /// By the time an app sees this, `App::run` and `Shot::shot` have already
    /// printed the diagnostics, with the source line and the suggestion, so
    /// its text is one line saying how many there were. Boxed for the reason
    /// [`Project`](Self::Project) is; `ByardErrorExt::as_compile` gives back
    /// the `byard::CompileReport`, which holds each diagnostic with its file
    /// and span.
    Compile(Box<dyn std::error::Error + Send + Sync>),

    /// What the app registered before it ran cannot be honoured: a controller
    /// or a native view under a name it may not have.
    Registration(RegistrationError),

    /// A file the app asked for, such as the one a trace is written to,
    /// cannot be created or written.
    Io {
        /// The file.
        path: std::path::PathBuf,
        /// The operating system's answer.
        source: std::io::Error,
    },
}

/// Why a process controller could not be started or used (RFC-0080 §14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessControllerError {
    /// The controller's name.
    pub name: String,
    /// Why it could not be started or used.
    pub message: String,
}

/// Why a set of registrations cannot be honoured.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegistrationError {
    /// Controllers under names the framework keeps for its own capabilities
    /// (RFC-0029 §7), sorted, each once.
    ReservedControllers(Vec<String>),
    /// Names more than one native view was registered under (RFC-0039),
    /// sorted, each once.
    DuplicateViews(Vec<String>),
    /// Controllers whose runtime descriptor does not match what the views were
    /// written for (RFC-0080 §4).
    Mismatch(Vec<crate::bridge::contract::Mismatch>),
    /// A controller descriptor failed validation in
    /// [`Interface::of`](crate::bridge::contract::Interface::of).
    InvalidDescriptor(String),
    /// Controller names that appear in both `byard.toml` `[controllers]` and
    /// `App::provide` (RFC-0080 §14).
    ConflictingControllers(Vec<String>),
    /// A process controller failed to start, timed out waiting for `hello`,
    /// sent a bad protocol message or handshake, or the `process-controllers`
    /// feature is disabled when `[controllers]` is present (RFC-0080 §14).
    /// Boxed to keep [`ByardError`] at its existing size.
    ProcessController(Box<ProcessControllerError>),
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedControllers(names) => write!(
                f,
                "these controllers use names the framework reserves for its own \
                 capabilities (RFC-0029 §7): {}. A reserved name cannot be provided \
                 by an app, whatever the capability set; give yours a name of its \
                 own (`MyHttp`) and `inject` that.",
                names.join(", ")
            ),
            Self::DuplicateViews(names) => write!(
                f,
                "these native views were registered under a name another view already \
                 has (RFC-0039): {}. An element name resolves to exactly one view, so \
                 rename one of them rather than letting link order decide which widget \
                 the app draws.",
                names.join(", ")
            ),
            Self::Mismatch(mismatches) => {
                for (i, mismatch) in mismatches.iter().enumerate() {
                    if i > 0 {
                        f.write_str("\n\n")?;
                    }
                    write!(f, "{mismatch}")?;
                }
                Ok(())
            }
            Self::InvalidDescriptor(msg) => f.write_str(msg),
            Self::ConflictingControllers(names) => write!(
                f,
                "these controllers are declared in both `byard.toml` `[controllers]` \
                 and `App::provide` (RFC-0080 §14): {}. Keep each controller in one \
                 place.",
                names.join(", ")
            ),
            Self::ProcessController(err) => {
                write!(f, "controller `{}`: {}", err.name, err.message)
            }
        }
    }
}

impl std::error::Error for RegistrationError {}

impl ByardError {
    /// A [`Project`](Self::Project) error holding `error`.
    #[must_use]
    pub fn project(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Project(Box::new(error))
    }

    /// A [`Compile`](Self::Compile) error holding `report`.
    #[must_use]
    pub fn compile(report: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Compile(Box::new(report))
    }
}

impl fmt::Display for ByardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PipelineCompilation { pipeline, reason } => {
                write!(f, "pipeline '{pipeline}' failed to compile: {reason}")
            }
            Self::UnsupportedBackend => write!(f, "no compatible wgpu backend found"),
            Self::Layout(e) => write!(f, "{e}"),
            Self::RenderSurface(msg) => write!(f, "surface error: {msg}"),
            Self::TextPrepare(msg) => write!(f, "text prepare error: {msg}"),
            Self::TextRender(msg) => write!(f, "text render error: {msg}"),
            Self::ThreadSpawn(msg) => write!(f, "failed to spawn thread: {msg}"),
            Self::RuntimeCreation(msg) => write!(f, "failed to create async runtime: {msg}"),
            Self::Platform(msg) => write!(f, "platform host error: {msg}"),
            Self::Project(e) | Self::Compile(e) => write!(f, "{e}"),
            Self::Registration(e) => write!(f, "{e}"),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

/// What `fn main() -> Result<(), ByardError>` prints: the runtime shows an
/// error returned from `main` with `Debug`, not `Display`.
///
/// The variants that carry a message written for a person
/// ([`Project`](ByardError::Project), [`Compile`](ByardError::Compile),
/// [`Registration`](ByardError::Registration), [`Io`](ByardError::Io)) print
/// it as it reads, so `Error: 1 error in the project's views (shown above)`
/// is what lands under the diagnostics `App::run` printed, rather than the
/// enum's name wrapped round a boxed value. Every other variant is formatted
/// as `#[derive(Debug)]` formats it.
impl fmt::Debug for ByardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PipelineCompilation { pipeline, reason } => f
                .debug_struct("PipelineCompilation")
                .field("pipeline", pipeline)
                .field("reason", reason)
                .finish(),
            Self::UnsupportedBackend => f.write_str("UnsupportedBackend"),
            Self::Layout(e) => f.debug_tuple("Layout").field(e).finish(),
            Self::RenderSurface(m) => f.debug_tuple("RenderSurface").field(m).finish(),
            Self::TextPrepare(m) => f.debug_tuple("TextPrepare").field(m).finish(),
            Self::TextRender(m) => f.debug_tuple("TextRender").field(m).finish(),
            Self::ThreadSpawn(m) => f.debug_tuple("ThreadSpawn").field(m).finish(),
            Self::RuntimeCreation(m) => f.debug_tuple("RuntimeCreation").field(m).finish(),
            Self::Platform(m) => f.debug_tuple("Platform").field(m).finish(),
            Self::Project(e) | Self::Compile(e) => write!(f, "{e}"),
            Self::Registration(_) | Self::Io { .. } => fmt::Display::fmt(self, f),
        }
    }
}

impl From<crate::atlas::AtlasError> for ByardError {
    fn from(e: crate::atlas::AtlasError) -> Self {
        Self::Layout(e)
    }
}

impl std::error::Error for ByardError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Layout(e) => Some(e),
            // Transparent: `Display` already is the inner error's text, so
            // the chain continues from the inner error's own source, or a
            // reporter would print the same message twice.
            Self::Project(e) | Self::Compile(e) => e.source(),
            Self::Io { source, .. } => std::error::Error::source(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byard_error_layout_chains_source() {
        use crate::atlas::AtlasError;
        use std::error::Error;

        let inner_msg = "backend exploded".to_string();
        let atlas_err = AtlasError::Backend(inner_msg);
        let byard_err: ByardError = atlas_err.into();

        assert!(
            byard_err.source().is_some(),
            "Layout variant must expose source"
        );
        assert_eq!(
            byard_err.to_string(),
            "layout backend error: backend exploded"
        );
    }

    #[test]
    fn a_file_error_names_the_file_and_a_registration_error_the_names() {
        let io = ByardError::Io {
            path: "out/trace.json".into(),
            source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        assert!(io.to_string().starts_with("out/trace.json: "), "{io}");
        assert_eq!(format!("{io:?}"), io.to_string());
        let views =
            ByardError::Registration(RegistrationError::DuplicateViews(vec!["Dial".into()]));
        assert!(views.to_string().contains("Dial"), "{views}");
        assert_eq!(format!("{views:?}"), views.to_string());
    }

    #[test]
    fn byard_error_pipeline_has_no_source() {
        use std::error::Error;

        let err = ByardError::PipelineCompilation {
            pipeline: "SolidBox".to_string(),
            reason: "bad shader".to_string(),
        };
        assert!(err.source().is_none());
    }

    #[test]
    fn byard_error_unsupported_backend_display_and_no_source() {
        use std::error::Error;

        let err = ByardError::UnsupportedBackend;
        assert_eq!(err.to_string(), "no compatible wgpu backend found");
        assert!(err.source().is_none());
    }

    #[test]
    fn byard_error_render_surface_display_and_no_source() {
        use std::error::Error;

        let msg = "out of memory on present".to_string();
        let err = ByardError::RenderSurface(msg.clone());
        assert_eq!(err.to_string(), format!("surface error: {msg}"));
        assert!(err.source().is_none());
    }

    #[test]
    fn byard_error_pipeline_display() {
        let err = ByardError::PipelineCompilation {
            pipeline: "SolidBox".to_string(),
            reason: "bad shader".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "pipeline 'SolidBox' failed to compile: bad shader"
        );
    }

    #[test]
    fn byard_error_is_debug() {
        // Debug must not panic for any variant.
        let _ = format!("{:?}", ByardError::UnsupportedBackend);
        let _ = format!(
            "{:?}",
            ByardError::PipelineCompilation {
                pipeline: "x".into(),
                reason: "y".into(),
            }
        );
        let _ = format!("{:?}", ByardError::RenderSurface("z".into()));
    }

    /// A stand-in for a type a higher crate defines: a message, and an
    /// error under it.
    #[derive(Debug)]
    struct Outer;
    impl fmt::Display for Outer {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "1 error in the project's views (shown above)")
        }
    }
    impl std::error::Error for Outer {}

    /// RFC-0043: the new variants read as the message their payload carries;
    /// they are transparent, so the source chain skips them.
    #[test]
    fn project_and_compile_read_as_their_payload() {
        use std::error::Error;

        let project = ByardError::project(std::io::Error::other("no manifest here"));
        assert_eq!(project.to_string(), "no manifest here");
        // Transparent: the text is the inner error's, so the chain skips it.
        assert!(project.source().is_none());
        assert!(matches!(project, ByardError::Project(_)));

        let compile = ByardError::compile(Outer);
        assert_eq!(
            compile.to_string(),
            "1 error in the project's views (shown above)"
        );
        assert!(matches!(compile, ByardError::Compile(_)));
        // The boxed value is the one that went in: a caller can downcast it.
        let ByardError::Compile(inner) = &compile else {
            unreachable!()
        };
        assert!(inner.downcast_ref::<Outer>().is_some());
    }

    /// `fn main() -> Result<(), ByardError>` prints `Debug`. For the two
    /// variants made for a person that is the message, as it reads; every
    /// other variant is formatted as `#[derive(Debug)]` formats it.
    #[test]
    fn debug_is_the_message_for_project_and_compile_and_derived_for_the_rest() {
        let compile = ByardError::compile(Outer);
        assert_eq!(
            format!("{compile:?}"),
            "1 error in the project's views (shown above)"
        );
        let project = ByardError::project(std::io::Error::other("no manifest here"));
        assert_eq!(format!("{project:?}"), "no manifest here");

        assert_eq!(
            format!("{:?}", ByardError::UnsupportedBackend),
            "UnsupportedBackend"
        );
        assert_eq!(
            format!("{:?}", ByardError::Platform("window".into())),
            "Platform(\"window\")"
        );
        assert_eq!(
            format!("{:#?}", ByardError::RenderSurface("lost".into())),
            "RenderSurface(\n    \"lost\",\n)"
        );
        assert_eq!(
            format!(
                "{:?}",
                ByardError::PipelineCompilation {
                    pipeline: "SolidBox".into(),
                    reason: "bad".into(),
                }
            ),
            "PipelineCompilation { pipeline: \"SolidBox\", reason: \"bad\" }"
        );
    }

    /// Errors are returned from every frame's `Result`; the two boxed variants
    /// hold a fat pointer each, which fits in the largest variant that was
    /// already there (two `String`s), so the enum is no bigger for them.
    #[test]
    fn the_new_variants_do_not_grow_the_error() {
        assert_eq!(
            std::mem::size_of::<ByardError>(),
            2 * std::mem::size_of::<String>()
        );
    }
}

#[cfg(all(target_os = "linux", feature = "wayland"))]
pub mod activation;
