//! # byard-platform
//!
//! `winit`-backed implementation of [`byard_core::PlatformHost`] (RFC-0001 §6).
//!
//! This is the only crate in the workspace allowed to depend on `winit`.
//! [`WinitHost`] owns the actual window and event loop; it translates
//! `winit`'s `WindowEvent`s into [`byard_core::PlatformHost`] calls and never
//! leaks a `winit` type through its own public API (`WinitHost::run` takes a
//! generic `PlatformHost` and returns a plain `Result<(), ByardError>`), so
//! downstream crates can depend on `byard-platform` without ever importing
//! `winit` themselves.
//!
//! # Accessibility (RFC-0042)
//!
//! The window also hands the platform's screen-reader API the tree the engine
//! builds for it, through AccessKit, when the `a11y` feature is on (it is off
//! by default). With it on, it costs nothing while no assistive technology is
//! connected. See `access`.

pub mod aot;
mod clipboard;
pub mod cursor;
mod graphics;
pub mod icon;
#[cfg(target_os = "macos")]
mod macos_dnd;
#[cfg(target_os = "macos")]
mod macos_open;
mod main_thread;
mod menus;
#[cfg(feature = "system")]
mod notify;
pub mod pressure;
mod reduced_motion;
#[cfg(feature = "system")]
pub mod single_instance;
#[cfg(target_os = "linux")]
mod system_settings;
mod titlebar;
mod unsupported;
mod views;
pub mod visibility;
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "pure Wayland DnD helpers are unit-tested on every OS"
    )
)]
mod wayland_dnd;
mod windows;
#[cfg(target_os = "linux")]
mod x11_dnd;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
use macos::Chrome;

/// Off macOS the window chrome is the platform's own: nothing to move, and
/// no inset to report (RFC-0073 §1). On Wayland and X11 the app draws its own
/// buttons when it hides the title bar; on Windows the caption's stay.
#[cfg(not(target_os = "macos"))]
mod chrome {
    use byard_core::{SafeInsets, SurfaceSpec, Titlebar};
    use winit::window::Window;

    /// The title bar style, for the inset it implies: the platform owns
    /// everything else.
    #[derive(Debug, Default)]
    pub(crate) struct Chrome {
        titlebar: Titlebar,
    }

    impl Chrome {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        pub(crate) fn apply(&mut self, _window: &Window, spec: &SurfaceSpec) {
            self.titlebar = spec.titlebar;
        }

        #[allow(
            clippy::unused_self,
            reason = "macOS alone moves the buttons of a window"
        )]
        pub(crate) fn keep_buttons(&mut self, _window: &Window) {}

        pub(crate) fn insets(&self, window: &Window) -> SafeInsets {
            let fullscreen = window.fullscreen().is_some();
            // The caption buttons stay native on Windows, so their width is
            // reserved. On Wayland and X11 the app draws its own, so there is
            // nothing the platform covers.
            #[cfg(windows)]
            {
                crate::titlebar::windows_insets(self.titlebar, fullscreen, 138.0)
            }
            #[cfg(not(windows))]
            {
                let _ = (self.titlebar, fullscreen);
                SafeInsets::ZERO
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
use chrome::Chrome;

pub use clipboard::SystemClipboard;
pub use cursor::{CursorSink, CursorTracker};
pub use main_thread::{MainReply, MainThreadClosed, on_main};
pub use pressure::PressureMonitor;
// RFC-0069 §2: the platform-view hosts, and the handle an app shares with
// the engine's presenter.
pub use views::{HOSTS_PLATFORM_VIEWS, PlatformViews, PlatformViewsShared};
pub use visibility::VisibilityTracker;

/// What a program with a `Panel` is told where no Wayland shell backend can
/// run, which since the backend is always built on Linux is every platform
/// but Linux (RFC-0068 §3): `PanelsUnsupported`, the platform, and the
/// `Cargo.toml` line that would not help.
///
/// Public so that `byard::App` can say it without referring to the backend.
#[must_use]
pub fn panels_not_built() -> String {
    unsupported::not_built(std::env::consts::OS)
}

#[cfg(target_os = "linux")]
mod shell;
#[cfg(target_os = "linux")]
pub use shell::ShellHost;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub use shell::wayland;
#[cfg(not(target_os = "linux"))]
mod shell_absent;
#[cfg(not(target_os = "linux"))]
pub use shell_absent::ShellHost;

mod backend;
pub use backend::{Backend, WaylandConnection, choose_backend, wayland_session};

use std::borrow::Cow;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use byard_core::relay::FrameWaker;
use byard_core::window::{WindowContext, WindowViews};
use byard_core::{
    ByardError, DropData, GesturePhase, KeyModifiers, PlatformHost, PointerButton, PointerState,
    SurfaceId, SurfaceVisibility, SwipeDirection, WindowSize,
};
use std::sync::Mutex;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement as _;
#[cfg(target_os = "linux")]
use winit::platform::x11::ActiveEventLoopExtX11;
use winit::window::{Window, WindowId};

/// Control flow combining `poll` mode, `wants_frames`, hidden state, and any
/// pending hidden-surface grace deadline (RFC-0072 §3).
///
/// Split out as a pure function so the decision is unit-testable without a
/// window: a settled or hidden app drops to `Wait` (or a single `WaitUntil`
/// for the grace timer) instead of burning CPU.
fn control_flow_with_deadline(
    poll: bool,
    wants_frames: bool,
    all_hidden: bool,
    deadline: Option<std::time::Instant>,
) -> ControlFlow {
    if poll && wants_frames && !all_hidden {
        ControlFlow::Poll
    } else if let Some(at) = deadline {
        ControlFlow::WaitUntil(at)
    } else {
        ControlFlow::Wait
    }
}

/// The drop a file event carries (RFC-0073 §2): the path as text, at the
/// pointer. winit delivers files on macOS, Windows and X11; URLs, text and
/// images need a handler of Byard's own, and Wayland needs `wl_data_device`.
fn file_drop(path: &std::path::Path, at: (f32, f32)) -> DropData {
    DropData {
        files: vec![path.to_string_lossy().into_owned()],
        at,
        ..DropData::default()
    }
}

/// Where a winit file event is routed (RFC-0073 §2): the pointer position
/// asked of the X server (`x11_dnd`) when it was inside the window, else
/// the last cursor move into it. On X11 the stale cursor is where the
/// pointer was before the drag began, under the source's pointer grab
/// never updated by the drag at all, so the asked position is the drop's.
fn drag_event_point(stale: (f32, f32), refreshed: Option<(f32, f32)>) -> (f32, f32) {
    refreshed.unwrap_or(stale)
}

/// How often the pointer is polled while a file drag hovers an X11 window
/// (RFC-0073 §2): about one frame, so the hover highlight follows the
/// pointer instead of staying where the drag entered.
#[cfg(target_os = "linux")]
const HOVER_POLL_INTERVAL: Duration = Duration::from_millis(16);

/// The control flow for the next loop iteration given whether a file drag
/// is hovering an X11 window. While it hovers and the loop would otherwise
/// block, it wakes on a timer every [`HOVER_POLL_INTERVAL`] to ask the
/// server where the pointer is; once the hover ends nothing polls, and the
/// base flow stands (`Wait` for a settled app, `Poll` for one with frame
/// work, which already wakes every iteration and needs no timer).
#[cfg(target_os = "linux")]
fn hover_control_flow(hovering: bool, base: ControlFlow, now: Instant) -> ControlFlow {
    let next = now + HOVER_POLL_INTERVAL;
    match base {
        ControlFlow::Wait if hovering => ControlFlow::WaitUntil(next),
        ControlFlow::WaitUntil(t) if hovering => ControlFlow::WaitUntil(t.min(next)),
        other => other,
    }
}

/// The position a hover poll re-reports, when the pointer moved since the
/// last one: `None` while it stands still, or where there is no position to
/// ask (off X11), which keeps the hover where it is.
#[cfg(target_os = "linux")]
fn moved_hover(last: (f32, f32), asked: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let now = asked?;
    (now != last).then_some(now)
}

/// A file drag hovering an X11 window (RFC-0073 §2), from `HoveredFile`
/// until `DroppedFile` or `HoveredFileCancelled`: what is being dragged and
/// where the pointer was last reported, so a poll only re-reports a move.
#[cfg(target_os = "linux")]
struct DragHover {
    surface: SurfaceId,
    data: DropData,
    last: (f32, f32),
}

#[cfg(feature = "a11y")]
mod access;

/// What the accessibility bridge is when the feature is off: nothing, behind
/// the same few calls, so the host reads the same either way.
#[cfg(not(feature = "a11y"))]
mod access {
    use byard_core::{PerSurface, PlatformHost};
    use winit::window::Window;

    /// One (empty) adapter per surface, so the host reads the same either way.
    pub(crate) type Bridges = PerSurface<Bridge>;

    /// A window needs no hiding when there is no adapter to build first.
    pub(crate) const NEEDS_HIDDEN_START: bool = false;

    /// Nothing to bridge.
    pub(crate) struct Bridge;

    // The same signatures as the real bridge, so the host calls it the same
    // way with the feature off; there is simply nothing for `self` to be.
    #[allow(clippy::unused_self)]
    impl Bridge {
        pub(crate) fn process_event(&mut self, _: &Window, _: &winit::event::WindowEvent) {}
        pub(crate) fn sync<H: PlatformHost>(&mut self, _: &H, _: &Window) {}
    }
}

/// User events posted to the winit loop.
#[derive(Debug)]
enum UserEvent {
    /// Posted by the logic thread's [`FrameWaker`] when it publishes a frame
    /// that changed in response to input. It carries no data; its only job is
    /// to wake a `Wait`-mode loop so it redraws the update.
    FramePublished,
    /// A controller asked for something on the main thread (RFC-0069 §1):
    /// jobs are in the dispatcher, and this only wakes the loop to drain them.
    MainJobs,
    /// The screen-reader adapter has something to say (RFC-0042 §5): a reader
    /// connected or left, or asked a node to act.
    #[cfg(feature = "a11y")]
    Access(accesskit_winit::Event),
    /// The system opened a URL or a file into the app (RFC-0073 §6).
    #[cfg(any(target_os = "macos", all(target_os = "linux", feature = "system")))]
    Opened(byard_core::OpenItem),
    /// The user clicked one of the app's system notifications (RFC-0073 §5),
    /// carrying the id it was posted with.
    #[cfg(feature = "system")]
    NotificationClicked(String),
    /// Platform drag-and-drop hover entered or moved over `surface` (RFC-0073 §2).
    #[cfg(target_os = "macos")]
    DragEntered(SurfaceId, DropData),
    /// Platform drag-and-drop hover left `surface` (RFC-0073 §2).
    #[cfg(target_os = "macos")]
    DragLeft(SurfaceId),
    /// Platform drag-and-drop released over `surface` (RFC-0073 §2).
    #[cfg(target_os = "macos")]
    Drop(SurfaceId, DropData),
    /// OS memory pressure notification (RFC-0072 §4).
    MemoryPressure(byard_core::MemoryPressure),
}

#[cfg(feature = "a11y")]
impl From<accesskit_winit::Event> for UserEvent {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

/// A `winit`-backed [`PlatformHost`] driver.
///
/// Construct with [`WinitHost::new`] and hand it a [`PlatformHost`]
/// implementation via [`WinitHost::run`], which blocks until the window is
/// closed (or a [`PlatformHost`] callback returns an error).
pub struct WinitHost {
    title: String,
    width: u32,
    height: u32,
    /// When `true`, uses `ControlFlow::Poll` so the event loop spins
    /// continuously and new `RenderFrame`s are presented without waiting
    /// for a user input event. Intended for `byard dev` where hot-reload
    /// must appear immediately after a file save.
    poll: bool,
    /// The app's icon, as the file has it.
    icon: Option<Cow<'static, [u8]>>,
    /// The id the desktop knows the window by: see [`WinitHost::with_app_id`].
    app_id: String,
    /// Single-instance listener for forwarded launches (RFC-0073 §6).
    #[cfg(feature = "system")]
    single_instance: Option<single_instance::Forwarder>,
    /// How to make the `System` bridge, when the app asked for one (see
    /// [`WinitHost::with_system_bridge`]).
    #[cfg(feature = "system")]
    system_bridge: Option<notify::BridgeFactory>,
    /// The views this host tells about the window (RFC-0069 §1).
    views: WindowViews,
}

impl WinitHost {
    /// Creates a host that will open a window with the given title and
    /// initial size (in logical pixels).
    pub fn new(title: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            title: title.into(),
            width,
            height,
            poll: false,
            icon: None,
            app_id: DEFAULT_APP_ID.to_string(),
            #[cfg(feature = "system")]
            single_instance: None,
            #[cfg(feature = "system")]
            system_bridge: None,
            views: WindowViews::new(),
        }
    }

    /// Names the app the window belongs to, the id a Linux desktop matches to
    /// the app's `.desktop` file, its icon and its window rules (`WM_CLASS` on
    /// X11, where `WinitHost` runs on Linux; Wayland runs on [`ShellHost`]).
    /// Defaults to `dev.byard.Byard`, the id of Byard's own tools. Other
    /// platforms have no such id and ignore it.
    #[must_use]
    pub fn with_app_id(mut self, app_id: impl Into<String>) -> Self {
        self.app_id = app_id.into();
        self
    }

    /// Gives the app an icon: a PNG or a JPEG, as its file has it. Shown in the
    /// title bar and the taskbar on Windows and on X11 (the Linux backend
    /// `WinitHost` runs on; Wayland apps take their icon from their `.desktop`
    /// file via `app_id`). macOS takes an app's icon from its bundle, and shows
    /// this one in the Dock, in the shape of its own icons
    /// ([`icon::MacIcon`]), for an app that runs outside of one.
    #[must_use]
    pub fn with_icon(mut self, picture: impl Into<Cow<'static, [u8]>>) -> Self {
        self.icon = Some(picture.into());
        self
    }

    /// Switches the event loop to `ControlFlow::Poll`, redraws are requested
    /// on every iteration instead of waiting for the next OS event.
    ///
    /// Use this for dev tools (e.g. `byard dev`) where file-change frames must
    /// appear without requiring a mouse event to unblock the event loop.
    #[must_use]
    pub fn with_poll(mut self) -> Self {
        self.poll = true;
        self
    }

    /// Listens for arguments forwarded from a second launch of this app and
    /// delivers them to [`PlatformHost::on_open`] (RFC-0073 §6). Behind the
    /// `system` feature.
    #[cfg(feature = "system")]
    #[must_use]
    pub fn with_single_instance(mut self, lock: single_instance::InstanceLock) -> Self {
        self.single_instance = Some(lock.into_forwarder());
        self
    }

    /// Gives the program a `System` bridge: notifications, the dock or taskbar
    /// badge and progress, and the native open and save panels. Without it
    /// `System` answers `err unsupported` for those, and none of their code is
    /// reachable from this host. Behind the `system` feature.
    #[cfg(feature = "system")]
    #[must_use]
    pub fn with_system_bridge(mut self) -> Self {
        self.system_bridge = Some(notify::bridge);
        self
    }

    /// Tells `view` about every window this host makes (RFC-0069 §1).
    ///
    /// The view receives the window's [`WindowContext`] when the window is
    /// made and hears that it is going before the window is dropped, so a
    /// handle it attached to is never left dangling. A host with no view
    /// builds no context and pays nothing for this.
    #[must_use]
    pub fn with_window_view(mut self, view: impl byard_core::window::WindowView + 'static) -> Self {
        self.views.add(view);
        self
    }

    /// Gives the host the views it tells about the windows it makes (RFC-0069
    /// §1): the ones an app registered with `App::window_view`.
    ///
    /// A host with no views builds no context and pays nothing for this, so
    /// an app that registered none takes the same path as before.
    #[must_use]
    pub fn with_window_views(mut self, views: WindowViews) -> Self {
        self.views = views;
        self
    }

    /// Runs the `winit` event loop until the window closes, dispatching
    /// every relevant OS event to `host`.
    ///
    /// This call blocks the calling thread for the lifetime of the window,
    /// per RFC-0001 §6, this is the render thread; it never shares mutable
    /// state with a logic thread, so blocking here is exactly what the
    /// concurrency model expects.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::Platform`] if the event loop or window itself
    /// fails to initialise, or whatever [`ByardError`] a [`PlatformHost`]
    /// callback returns (e.g. [`Engine::init`](byard_core::engine::Engine::init)
    /// failing inside [`PlatformHost::on_resume`]), `winit`'s
    /// `ApplicationHandler` callbacks are themselves infallible, so such
    /// errors are captured internally and surfaced here once the loop exits.
    pub fn run<H: PlatformHost>(self, host: H) -> Result<(), ByardError> {
        // Before any thread of the program allocates (RFC-0072 §4).
        byard_core::telemetry::limit_heap_arenas();
        // A user-event loop so the logic thread can wake it via a proxy when it
        // publishes a changed frame (see `FramePublished` / the frame waker).
        let mut builder = EventLoop::<UserEvent>::with_user_event();
        // RFC-0071 §3: a Win32 menu reports its choice as `WM_COMMAND`, which
        // only a message hook sees before winit.
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::EventLoopBuilderExtWindows;
            builder.with_msg_hook(menus::msg_hook);
        }
        let event_loop = builder
            .build()
            .map_err(|e| ByardError::Platform(e.to_string()))?;
        // `System` (RFC-0073 §5, §6), when the app asked for it.
        #[cfg(feature = "system")]
        let system_bridge = start_system(
            &event_loop,
            &self.app_id,
            self.system_bridge,
            self.single_instance,
        );
        // The delegate winit just installed does not forward opened URLs or
        // files; this adds the two methods to it (RFC-0073 §6).
        #[cfg(target_os = "macos")]
        macos_open::install(event_loop.create_proxy());
        // Poll mode for live-reload dev tools; Wait mode for shipped applications
        // (waits for OS events, no busy-loop, saves battery on static scenes).
        if self.poll {
            event_loop.set_control_flow(ControlFlow::Poll);
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }

        // The waker handed to the host's `Engine`: each call posts a
        // `FramePublished` to this loop, which redraws on receipt. The proxy is
        // wrapped in a `Mutex` so the closure is `Sync` regardless of whether
        // `EventLoopProxy` is, satisfying the `FrameWaker` bound; the lock is
        // only ever taken by the single logic thread, so it never contends.
        let access_proxy = event_loop.create_proxy();
        let pressure_proxy = Mutex::new(event_loop.create_proxy());
        let _pressure = pressure::PressureMonitor::start(move |level| {
            if let Ok(proxy) = pressure_proxy.lock() {
                let _ = proxy.send_event(UserEvent::MemoryPressure(level));
            }
        });
        let proxy = Mutex::new(event_loop.create_proxy());
        let waker: FrameWaker = std::sync::Arc::new(move || {
            if let Ok(proxy) = proxy.lock() {
                let _ = proxy.send_event(UserEvent::FramePublished);
            }
        });

        // winit knows no appearance on X11, so the desktop is asked, before
        // the graphics are started, which takes longer.
        #[cfg(target_os = "linux")]
        let mut host = host;
        #[cfg(target_os = "linux")]
        let settings =
            system_settings::SystemSettings::follow(&mut host, std::sync::Arc::clone(&waker));

        // RFC-0069 §1: the main thread's queue for controllers that ask for a
        // window. The proxy only wakes the loop; the jobs wait in the
        // dispatcher until `user_event` drains them.
        let main_proxy = Mutex::new(event_loop.create_proxy());
        let dispatcher = main_thread::Dispatcher::make(move || {
            if let Ok(proxy) = main_proxy.lock() {
                let _ = proxy.send_event(UserEvent::MainJobs);
            }
        });
        let _main_guard = main_thread::install(dispatcher);
        #[cfg(target_os = "linux")]
        let x11_backend = {
            use winit::platform::x11::EventLoopExtX11;
            event_loop.is_x11()
        };

        let mut app = WinitApp {
            multi: host.is_multi_surface(),
            host,
            started: false,
            instance: None,
            slots: byard_core::PerSurface::new(),
            wins: windows::Windows::default(),
            redraws: Vec::new(),
            title: self.title,
            width: self.width,
            height: self.height,
            icon: self.icon,
            app_id: self.app_id,
            views: self.views,
            fatal: None,
            poll: self.poll,
            waker,
            modifiers: KeyModifiers::default(),
            chord_keys: byard_core::ChordKeys::default(),
            wheel_phases: WheelPhases::default(),
            swipe: SwipeAccum::default(),
            clock: std::time::Instant::now(),
            visibility: VisibilityTracker::new(),
            access_proxy,
            access: access::Bridges::new(),
            menus: menus::Menus::new(),
            #[cfg(target_os = "linux")]
            settings,
            #[cfg(target_os = "linux")]
            x11_backend,
            #[cfg(target_os = "linux")]
            drag_hover: None,
        };

        // Before the program starts, as `on_system_bridge` promises: the
        // registry `inject System` resolves against is built after this.
        #[cfg(feature = "system")]
        if let Some(bridge) = system_bridge {
            app.host.on_system_bridge(bridge);
        }

        let ran = event_loop
            .run_app(&mut app)
            .map_err(|e| ByardError::Platform(e.to_string()));
        // No host is running after this, so `on_main` is closed before the
        // views are told the windows are going.
        main_thread::uninstall();
        let fatal = app.fatal.take();
        drop(app);
        ran?;

        fatal.map_or(Ok(()), Err)
    }
}

/// Starts what `System` needs from this loop (RFC-0073 §5, §6): the bridge,
/// whose notification clicks wake the loop (what must run on its thread goes
/// through the main-thread queue), and the listener for a second launch's
/// arguments.
#[cfg(feature = "system")]
fn start_system(
    event_loop: &EventLoop<UserEvent>,
    app_id: &str,
    bridge: Option<notify::BridgeFactory>,
    single_instance: Option<single_instance::Forwarder>,
) -> Option<Arc<dyn byard_core::cap::system::SystemBridge>> {
    let system_bridge = bridge.map(|make| {
        let click_proxy = event_loop.create_proxy();
        make(
            app_id,
            Arc::new(move |id| {
                let _ = click_proxy.send_event(UserEvent::NotificationClicked(id));
            }),
        )
    });
    if let Some(start) = single_instance {
        let open_proxy = event_loop.create_proxy();
        start(Box::new(move |item| {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let _ = open_proxy.send_event(UserEvent::Opened(item));
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let _ = (&open_proxy, item);
        }));
    }
    system_bridge
}

/// One open window of the program: what the host keeps beside it.
struct Slot {
    window: Arc<Window>,
    /// The surface this window draws.
    surface: SurfaceId,
    /// The `as` name the program gave it, or its title.
    name: String,
    /// The cursor's last position in this window, logical.
    cursor_pos: (f32, f32),
    /// The caret last handed to this window's IME, `None` while it is off
    /// (RFC-0040 §4). Kept so the window is only told when something changed.
    ime: Option<byard_core::frame::TextInputState>,
    /// Positioner data if this window is a popup surface (RFC-0071 §4).
    popup: Option<byard_core::surface::PopupSpec>,
    /// Set when the window was created hidden because an X11 override-redirect
    /// popup is mapped at creation with no background buffer and would show a
    /// black rectangle until its first frame; cleared when that frame is
    /// presented and the window is shown.
    pending_reveal: bool,
    /// The cursor last applied to this window (RFC-0073 §4). Kept so moving
    /// within one element makes no platform call.
    cursor: cursor::CursorTracker,
    /// The window's id on the X server (RFC-0073 §2), `0` off X11: what a
    /// file event's pointer position is queried against (`x11_dnd`).
    #[cfg(target_os = "linux")]
    x11_id: u32,
    /// The title bar style and button placement the window has (RFC-0073 §1).
    chrome: Chrome,
    /// The last press on a drag region, so a second one nearby performs the
    /// platform's title-bar double-click action on macOS and Linux.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    last_drag_press: Option<(std::time::Instant, (f32, f32))>,
}

impl Slot {
    fn new(
        window: Arc<Window>,
        surface: SurfaceId,
        name: String,
        popup: Option<byard_core::surface::PopupSpec>,
        pending_reveal: bool,
    ) -> Self {
        Self {
            #[cfg(target_os = "linux")]
            x11_id: xlib_window_id(&window),
            window,
            surface,
            name,
            cursor_pos: (0.0, 0.0),
            ime: None,
            popup,
            pending_reveal,
            cursor: cursor::CursorTracker::new(),
            chrome: Chrome::new(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            last_drag_press: None,
        }
    }
}

/// Computes a popup's screen top-left `(x, y)` from its `PopupSpec`, the
/// parent window's screen origin `(px, py)`, and the monitor area
/// `(mx, my, mw, mh)`, all in the same unit (physical pixels on X11),
/// flipping and sliding inside the monitor.
#[allow(clippy::cast_possible_truncation)]
fn popup_screen_position(
    parent_pos: (f64, f64),
    monitor: (f64, f64, f64, f64),
    popup: &byard_core::surface::PopupSpec,
    size: (f32, f32),
) -> (f64, f64) {
    let constraint = byard_core::surface::Rect::new(
        (monitor.0 - parent_pos.0).round() as i32,
        (monitor.1 - parent_pos.1).round() as i32,
        monitor.2.round().max(1.0) as i32,
        monitor.3.round().max(1.0) as i32,
    );
    let pop_size = byard_core::surface::Size::new(
        size.0.ceil().max(1.0) as i32,
        size.1.ceil().max(1.0) as i32,
    );
    let placed = popup
        .positioner(pop_size, constraint)
        .solve()
        .unwrap_or_else(|_| {
            byard_core::surface::Rect::new(
                popup.anchor_rect.x,
                popup.anchor_rect.y + popup.anchor_rect.height,
                pop_size.width,
                pop_size.height,
            )
        });
    (
        parent_pos.0 + f64::from(placed.x),
        parent_pos.1 + f64::from(placed.y),
    )
}

/// Whether a window of `kind` on an X11 session must be created hidden and
/// shown only once its first frame is presented: an override-redirect popup
/// is mapped at creation with no background buffer, so until the first frame
/// lands it shows an undefined (black) rectangle.
fn popup_starts_hidden(kind: byard_core::SurfaceKind, on_x11: bool) -> bool {
    on_x11 && kind == byard_core::SurfaceKind::Popup
}

/// The monitor, among `monitors` as `(x, y, width, height)`, whose rectangle
/// contains `pos`, if any.
///
/// On X11 `Window::current_monitor` is the monitor cached when the window was
/// created, which need not be the one the window is on now: with several
/// outputs it can be the first one while the window sits on the second, and
/// clamping a popup against that rectangle slides it to the far side of the
/// wrong monitor. The popup's flip/slide constraint therefore comes from the
/// monitor that actually contains its parent.
fn monitor_containing(
    monitors: &[(i32, i32, u32, u32)],
    pos: (i32, i32),
) -> Option<(i32, i32, u32, u32)> {
    monitors.iter().copied().find(|&(x, y, w, h)| {
        i64::from(pos.0) >= i64::from(x)
            && i64::from(pos.0) < i64::from(x) + i64::from(w)
            && i64::from(pos.1) >= i64::from(y)
            && i64::from(pos.1) < i64::from(y) + i64::from(h)
    })
}

/// Resolves a popup's screen position in physical pixels, relative to its
/// open parent window in `slots` if the parent's position is known. Physical
/// throughout: an X11 window is positioned with a `PhysicalPosition`, and
/// dividing by the parent's scale factor first would only re-multiply inside
/// `with_position`, misplacing the popup on any scaled or second monitor.
fn parent_popup_pos(
    slots: &byard_core::PerSurface<Slot>,
    spec: &byard_core::SurfaceSpec,
) -> Option<(i32, i32)> {
    if spec.kind != byard_core::SurfaceKind::Popup {
        return None;
    }
    let popup = spec.popup.as_ref()?;
    let parent = slots.get(popup.parent)?;
    let inner = parent.window.inner_position().ok()?;
    let parent_pos = (f64::from(inner.x), f64::from(inner.y));
    let monitors: Vec<(i32, i32, u32, u32)> = parent
        .window
        .available_monitors()
        .map(|m| {
            let p = m.position();
            let s = m.size();
            (p.x, p.y, s.width, s.height)
        })
        .collect();
    let monitor = monitor_containing(&monitors, (inner.x, inner.y)).map_or(
        // No reported monitor holds the parent (X11 can place a window past
        // the edge of every reported monitor): place at the anchor without
        // clamping rather than sliding the popup across a monitor the
        // parent is not on.
        (parent_pos.0 - 1.0e6, parent_pos.1 - 1.0e6, 2.0e6, 2.0e6),
        |(x, y, w, h)| (f64::from(x), f64::from(y), f64::from(w), f64::from(h)),
    );
    let (x, y) = popup_screen_position(parent_pos, monitor, popup, spec.size);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some((x.round() as i32, y.round() as i32))
}

/// Whether `candidate` is an ancestor popup of `descendant` (follows
/// `PopupSpec::parent`).
fn is_popup_ancestor(
    slots: &byard_core::PerSurface<Slot>,
    candidate: SurfaceId,
    descendant: SurfaceId,
) -> bool {
    let mut cur = descendant;
    for _ in 0..16 {
        let Some(parent) = slots.get(cur).and_then(|s| s.popup).map(|p| p.parent) else {
            return false;
        };
        if parent == candidate {
            return true;
        }
        cur = parent;
    }
    false
}

/// The window's id on the X server, for the drag-position watch, or `0`
/// off X11.
#[cfg(target_os = "linux")]
fn xlib_window_id(window: &Window) -> u32 {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().map(|h| h.as_raw()) {
        // An X resource id fits a `u32` on any server there is; one that
        // did not would simply never be watched. winit's X11 backend
        // reports the XCB spelling of the same id.
        Ok(RawWindowHandle::Xlib(handle)) => u32::try_from(handle.window).unwrap_or(u32::MAX),
        Ok(RawWindowHandle::Xcb(handle)) => handle.window.get(),
        _ => 0,
    }
}

/// Whether the platform draws the window's decorations, from what the spec
/// asks (RFC-0073 §1).
///
/// macOS keeps them when the title bar is hidden: they are what the traffic
/// lights live in. On Wayland and X11 hiding the title bar means no
/// decorations at all, and the app draws its own buttons. Windows keeps them
/// too, so the caption buttons and Snap Layouts stay native.
fn decorations(spec: &byard_core::SurfaceSpec) -> bool {
    if spec.titlebar == byard_core::Titlebar::Hidden && cfg!(target_os = "linux") {
        false
    } else {
        spec.decorations
    }
}

/// Applies the title bar style to a window being made, where the platform's
/// attribute extensions are the only way to set it before the window exists.
fn titlebar_attributes(
    attrs: winit::window::WindowAttributes,
    spec: &byard_core::SurfaceSpec,
) -> winit::window::WindowAttributes {
    #[cfg(target_os = "macos")]
    {
        macos::apply_attributes(attrs, spec)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = spec;
        attrs
    }
}

/// The smallest or largest size a window may be resized to, from a bound per
/// axis: an axis with no bound is left open (`open`). `None` when neither
/// axis has one.
fn bound_size(bound: (Option<f32>, Option<f32>), open: f64) -> Option<LogicalSize<f64>> {
    if bound.0.is_none() && bound.1.is_none() {
        return None;
    }
    Some(LogicalSize::new(
        bound.0.map_or(open, f64::from),
        bound.1.map_or(open, f64::from),
    ))
}

/// What a window of the program is opened with, from its spec.
fn window_attributes(
    spec: &byard_core::SurfaceSpec,
    app_id: &str,
    icon: Option<winit::window::Icon>,
) -> winit::window::WindowAttributes {
    let mut attrs = Window::default_attributes()
        .with_title(&spec.title)
        .with_inner_size(LogicalSize::new(
            f64::from(spec.size.0),
            f64::from(spec.size.1),
        ))
        .with_resizable(spec.resizable)
        .with_decorations(decorations(spec))
        .with_transparent(spec.transparent)
        .with_window_icon(icon)
        .with_visible(!access::NEEDS_HIDDEN_START);
    if let Some((x, y)) = spec.position {
        attrs = attrs.with_position(winit::dpi::LogicalPosition::new(f64::from(x), f64::from(y)));
    }
    attrs = titlebar_attributes(attrs, spec);
    if let Some(min) = bound_size(spec.min_size, 0.0) {
        attrs = attrs.with_min_inner_size(min);
    }
    if let Some(max) = bound_size(spec.max_size, 1.0e6) {
        attrs = attrs.with_max_inner_size(max);
    }
    with_app_id(attrs, app_id)
}

/// Adapts a [`PlatformHost`] to `winit`'s `ApplicationHandler`.
///
/// A program of one window keeps it in `slots` as [`SurfaceId::MAIN`] and
/// runs the code it always did. A program of several (RFC-0068 §2, §8) opens
/// no window at first: the logic thread is started, and a window is made for
/// each [`byard_core::SurfaceChange::Create`] it asks for, the first of which
/// is the engine's first surface.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is its own startup fact, read where it is used"
)]
struct WinitApp<H: PlatformHost> {
    host: H,
    /// Whether the program has several windows, asked of the host once.
    multi: bool,
    started: bool,
    /// Used to make the surface of each window after the first.
    instance: Option<wgpu::Instance>,
    /// The open windows, by surface.
    slots: byard_core::PerSurface<Slot>,
    /// What decides which windows are open (a program of several).
    wins: windows::Windows,
    /// The surfaces that asked for a redraw in this round of the event loop.
    redraws: Vec<SurfaceId>,
    title: String,
    width: u32,
    height: u32,
    /// The app's icon as its file has it, if there is one.
    icon: Option<Cow<'static, [u8]>>,
    /// The id the desktop knows the window by.
    app_id: String,
    /// The views the host tells about each window (RFC-0069 §1). Empty for a
    /// program that uses none.
    views: WindowViews,
    /// Set when a [`PlatformHost`] callback returns `Err`, since
    /// `ApplicationHandler`'s methods can't themselves return a `Result`.
    /// `WinitHost::run` checks this after the event loop exits and surfaces
    /// it to its own caller.
    fatal: Option<ByardError>,
    /// Mirror of [`WinitHost::poll`]: when `true`, `about_to_wait` requests
    /// a redraw on every event-loop iteration so hot-reload frames appear
    /// immediately without waiting for the next user input event.
    poll: bool,
    /// Frame waker installed on the host's `Engine` in `resumed`; fired by the
    /// logic thread to wake this loop when a changed frame is ready.
    waker: FrameWaker,
    /// Latest modifier state, tracked so a key event can be offered to the host
    /// as a chord before it reaches the router (RFC-0030 §V3).
    modifiers: KeyModifiers,
    /// The keys pressed as part of a chord, by the name they had in it.
    chord_keys: byard_core::ChordKeys,
    /// The wheel stream's phase, so a wheel's own end is told from the
    /// platform's momentum after it (RFC-0073 §3).
    wheel_phases: WheelPhases,
    /// A horizontal wheel or pan being read as a two-finger swipe
    /// (RFC-0073 §3).
    swipe: SwipeAccum,
    /// A monotonic clock for the momentum gap, in milliseconds.
    clock: std::time::Instant,
    /// Per-surface visibility state machine (RFC-0072 §3).
    visibility: VisibilityTracker,
    /// The proxy the screen-reader adapter posts its events through.
    #[cfg_attr(
        not(feature = "a11y"),
        allow(dead_code, reason = "only the AccessKit bridge uses it")
    )]
    access_proxy: winit::event_loop::EventLoopProxy<UserEvent>,
    /// The screen-reader adapter of each window, once it exists (RFC-0042).
    access: access::Bridges,
    /// The native menus of the program (RFC-0071 §3).
    menus: menus::Menus,
    /// What the desktop says of light or dark (RFC-0071 §5), and of motion.
    #[cfg(target_os = "linux")]
    settings: system_settings::SystemSettings,
    /// Whether the event loop runs on X11, asked of winit once at startup:
    /// only there does a file event arrive without its position (RFC-0073
    /// §2, see `x11_dnd`).
    #[cfg(target_os = "linux")]
    x11_backend: bool,
    /// The file drag currently hovering an X11 window, if any (RFC-0073
    /// §2), from `HoveredFile` until `DroppedFile` or `HoveredFileCancelled`.
    /// While it is set the pointer is polled (`poll_drag_hover`): a drag
    /// source grabs the pointer, so no motion events arrive during the
    /// hover and the asked position is the only current one.
    #[cfg(target_os = "linux")]
    drag_hover: Option<DragHover>,
}

/// The host's windows as [`windows::Backend`]: the real thing.
struct Real<'a, H: PlatformHost> {
    app: &'a mut WinitApp<H>,
    event_loop: &'a ActiveEventLoop,
}

impl<H: PlatformHost> windows::Backend for Real<'_, H> {
    fn create(&mut self, id: SurfaceId, spec: &byard_core::SurfaceSpec) -> Result<(), String> {
        let app = &mut *self.app;
        let icon = app.icon_for_window();
        let mut attrs = window_attributes(spec, &app.app_id, icon);
        #[cfg(target_os = "linux")]
        let on_x11 = self.event_loop.is_x11();
        #[cfg(not(target_os = "linux"))]
        let on_x11 = false;
        // An X11 popup is an override-redirect window: mapped at creation
        // with no background buffer, so it opens hidden and is shown when its
        // first frame is presented (never a black rectangle).
        let pending_reveal = popup_starts_hidden(spec.kind, on_x11);
        if spec.kind == byard_core::SurfaceKind::Popup {
            #[cfg(target_os = "linux")]
            if on_x11 {
                use winit::platform::x11::{WindowAttributesExtX11, WindowType};
                attrs = attrs
                    .with_override_redirect(true)
                    .with_x11_window_type(vec![WindowType::PopupMenu]);
            }
            if let Some((px, py)) = parent_popup_pos(&app.slots, spec) {
                attrs = attrs.with_position(PhysicalPosition::new(px, py));
            }
        }
        if pending_reveal {
            attrs = attrs.with_visible(false);
        }
        let window = self
            .event_loop
            .create_window(attrs)
            .map(Arc::new)
            .map_err(|e| e.to_string())?;
        app.attach_access(self.event_loop, &window, id, !pending_reveal);
        #[cfg(feature = "system")]
        crate::notify::set_main_window(&window);
        #[cfg(target_os = "macos")]
        macos_dnd::attach(&window, id, app.access_proxy.clone());
        let Some(mut instance) = app.instance.take() else {
            return Err("the program has no graphics instance".to_string());
        };
        let on = |instance: &wgpu::Instance| instance.create_surface(Arc::clone(&window));
        let surface = if app.slots.is_empty() {
            graphics::first_surface(&mut instance, on)
        } else {
            on(&instance)
        }
        .map_err(|e| e.to_string())?;
        let mut size = to_window_size(window.inner_size(), window.scale_factor());
        size.refresh_rate_mhz = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz());
        let made = app
            .host
            .on_surface_created(&instance, id, surface, size, spec.transparent)
            .map_err(|e| e.to_string());
        app.instance = Some(instance);
        made?;
        if !app.views.is_empty() {
            let context = WindowContext::new(&*window, id, window.scale_factor());
            app.views.attached(&context);
        }
        // The appearance the program opens in, from its first window.
        if app.slots.is_empty() {
            if let Some(theme) = window.theme() {
                app.host
                    .on_system_scheme(theme == winit::window::Theme::Dark);
            }
            reduced_motion::tell(&mut app.host);
        }
        app.menus.attach(id, &window);
        let mut slot = Slot::new(window, id, spec.name.clone(), spec.popup, pending_reveal);
        slot.chrome.apply(&slot.window, spec);
        let insets = slot.chrome.insets(&slot.window);
        app.slots.insert(id, slot);
        if let Some(vis) = app.visibility.register(id) {
            app.host.on_surface_visibility(id, vis);
        }
        app.host.on_safe_insets(id, insets);
        Ok(())
    }

    fn configure(&mut self, id: SurfaceId, spec: &byard_core::SurfaceSpec) {
        let popup_pos = parent_popup_pos(&self.app.slots, spec);
        let insets = {
            let Some(slot) = self.app.slots.get_mut(id) else {
                return;
            };
            slot.popup = spec.popup;
            let w = &slot.window;
            w.set_title(&spec.title);
            w.set_min_inner_size(bound_size(spec.min_size, 0.0));
            w.set_max_inner_size(bound_size(spec.max_size, 1.0e6));
            w.set_resizable(spec.resizable);
            w.set_decorations(decorations(spec));
            w.set_transparent(spec.transparent);
            if spec.kind == byard_core::SurfaceKind::Popup {
                if spec.size.0 > 0.0 && spec.size.1 > 0.0 {
                    let _ = w.request_inner_size(LogicalSize::new(
                        f64::from(spec.size.0),
                        f64::from(spec.size.1),
                    ));
                }
                if let Some((px, py)) = popup_pos {
                    w.set_outer_position(PhysicalPosition::new(px, py));
                }
            }
            // RFC-0073 §1: the title bar style and the buttons' offset, then
            // the inset the new placement leaves.
            slot.chrome.apply(w, spec);
            slot.chrome.insets(w)
        };
        self.app.host.on_safe_insets(id, insets);
    }

    fn destroy(&mut self, id: SurfaceId) {
        // Tell every view its window is going while the window is still here,
        // so a handle it attached is valid for the whole call (RFC-0069 §1).
        if !self.app.views.is_empty()
            && let Some(slot) = self.app.slots.get(id)
        {
            let window = Arc::clone(&slot.window);
            let surface = slot.surface;
            let context = WindowContext::new(&*window, surface, window.scale_factor());
            self.app.views.destroyed(&context);
        }
        self.app.visibility.unregister(id);
        #[cfg(target_os = "macos")]
        if let Some(slot) = self.app.slots.get(id) {
            macos_dnd::detach(&slot.window);
        }
        #[cfg(target_os = "linux")]
        if self
            .app
            .drag_hover
            .as_ref()
            .is_some_and(|h| h.surface == id)
        {
            self.app.drag_hover = None;
        }
        self.app.host.on_surface_destroyed(id);
        self.app.access.remove(id);
        self.app.menus.detach(id);
        self.app.slots.remove(id);
        self.app.redraws.retain(|s| *s != id);
    }

    fn request_redraw(&mut self, id: SurfaceId) {
        if self.app.visibility.is_hidden(id) {
            return;
        }
        if let Some(slot) = self.app.slots.get(id) {
            slot.window.request_redraw();
        }
    }

    fn send_close(&mut self, id: SurfaceId) {
        self.app.host.on_surface_close(id);
    }

    fn exit(&mut self) {
        self.event_loop.exit();
    }
}

impl<H: PlatformHost> Drop for WinitApp<H> {
    fn drop(&mut self) {
        if self.views.is_empty() {
            return;
        }
        let windows: Vec<(Arc<Window>, SurfaceId)> = self
            .slots
            .iter()
            .map(|(id, slot)| (Arc::clone(&slot.window), id))
            .collect();
        for (window, surface) in windows {
            let context = WindowContext::new(&*window, surface, window.scale_factor());
            self.views.destroyed(&context);
        }
    }
}

impl<H: PlatformHost> WinitApp<H> {
    /// Applies a visibility transition for `surface`, telling the host and
    /// requesting an immediate redraw when becoming visible (RFC-0072 §3).
    fn apply_visibility(&mut self, surface: SurfaceId, vis: SurfaceVisibility) {
        self.host.on_surface_visibility(surface, vis);
        if vis.is_visible() {
            if let Some(slot) = self.slots.get(surface) {
                slot.window.request_redraw();
            }
        }
    }

    /// Records a fatal error and asks the event loop to exit on its next
    /// iteration.
    fn fail(&mut self, event_loop: &ActiveEventLoop, err: ByardError) {
        self.fatal = Some(err);
        event_loop.exit();
    }

    /// The icon, made again for each window: its pixels are only kept by the system.
    #[cfg(not(target_os = "macos"))]
    fn icon_for_window(&self) -> Option<winit::window::Icon> {
        let not_used = |why: &dyn std::fmt::Display| {
            eprintln!("  the window icon was not used: {why}");
        };
        let picture = image::load_from_memory(self.icon.as_deref()?)
            .map_err(|e| not_used(&e))
            .ok()?
            .into_rgba8();
        let (width, height) = picture.dimensions();
        winit::window::Icon::from_rgba(picture.into_raw(), width, height)
            .map_err(|e| not_used(&e))
            .ok()
    }

    /// None: a macOS window has no icon, its app does.
    #[cfg(target_os = "macos")]
    #[allow(clippy::unused_self)]
    fn icon_for_window(&self) -> Option<winit::window::Icon> {
        None
    }

    #[cfg_attr(
        not(feature = "a11y"),
        allow(
            clippy::unused_self,
            reason = "there is no adapter to keep without AccessKit"
        )
    )]
    /// Creates the screen-reader adapter for `window`, then shows the window
    /// (RFC-0042 §5) unless `show` is false: a window created hidden to wait
    /// for its first frame (an X11 popup) is shown by
    /// [`Self::reveal_after_first_frame`] instead. With the feature off the
    /// window was never hidden and there is nothing to build.
    fn attach_access(
        &mut self,
        event_loop: &ActiveEventLoop,
        window: &Window,
        id: SurfaceId,
        show: bool,
    ) {
        #[cfg(feature = "a11y")]
        {
            self.access.insert(
                id,
                access::Bridge::new(event_loop, window, self.access_proxy.clone(), id),
            );
            if show {
                window.set_visible(true);
            }
        }
        #[cfg(not(feature = "a11y"))]
        let _ = (event_loop, window, id, show);
    }

    /// Shows a window that was created hidden until its first frame (an X11
    /// popup), now that a frame for `id` has been presented.
    fn reveal_after_first_frame(&mut self, id: SurfaceId) {
        if let Some(slot) = self.slots.get_mut(id) {
            if slot.pending_reveal {
                slot.window.set_visible(true);
                slot.pending_reveal = false;
            }
        }
    }

    /// Turns the IME of `surface`'s window on or off and moves its candidate
    /// window to follow the focused field's caret, as the frame just
    /// presented reports it (RFC-0040 §4). Read from the presented frame, so
    /// the rectangle is always that of what is on screen, and the logic
    /// thread never touches the window.
    fn sync_ime(&mut self, surface: SurfaceId) {
        let want = self.host.text_input(surface);
        let Some(slot) = self.slots.get_mut(surface) else {
            return;
        };
        if want == slot.ime {
            return;
        }
        match (slot.ime, want) {
            (None, Some(_)) => slot.window.set_ime_allowed(true),
            (Some(_), None) => slot.window.set_ime_allowed(false),
            _ => {}
        }
        if let Some(input) = want {
            if slot.ime.is_none_or(|was| was.secret != input.secret) {
                slot.window.set_ime_purpose(if input.secret {
                    winit::window::ImePurpose::Password
                } else {
                    winit::window::ImePurpose::Normal
                });
            }
            let (position, size) = ime_cursor(input.caret);
            slot.window.set_ime_cursor_area(position, size);
        }
        slot.ime = want;
    }

    /// Brings the app forward after a notification click (RFC-0073 §5): the
    /// focused window of a program of several, else the first, else the one
    /// window. A window that was hidden is shown again.
    #[cfg(feature = "system")]
    fn bring_forward(&mut self) {
        let surface = if self.multi {
            self.wins.focused().or_else(|| self.wins.ids().next())
        } else {
            Some(SurfaceId::MAIN)
        };
        if let Some(slot) = surface.and_then(|id| self.slots.get(id)) {
            slot.window.set_visible(true);
            slot.window.focus_window();
        }
    }

    /// Applies the resolved cursor of `surface`'s frame to its window, only
    /// when it differs from the cursor last applied (RFC-0073 §4).
    fn sync_cursor(&mut self, surface: SurfaceId) {
        let want = self.host.cursor(surface);
        let Some(slot) = self.slots.get_mut(surface) else {
            return;
        };
        let mut sink = cursor::WinitWindowSink(&slot.window);
        slot.cursor.sync(want, &mut sink);
    }

    /// The surface and window an event of `window_id` is about. The hidden
    /// anchor of a program of several windows is nobody's.
    fn locate(&self, window_id: WindowId) -> Option<(SurfaceId, Arc<Window>)> {
        self.slots
            .iter()
            .find(|(_, s)| s.window.id() == window_id)
            .map(|(id, s)| (id, s.window.clone()))
    }

    /// Where a file event on `surface` is routed (RFC-0073 §2): where the
    /// pointer is now, on X11, else the last cursor move into the window.
    /// The chosen point becomes the slot's cursor, so the next event
    /// starts from it.
    fn drag_point(&mut self, surface: SurfaceId) -> (f32, f32) {
        let stale = self.slots.get(surface).map_or((0.0, 0.0), |s| s.cursor_pos);
        #[cfg(target_os = "linux")]
        let refreshed = self.refreshed_drag_position(surface);
        #[cfg(not(target_os = "linux"))]
        let refreshed: Option<(f32, f32)> = None;
        let point = drag_event_point(stale, refreshed);
        if let Some(slot) = self.slots.get_mut(surface) {
            slot.cursor_pos = point;
        }
        point
    }

    /// The pointer's position in `surface`'s window right now, asked of
    /// the X server (`x11_dnd`). `None` off X11, or where the pointer is
    /// not in the window.
    #[cfg(target_os = "linux")]
    fn refreshed_drag_position(&self, surface: SurfaceId) -> Option<(f32, f32)> {
        if !self.x11_backend {
            return None;
        }
        let slot = self.slots.get(surface)?;
        if slot.x11_id == 0 {
            return None;
        }
        x11_dnd::pointer_in(slot.x11_id, slot.window.scale_factor())
    }

    /// Follows a file drag hovering an X11 window (RFC-0073 §2): asks the
    /// server where the pointer is now, and re-reports the hover at the new
    /// point when it moved, so `drag_over` and the highlight track the
    /// pointer instead of the point the drag entered at.
    #[cfg(target_os = "linux")]
    fn poll_drag_hover(&mut self) {
        if !self.x11_backend {
            return;
        }
        let asked = self
            .drag_hover
            .as_ref()
            .and_then(|h| self.refreshed_drag_position(h.surface));
        if let Some(hover) = &mut self.drag_hover {
            if let Some(moved) = moved_hover(hover.last, asked) {
                hover.last = moved;
                hover.data.at = moved;
                let surface = hover.surface;
                let data = hover.data.clone();
                if let Some(slot) = self.slots.get_mut(surface) {
                    slot.cursor_pos = moved;
                }
                self.host.on_drag_entered(surface, data);
                if !self.multi {
                    if let Some(slot) = self.slots.get(surface) {
                        slot.window.request_redraw();
                    }
                }
            }
        }
    }

    /// Off Linux there is no X11 hover to follow.
    #[cfg(not(target_os = "linux"))]
    #[allow(clippy::unused_self, reason = "the Linux version follows the hover")]
    fn poll_drag_hover(&mut self) {}

    /// The control flow for the end of this iteration: `base`, with the
    /// X11 hover timer on top while a file drag hovers a window, so the
    /// loop wakes every [`HOVER_POLL_INTERVAL`] to follow the pointer and
    /// never otherwise.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::unused_self, reason = "only Linux follows an X11 hover")
    )]
    fn end_of_iteration_flow(&self, base: ControlFlow) -> ControlFlow {
        #[cfg(target_os = "linux")]
        {
            hover_control_flow(self.drag_hover.is_some(), base, Instant::now())
        }
        #[cfg(not(target_os = "linux"))]
        {
            base
        }
    }

    /// Runs `f` on the window bookkeeping with a [`Real`] backend; a window
    /// that cannot be made ends the program.
    fn with_windows<R>(
        &mut self,
        event_loop: &ActiveEventLoop,
        f: impl FnOnce(&mut windows::Windows, &mut Real<'_, H>) -> R,
    ) -> R {
        let mut wins = std::mem::take(&mut self.wins);
        let out = f(
            &mut wins,
            &mut Real {
                app: self,
                event_loop,
            },
        );
        self.wins = wins;
        out
    }

    /// Applies what the logic thread queued about surfaces, then asks for a
    /// redraw of the windows whose frame is new (a program of several).
    fn sync_surfaces(&mut self, event_loop: &ActiveEventLoop) {
        let changes = self.host.take_surface_changes();
        if !changes.is_empty() {
            if let Err(e) = self.with_windows(event_loop, |w, b| w.apply(&changes, b)) {
                self.fail(event_loop, ByardError::Platform(e));
                return;
            }
        }
        let versions: Vec<(SurfaceId, Option<u64>)> = self
            .wins
            .ids()
            .map(|id| (id, self.host.frame_version(id)))
            .collect();
        self.with_windows(event_loop, |w, b| {
            w.frames_published(
                |id| {
                    versions
                        .iter()
                        .find(|(s, _)| *s == id)
                        .and_then(|(_, v)| *v)
                },
                b,
            );
        });
    }

    /// Applies the menu changes the logic thread queued and hands back what
    /// the platform's menus chose (RFC-0071 §3). Called whenever the loop may
    /// have something new, and after a native context menu returns.
    fn sync_menus(&mut self, event_loop: &ActiveEventLoop) {
        let changes = self.host.take_menu_changes();
        if !changes.is_empty() {
            self.menus.apply(changes);
        }
        for (surface, command) in menus::Menus::take_commands() {
            self.host.on_menu_command(surface, command);
        }
        if menus::Menus::take_quit() {
            if self.multi {
                self.with_windows(event_loop, |w, b| w.quit_requested(b));
            } else if self.host.on_close_requested(SurfaceId::MAIN) {
                event_loop.exit();
            }
        }
    }

    /// Draws the surfaces that asked for it this round as one round, then
    /// tells each one's IME and screen reader what it now shows.
    fn flush_redraws(&mut self, event_loop: &ActiveEventLoop) {
        if self.redraws.is_empty() {
            return;
        }
        // A surface hidden since it asked (e.g. occluded or minimised) draws
        // nothing this round.
        let ids: Vec<SurfaceId> = std::mem::take(&mut self.redraws)
            .into_iter()
            .filter(|id| !self.visibility.is_hidden(*id))
            .collect();
        if ids.is_empty() {
            return;
        }
        if let Err(e) = self.host.on_redraw_round(&ids) {
            self.fail(event_loop, e);
            return;
        }
        for id in ids {
            self.reveal_after_first_frame(id);
            self.sync_ime(id);
            self.sync_cursor(id);
            if let (Some(access), Some(slot)) = (self.access.get_mut(id), self.slots.get(id)) {
                access.sync(&self.host, &slot.window);
            }
        }
    }

    /// Runs the closures controllers queued with `byard::on_main`
    /// (RFC-0069 §1), with the windows open right now. The closures cannot
    /// reach back into the app; each gets a [`byard_core::window::Windows`]
    /// that borrows the slots for the call.
    fn drain_main_jobs(&mut self) {
        let jobs = main_thread::drain();
        if jobs.is_empty() {
            return;
        }
        let entries: Vec<byard_core::window::WindowEntry<'_>> = self
            .slots
            .iter()
            .map(|(id, slot)| {
                byard_core::window::WindowEntry::new(
                    &slot.name,
                    id,
                    slot.window.scale_factor(),
                    &*slot.window,
                )
            })
            .collect();
        let windows = byard_core::window::Windows::new(entries);
        for job in jobs {
            job(&windows);
        }
    }
}

impl<H: PlatformHost> ApplicationHandler<UserEvent> for WinitApp<H> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Already initialised, e.g. resumed again after an app-hide or mobile suspend.
        if self.started {
            for (id, vis) in self.visibility.on_app_hidden(false) {
                self.apply_visibility(id, vis);
            }
            return;
        }
        self.started = true;
        #[cfg(target_os = "macos")]
        if let Some(icon) = self.icon.take() {
            macos::show_in_dock(&icon);
        }

        let mut instance = graphics::instance();
        if self.multi {
            // Before the program lowers, as below. There is no window to ask
            // yet, and its first one is asked again when it is made.
            if let Some(theme) = event_loop.system_theme() {
                self.host
                    .on_system_scheme(theme == winit::window::Theme::Dark);
            }
            reduced_motion::tell(&mut self.host);
            #[cfg(target_os = "linux")]
            self.settings.tell(&mut self.host);
            if let Err(e) = self.host.on_start(self.waker.clone()) {
                self.fail(event_loop, e);
            }
            self.instance = Some(instance);
            return;
        }

        let icon = self.icon_for_window();
        let attributes = with_app_id(
            Window::default_attributes()
                .with_title(&self.title)
                .with_inner_size(LogicalSize::new(self.width, self.height))
                .with_window_icon(icon)
                // AccessKit wants its adapter in place before the window is
                // first shown (RFC-0042 §5), so it opens hidden and is shown
                // as soon as the adapter exists.
                .with_visible(!access::NEEDS_HIDDEN_START),
            &self.app_id,
        );
        let window = match event_loop.create_window(attributes) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.fail(event_loop, ByardError::Platform(e.to_string()));
                return;
            }
        };
        self.attach_access(event_loop, &window, SurfaceId::MAIN, true);
        #[cfg(feature = "system")]
        crate::notify::set_main_window(&window);

        // create_surface requires the window to be Arc'd ('static bound).
        // No `unsafe` needed with wgpu 24+ + winit 0.30.
        let surface = match graphics::first_surface(&mut instance, |instance| {
            instance.create_surface(Arc::clone(&window))
        }) {
            Ok(s) => s,
            Err(e) => {
                self.fail(event_loop, ByardError::Platform(e.to_string()));
                return;
            }
        };

        let mut size = to_window_size(window.inner_size(), window.scale_factor());
        // The frame budget the dev runner charts against (RFC-0030 §Q3). Read
        // once here rather than per frame: it is a property of the display, and
        // a window dragged to a second monitor mid-session is a rarer event
        // than sixty redraws a second.
        size.refresh_rate_mhz = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz());

        // The appearance the window opens in, for an app whose theme follows
        // it, before its first frame. A platform that cannot say reports
        // nothing.
        if let Some(theme) = window.theme() {
            self.host
                .on_system_scheme(theme == winit::window::Theme::Dark);
        }
        reduced_motion::tell(&mut self.host);

        #[cfg(target_os = "linux")]
        self.settings.tell(&mut self.host);

        if let Err(e) = self
            .host
            .on_resume(&instance, surface, size, self.waker.clone())
        {
            self.fail(event_loop, e);
            return;
        }

        if !self.views.is_empty() {
            let context = WindowContext::new(&*window, SurfaceId::MAIN, window.scale_factor());
            self.views.attached(&context);
        }

        // RFC-0073 §2: where the window is, so a drag that ends outside can
        // report the screen point even before the window is first moved.
        if let Ok(position) = window.outer_position() {
            let logical = position.to_logical::<f64>(window.scale_factor());
            self.host
                .on_window_moved(SurfaceId::MAIN, logical.x, logical.y);
        }

        window.request_redraw();
        self.menus.attach(SurfaceId::MAIN, &window);
        #[cfg(target_os = "macos")]
        macos_dnd::attach(&window, SurfaceId::MAIN, self.access_proxy.clone());
        self.slots.insert(
            SurfaceId::MAIN,
            Slot::new(window, SurfaceId::MAIN, self.title.clone(), None, false),
        );
        if let Some(vis) = self.visibility.register(SurfaceId::MAIN) {
            self.host.on_surface_visibility(SurfaceId::MAIN, vis);
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        for (id, vis) in self.visibility.on_app_hidden(true) {
            self.apply_visibility(id, vis);
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per window event")]
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some((surface, window)) = self.locate(window_id) else {
            return;
        };
        let multi = self.multi;
        // A program of one window asks for a redraw after most events, as it
        // always did; a program of several draws what the logic thread
        // publishes, which `sync_surfaces` finds by version.
        let redraw = |w: &Window| {
            if !multi {
                w.request_redraw();
            }
        };
        if let Some(access) = self.access.get_mut(surface) {
            access.process_event(&window, &event);
        }

        match event {
            // on_close_requested() == false means "keep the window open";
            // there's nothing else to do, so it falls through to the `_`
            // arm below rather than getting its own empty branch here.
            WindowEvent::CloseRequested if multi => {
                self.with_windows(event_loop, |w, b| w.close_requested(surface, b));
            }
            WindowEvent::CloseRequested if self.host.on_close_requested(surface) => {
                event_loop.exit();
            }

            WindowEvent::ThemeChanged(theme) => {
                self.host
                    .on_system_scheme(theme == winit::window::Theme::Dark);
                redraw(&window);
            }

            WindowEvent::Occluded(occluded) => {
                // OS views pause with their window (RFC-0069 §2), beside the
                // visibility the program sees (RFC-0072 §3).
                self.views.occluded(surface, occluded);
                let changed = self
                    .visibility
                    .on_occluded(surface, occluded, window.is_minimized());
                if let Some(vis) = changed {
                    self.apply_visibility(surface, vis);
                } else if !self.visibility.is_hidden(surface) {
                    // A window that opens is taken for visible before macOS shows
                    // it, and gives it no texture to draw on until it does: what
                    // was drawn before this is drawn now.
                    window.request_redraw();
                }
            }

            WindowEvent::Resized(new_size) => {
                if let Some(vis) = self.visibility.on_resized(
                    surface,
                    new_size.width,
                    new_size.height,
                    window.is_minimized(),
                ) {
                    self.apply_visibility(surface, vis);
                }
                let size = to_window_size(new_size, window.scale_factor());
                self.host.on_resize(surface, size);
                // RFC-0073 §1: entering or leaving full screen moves the
                // traffic lights away and back, and resizing can change their
                // place in a taller bar.
                if let Some(slot) = self.slots.get_mut(surface) {
                    slot.chrome.keep_buttons(&slot.window);
                    let insets = slot.chrome.insets(&slot.window);
                    self.host.on_safe_insets(surface, insets);
                }
                if !self.visibility.is_hidden(surface) {
                    window.request_redraw();
                }
            }

            // Fired when the window moves between displays with different
            // DPI (e.g. Retina to a non-HiDPI external monitor). The new
            // physical size after the factor change is supplied by winit.
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let size = to_window_size(window.inner_size(), scale_factor);
                self.host.on_resize(surface, size);
                if let Some(slot) = self.slots.get(surface) {
                    let insets = slot.chrome.insets(&slot.window);
                    self.host.on_safe_insets(surface, insets);
                }
                // The platform-view hosts keep the scale they were attached
                // with, so a move to another monitor tells them again
                // (RFC-0069 §1, §9). Attaching is idempotent.
                if !self.views.is_empty() {
                    let context = WindowContext::new(&*window, surface, scale_factor);
                    self.views.attached(&context);
                }
                window.request_redraw();
            }

            WindowEvent::RedrawRequested => {
                if self.visibility.is_hidden(surface) {
                    return;
                }
                if multi {
                    // Drawn with the others of this round, in `about_to_wait`.
                    if !self.redraws.contains(&surface) {
                        self.redraws.push(surface);
                    }
                    return;
                }
                if let Err(e) = self.host.on_redraw(surface) {
                    self.fail(event_loop, e);
                    return;
                }
                self.reveal_after_first_frame(surface);
                self.sync_ime(surface);
                self.sync_cursor(surface);
                // RFC-0042: sends the screen reader the tree the frame just
                // presented carries, if it differs from the last one sent. A
                // window with no reader connected does nothing here.
                if let Some(access) = self.access.get_mut(surface) {
                    access.sync(&self.host, &window);
                }
            }

            WindowEvent::Ime(ime) => {
                self.host.on_ime(surface, to_ime_event(ime));
                redraw(&window);
            }

            WindowEvent::CursorMoved { position, .. } => {
                let scale_factor = window.scale_factor();
                let logical = position.to_logical::<f64>(scale_factor);
                #[allow(clippy::cast_possible_truncation)]
                let x = logical.x as f32;
                #[allow(clippy::cast_possible_truncation)]
                let y = logical.y as f32;
                if let Some(slot) = self.slots.get_mut(surface) {
                    slot.cursor_pos = (x, y);
                }
                self.host.on_cursor_moved(surface, x, y);
                redraw(&window);
            }

            WindowEvent::MouseInput { state, button, .. } => {
                if state == ElementState::Pressed {
                    let dismiss: Vec<SurfaceId> = self
                        .slots
                        .iter()
                        .filter(|&(id, s)| {
                            id != surface
                                && s.popup.is_some_and(|p| p.grab)
                                && !is_popup_ancestor(&self.slots, id, surface)
                        })
                        .map(|(id, _)| id)
                        .collect();
                    for popup_id in dismiss {
                        self.host.on_popup_done(popup_id);
                    }
                }
                // RFC-0069 §7: a press on Byard's content takes first
                // responder back from an OS view. The OS sends a press over
                // the OS view to it instead, so reaching here means the press
                // was on Byard.
                #[cfg(target_os = "macos")]
                if state == ElementState::Pressed {
                    views::take_first_responder(&window);
                }
                let (x, y) = self.slots.get(surface).map_or((0.0, 0.0), |s| s.cursor_pos);
                // RFC-0073 §1: a press on a drag region with nothing over it
                // moves the window instead of reaching the program.
                if state == ElementState::Pressed
                    && button == MouseButton::Left
                    && self.host.window_drag_at(surface, x, y)
                {
                    // `winit::Window::drag_window` only starts a drag, so a
                    // second press nearby on macOS runs the user's
                    // `AppleActionOnDoubleClick` setting and on Linux toggles
                    // maximised.
                    #[cfg(target_os = "macos")]
                    {
                        let double = self.slots.get_mut(surface).is_some_and(|slot| {
                            titlebar::record_drag_press(
                                &mut slot.last_drag_press,
                                std::time::Instant::now(),
                                (x, y),
                                macos::double_click_interval(),
                            )
                        });
                        if double {
                            macos::perform_double_click_action(&window);
                            redraw(&window);
                            return;
                        }
                    }
                    #[cfg(target_os = "linux")]
                    {
                        let double = self.slots.get_mut(surface).is_some_and(|slot| {
                            titlebar::record_drag_press(
                                &mut slot.last_drag_press,
                                std::time::Instant::now(),
                                (x, y),
                                titlebar::LINUX_DOUBLE_CLICK_INTERVAL,
                            )
                        });
                        if double {
                            window.set_maximized(!window.is_maximized());
                            redraw(&window);
                            return;
                        }
                    }
                    let _ = window.drag_window();
                    redraw(&window);
                    return;
                }
                self.host.on_pointer_input(
                    surface,
                    to_pointer_button(button),
                    to_pointer_state(state),
                    x,
                    y,
                    byard_core::PointerId::MOUSE,
                );
                redraw(&window);
            }

            WindowEvent::MouseWheel { delta, phase, .. } => {
                let (x, y) = self.slots.get(surface).map_or((0.0, 0.0), |s| s.cursor_pos);
                let (dx, dy, precise) = match to_scroll_origin(delta, window.scale_factor()) {
                    ScrollOrigin::Wheel(dx, dy) => (dx, dy, false),
                    ScrollOrigin::Scroll(dx, dy) => (dx, dy, true),
                };
                let now = u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
                let phase = self.wheel_phases.next(phase, precise, dx, dy, now);
                self.host.on_wheel(surface, dx, dy, x, y, phase, precise);
                // The older `scroll` event keeps its meaning for an app that
                // listens to it: a trackpad's pixel scroll (RFC-0012 §A).
                if precise {
                    self.host.on_scroll(surface, dx, dy, x, y);
                }
                // A horizontal precise wheel is a two-finger swipe, the only
                // form of it winit reports on macOS (RFC-0073 §3).
                if let Some((direction, phase, progress)) = self.swipe.next(phase, dx, dy, true) {
                    self.host
                        .on_swipe(surface, direction, phase, progress, x, y);
                }
                // Ctrl+wheel is what a precision touchpad's pinch arrives as
                // outside macOS, where winit has the native gesture.
                if self.modifiers.ctrl && !cfg!(target_os = "macos") {
                    self.host
                        .on_pinch(surface, ctrl_wheel_pinch(dy, precise), phase, x, y);
                }
                redraw(&window);
            }

            WindowEvent::PinchGesture { delta, phase, .. } => {
                let (x, y) = self.slots.get(surface).map_or((0.0, 0.0), |s| s.cursor_pos);
                self.host
                    .on_pinch(surface, pinch_scale(delta), to_gesture_phase(phase), x, y);
                redraw(&window);
            }

            WindowEvent::RotationGesture { delta, phase, .. } => {
                let (x, y) = self.slots.get(surface).map_or((0.0, 0.0), |s| s.cursor_pos);
                self.host
                    .on_rotate(surface, f64::from(delta), to_gesture_phase(phase), x, y);
                redraw(&window);
            }

            // winit reports a pan only on iOS today; it is still a swipe, and
            // the same accumulator reads it, in physical pixels.
            WindowEvent::PanGesture { delta, phase, .. } => {
                let (x, y) = self.slots.get(surface).map_or((0.0, 0.0), |s| s.cursor_pos);
                let logical = delta.to_logical::<f32>(window.scale_factor());
                if let Some((direction, phase, progress)) =
                    self.swipe
                        .next(to_gesture_phase(phase), logical.x, logical.y, false)
                {
                    self.host
                        .on_swipe(surface, direction, phase, progress, x, y);
                }
                redraw(&window);
            }

            WindowEvent::DoubleTapGesture { .. } => {
                let (x, y) = self.slots.get(surface).map_or((0.0, 0.0), |s| s.cursor_pos);
                self.host.on_smart_zoom(surface, x, y);
                redraw(&window);
            }

            // RFC-0073 §2: file drops, which is what winit delivers on
            // macOS, Windows and X11, with no position of their own. On X11
            // `drag_point` asks the server where the pointer is (`x11_dnd`);
            // everywhere else the point is where the last move put it, the
            // window's corner until the first.
            WindowEvent::HoveredFile(path) => {
                let (x, y) = self.drag_point(surface);
                let data = file_drop(&path, (x, y));
                // On X11 the hover is kept and followed by polling the
                // pointer (`poll_drag_hover`): the drag source's pointer
                // grab means no motion events arrive while it hovers.
                #[cfg(target_os = "linux")]
                if self.x11_backend {
                    self.drag_hover = Some(DragHover {
                        surface,
                        last: (x, y),
                        data: data.clone(),
                    });
                }
                self.host.on_drag_entered(surface, data);
                redraw(&window);
            }
            WindowEvent::HoveredFileCancelled => {
                #[cfg(target_os = "linux")]
                {
                    self.drag_hover = None;
                }
                self.host.on_drag_left(surface);
                redraw(&window);
            }
            WindowEvent::DroppedFile(path) => {
                #[cfg(target_os = "linux")]
                {
                    self.drag_hover = None;
                }
                let (x, y) = self.drag_point(surface);
                self.host.on_drop(surface, file_drop(&path, (x, y)));
                redraw(&window);
            }

            // RFC-0073 §2: where the window is, so a drag that ends outside
            // can report a screen point. Logical pixels, like every pointer
            // position the host forwards.
            WindowEvent::Moved(position) => {
                let logical = position.to_logical::<f64>(window.scale_factor());
                self.host.on_window_moved(surface, logical.x, logical.y);
            }

            WindowEvent::ModifiersChanged(state) => {
                self.modifiers = to_key_modifiers(state.state());
                // The host stamps them onto the events it creates next
                // (RFC-0041 §2): a text field tells Left from Shift+Left.
                self.host.on_modifiers(self.modifiers);
            }

            // Whether anyone is typing into this window. The caret of a
            // focused field stops blinking when nobody is (RFC-0041 §6).
            WindowEvent::Focused(focused) => {
                // The setting is changed in another program, so it is looked at
                // again when the person comes back from it.
                if focused {
                    reduced_motion::tell(&mut self.host);
                }
                if !focused && self.slots.get(surface).is_some_and(|s| s.popup.is_none()) {
                    let dismiss: Vec<SurfaceId> = self
                        .slots
                        .iter()
                        .filter(|&(id, s)| {
                            s.popup.is_some_and(|p| p.grab)
                                && is_popup_ancestor(&self.slots, surface, id)
                        })
                        .map(|(id, _)| id)
                        .collect();
                    for popup_id in dismiss {
                        self.host.on_popup_done(popup_id);
                    }
                }
                if focused && window.is_minimized() == Some(false) {
                    if let Some(vis) = self.visibility.on_minimised(surface, false) {
                        self.apply_visibility(surface, vis);
                    }
                }
                self.wins.focus_changed(surface, focused);
                self.menus.focused(surface, focused);
                self.host.on_window_focus(surface, focused);
                if !self.visibility.is_hidden(surface) {
                    redraw(&window);
                }
            }

            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                let pressed = event.state == ElementState::Pressed;
                // X11 replays every key held when the window gains the focus
                // as a synthetic press. A key held then was not typed into
                // this window, and the key that moved the focus would arrive
                // twice, so a synthetic press reaches nothing. A synthetic
                // release, sent for each key held when the focus leaves, still
                // reaches `on_key` below, so the key is let go.
                if is_synthetic && pressed {
                    return;
                }
                let physical = to_physical_key(event.physical_key);
                let key_str = self.chord_keys.name(
                    physical,
                    pressed,
                    self.modifiers,
                    key_to_str(&event.logical_key),
                    || match event.key_without_modifiers() {
                        Key::Character(written) => byard_core::only_char(&written),
                        _ => None,
                    },
                );
                // The host gets first refusal with the modifier state. A dev
                // chord that reached the router would be indistinguishable from
                // the user typing, so a consumed chord stops here, no
                // `on_key`, no `on_text` (RFC-0030 §V3).
                let consumed = !key_str.is_empty()
                    && self
                        .host
                        .on_chord(surface, &key_str, pressed, self.modifiers);
                if consumed {
                    redraw(&window);
                    return;
                }
                if key_str.is_empty() {
                    self.host
                        .on_unnamed_key(surface, pressed, physical, event.repeat);
                } else {
                    self.host
                        .on_key(surface, &key_str, pressed, physical, event.repeat);
                }
                // Typed text, on press. Read from `text` rather than the logical
                // key: it is what carries a dead-key combination on Windows.
                // Control characters (Enter's "\r", Backspace's "\u{8}") are
                // keys, not text, and already went to `on_key`. Text an IME
                // commits never arrives here, winit delivers it as
                // `Ime::Commit` instead (RFC-0040 §3).
                if pressed {
                    if let Some(text) = typed_text(&event) {
                        self.host.on_text(surface, text);
                    }
                }
                redraw(&window);
            }

            _ => {}
        }
    }

    /// The logic thread published a frame that changed in response to input.
    /// Request a redraw so a `Wait`-mode loop presents it immediately instead
    /// of showing the pre-input frame until the next unrelated OS event.
    ///
    /// Or the screen-reader adapter has something to say (RFC-0042 §5), which
    /// also ends in a redraw: a reader that just connected needs the tree
    /// sent, and one that asked a node to act needs the result shown.
    ///
    /// In a program of several windows this is also where the windows the
    /// logic thread opened, changed or closed are made to match, and where the
    /// windows with a new frame are found (RFC-0068 §5).
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.sync_menus(event_loop);
        match event {
            UserEvent::FramePublished => {
                #[cfg(target_os = "linux")]
                self.settings.tell(&mut self.host);
            }
            UserEvent::MemoryPressure(level) => {
                self.host.on_memory_pressure(level);
                return;
            }
            #[cfg(any(target_os = "macos", all(target_os = "linux", feature = "system")))]
            UserEvent::Opened(item) => {
                self.host.on_open(item);
            }
            #[cfg(feature = "system")]
            UserEvent::NotificationClicked(id) => {
                self.bring_forward();
                self.host.on_notification_click(id);
            }
            UserEvent::MainJobs => {
                self.drain_main_jobs();
                return;
            }
            #[cfg(feature = "a11y")]
            UserEvent::Access(event) => {
                // The window id on the event names the surface.
                let surface = self
                    .locate(event.window_id)
                    .map_or(SurfaceId::MAIN, |(id, _)| id);
                access::handle_event(
                    &mut self.access,
                    surface,
                    &mut self.host,
                    event.window_event,
                );
                if self.multi {
                    if let Some(slot) = self.slots.get(surface) {
                        slot.window.request_redraw();
                    }
                    return;
                }
            }
            #[cfg(target_os = "macos")]
            UserEvent::DragEntered(surface, data) => {
                self.host.on_drag_entered(surface, data);
                if let Some(slot) = self.slots.get(surface) {
                    slot.window.request_redraw();
                }
                return;
            }
            #[cfg(target_os = "macos")]
            UserEvent::DragLeft(surface) => {
                self.host.on_drag_left(surface);
                if let Some(slot) = self.slots.get(surface) {
                    slot.window.request_redraw();
                }
                return;
            }
            #[cfg(target_os = "macos")]
            UserEvent::Drop(surface, data) => {
                self.host.on_drop(surface, data);
                if let Some(slot) = self.slots.get(surface) {
                    slot.window.request_redraw();
                }
                return;
            }
        }
        if self.multi {
            self.sync_surfaces(event_loop);
            return;
        }
        if !self.visibility.is_hidden(SurfaceId::MAIN) {
            if let Some(slot) = self.slots.get(SurfaceId::MAIN) {
                slot.window.request_redraw();
            }
        }
    }

    /// Decides, once per event-loop iteration, whether to keep spinning.
    ///
    /// A poll-mode host requests a redraw after every iteration so the logic
    /// thread's latest `RenderFrame` is presented without waiting for a user
    /// event (hot-reload in `byard dev`), but only *while the application has
    /// frame-driven work*. When [`PlatformHost::wants_frames`] goes false (every
    /// animation settled, per the RFC-0010/RFC-0025 active set) the loop drops
    /// back to `Wait` and genuinely idles at zero frames; input events and the
    /// logic thread's frame waker both bring it back.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.host.on_exit();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_menus(event_loop);
        while let Some(req) = self.host.take_drag_out() {
            #[cfg(target_os = "macos")]
            if let Some(slot) = self.slots.get(req.surface) {
                macos_dnd::begin_drag_out(&slot.window, req.kind, &req.value);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = req;
        }
        // What the turn changed, a title say, may have had AppKit lay a title bar
        // out, which it has done by now.
        for (_, slot) in self.slots.iter_mut() {
            slot.chrome.keep_buttons(&slot.window);
        }
        // While a file drag hovers an X11 window, follow the pointer; the
        // flow set below keeps the loop waking on a timer only while the
        // hover is on.
        self.poll_drag_hover();
        let now = std::time::Instant::now();
        let wants = self.host.wants_frames();
        self.host.release_idle_surfaces(now);
        let deadline = match (
            self.host.next_release_deadline(),
            self.host.next_wake_deadline(),
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let all_hidden = self.visibility.all_hidden();
        if self.multi {
            // Every window that asked this round is drawn together, so the
            // glyph atlas is trimmed once (RFC-0068 §5).
            self.flush_redraws(event_loop);
            event_loop.set_control_flow(self.end_of_iteration_flow(control_flow_with_deadline(
                self.poll, wants, all_hidden, deadline,
            )));
            if self.poll && wants && !all_hidden {
                self.sync_surfaces(event_loop);
            }
            return;
        }
        event_loop.set_control_flow(self.end_of_iteration_flow(control_flow_with_deadline(
            self.poll, wants, all_hidden, deadline,
        )));
        if self.poll && wants && !all_hidden {
            if let Some(slot) = self.slots.get(SurfaceId::MAIN) {
                slot.window.request_redraw();
            }
        }
    }
}

/// The free-desktop application id (`WM_CLASS` on X11) of a window whose app
/// named none: Byard's own tools, such as `byard dev`.
///
/// An app names its own through [`WinitHost::with_app_id`], so the desktop
/// shell attributes each window to its application instead of a generic
/// fallback, and a `.desktop` file of that name can supply the taskbar icon
/// and name.
const DEFAULT_APP_ID: &str = "dev.byard.Byard";

/// Applies the X11 `WM_CLASS` application id to `attrs`.
///
/// On Linux `WinitHost` is the X11 backend (Wayland windows run on
/// [`ShellHost`]), and winit exposes `WM_CLASS` through
/// [`WindowAttributesExtX11::with_name`](winit::platform::x11::WindowAttributesExtX11::with_name).
/// On macOS/Windows/mobile there is no such concept, so the other definition
/// below is the identity.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn with_app_id(
    attrs: winit::window::WindowAttributes,
    app_id: &str,
) -> winit::window::WindowAttributes {
    winit::platform::x11::WindowAttributesExtX11::with_name(attrs, app_id, "byard")
}

/// No-op on platforms without a free-desktop application id (macOS, Windows,
/// mobile): the window title is the only identifier those shells use.
#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
fn with_app_id(
    attrs: winit::window::WindowAttributes,
    _app_id: &str,
) -> winit::window::WindowAttributes {
    attrs
}

/// Converts a `winit` physical size + DPI scale factor into a
/// [`WindowSize`].
///
/// Extracted as a pure function so the conversion is testable without a real
/// `winit` event loop or display, neither of which exist in CI.
fn to_window_size(size: PhysicalSize<u32>, scale_factor: f64) -> WindowSize {
    WindowSize {
        width: size.width,
        height: size.height,
        scale_factor,
        refresh_rate_mhz: None,
    }
}

/// Converts `winit`'s modifier state into the windowing-crate-agnostic
/// [`KeyModifiers`] that crosses into `byard-core`.
fn to_key_modifiers(state: ModifiersState) -> KeyModifiers {
    KeyModifiers {
        shift: state.shift_key(),
        ctrl: state.control_key(),
        alt: state.alt_key(),
        meta: state.super_key(),
    }
}

/// Converts a `winit` mouse button into the plain, windowing-crate-agnostic
/// [`PointerButton`] that crosses into `byard-core`.
///
/// Extracted as a pure function for the same reason as [`to_window_size`],
/// testable without a real event loop.
fn to_pointer_button(button: MouseButton) -> PointerButton {
    match button {
        MouseButton::Left => PointerButton::Left,
        MouseButton::Right => PointerButton::Right,
        MouseButton::Middle => PointerButton::Middle,
        MouseButton::Back => PointerButton::Back,
        MouseButton::Forward => PointerButton::Forward,
        MouseButton::Other(code) => PointerButton::Other(code),
    }
}

/// Converts a `winit` element state into the plain [`PointerState`] that
/// crosses into `byard-core`.
fn to_pointer_state(state: ElementState) -> PointerState {
    match state {
        ElementState::Pressed => PointerState::Pressed,
        ElementState::Released => PointerState::Released,
    }
}

/// Which [`PlatformHost`] callback a `winit` scroll delta maps to
/// (RFC-0012 §A loose end): a physical mouse wheel reports discrete
/// [`MouseScrollDelta::LineDelta`]s, a trackpad reports continuous
/// [`MouseScrollDelta::PixelDelta`]s, `winit` doesn't otherwise
/// distinguish the two input devices, so the delta's own shape is the only
/// signal available for routing `wheel` vs `scroll`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ScrollOrigin {
    /// A physical mouse wheel, `on_wheel`.
    Wheel(f32, f32),
    /// A trackpad/touch scroll gesture, `on_scroll`.
    Scroll(f32, f32),
}

/// Converts a `winit` [`MouseScrollDelta`] into a [`ScrollOrigin`], resolving
/// `PixelDelta`'s physical coordinates to logical pixels via `scale_factor`.
///
/// Extracted as a pure function for the same reason as [`to_window_size`],
/// testable without a real event loop.
fn to_scroll_origin(delta: MouseScrollDelta, scale_factor: f64) -> ScrollOrigin {
    match delta {
        MouseScrollDelta::LineDelta(dx, dy) => ScrollOrigin::Wheel(dx, dy),
        MouseScrollDelta::PixelDelta(pos) => {
            let logical = pos.to_logical::<f64>(scale_factor);
            #[allow(clippy::cast_possible_truncation)]
            ScrollOrigin::Scroll(logical.x as f32, logical.y as f32)
        }
    }
}

/// Maps winit's touch phase onto the engine's gesture phase (RFC-0073 §3).
fn to_gesture_phase(phase: TouchPhase) -> GesturePhase {
    match phase {
        TouchPhase::Started => GesturePhase::Began,
        TouchPhase::Moved => GesturePhase::Changed,
        TouchPhase::Ended => GesturePhase::Ended,
        TouchPhase::Cancelled => GesturePhase::Cancelled,
    }
}

/// How long after a precise scroll ends a new `Started` is read as the start
/// of the platform's momentum rather than a new gesture.
const MOMENTUM_GAP_MS: u64 = 150;

/// The distance a swipe travels to reach progress `1.0`, in logical pixels.
const SWIPE_FULL_PX: f32 = 200.0;

/// A wheel's last event, for telling its own phase from momentum.
#[derive(Clone, Copy)]
struct LastWheel {
    /// The phase reported for it.
    phase: GesturePhase,
    /// When it arrived, in milliseconds.
    at_ms: u64,
}

/// Turns winit's wheel phases into the engine's, telling the wheel's own end
/// from the platform's post-gesture momentum (RFC-0073 §3).
///
/// winit drops the distinction macOS draws between `phase` and
/// `momentumPhase`: both arrive as `Started`/`Moved`/`Ended`. Momentum is
/// therefore recognised as a `Started` that follows an `Ended` within
/// [`MOMENTUM_GAP_MS`], in the same direction, and only once per gesture. A
/// new gesture in the same direction right after momentum is `began`, not
/// momentum again. Every phase is fed to it, so the sequence it sees is the
/// recorded one a test replays.
#[derive(Default)]
struct WheelPhases {
    last: Option<LastWheel>,
    /// The last non-zero delta of the stream in flight, kept across a
    /// zero-delta `Ended` event (which macOS sends when fingers lift) so
    /// momentum still knows which way the gesture went.
    last_delta: (f32, f32),
    /// Whether the stream now running is the platform's momentum.
    momentum: bool,
    /// Whether the stream that just ended was momentum, so the next one is a
    /// new gesture even if it starts right away in the same direction.
    just_momentum: bool,
}

impl WheelPhases {
    /// The phase to report for one wheel event: `phase` is winit's,
    /// `precise` whether the delta is in pixels, `(dx, dy)` the delta and
    /// `now_ms` the host's monotonic clock.
    fn next(
        &mut self,
        phase: TouchPhase,
        precise: bool,
        dx: f32,
        dy: f32,
        now_ms: u64,
    ) -> GesturePhase {
        if !precise {
            self.momentum = false;
            self.just_momentum = false;
            self.last_delta = (dx, dy);
            let out = to_gesture_phase(phase);
            self.last = Some(LastWheel {
                phase: out,
                at_ms: now_ms,
            });
            return out;
        }
        let out = match phase {
            TouchPhase::Started => {
                let last = self.last;
                let same_dir = self.last_delta.0 * dx + self.last_delta.1 * dy > 0.0;
                self.momentum = last.is_some_and(|l| {
                    l.phase == GesturePhase::Ended
                        && !self.just_momentum
                        && now_ms.saturating_sub(l.at_ms) <= MOMENTUM_GAP_MS
                        && same_dir
                });
                self.just_momentum = false;
                self.last_delta = (dx, dy);
                if self.momentum {
                    GesturePhase::Momentum
                } else {
                    GesturePhase::Began
                }
            }
            TouchPhase::Moved => {
                if dx != 0.0 || dy != 0.0 {
                    self.last_delta = (dx, dy);
                }
                if self.momentum {
                    GesturePhase::Momentum
                } else {
                    GesturePhase::Changed
                }
            }
            TouchPhase::Ended => {
                if dx != 0.0 || dy != 0.0 {
                    self.last_delta = (dx, dy);
                }
                self.just_momentum = self.momentum;
                self.momentum = false;
                GesturePhase::Ended
            }
            TouchPhase::Cancelled => {
                self.momentum = false;
                self.just_momentum = false;
                self.last_delta = (0.0, 0.0);
                GesturePhase::Cancelled
            }
        };
        self.last = Some(LastWheel {
            phase: out,
            at_ms: now_ms,
        });
        out
    }
}

/// A horizontal wheel, or a pan, read as a two-finger swipe: its direction,
/// progress and phase (RFC-0073 §3).
#[derive(Default)]
struct SwipeAccum {
    /// The gesture in flight's travel, in logical pixels, positive right and
    /// down.
    travel: (f32, f32),
    /// Whether a swipe is in flight.
    active: bool,
}

impl SwipeAccum {
    /// The swipe one continuous event is, if it is one: `phase` is the wheel's
    /// or pan's, `(dx, dy)` its delta. With `horizontal_only`, horizontal
    /// travel must dominate, which is how a trackpad's two-finger swipe
    /// arrives: a vertical scroll stays a scroll. A pan may be vertical too.
    fn next(
        &mut self,
        phase: GesturePhase,
        dx: f32,
        dy: f32,
        horizontal_only: bool,
    ) -> Option<(SwipeDirection, GesturePhase, f64)> {
        match phase {
            GesturePhase::Began => {
                self.travel = (0.0, 0.0);
                self.active = false;
            }
            GesturePhase::Changed | GesturePhase::Momentum => {
                // Momentum continues a swipe, it does not start one.
                if phase == GesturePhase::Momentum && !self.active {
                    return None;
                }
                self.travel.0 += dx;
                self.travel.1 += dy;
            }
            GesturePhase::Ended | GesturePhase::Cancelled => {
                if !self.active {
                    return None;
                }
                self.active = false;
                let direction = swipe_direction(self.travel);
                let progress = swipe_progress(self.travel, SWIPE_FULL_PX);
                let phase = if phase == GesturePhase::Cancelled {
                    GesturePhase::Cancelled
                } else {
                    GesturePhase::Ended
                };
                return Some((direction, phase, progress));
            }
        }
        // A wheel swipe is horizontal: a vertical scroll stays a scroll.
        if self.travel.0.abs() < 0.5
            || (horizontal_only && self.travel.0.abs() < self.travel.1.abs())
        {
            return None;
        }
        let phase = if self.active {
            GesturePhase::Changed
        } else {
            self.active = true;
            GesturePhase::Began
        };
        let progress = swipe_progress(self.travel, SWIPE_FULL_PX);
        Some((swipe_direction(self.travel), phase, progress))
    }
}

/// How far a swipe has come, `0.0` to `1.0`, from its travel and the width of
/// the surface it is on: what an interactive transition follows (RFC-0073 §3).
#[cfg_attr(
    not(all(target_os = "linux", feature = "wayland-shell")),
    allow(dead_code, reason = "only the Wayland shell backend uses it")
)]
pub(crate) fn swipe_progress(travel: (f32, f32), width: f32) -> f64 {
    let distance = f64::from(travel.0).hypot(f64::from(travel.1));
    (distance / f64::from(width.max(1.0))).min(1.0)
}

/// The factor between two absolute pinch scales. The Wayland protocol reports
/// the scale since the gesture began; a byld handler reads the factor since the
/// last event (RFC-0073 §3).
#[cfg_attr(
    not(all(target_os = "linux", feature = "wayland-shell")),
    allow(dead_code, reason = "only the Wayland shell backend uses it")
)]
pub(crate) fn pinch_factor(previous: f64, next: f64) -> f64 {
    if previous > 0.0 { next / previous } else { 1.0 }
}

/// The dominant direction of a travel, for a swipe.
pub(crate) fn swipe_direction(travel: (f32, f32)) -> SwipeDirection {
    if travel.0.abs() >= travel.1.abs() {
        if travel.0 < 0.0 {
            SwipeDirection::Left
        } else {
            SwipeDirection::Right
        }
    } else if travel.1 < 0.0 {
        SwipeDirection::Up
    } else {
        SwipeDirection::Down
    }
}

/// A pinch's scale factor from winit's magnification delta (a fraction of
/// the current size, so `1.0 + delta` is the factor since the last event).
fn pinch_scale(delta: f64) -> f64 {
    (1.0 + delta).clamp(0.01, 100.0)
}

/// The pinch a Ctrl+wheel stands for on a precision touchpad outside macOS
/// (RFC-0073 §3): a notch of a line delta is ten percent, a pixel delta is a
/// hundredth of its pixels, so a fine scroll zooms finely.
#[cfg_attr(
    target_os = "macos",
    allow(dead_code, reason = "only non-macOS hosts map Ctrl+wheel to pinch")
)]
pub(crate) fn ctrl_wheel_pinch(dy: f32, precise: bool) -> f64 {
    let step = if precise { 0.01 } else { 0.1 };
    (1.0 + f64::from(dy) * step).clamp(0.01, 100.0)
}

/// The text a key press typed, if any: `None` for a key that types nothing
/// and for control characters, which are keys rather than text.
fn typed_text(event: &winit::event::KeyEvent) -> Option<&str> {
    event
        .text
        .as_deref()
        .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
}

/// Maps winit's IME event onto the engine's platform-neutral one (RFC-0040
/// §3). A pure function, so the mapping is testable without a window.
fn to_ime_event(ime: winit::event::Ime) -> byard_core::ImeEvent {
    use byard_core::ImeEvent;
    use winit::event::Ime;
    match ime {
        Ime::Enabled => ImeEvent::Enabled,
        Ime::Preedit(text, cursor) => ImeEvent::Preedit { text, cursor },
        Ime::Commit(text) => ImeEvent::Commit(text),
        Ime::Disabled => ImeEvent::Disabled,
    }
}

/// Converts a `winit` logical key to a string key name.
///
/// Returns an empty string for keys we don't model (so the caller can skip).
fn key_to_str(key: &Key) -> String {
    match key {
        Key::Character(s) => s.to_string(),
        Key::Named(named) => match named {
            NamedKey::Backspace => "Backspace".to_string(),
            NamedKey::Delete => "Delete".to_string(),
            NamedKey::Enter => "Enter".to_string(),
            NamedKey::Tab => "Tab".to_string(),
            // winit names the space bar rather than giving it as a character,
            // so without this a focused control never saw it as a key, only as
            // the text it also types.
            NamedKey::Space => " ".to_string(),
            NamedKey::Escape => "Escape".to_string(),
            NamedKey::ArrowLeft => "ArrowLeft".to_string(),
            NamedKey::ArrowRight => "ArrowRight".to_string(),
            NamedKey::ArrowUp => "ArrowUp".to_string(),
            NamedKey::ArrowDown => "ArrowDown".to_string(),
            NamedKey::Home => "Home".to_string(),
            NamedKey::End => "End".to_string(),
            NamedKey::PageUp => "PageUp".to_string(),
            NamedKey::PageDown => "PageDown".to_string(),
            NamedKey::Insert => "Insert".to_string(),
            NamedKey::F1 => "F1".to_string(),
            NamedKey::F2 => "F2".to_string(),
            NamedKey::F3 => "F3".to_string(),
            NamedKey::F4 => "F4".to_string(),
            NamedKey::F5 => "F5".to_string(),
            NamedKey::F6 => "F6".to_string(),
            NamedKey::F7 => "F7".to_string(),
            NamedKey::F8 => "F8".to_string(),
            NamedKey::F9 => "F9".to_string(),
            NamedKey::F10 => "F10".to_string(),
            NamedKey::F11 => "F11".to_string(),
            NamedKey::F12 => "F12".to_string(),
            NamedKey::F13 => "F13".to_string(),
            NamedKey::F14 => "F14".to_string(),
            NamedKey::F15 => "F15".to_string(),
            NamedKey::F16 => "F16".to_string(),
            NamedKey::F17 => "F17".to_string(),
            NamedKey::F18 => "F18".to_string(),
            NamedKey::F19 => "F19".to_string(),
            NamedKey::F20 => "F20".to_string(),
            NamedKey::F21 => "F21".to_string(),
            NamedKey::F22 => "F22".to_string(),
            NamedKey::F23 => "F23".to_string(),
            NamedKey::F24 => "F24".to_string(),
            NamedKey::ContextMenu => "ContextMenu".to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// Where winit's IME candidate window goes for a frame's caret rectangle:
/// the same logical-pixel rect, as a position and a size.
fn ime_cursor(
    caret: byard_core::frame::Rect,
) -> (winit::dpi::LogicalPosition<f64>, LogicalSize<f64>) {
    (
        winit::dpi::LogicalPosition::new(f64::from(caret.x), f64::from(caret.y)),
        LogicalSize::new(f64::from(caret.width), f64::from(caret.height)),
    )
}

/// Cross-platform names for winit's physical key codes, so a native view
/// receives `KeyA` rather than an opaque number (RFC-0069 section 10c).
macro_rules! physical_keys {
    ($($key:ident),* $(,)?) => {
        fn physical_name(code: winit::keyboard::KeyCode) -> &'static str {
            match code {
                $(winit::keyboard::KeyCode::$key => stringify!($key),)*
                _ => "Unidentified",
            }
        }
    };
}

physical_keys!(
    Backquote,
    Backslash,
    BracketLeft,
    BracketRight,
    Comma,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Equal,
    IntlBackslash,
    IntlRo,
    IntlYen,
    KeyA,
    KeyB,
    KeyC,
    KeyD,
    KeyE,
    KeyF,
    KeyG,
    KeyH,
    KeyI,
    KeyJ,
    KeyK,
    KeyL,
    KeyM,
    KeyN,
    KeyO,
    KeyP,
    KeyQ,
    KeyR,
    KeyS,
    KeyT,
    KeyU,
    KeyV,
    KeyW,
    KeyX,
    KeyY,
    KeyZ,
    Minus,
    Period,
    Quote,
    Semicolon,
    Slash,
    AltLeft,
    AltRight,
    Backspace,
    CapsLock,
    ContextMenu,
    ControlLeft,
    ControlRight,
    Enter,
    SuperLeft,
    SuperRight,
    ShiftLeft,
    ShiftRight,
    Space,
    Tab,
    Convert,
    KanaMode,
    Lang1,
    Lang2,
    Lang3,
    Lang4,
    Lang5,
    NonConvert,
    Delete,
    End,
    Help,
    Home,
    Insert,
    PageDown,
    PageUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    NumLock,
    Numpad0,
    Numpad1,
    Numpad2,
    Numpad3,
    Numpad4,
    Numpad5,
    Numpad6,
    Numpad7,
    Numpad8,
    Numpad9,
    NumpadAdd,
    NumpadBackspace,
    NumpadClear,
    NumpadClearEntry,
    NumpadComma,
    NumpadDecimal,
    NumpadDivide,
    NumpadEnter,
    NumpadEqual,
    NumpadHash,
    NumpadMemoryAdd,
    NumpadMemoryClear,
    NumpadMemoryRecall,
    NumpadMemoryStore,
    NumpadMemorySubtract,
    NumpadMultiply,
    NumpadParenLeft,
    NumpadParenRight,
    NumpadStar,
    NumpadSubtract,
    Escape,
    Fn,
    FnLock,
    PrintScreen,
    ScrollLock,
    Pause,
    BrowserBack,
    BrowserFavorites,
    BrowserForward,
    BrowserHome,
    BrowserRefresh,
    BrowserSearch,
    BrowserStop,
    Eject,
    LaunchApp1,
    LaunchApp2,
    LaunchMail,
    MediaPlayPause,
    MediaSelect,
    MediaStop,
    MediaTrackNext,
    MediaTrackPrevious,
    Power,
    Sleep,
    AudioVolumeDown,
    AudioVolumeMute,
    AudioVolumeUp,
    WakeUp,
    Meta,
    Hyper,
    Turbo,
    Abort,
    Resume,
    Suspend,
    Again,
    Copy,
    Cut,
    Find,
    Open,
    Paste,
    Props,
    Select,
    Undo,
    Hiragana,
    Katakana,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    F25,
    F26,
    F27,
    F28,
    F29,
    F30,
    F31,
    F32,
    F33,
    F34,
    F35,
);

/// A winit physical key as the engine's own (RFC-0069 section 10c).
fn to_physical_key(key: winit::keyboard::PhysicalKey) -> byard_core::PhysicalKey {
    use winit::keyboard::{NativeKeyCode, PhysicalKey};
    match key {
        PhysicalKey::Code(code) => byard_core::PhysicalKey::Named(physical_name(code)),
        PhysicalKey::Unidentified(native) => match native {
            NativeKeyCode::MacOS(c) | NativeKeyCode::Windows(c) => {
                byard_core::PhysicalKey::Code(u32::from(c))
            }
            NativeKeyCode::Xkb(c) | NativeKeyCode::Android(c) => byard_core::PhysicalKey::Code(c),
            NativeKeyCode::Unidentified => byard_core::PhysicalKey::Unidentified,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window carries the id its app names, and Byard's own tools keep
    /// `dev.byard.Byard`.
    /// A window's bounds are per axis: an axis with none is left open, and a
    /// window with no bound on either has none to set.
    #[test]
    fn a_window_bound_is_per_axis_and_absent_when_neither_is_written() {
        assert_eq!(bound_size((None, None), 0.0), None);
        let min = bound_size((Some(200.0), None), 0.0).unwrap();
        assert_eq!((min.width, min.height), (200.0, 0.0));
        let max = bound_size((None, Some(500.0)), 1.0e6).unwrap();
        assert_eq!((max.width, max.height), (1.0e6, 500.0));
    }

    /// RFC-0073 §1: hiding the title bar drops the decorations on Linux only.
    /// macOS keeps them for the traffic lights and Windows for its caption.
    #[test]
    fn hiding_the_titlebar_drops_decorations_only_on_linux() {
        let mut spec = byard_core::SurfaceSpec::window("x");
        spec.titlebar = byard_core::Titlebar::Hidden;
        assert_eq!(decorations(&spec), !cfg!(target_os = "linux"));
        spec.decorations = false;
        assert!(!decorations(&spec));
        spec.titlebar = byard_core::Titlebar::Visible;
        assert!(!decorations(&spec));
        spec.decorations = true;
        assert!(decorations(&spec));
    }

    #[test]
    fn a_host_carries_the_app_id_it_is_given() {
        assert_eq!(WinitHost::new("t", 1, 1).app_id, "dev.byard.Byard");
        let host = WinitHost::new("t", 1, 1).with_app_id("dev.byard.aura-weather");
        assert_eq!(host.app_id, "dev.byard.aura-weather");
        // Applying it to the window's attributes works on every platform.
        let _ = with_app_id(Window::default_attributes(), &host.app_id);
    }

    /// The space bar reaches the router as the key it is: winit gives it as a
    /// named key, and a control activated by Space (a focused button) would
    /// otherwise never be pressed from a real keyboard.
    #[test]
    fn the_space_bar_is_a_key_like_any_other() {
        assert_eq!(key_to_str(&Key::Named(NamedKey::Space)), " ");
        assert_eq!(key_to_str(&Key::Named(NamedKey::Tab)), "Tab");
        assert_eq!(key_to_str(&Key::Character("a".into())), "a");
    }

    /// Every winit IME event maps onto the engine's own, field for field
    /// (RFC-0040 §3), so the host never has to know which windowing library
    /// produced it.
    #[test]
    fn ime_events_map_one_to_one() {
        use byard_core::ImeEvent;
        use winit::event::Ime;
        assert_eq!(to_ime_event(Ime::Enabled), ImeEvent::Enabled);
        assert_eq!(
            to_ime_event(Ime::Preedit("にほん".into(), Some((3, 6)))),
            ImeEvent::Preedit {
                text: "にほん".into(),
                cursor: Some((3, 6))
            }
        );
        assert_eq!(
            to_ime_event(Ime::Preedit(String::new(), None)),
            ImeEvent::Preedit {
                text: String::new(),
                cursor: None
            }
        );
        assert_eq!(
            to_ime_event(Ime::Commit("日本".into())),
            ImeEvent::Commit("日本".into())
        );
        assert_eq!(to_ime_event(Ime::Disabled), ImeEvent::Disabled);
    }

    /// Every modifier `winit` reports reaches the engine as the one it is, and
    /// nothing else does (RFC-0041 §2): a text field tells Shift+Left from
    /// Ctrl+Left by these four.
    #[test]
    fn modifier_state_maps_each_key_to_its_own_field() {
        assert_eq!(
            to_key_modifiers(ModifiersState::empty()),
            KeyModifiers::default()
        );
        let all = to_key_modifiers(
            ModifiersState::SHIFT
                | ModifiersState::CONTROL
                | ModifiersState::ALT
                | ModifiersState::SUPER,
        );
        assert!(all.shift && all.ctrl && all.alt && all.meta);
        let shift_only = to_key_modifiers(ModifiersState::SHIFT);
        assert!(shift_only.shift && !shift_only.ctrl && !shift_only.alt && !shift_only.meta);
        let ctrl_only = to_key_modifiers(ModifiersState::CONTROL);
        assert!(ctrl_only.ctrl && !ctrl_only.shift && !ctrl_only.alt && !ctrl_only.meta);
        let alt_only = to_key_modifiers(ModifiersState::ALT);
        assert!(alt_only.alt && !alt_only.ctrl);
        let super_only = to_key_modifiers(ModifiersState::SUPER);
        assert!(super_only.meta && !super_only.ctrl);
    }

    #[test]
    fn to_window_size_carries_fields_through_unchanged() {
        let phys = PhysicalSize::new(1024_u32, 768_u32);
        let size = to_window_size(phys, 2.0);

        assert_eq!(size.width, 1024);
        assert_eq!(size.height, 768);
        assert!((size.scale_factor - 2.0).abs() < f64::EPSILON);
    }

    #[test]
    fn to_window_size_handles_non_hidpi_scale() {
        let phys = PhysicalSize::new(800_u32, 600_u32);
        let size = to_window_size(phys, 1.0);

        assert_eq!(size.width, 800);
        assert_eq!(size.height, 600);
        assert!((size.scale_factor - 1.0).abs() < f64::EPSILON);
    }

    /// The caret a view reports is exactly where winit is asked to put the
    /// IME candidate window (RFC-0069 §10c).
    #[test]
    fn an_ime_caret_goes_to_the_window_at_the_rect_it_names() {
        let caret = byard_core::frame::Rect::new(10.0, 20.0, 2.0, 18.0);
        let (position, size) = ime_cursor(caret);
        assert_eq!((position.x, position.y), (10.0, 20.0));
        assert_eq!((size.width, size.height), (2.0, 18.0));
    }

    /// A key's physical code crosses into the engine as the value a native
    /// view reads (RFC-0069 §10c).
    #[test]
    fn physical_keys_map_to_the_engines_own() {
        use winit::keyboard::{KeyCode, PhysicalKey};
        assert_eq!(
            to_physical_key(PhysicalKey::Code(KeyCode::KeyA)),
            byard_core::PhysicalKey::Named("KeyA")
        );
        assert_eq!(
            to_physical_key(PhysicalKey::Code(KeyCode::ShiftLeft)),
            byard_core::PhysicalKey::Named("ShiftLeft")
        );
        assert_eq!(
            to_physical_key(PhysicalKey::Unidentified(
                winit::keyboard::NativeKeyCode::Xkb(42)
            )),
            byard_core::PhysicalKey::Code(42)
        );
    }

    #[test]
    fn to_pointer_button_maps_every_winit_variant() {
        assert_eq!(to_pointer_button(MouseButton::Left), PointerButton::Left);
        assert_eq!(to_pointer_button(MouseButton::Right), PointerButton::Right);
        assert_eq!(
            to_pointer_button(MouseButton::Middle),
            PointerButton::Middle
        );
        assert_eq!(to_pointer_button(MouseButton::Back), PointerButton::Back);
        assert_eq!(
            to_pointer_button(MouseButton::Forward),
            PointerButton::Forward
        );
        assert_eq!(
            to_pointer_button(MouseButton::Other(9)),
            PointerButton::Other(9)
        );
    }

    #[test]
    fn to_pointer_state_maps_both_winit_variants() {
        assert_eq!(
            to_pointer_state(ElementState::Pressed),
            PointerState::Pressed
        );
        assert_eq!(
            to_pointer_state(ElementState::Released),
            PointerState::Released
        );
    }

    #[test]
    fn to_scroll_origin_routes_line_delta_to_wheel() {
        // A physical mouse wheel, line deltas are already logical units,
        // `scale_factor` must not affect them.
        assert_eq!(
            to_scroll_origin(MouseScrollDelta::LineDelta(0.0, 1.0), 2.0),
            ScrollOrigin::Wheel(0.0, 1.0)
        );
    }

    #[test]
    fn to_scroll_origin_routes_pixel_delta_to_scroll_and_converts_to_logical() {
        // A trackpad, physical pixel deltas must be divided by the scale
        // factor to land in the same logical-pixel space as everything else.
        let physical = winit::dpi::PhysicalPosition::new(20.0, 40.0);
        let origin = to_scroll_origin(MouseScrollDelta::PixelDelta(physical), 2.0);
        assert_eq!(origin, ScrollOrigin::Scroll(10.0, 20.0));
    }

    #[test]
    fn to_scroll_origin_pixel_delta_at_unit_scale_is_unchanged() {
        let physical = winit::dpi::PhysicalPosition::new(5.0, -3.0);
        let origin = to_scroll_origin(MouseScrollDelta::PixelDelta(physical), 1.0);
        assert_eq!(origin, ScrollOrigin::Scroll(5.0, -3.0));
    }

    #[test]
    fn a_settled_app_stops_spinning_and_a_moving_one_keeps_polling() {
        // The whole idle contract in one line: while the RFC-0010 active set has
        // work and is visible, a poll-mode loop spins; once settled or hidden,
        // it blocks on OS events (or a single WaitUntil for the grace deadline).
        let deadline = std::time::Instant::now() + byard_core::HIDDEN_GRACE;
        assert_eq!(
            control_flow_with_deadline(true, true, false, None),
            ControlFlow::Poll
        );
        assert_eq!(
            control_flow_with_deadline(true, false, false, None),
            ControlFlow::Wait
        );
        assert_eq!(
            control_flow_with_deadline(true, true, true, Some(deadline)),
            ControlFlow::WaitUntil(deadline)
        );
        assert_eq!(
            control_flow_with_deadline(false, true, true, None),
            ControlFlow::Wait
        );
    }

    #[test]
    fn a_file_event_is_a_drop_of_its_path_at_the_pointer() {
        let data = file_drop(std::path::Path::new("/tmp/a.txt"), (12.0, 34.0));
        assert_eq!(data.files, ["/tmp/a.txt"]);
        assert_eq!(data.at, (12.0, 34.0));
        assert!(data.urls.is_empty() && data.text.is_none() && data.image.is_none());
    }

    #[test]
    fn a_file_event_routes_to_the_drag_position_not_the_stale_cursor() {
        // The stale cursor is where the last move into the window left the
        // pointer (here, outside it entirely, from window creation). The
        // point asked of the X server is where the pointer actually is,
        // and it is the one the drop must land on.
        assert_eq!(
            drag_event_point((-5.0, 533.0), Some((280.0, 60.0))),
            (280.0, 60.0)
        );
        // With no drag heard of, the last move is all there is.
        assert_eq!(drag_event_point((-5.0, 533.0), None), (-5.0, 533.0));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_moved_hover_reports_the_new_position_and_a_still_one_does_not() {
        // The pointer moved since the last report: the hover is re-reported
        // at the new point, so `drag_over` follows it.
        assert_eq!(
            moved_hover((10.0, 10.0), Some((24.0, 40.0))),
            Some((24.0, 40.0))
        );
        // Standing still: nothing to re-report.
        assert_eq!(moved_hover((10.0, 10.0), Some((10.0, 10.0))), None);
        // Off X11 there is no position to ask; the hover stays where it was.
        assert_eq!(moved_hover((10.0, 10.0), None), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_loop_wakes_on_a_timer_only_while_a_hover_is_on() {
        let now = Instant::now();
        // While a file drag hovers an X11 window and the loop would block,
        // it wakes about every 16 ms to follow the pointer.
        assert_eq!(HOVER_POLL_INTERVAL, Duration::from_millis(16));
        assert_eq!(
            hover_control_flow(true, ControlFlow::Wait, now),
            ControlFlow::WaitUntil(now + HOVER_POLL_INTERVAL)
        );
        // Once the hover ends nothing polls: a settled app keeps waiting for
        // OS events, and one with frame work keeps its Poll.
        assert_eq!(
            hover_control_flow(false, ControlFlow::Wait, now),
            ControlFlow::Wait
        );
        assert_eq!(
            hover_control_flow(false, ControlFlow::Poll, now),
            ControlFlow::Poll
        );
        // A spinning loop already wakes every iteration, hover or not, so it
        // is left alone.
        assert_eq!(
            hover_control_flow(true, ControlFlow::Poll, now),
            ControlFlow::Poll
        );
    }

    #[test]
    fn popup_screen_position_places_below_anchor_and_flips_at_monitor_edge() {
        use byard_core::surface::popup::{Align, Side};
        use byard_core::surface::{PopupSpec, Rect};
        let monitor = (0.0, 0.0, 1000.0, 800.0);
        // Fits below the anchor.
        let spec = PopupSpec::anchored(
            SurfaceId::MAIN,
            Rect::new(20, 30, 80, 24),
            Side::Below,
            Align::Start,
            0,
            true,
            true,
        );
        assert_eq!(
            popup_screen_position((100.0, 100.0), monitor, &spec, (150.0, 120.0)),
            (120.0, 154.0)
        );
        // Near the bottom of the monitor: flips above the anchor.
        let bottom = PopupSpec::anchored(
            SurfaceId::MAIN,
            Rect::new(20, 650, 80, 24),
            Side::Below,
            Align::Start,
            0,
            true,
            true,
        );
        assert_eq!(
            popup_screen_position((100.0, 100.0), monitor, &bottom, (150.0, 120.0)),
            (120.0, 630.0)
        );
    }

    #[test]
    fn every_winit_touch_phase_has_a_gesture_phase() {
        assert_eq!(to_gesture_phase(TouchPhase::Started), GesturePhase::Began);
        assert_eq!(to_gesture_phase(TouchPhase::Moved), GesturePhase::Changed);
        assert_eq!(to_gesture_phase(TouchPhase::Ended), GesturePhase::Ended);
        assert_eq!(
            to_gesture_phase(TouchPhase::Cancelled),
            GesturePhase::Cancelled
        );
    }

    #[test]
    fn an_x11_popup_starts_hidden_and_no_other_window_does() {
        // The black-popup fix: only an override-redirect popup on X11 is
        // mapped before its first frame can be presented.
        assert!(popup_starts_hidden(byard_core::SurfaceKind::Popup, true));
        assert!(!popup_starts_hidden(byard_core::SurfaceKind::Popup, false));
        assert!(!popup_starts_hidden(byard_core::SurfaceKind::Window, true));
        assert!(!popup_starts_hidden(byard_core::SurfaceKind::Panel, true));
    }

    #[test]
    fn a_popup_is_clamped_against_the_monitor_its_parent_is_on() {
        // Two side-by-side 1920x1080 monitors, as XWayland reports them: a
        // window on the second one (past the first's right edge) must use
        // the second monitor, not the cached first one, or the popup slides
        // to the far side of the wrong monitor.
        let monitors = [(0, 0, 1920, 1080), (1920, 0, 1920, 1080)];
        assert_eq!(
            monitor_containing(&monitors, (1932, 12)),
            Some((1920, 0, 1920, 1080))
        );
        assert_eq!(
            monitor_containing(&monitors, (100, 100)),
            Some((0, 0, 1920, 1080))
        );
        assert_eq!(monitor_containing(&monitors, (5000, 12)), None);
        assert_eq!(monitor_containing(&[], (100, 100)), None);
        // The edge belongs to the monitor it opens into: a point exactly on
        // the boundary is in the right-hand one, and one past the bottom of
        // both is in neither.
        assert_eq!(
            monitor_containing(&monitors, (1920, 0)),
            Some((1920, 0, 1920, 1080))
        );
        assert_eq!(monitor_containing(&monitors, (100, 1080)), None);
    }

    #[test]
    fn key_to_str_maps_context_menu_and_f10() {
        assert_eq!(
            key_to_str(&Key::Named(NamedKey::ContextMenu)),
            "ContextMenu"
        );
        assert_eq!(key_to_str(&Key::Named(NamedKey::F10)), "F10");
        assert_eq!(key_to_str(&Key::Named(NamedKey::F1)), "F1");
        assert_eq!(key_to_str(&Key::Named(NamedKey::F5)), "F5");
        assert_eq!(key_to_str(&Key::Named(NamedKey::F24)), "F24");
        assert_eq!(key_to_str(&Key::Named(NamedKey::PageUp)), "PageUp");
        assert_eq!(key_to_str(&Key::Named(NamedKey::PageDown)), "PageDown");
        assert_eq!(key_to_str(&Key::Named(NamedKey::Insert)), "Insert");
    }

    #[test]
    fn pinch_scale_is_the_factor_since_the_last_event() {
        assert!((pinch_scale(0.0) - 1.0).abs() < 1.0e-6);
        assert!((pinch_scale(0.1) - 1.1).abs() < 1.0e-6);
        assert!((pinch_scale(-0.5) - 0.5).abs() < 1.0e-6);
        assert!(
            pinch_scale(-1.0) > 0.0,
            "a pinch never turns the scale around"
        );
        assert!(pinch_scale(1.0e9) <= 100.0);
    }

    #[test]
    fn ctrl_wheel_pinches_by_notches_or_by_pixels() {
        // A wheel notch up zooms in by ten percent, a pixel delta by a
        // hundredth of its pixels (RFC-0073 §3).
        assert!((ctrl_wheel_pinch(1.0, false) - 1.1).abs() < 1.0e-6);
        assert!((ctrl_wheel_pinch(-1.0, false) - 0.9).abs() < 1.0e-6);
        assert!((ctrl_wheel_pinch(100.0, true) - 2.0).abs() < 1.0e-6);
        assert!(ctrl_wheel_pinch(-1.0e9, false) > 0.0);
    }

    /// RFC-0073 §3, with a recorded event sequence: winit reports momentum as
    /// another Started/Moved/Ended stream, and the tracker reads it as
    /// momentum only when it follows the gesture closely, in the same
    /// direction, and only once.
    #[test]
    fn a_recorded_wheel_sequence_tells_momentum_from_a_new_gesture() {
        use TouchPhase::{Ended, Moved, Started};
        let mut phases = WheelPhases::default();
        let mut play = |events: &[(TouchPhase, f32, u64)]| {
            events
                .iter()
                .map(|&(phase, dy, at)| phases.next(phase, true, 0.0, dy, at))
                .collect::<Vec<_>>()
        };

        assert_eq!(
            play(&[
                (Started, 0.0, 0),
                (Moved, 12.0, 16),
                (Moved, 9.0, 32),
                (Ended, 4.0, 48),
                // The platform's inertia, right after, same way: momentum.
                (Started, 3.0, 64),
                (Moved, 2.0, 80),
                (Ended, 1.0, 96),
                // A new gesture, even this soon and the same way, is not a
                // second momentum stream.
                (Started, 10.0, 112),
                (Moved, 8.0, 128),
                (Ended, 2.0, 144),
            ]),
            [
                GesturePhase::Began,
                GesturePhase::Changed,
                GesturePhase::Changed,
                GesturePhase::Ended,
                GesturePhase::Momentum,
                GesturePhase::Momentum,
                GesturePhase::Ended,
                GesturePhase::Began,
                GesturePhase::Changed,
                GesturePhase::Ended,
            ]
        );

        // A zero-delta Ended (which macOS sends when fingers lift) still
        // hands its direction to momentum, both vertically and horizontally.
        let mut phases = WheelPhases::default();
        assert_eq!(
            phases.next(Started, true, 10.0, 0.0, 0),
            GesturePhase::Began
        );
        assert_eq!(phases.next(Ended, true, 0.0, 0.0, 16), GesturePhase::Ended);
        assert_eq!(
            phases.next(Started, true, 4.0, 0.0, 32),
            GesturePhase::Momentum
        );

        // A gesture after a pause, or in the other direction, is new.
        let mut phases = WheelPhases::default();
        assert_eq!(phases.next(Started, true, 0.0, 5.0, 0), GesturePhase::Began);
        assert_eq!(phases.next(Ended, true, 0.0, 1.0, 10), GesturePhase::Ended);
        assert_eq!(
            phases.next(Started, true, 0.0, 5.0, 500),
            GesturePhase::Began
        );
        assert_eq!(phases.next(Ended, true, 0.0, 1.0, 510), GesturePhase::Ended);
        assert_eq!(
            phases.next(Started, true, 0.0, -5.0, 520),
            GesturePhase::Began
        );

        // A line wheel has no momentum phase of its own to tell apart.
        let mut phases = WheelPhases::default();
        assert_eq!(
            phases.next(Started, false, 0.0, 1.0, 0),
            GesturePhase::Began
        );
        assert_eq!(phases.next(Ended, false, 0.0, 1.0, 10), GesturePhase::Ended);
        assert_eq!(
            phases.next(Started, false, 0.0, 1.0, 20),
            GesturePhase::Began
        );
    }

    /// RFC-0073 §3: a horizontal precise wheel drives the swipe, with progress
    /// following the travel, and a vertical one does not.
    #[test]
    fn a_horizontal_wheel_is_a_swipe_with_progress() {
        let mut swipe = SwipeAccum::default();
        assert_eq!(swipe.next(GesturePhase::Began, 0.0, 0.0, true), None);
        assert_eq!(
            swipe.next(GesturePhase::Changed, 50.0, 0.0, true),
            Some((SwipeDirection::Right, GesturePhase::Began, 0.25))
        );
        assert_eq!(
            swipe.next(GesturePhase::Changed, 50.0, 0.0, true),
            Some((SwipeDirection::Right, GesturePhase::Changed, 0.5))
        );
        assert_eq!(
            swipe.next(GesturePhase::Ended, 0.0, 0.0, true),
            Some((SwipeDirection::Right, GesturePhase::Ended, 0.5))
        );
        // Momentum after the swipe ended does not start another one.
        assert_eq!(swipe.next(GesturePhase::Momentum, 20.0, 0.0, true), None);

        // A mostly vertical wheel stays a scroll.
        let mut swipe = SwipeAccum::default();
        swipe.next(GesturePhase::Began, 0.0, 0.0, true);
        assert_eq!(swipe.next(GesturePhase::Changed, 3.0, 30.0, true), None);

        // A pan may be vertical.
        let mut swipe = SwipeAccum::default();
        swipe.next(GesturePhase::Began, 0.0, 0.0, false);
        let (direction, phase, progress) = swipe
            .next(GesturePhase::Changed, 3.0, -60.0, false)
            .unwrap();
        assert_eq!(
            (direction, phase),
            (SwipeDirection::Up, GesturePhase::Began)
        );
        assert!((progress - 0.3).abs() < 0.01, "{progress}");
    }

    #[test]
    fn a_swipe_direction_is_where_the_travel_dominates() {
        assert_eq!(swipe_direction((10.0, 2.0)), SwipeDirection::Right);
        assert_eq!(swipe_direction((-10.0, 2.0)), SwipeDirection::Left);
        assert_eq!(swipe_direction((2.0, 10.0)), SwipeDirection::Down);
        assert_eq!(swipe_direction((2.0, -10.0)), SwipeDirection::Up);
    }

    #[test]
    fn a_swipe_progress_is_its_travel_over_the_surface() {
        assert!((swipe_progress((50.0, 0.0), 200.0) - 0.25).abs() < 1.0e-6);
        assert_eq!(swipe_progress((500.0, 0.0), 200.0), 1.0);
        // A surface that has not been configured yet is never a divisor.
        assert_eq!(swipe_progress((0.0, 0.0), 0.0), 0.0);
    }

    #[test]
    fn a_pinch_factor_is_the_step_between_absolute_scales() {
        assert!((pinch_factor(1.0, 1.5) - 1.5).abs() < 1.0e-6);
        assert!((pinch_factor(1.5, 1.5) - 1.0).abs() < 1.0e-6);
        assert!((pinch_factor(2.0, 1.0) - 0.5).abs() < 1.0e-6);
        assert_eq!(pinch_factor(0.0, 3.0), 1.0);
    }
}
