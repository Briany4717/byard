//! The Wayland shell backend (RFC-0068 §8): in a Wayland session every
//! program runs here, one per display server, with no setting to choose
//! between it and winit (X11, macOS and Windows run on winit).
//!
//! One Wayland connection, one calloop event loop, and every surface of the
//! program on them: a layer surface for each `Panel`, an `xdg_toplevel` for
//! each `Window`, an `xdg_popup` for each popup. Built on smithay-client-
//! toolkit, the 0.19 winit already links.
//!
//! # How a frame gets to the screen
//!
//! The logic thread publishes frames and wakes the loop (a calloop ping, the
//! frame waker of RFC-0029). The wake applies what it queued about surfaces
//! (create, configure, destroy, input region) through [`windows::Windows`], the
//! bookkeeping the winit host shares, and finds the surfaces with a frame newer
//! than the one they last drew. A surface draws only when it has such a frame
//! and its own `wl_surface.frame` callback has fired (RFC-0068 §5): a bar on a
//! screen that is off, or behind a full-screen window, is throttled by the
//! compositor and costs nothing. A surface that has not been configured yet
//! keeps its frames until the first `configure`, so it opens with its content.
//!
//! With nothing in flight nothing is committed and the loop sleeps in
//! `poll(2)`: `WAYLAND_DEBUG=1` shows no traffic for a still bar.
//!
//! # Popups
//!
//! An anchored `Overlay` in a panel is a `SurfaceKind::Popup` (RFC-0068 §7),
//! made here as an `xdg_popup` of its parent's surface: `get_popup` of the
//! layer surface for a panel, the parent's `xdg_surface` for a window or for
//! the popup a submenu opens from. Its positioner is the [`PopupSpec`] the
//! interpreter worked out, and the compositor places it. A popup that is a
//! focus scope takes the grab with the last press's serial, and a click
//! outside it is the compositor's `popup_done`, which the program hears as
//! `EventKind::PopupDone`.
//!
//! [`PopupSpec`]: byard_core::surface::PopupSpec
//!
//! # Text input
//!
//! A focused text field turns the IME on: `zwp_text_input_v3` per seat, its
//! caret rectangle following the field the presented frame reports, and its
//! preedit and commit events mapped onto [`ImeEvent`](byard_core::ImeEvent)
//! the way winit maps them (RFC-0040 §3/§4). See [`ime`].

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

#[cfg(feature = "a11y")]
mod a11y;
mod dnd;
mod handle;
mod handlers;
mod ime;
mod keys;
mod layer;
mod lock;
mod outputs;
mod popup;
mod region;
mod seat;
#[cfg(feature = "wayland")]
pub mod wayland;
mod xkb;

use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_core::relay::FrameWaker;
use byard_core::surface::InputRegion;
use byard_core::window::{WindowContext, WindowViews};
use byard_core::{
    ByardError, PerSurface, PlatformHost, ScreenInfo, SurfaceChange, SurfaceId, SurfaceKind,
    SurfaceSpec, WindowSize,
};
use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop::Dispatcher;
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::calloop::ping::make_ping;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::{GlobalList, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::wl_output::WlOutput;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, EventQueue, Proxy, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use smithay_client_toolkit::reexports::protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1;
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport;
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{LayerShell, LayerSurface};
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::XdgSurface as _;
use smithay_client_toolkit::shell::xdg::popup::Popup;
use smithay_client_toolkit::shell::xdg::window::{Window, WindowDecorations};
use smithay_client_toolkit::shm::Shm;

use crate::system_settings::SystemSettings;
use crate::unsupported;
use crate::windows::{Backend, Windows};

/// Runs a program of panels, and the windows beside them, on Wayland.
///
/// ```ignore
/// ShellHost::new("My shell", "dev.example.shell").run(host)?;
/// ```
pub struct ShellHost {
    #[cfg(feature = "wayland")]
    extensions: wayland::Extensions,
    title: String,
    app_id: String,
    /// Whether the program writes no `Panel`: it then ends with its last
    /// window, as a program of windows always has, instead of running until
    /// it is stopped. See [`windows_only`](Self::windows_only).
    windows_only: bool,
    /// The size the main window of a single-window program opens at, in
    /// logical pixels. See [`with_size`](Self::with_size).
    size: (u32, u32),
    /// An already-open Wayland connection from backend probing, if one was
    /// taken, so [`run`](Self::run) does not connect a second time.
    connection: Option<crate::WaylandConnection>,
    #[cfg(feature = "system")]
    single_instance: Option<crate::single_instance::Forwarder>,
    #[cfg(feature = "system")]
    system_bridge: Option<crate::notify::BridgeFactory>,
    /// The views this host tells about each surface (RFC-0069 §1).
    views: WindowViews,
}

impl ShellHost {
    #[cfg(feature = "wayland")]
    #[doc(hidden)]
    #[must_use]
    pub fn with_extensions(mut self, extensions: wayland::Extensions) -> Self {
        self.extensions = extensions;
        self
    }

    /// A host whose windows are titled `title` unless they say otherwise, and
    /// whose windows carry `app_id` (the id a desktop matches `.desktop` files
    /// and window rules to).
    pub fn new(title: impl Into<String>, app_id: impl Into<String>) -> Self {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the default window size is small positive whole logical pixels"
        )]
        let size = (
            byard_core::SurfaceSpec::DEFAULT_SIZE.0 as u32,
            byard_core::SurfaceSpec::DEFAULT_SIZE.1 as u32,
        );
        Self {
            #[cfg(feature = "wayland")]
            extensions: wayland::Extensions::default(),
            title: title.into(),
            app_id: app_id.into(),
            windows_only: false,
            size,
            connection: None,
            #[cfg(feature = "system")]
            single_instance: None,
            #[cfg(feature = "system")]
            system_bridge: None,
            views: WindowViews::new(),
        }
    }

    /// Uses an already-open Wayland connection instead of connecting again
    /// when [`run`](Self::run) starts.
    #[must_use]
    pub fn with_connection(mut self, connection: crate::WaylandConnection) -> Self {
        self.connection = Some(connection);
        self
    }

    /// The size the one window of a single-window program opens at, in logical
    /// pixels, the size the winit host's `new` takes. The default is the one a
    /// window has always opened at, [`SurfaceSpec::DEFAULT_SIZE`].
    #[must_use]
    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.size = (width, height);
        self
    }

    /// Marks the program as one of windows only, with no `Panel`: it ends when
    /// its last window closes (RFC-0068 §2), as on every other backend, rather
    /// than running until it is told to stop, which is what a program with
    /// panels does, having no last window.
    ///
    /// The compositor's `zwlr_layer_shell_v1` is then not needed, and a program
    /// that writes a `Panel` still stops at startup with `PanelsUnsupported`
    /// saying the layer shell is missing.
    #[must_use]
    pub fn windows_only(mut self) -> Self {
        self.windows_only = true;
        self
    }

    /// Listens for arguments forwarded from a second launch of this app and
    /// delivers them to [`PlatformHost::on_open`] (RFC-0073 §6). Behind the
    /// `system` feature.
    #[cfg(feature = "system")]
    #[must_use]
    pub fn with_single_instance(mut self, lock: crate::single_instance::InstanceLock) -> Self {
        self.single_instance = Some(lock.into_forwarder());
        self
    }

    /// Gives the program a `System` bridge: notifications and the native
    /// panels. Without it `System` answers `err unsupported` for them, and none
    /// of their code is reachable from this host. Behind the `system` feature.
    #[cfg(feature = "system")]
    #[must_use]
    pub fn with_system_bridge(mut self) -> Self {
        self.system_bridge = Some(crate::notify::bridge);
        self
    }

    /// Tells `view` about every surface this host makes (RFC-0069 §1).
    ///
    /// A panel is a `wl_surface` like any other, so the view receives the same
    /// [`WindowContext`] a window gets, with its scale and its surface id.
    #[must_use]
    pub fn with_window_view(mut self, view: impl byard_core::window::WindowView + 'static) -> Self {
        self.views.add(view);
        self
    }

    /// Gives the host the views it tells about the surfaces it makes (RFC-0069
    /// §1): the ones an app registered with `App::window_view`.
    ///
    /// A panel is a `wl_surface` like any other, so the view receives the same
    /// [`WindowContext`](byard_core::window::WindowContext) a window gets, with
    /// its scale and its surface id. A host with no views builds no context and
    /// pays nothing for this.
    #[must_use]
    pub fn with_window_views(mut self, views: WindowViews) -> Self {
        self.views = views;
        self
    }

    /// Connects to the compositor and runs `host` until the program is
    /// stopped. A program with panels has no last window, so it ends when it is
    /// told to (a `Window`'s `close =>` that quits, a signal), not because a
    /// surface went; a windows-only program ends with its last window.
    ///
    /// # Errors
    ///
    /// [`ByardError::Platform`] saying `PanelsUnsupported` when there is no
    /// Wayland session, or when the program writes a `Panel` and the
    /// compositor has no `zwlr_layer_shell_v1`, before anything is made; or
    /// whatever a host callback or the connection fails with.
    pub fn run(self, host: impl PlatformHost + 'static) -> Result<(), ByardError> {
        // Before any thread of the program allocates (RFC-0072 §4).
        byard_core::telemetry::limit_heap_arenas();
        run(self, Box::new(host))
    }
}

/// A surface the backend made: the Wayland objects and what is known of it.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per stage of a surface's life"
)]
struct Surf {
    #[cfg(feature = "wayland")]
    press: Option<wayland::Press>,
    #[cfg(feature = "wayland")]
    placement: wayland::Placement,
    spec: SurfaceSpec,
    /// What was last sent to a layer surface (nothing for a window).
    wire: Option<layer::Wire>,
    role: Role,
    wl: WlSurface,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    /// The scale the surface is drawn at.
    scale: f64,
    /// The size the compositor configured it to, in logical pixels.
    logical: (u32, u32),
    /// Whether the compositor has configured it, which is when it may draw.
    configured: bool,
    /// The token of the last `xdg_popup.reposition` sent (popups only).
    reposition: u32,
    /// Whether the engine has a wgpu surface for it.
    drawable: bool,
    /// Whether a newer frame than the last drawn is waiting for it.
    want_draw: bool,
    /// Whether the callback of the last frame it presented is still to come.
    callback_pending: bool,
    /// How many rounds in a row asked it to draw and presented nothing.
    misses: u8,
    /// What the interpreter last said takes the pointer.
    region: Option<InputRegion>,
    /// What was sent for the input region last.
    region_sent: region::Plan,
    /// The seat text inputs that entered this surface (IME, RFC-0040).
    text_inputs: Vec<ime::ZwpTextInputV3>,
    /// The caret the IME is allowed at: `Some` when the surface's frame has a
    /// focused text field, which turns the IME on; `None` turns it off.
    ime: Option<byard_core::frame::TextInputState>,
    surrounding: Option<std::sync::Arc<byard_core::frame::SurroundingText>>,
    /// Whether the compositor last configured this window as maximised.
    maximized: bool,
    /// The last press on a drag region, so a second one nearby toggles
    /// maximised.
    last_drag_press: Option<(std::time::Instant, (f32, f32))>,
}

/// The role object of a surface.
enum Role {
    Layer(LayerSurface),
    Window(Window),
    Popup(Popup),
    Lock(lock::LockSurface),
}

impl Role {
    fn commit(&self) {
        match self {
            Self::Layer(l) => l.commit(),
            Self::Window(w) => w.commit(),
            Self::Popup(p) => p.wl_surface().commit(),
            // A commit with nothing drawn is an error here: the compositor
            // configures it unasked, and the frame that is drawn commits.
            Self::Lock(_) => {}
        }
    }
}

/// A `Panel` asked for before its screen is there (it was unplugged between
/// the program reading `screens` and the surface being made, or is not yet
/// listed): made when the screen is.
struct Waiting {
    id: SurfaceId,
    spec: SurfaceSpec,
}

/// The whole state of the backend, which is also the toolkit's handler state.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per thing the loop has still to do or has done"
)]
pub struct Shell {
    // The host is first so that it drops first: its wgpu surfaces borrow
    // Wayland objects that must still be alive when they go. `views` is next
    // so platform-view backends that borrow the foreign `wl_display` drop
    // before the last `Connection` closes it.
    host: Box<dyn PlatformHost>,
    /// The views to tell about each surface (RFC-0069 §1).
    views: WindowViews,
    #[cfg(feature = "wayland")]
    door: Option<wayland::Door>,
    conn: Connection,
    qh: QueueHandle<Shell>,
    loop_handle: LoopHandle<'static, Shell>,
    instance: wgpu::Instance,
    /// Whether a surface was made with `instance`. The engine's GPU is one of
    /// its own from then on, also while there is no surface.
    instance_chosen: bool,
    registry: RegistryState,
    compositor: CompositorState,
    outputs: OutputState,
    seats: SeatState,
    /// The layer shell, when the compositor offers `zwlr_layer_shell_v1`;
    /// `None` on one that does not, where only windows and popups are made.
    layers: Option<LayerShell>,
    /// The layer-shell version bound, 1 to 4, with [`layers`](Self::layers).
    layer_version: Option<u32>,
    lock: lock::Lock,
    xdg: Option<XdgShell>,
    viewporter: Option<WpViewporter>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    /// `zwp_text_input_manager_v3`, when the compositor offers it (IME,
    /// RFC-0040).
    text_input: Option<ime::ZwpTextInputManagerV3>,
    /// RFC-0073 §3: the pointer-gestures global, when the compositor has it.
    /// winit does not bind it, so Byard does, on its own connection.
    gestures: Option<ZwpPointerGesturesV1>,
    shm: Shm,
    data_device_manager: Option<DataDeviceManagerState>,
    dnd: dnd::DndState,
    wins: Windows,
    surfs: PerSurface<Surf>,
    visibility: crate::visibility::VisibilityTracker,
    waiting: Vec<Waiting>,
    /// Surfaces that may be able to draw this round.
    queued: Vec<SurfaceId>,
    /// Whether the loop must come round again at once (a surface that
    /// presented nothing and is worth another try).
    retry: bool,
    /// Whether an output was added, removed or changed since the screens were
    /// last told to the program.
    screens_dirty: bool,
    /// The screens the program was last told.
    screens_told: Vec<ScreenInfo>,
    seat: seat::Devices,
    /// What the desktop says of light or dark (RFC-0071 §5).
    settings: SystemSettings,
    /// The screen-reader adapter of each surface (RFC-0042).
    #[cfg(feature = "a11y")]
    a11y: a11y::Bridges,
    #[cfg(feature = "a11y")]
    a11y_tx: smithay_client_toolkit::reexports::calloop::channel::Sender<a11y::Message>,
    app_id: String,
    title: String,
    /// The size the main window of a single-window program opens at.
    main_size: (u32, u32),
    /// The frame waker of the loop, handed to the host at `on_start` or, for
    /// a single-window program, at `on_resume` with its main surface.
    waker: FrameWaker,
    done: bool,
    fatal: Option<ByardError>,
}

fn platform_error(what: impl std::fmt::Display) -> ByardError {
    ByardError::Platform(what.to_string())
}

/// The version of the global `interface` a compositor advertises, if it does.
fn advertised(globals: &GlobalList, interface: &str) -> Option<u32> {
    globals.contents().with_list(|list| {
        list.iter()
            .find(|g| g.interface == interface)
            .map(|g| g.version)
    })
}

fn wayland_err(windows_only: bool, detail: &str) -> ByardError {
    if windows_only {
        platform_error(unsupported::no_wayland_for_windows(detail))
    } else {
        platform_error(unsupported::no_wayland(detail))
    }
}

/// Returns the Wayland connection handed to [`ShellHost`] if one was already
/// opened during backend selection, or opens a fresh one with `connect` when
/// none was handed.
fn resolve_connection<E>(
    handed: Option<crate::WaylandConnection>,
    connect: impl FnOnce() -> Result<Connection, E>,
) -> Result<Connection, E> {
    match handed {
        Some(conn) => Ok(conn.inner),
        None => connect(),
    }
}

/// Answers what came for the shell while something else was being told: an
/// extension's queue, or an embedded view's, takes everything out of the
/// connection and leaves in this one what is the shell's. The loop waits for the
/// socket, where there is nothing any more, so it would sleep over it.
fn settle(queue: &mut EventQueue<Shell>, shell: &mut Shell) -> Result<(), ByardError> {
    while queue.dispatch_pending(shell).map_err(platform_error)? > 0 {
        shell.after_dispatch();
    }
    Ok(())
}

/// Runs the shell and always removes the main-thread dispatcher afterwards,
/// including when the loop fails to start or the connection drops.
fn run(cfg: ShellHost, host: Box<dyn PlatformHost>) -> Result<(), ByardError> {
    let result = run_loop(cfg, host);
    crate::main_thread::uninstall();
    result
}

#[allow(clippy::too_many_lines, reason = "the whole start of the backend")]
fn run_loop(cfg: ShellHost, mut host: Box<dyn PlatformHost>) -> Result<(), ByardError> {
    let (ping, ping_source) = make_ping().map_err(platform_error)?;
    let waker: FrameWaker = Arc::new(move || ping.ping());
    // Before the compositor and the graphics are spoken to, which takes longer
    // than the desktop needs to answer.
    let settings = SystemSettings::follow(&mut *host, Arc::clone(&waker));

    let conn = resolve_connection(cfg.connection, Connection::connect_to_env)
        .map_err(|e| wayland_err(cfg.windows_only, &e.to_string()))?;
    let (globals, mut queue) = registry_queue_init::<Shell>(&conn).map_err(|e| {
        wayland_err(
            cfg.windows_only,
            &format!("the registry could not be read: {e}"),
        )
    })?;
    let qh = queue.handle();

    let layers = LayerShell::bind(&globals, &qh).ok();
    let layer_version = layers.as_ref().map(|_| {
        advertised(&globals, layer::INTERFACE).map_or(layer::MAX_VERSION, layer::bound_version)
    });
    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|e| platform_error(format!("this compositor has no wl_compositor: {e}")))?;
    let shm = Shm::bind(&globals, &qh)
        .map_err(|e| platform_error(format!("this compositor has no wl_shm: {e}")))?;

    let mut event_loop: EventLoop<'static, Shell> = EventLoop::try_new().map_err(platform_error)?;
    let loop_handle = event_loop.handle();
    let main_waker = Arc::clone(&waker);
    let dispatcher = crate::main_thread::Dispatcher::make(move || main_waker());
    let _main_guard = crate::main_thread::install(dispatcher);

    #[cfg(feature = "a11y")]
    let (a11y_tx, a11y_rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
    let instance = crate::graphics::instance();

    let mut shell = Shell {
        #[cfg(feature = "wayland")]
        door: None,
        host,
        conn: conn.clone(),
        qh: qh.clone(),
        loop_handle: loop_handle.clone(),
        instance,
        instance_chosen: false,
        registry: RegistryState::new(&globals),
        compositor,
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        layers,
        layer_version,
        lock: lock::Lock::bind(&globals, &qh),
        xdg: XdgShell::bind(&globals, &qh).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        fractional_manager: globals.bind(&qh, 1..=1, ()).ok(),
        text_input: None,
        gestures: globals.bind(&qh, 1..=3, ()).ok(),
        shm,
        data_device_manager: DataDeviceManagerState::bind(&globals, &qh).ok(),
        dnd: dnd::DndState::default(),
        wins: if cfg.windows_only {
            Windows::default()
        } else {
            Windows::for_shell()
        },
        surfs: PerSurface::new(),
        views: cfg.views,
        visibility: crate::visibility::VisibilityTracker::new(),
        waiting: Vec::new(),
        queued: Vec::new(),
        retry: false,
        screens_dirty: true,
        screens_told: Vec::new(),
        seat: seat::Devices::default(),
        settings,
        #[cfg(feature = "a11y")]
        a11y: a11y::Bridges::default(),
        #[cfg(feature = "a11y")]
        a11y_tx,
        app_id: cfg.app_id,
        title: cfg.title,
        main_size: cfg.size,
        waker: waker.clone(),
        done: false,
        fatal: None,
    };

    // The text input manager before the first round trips, so the seats that
    // arrive with a keyboard get their `zwp_text_input_v3` at once (RFC-0040).
    shell.bind_text_input(&globals);

    // The registry's first answers: the outputs with their names and sizes,
    // the seats with what they can do, the keymaps. Two round trips, so the
    // program is told its screens before anything is drawn.
    queue.roundtrip(&mut shell).map_err(platform_error)?;
    queue.roundtrip(&mut shell).map_err(platform_error)?;

    #[cfg(feature = "wayland")]
    shell.connect_extensions(cfg.extensions, globals, &event_loop, queue.handle());
    let told = Dispatcher::new(
        WaylandSource::new(conn, queue),
        |(), queue, shell: &mut Shell| queue.dispatch_pending(shell),
    );
    loop_handle
        .register_dispatcher(told.clone())
        .map_err(platform_error)?;
    loop_handle
        .insert_source(ping_source, |(), _unit, shell: &mut Shell| shell.wake())
        .map_err(|e| platform_error(e.error))?;

    #[cfg(feature = "a11y")]
    loop_handle
        .insert_source(a11y_rx, |event, (), shell: &mut Shell| {
            if let smithay_client_toolkit::reexports::calloop::channel::Event::Msg(m) = event {
                shell.access_message(m);
            }
        })
        .map_err(|e| platform_error(e.error))?;

    let (pressure_tx, pressure_rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
    loop_handle
        .insert_source(pressure_rx, |event, (), shell: &mut Shell| {
            if let smithay_client_toolkit::reexports::calloop::channel::Event::Msg(level) = event {
                shell.host.on_memory_pressure(level);
            }
        })
        .map_err(|e| platform_error(e.error))?;
    let _pressure = crate::pressure::PressureMonitor::start(move |level| {
        let _ = pressure_tx.send(level);
    });

    #[cfg(feature = "system")]
    if let Some(start) = cfg.single_instance {
        let (open_tx, open_rx) =
            smithay_client_toolkit::reexports::calloop::channel::channel::<byard_core::OpenItem>();
        loop_handle
            .insert_source(open_rx, |event, (), shell: &mut Shell| {
                if let smithay_client_toolkit::reexports::calloop::channel::Event::Msg(item) = event
                {
                    shell.host.on_open(item);
                }
            })
            .map_err(|e| platform_error(e.error))?;
        start(Box::new(move |item| {
            let _ = open_tx.send(item);
        }));
    }

    #[cfg(feature = "system")]
    if let Some(make) = cfg.system_bridge {
        // Notification clicks arrive on the D-Bus reader task of the System
        // bridge; this channel brings them onto the loop that owns the program.
        let (notify_tx, notify_rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
        loop_handle
            .insert_source(notify_rx, |event, (), shell: &mut Shell| {
                if let smithay_client_toolkit::reexports::calloop::channel::Event::Msg(id) = event {
                    shell.host.on_notification_click(id);
                }
            })
            .map_err(|e| platform_error(e.error))?;
        let system_bridge = make(
            &shell.app_id,
            Arc::new(move |id| {
                let _ = notify_tx.send(id);
            }),
        );
        shell.host.on_system_bridge(system_bridge);
    }
    if shell.host.is_multi_surface() {
        // A program of several surfaces opens no window until the logic
        // thread asks for one.
        shell.settings.tell(&mut *shell.host);
        shell.host.on_start(waker)?;
    } else {
        // A program of one window: the backend makes its window itself, as
        // the winit host does at resume, and the host is told of it through
        // `on_resume` when the compositor first configures it. The bookkeeping
        // is the one a program of windows has, so the program ends with its
        // last window.
        let mut spec = SurfaceSpec::window(&shell.title);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "window sizes are small positive whole logical pixels"
        )]
        {
            spec.size = (shell.main_size.0 as f32, shell.main_size.1 as f32);
        }
        let create = SurfaceChange::Create {
            id: SurfaceId::MAIN,
            spec,
        };
        if let Err(e) = shell.with_windows(|w, b| w.apply(&[create], b)) {
            return Err(platform_error(e));
        }
    }
    shell.tell_screens();

    #[cfg(feature = "wayland")]
    shell.dispatch_extensions();
    settle(told.as_source_mut().queue(), &mut shell)?;
    while !shell.done && shell.fatal.is_none() {
        let now = Instant::now();
        for (id, vis) in shell.visibility.check_wayland_stalls(now) {
            shell.host.on_surface_visibility(id, vis);
        }
        shell.host.release_idle_surfaces(now);
        let timeout = if shell.retry {
            Some(Duration::ZERO)
        } else {
            let next = [
                shell.visibility.next_stall_deadline(),
                shell.host.next_release_deadline(),
                shell.host.next_wake_deadline(),
                #[cfg(feature = "wayland")]
                shell.door.as_ref().and_then(wayland::Door::deadline),
            ]
            .into_iter()
            .flatten()
            .min();
            next.map(|at| at.saturating_duration_since(now))
        };
        shell.retry = false;
        event_loop
            .dispatch(timeout, &mut shell)
            .map_err(platform_error)?;
        shell.after_dispatch();
        settle(told.as_source_mut().queue(), &mut shell)?;
    }
    shell.host.on_exit();
    // No host is running after this, so `on_main` is closed before the
    // views are told the windows are going.
    crate::main_thread::uninstall();
    shell.fatal.take().map_or(Ok(()), Err)
}

impl Drop for Shell {
    fn drop(&mut self) {
        #[cfg(feature = "wayland")]
        if let Some(door) = &mut self.door {
            for (id, surf) in self.surfs.iter() {
                door.surface(id, surf, wayland::Hook::Destroyed);
            }
        }
        if self.views.is_empty() {
            return;
        }
        let targets: Vec<_> = self
            .surfs
            .iter()
            .filter_map(|(id, surf)| {
                handle::WaylandTarget::new(&self.conn, &surf.wl)
                    .map(|target| (target, id, surf.scale))
            })
            .collect();
        for (target, id, scale) in targets {
            let context = WindowContext::new(&target, id, scale);
            self.views.destroyed(&context);
        }
    }
}

impl Shell {
    /// Records a fatal error and ends the loop.
    pub(crate) fn fail(&mut self, error: ByardError) {
        self.fatal.get_or_insert(error);
    }

    /// The frame waker fired: the logic thread published something. Applies
    /// what it queued about surfaces and finds the surfaces with a new frame.
    fn wake(&mut self) {
        self.settings.tell(&mut *self.host);
        let changes = self.host.take_surface_changes();
        if !changes.is_empty() {
            if let Err(e) = self.with_windows(|w, b| w.apply(&changes, b)) {
                self.fail(platform_error(e));
                return;
            }
            // A screen that a lock panel gave up is another one's now.
            self.make_waiting();
            self.settle_lock();
        }
        // The menus are drawn by the program itself on this backend (Linux
        // has no native menu), so the queue is only drained, never installed.
        let _ = self.host.take_menu_changes();
        let versions: Vec<(SurfaceId, Option<u64>)> = self
            .wins
            .ids()
            .map(|id| (id, self.host.frame_version(id)))
            .collect();
        self.with_windows(|w, b| {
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

    /// Runs `f` on the window bookkeeping with this as its backend.
    pub(crate) fn with_windows<R>(
        &mut self,
        f: impl FnOnce(&mut Windows, &mut Real<'_>) -> R,
    ) -> R {
        let mut wins = std::mem::take(&mut self.wins);
        let out = f(&mut wins, &mut Real { shell: self });
        // `take` left a default behind, and nothing in `f` made a window of
        // its own, so what `f` did is all in `wins`.
        self.wins = wins;
        out
    }

    /// After each batch of events: tell the program its screens if they
    /// changed, make the panels that were waiting for a screen, and draw the
    /// surfaces that may.
    fn after_dispatch(&mut self) {
        self.drain_main_jobs();
        while let Some(req) = self.host.take_drag_out() {
            self.start_drag_out(req);
        }
        if self.screens_dirty {
            self.tell_screens();
            self.make_waiting();
        }
        self.flush_round();
        #[cfg(feature = "wayland")]
        self.dispatch_extensions();
    }

    /// Tells the program the list of screens, when it changed.
    fn tell_screens(&mut self) {
        self.screens_dirty = false;
        let facts = self.output_facts();
        let list = outputs::screens(&facts, self.fractional_manager.is_some());
        if list != self.screens_told || self.screens_told.is_empty() {
            self.screens_told.clone_from(&list);
            #[cfg(feature = "wayland")]
            if let Some(door) = &mut self.door {
                door.screens(&list);
            }
            self.host.on_screens(list);
        }
    }

    fn output_facts(&self) -> Vec<outputs::OutputFacts> {
        self.outputs
            .outputs()
            .filter_map(|o| self.outputs.info(&o))
            .map(|info| outputs::OutputFacts {
                name: info.name.clone(),
                description: info.description.clone(),
                location: info.location,
                logical_position: info.logical_position,
                logical_size: info.logical_size,
                mode: info
                    .modes
                    .iter()
                    .find(|m| m.current)
                    .map(|m| m.dimensions),
                scale_factor: info.scale_factor,
                rotated: matches!(
                    info.transform,
                    smithay_client_toolkit::reexports::client::protocol::wl_output::Transform::_90
                        | smithay_client_toolkit::reexports::client::protocol::wl_output::Transform::_270
                        | smithay_client_toolkit::reexports::client::protocol::wl_output::Transform::Flipped90
                        | smithay_client_toolkit::reexports::client::protocol::wl_output::Transform::Flipped270
                ),
            })
            .collect()
    }

    /// The `wl_output` the screen called `name` is, by the same naming
    /// `screens` uses.
    fn output_named(&self, name: &str) -> Option<WlOutput> {
        let mut n = 0;
        for output in self.outputs.outputs() {
            let Some(info) = self.outputs.info(&output) else {
                continue;
            };
            let facts = outputs::OutputFacts {
                name: info.name.clone(),
                ..outputs::OutputFacts::default()
            };
            if outputs::name_of(n, &facts) == name {
                return Some(output);
            }
            n += 1;
        }
        None
    }

    /// What is known of the output a surface will be on: the one its `screen`
    /// names, else the first (the compositor's own choice is learned only
    /// later, and a guess here is corrected by `preferred_scale`).
    fn output_facts_for(&self, spec: &SurfaceSpec) -> Option<outputs::OutputFacts> {
        let wanted = spec.layer.as_ref().and_then(|l| l.screen.as_deref());
        let facts = self.output_facts();
        let found = wanted.and_then(|name| {
            facts
                .iter()
                .enumerate()
                .find(|(n, f)| outputs::name_of(*n, f) == name)
                .map(|(_, f)| f.clone())
        });
        found.or_else(|| facts.into_iter().next())
    }

    /// The scale a new surface is first drawn at.
    fn first_scale(&self, spec: &SurfaceSpec) -> f64 {
        outputs::initial_scale(
            self.output_facts_for(spec).as_ref(),
            self.fractional_manager.is_some(),
        )
    }

    /// The refresh rate, in millihertz, of the screen a surface is on: its
    /// `screen` when it names one, else the first.
    fn refresh_rate(&self, spec: &SurfaceSpec) -> Option<u32> {
        let wanted = spec.layer.as_ref().and_then(|l| l.screen.as_deref());
        let output = wanted
            .and_then(|n| self.output_named(n))
            .or_else(|| self.outputs.outputs().next())?;
        let info = self.outputs.info(&output)?;
        let mode = info.modes.iter().find(|m| m.current)?;
        u32::try_from(mode.refresh_rate).ok().filter(|r| *r > 0)
    }

    // ── surfaces ────────────────────────────────────────────────────────

    /// Tells every view that `id`'s surface exists, with its `wl_surface`
    /// handle (RFC-0069 §1). A panel is a surface like a window here.
    fn attach_views(&mut self, id: SurfaceId) {
        if self.views.is_empty() {
            return;
        }
        let Some(surf) = self.surfs.get(id) else {
            return;
        };
        let scale = surf.scale;
        let Some(target) = handle::WaylandTarget::new(&self.conn, &surf.wl) else {
            return;
        };
        let context = WindowContext::new(&target, id, scale);
        self.views.attached(&context);
    }

    /// Runs what controllers queued with `byard::on_main` (RFC-0069 §1), with
    /// every open surface, panels included, in the list.
    fn drain_main_jobs(&mut self) {
        let jobs = crate::main_thread::drain();
        if jobs.is_empty() {
            return;
        }
        let targets: Vec<_> = self
            .surfs
            .iter()
            .filter_map(|(id, surf)| {
                handle::WaylandTarget::new(&self.conn, &surf.wl)
                    .map(|target| (target, id, surf.spec.name.clone(), surf.scale))
            })
            .collect();
        let entries: Vec<_> = targets
            .iter()
            .map(|(target, id, name, scale)| {
                byard_core::window::WindowEntry::new(name, *id, *scale, target)
            })
            .collect();
        let windows = byard_core::window::Windows::new(entries);
        for job in jobs {
            job(&windows);
        }
    }

    /// Makes the surface of `id` from `spec`, or waits for its screen.
    fn make_surface(&mut self, id: SurfaceId, spec: &SurfaceSpec) -> Result<(), String> {
        match role_kind(spec)? {
            RoleKind::Layer if lock::locks(spec) => {
                self.make_lock(id, spec);
                Ok(())
            }
            RoleKind::Layer => self.make_panel(id, spec),
            RoleKind::Window => self.make_toplevel(id, spec),
            RoleKind::Popup => self.make_popup(id, spec),
        }
    }

    // The initial commit carries no buffer and asks for the first configure.
    fn initial_commit(&mut self, id: SurfaceId) {
        if let Some(surf) = self.surfs.get(id) {
            #[cfg(feature = "wayland")]
            if let Some(door) = &mut self.door {
                door.surface(id, surf, wayland::Hook::Created);
            }
            surf.role.commit();
        }
        self.visibility.register(id);
    }

    /// The `wl_surface` of a new surface, with the scaling objects it uses.
    fn new_wl_surface(
        &self,
        id: SurfaceId,
    ) -> (WlSurface, Option<WpViewport>, Option<WpFractionalScaleV1>) {
        let wl = self.compositor.create_surface(&self.qh);
        let (viewport, fractional) = match (&self.viewporter, &self.fractional_manager) {
            (Some(viewporter), Some(manager)) => (
                Some(viewporter.get_viewport(&wl, &self.qh, ())),
                Some(manager.get_fractional_scale(&wl, &self.qh, id)),
            ),
            _ => (None, None),
        };
        (wl, viewport, fractional)
    }

    fn make_panel(&mut self, id: SurfaceId, spec: &SurfaceSpec) -> Result<(), String> {
        let (Some(layers), Some(layer_version)) = (self.layers.as_ref(), self.layer_version) else {
            // The compositor offers no zwlr_layer_shell_v1, so no panel can be
            // made on it (RFC-0068 §3).
            return Err(unsupported::no_layer_shell());
        };
        let Some(l) = spec.layer.as_ref() else {
            return Err("a panel has no layer-shell part".to_string());
        };
        let output = l.screen.as_deref().map(|name| self.output_named(name));
        if matches!(output, Some(None)) {
            // Its screen is not here (yet): the program learns of it from
            // `screens`, and the panel is made when it is.
            self.waiting.push(Waiting {
                id,
                spec: spec.clone(),
            });
            return Ok(());
        }
        let output = output.flatten();
        let (wl, viewport, fractional) = self.new_wl_surface(id);
        let scale = self.first_scale(spec);
        let layer_surface = layers.create_layer_surface(
            &self.qh,
            wl.clone(),
            layer::layer(l.layer),
            Some(l.namespace.clone()),
            output.as_ref(),
        );
        let wire = layer::Wire::of(l, spec.size, layer_version, false);
        let changes = wire.changes_from(None);
        if changes.anchor {
            layer_surface.set_anchor(wire.anchor);
        }
        if changes.size {
            layer_surface.set_size(wire.size.0, wire.size.1);
        }
        if changes.zone {
            layer_surface.set_exclusive_zone(wire.zone);
        }
        if changes.margin {
            let (t, r, b, le) = wire.margin;
            layer_surface.set_margin(t, r, b, le);
        }
        if changes.keyboard {
            layer_surface.set_keyboard_interactivity(wire.keyboard);
        }
        #[cfg(feature = "a11y")]
        self.a11y.attach(id, &self.a11y_tx);
        self.surfs.insert(
            id,
            Surf::new(
                spec.clone(),
                Some(wire),
                Role::Layer(layer_surface),
                wl,
                viewport,
                fractional,
                scale,
            ),
        );
        #[cfg(feature = "wayland")]
        if self.door.is_some()
            && let Some(output) = output
            && let Some(surf) = self.surfs.get_mut(id)
        {
            surf.placement = wayland::Placement::Requested(output.id());
        }
        self.initial_commit(id);
        self.attach_views(id);
        Ok(())
    }

    fn make_toplevel(&mut self, id: SurfaceId, spec: &SurfaceSpec) -> Result<(), String> {
        let Some(xdg) = self.xdg.as_ref() else {
            return Err(
                "this compositor does not offer xdg_wm_base, so it cannot open a \
                        `Window`"
                    .to_string(),
            );
        };
        let (wl, viewport, fractional) = self.new_wl_surface(id);
        let scale = self.first_scale(spec);
        let decorations = if crate::decorations(spec) {
            WindowDecorations::RequestServer
        } else {
            WindowDecorations::None
        };
        let window = xdg.create_window(wl.clone(), decorations, &self.qh);
        window.set_title(if spec.title.is_empty() {
            self.title.clone()
        } else {
            spec.title.clone()
        });
        window.set_app_id(self.app_id.clone());
        apply_window_bounds(&window, spec);
        #[cfg(feature = "a11y")]
        self.a11y.attach(id, &self.a11y_tx);
        self.surfs.insert(
            id,
            Surf::new(
                spec.clone(),
                None,
                Role::Window(window),
                wl,
                viewport,
                fractional,
                scale,
            ),
        );
        self.initial_commit(id);
        self.host.on_safe_insets(id, byard_core::SafeInsets::ZERO);
        self.attach_views(id);
        Ok(())
    }

    fn make_popup(&mut self, id: SurfaceId, spec: &SurfaceSpec) -> Result<(), String> {
        let Some(xdg) = self.xdg.as_ref() else {
            return Err(
                "this compositor does not offer xdg_wm_base, so it cannot open a popup".to_string(),
            );
        };
        let Some(wanted) = spec.popup.as_ref() else {
            return Err("a popup has no positioner data".to_string());
        };
        // The interpreter opens a popup from a parent it has drawn, so the
        // parent is open; one that is not is a bookkeeping mistake.
        let Some(parent) = self.surfs.get(wanted.parent) else {
            return Err(format!(
                "a popup's parent {:?} is not an open surface",
                wanted.parent
            ));
        };
        let positioner = popup::positioner(xdg, wanted, spec.size)?;
        let (wl, viewport, fractional) = self.new_wl_surface(id);
        // It opens on its parent's screen, at its parent's scale.
        let scale = parent.scale;
        let parent_kind = role_kind(&parent.spec)?;
        let parent_xdg = match &parent.role {
            Role::Layer(_) | Role::Lock(_) => None,
            Role::Window(w) => Some(w.xdg_surface()),
            Role::Popup(p) => Some(p.xdg_surface()),
        };
        let made = Popup::from_surface(parent_xdg, &positioner, &self.qh, wl.clone(), xdg)
            .map_err(|e| format!("a popup could not be made: {e}"))?;
        if popup_parent(parent_kind) == PopupParent::Layer {
            if let Role::Layer(ls) = &parent.role {
                ls.get_popup(made.xdg_popup());
            }
        }
        if wanted.grab {
            // A grab names the press that opened the popup. With no press yet
            // (a popup opened by a timer) there is nothing to name, and the
            // popup opens without one.
            if let Some((seat, serial)) = self.seat.last_press() {
                made.xdg_popup().grab(seat, serial);
            }
        }
        #[cfg(feature = "a11y")]
        self.a11y.attach(id, &self.a11y_tx);
        self.surfs.insert(
            id,
            Surf::new(
                spec.clone(),
                None,
                Role::Popup(made),
                wl,
                viewport,
                fractional,
                scale,
            ),
        );
        self.initial_commit(id);
        self.attach_views(id);
        Ok(())
    }

    /// Makes the panels that were waiting for a screen that is there now.
    fn make_waiting(&mut self) {
        let waiting = std::mem::take(&mut self.waiting);
        for w in waiting {
            let screen_here = w
                .spec
                .layer
                .as_ref()
                .and_then(|l| l.screen.as_deref())
                .is_none_or(|n| self.output_named(n).is_some());
            if !screen_here {
                self.waiting.push(w);
                continue;
            }
            if let Err(e) = self.make_surface(w.id, &w.spec) {
                self.fail(platform_error(e));
                return;
            }
        }
    }

    /// Sends a reconfigured spec to a surface that is open.
    fn configure_surface(&mut self, id: SurfaceId, spec: &SurfaceSpec) {
        if let Some(w) = self.waiting.iter_mut().find(|w| w.id == id) {
            w.spec = spec.clone();
            return;
        }
        let focused_field = self.host.text_input(id).is_some();
        // A layer surface only exists when the layer shell was bound, so the
        // version is there with it; 0 stands in elsewhere, where no layer
        // wire is ever built.
        let version = self.layer_version.unwrap_or(0);
        let Some(surf) = self.surfs.get_mut(id) else {
            return;
        };
        match (&surf.role, spec.layer.as_ref()) {
            (Role::Layer(ls), Some(l)) => {
                let wire = layer::Wire::of(l, spec.size, version, focused_field);
                let changes = wire.changes_from(surf.wire.as_ref());
                if changes.layer {
                    ls.set_layer(wire.layer);
                }
                if changes.anchor {
                    ls.set_anchor(wire.anchor);
                }
                if changes.size {
                    ls.set_size(wire.size.0, wire.size.1);
                }
                if changes.zone {
                    ls.set_exclusive_zone(wire.zone);
                }
                if changes.margin {
                    let (t, r, b, le) = wire.margin;
                    ls.set_margin(t, r, b, le);
                }
                if changes.keyboard {
                    ls.set_keyboard_interactivity(wire.keyboard);
                }
                if changes.any() {
                    // The requests are double-buffered: they apply on commit.
                    ls.commit();
                }
                surf.wire = Some(wire);
            }
            (Role::Window(w), _) => {
                if spec.title != surf.spec.title {
                    w.set_title(if spec.title.is_empty() {
                        self.title.clone()
                    } else {
                        spec.title.clone()
                    });
                }
                if (spec.min_size, spec.max_size, spec.resizable)
                    != (surf.spec.min_size, surf.spec.max_size, surf.spec.resizable)
                {
                    apply_window_bounds(w, spec);
                    w.commit();
                }
            }
            (Role::Popup(p), _) => {
                let moved = spec.popup != surf.spec.popup || spec.size != surf.spec.size;
                if moved && p.xdg_popup().version() >= popup::REPOSITION_SINCE {
                    if let (Some(xdg), Some(wanted)) = (self.xdg.as_ref(), spec.popup.as_ref()) {
                        match popup::positioner(xdg, wanted, spec.size) {
                            Ok(positioner) => {
                                surf.reposition = surf.reposition.wrapping_add(1);
                                p.reposition(&positioner, surf.reposition);
                            }
                            Err(e) => eprintln!("  a popup could not be placed again: {e}"),
                        }
                    }
                }
                // Before version 3 a popup cannot be moved: it stays where it
                // opened, and its content is laid out again at its new size.
            }
            // All it is was said when it was made.
            (Role::Layer(_), None) | (Role::Lock(_), _) => {}
        }
        surf.spec = spec.clone();
    }

    /// Takes a surface down: the engine's surface first, since it holds the
    /// Wayland object, then the objects.
    fn destroy_surface(&mut self, id: SurfaceId) {
        if let Some(i) = self.waiting.iter().position(|w| w.id == id) {
            let waiting = self.waiting.swap_remove(i);
            if lock::locks(&waiting.spec) {
                self.lock_dropped(&waiting.spec);
            }
        }
        self.queued.retain(|s| *s != id);
        let Some(surf) = self.surfs.remove(id) else {
            return;
        };
        if lock::locks(&surf.spec) {
            self.lock_dropped(&surf.spec);
        }
        #[cfg(feature = "wayland")]
        if let Some(door) = &mut self.door {
            door.surface(id, &surf, wayland::Hook::Destroyed);
        }
        if !self.views.is_empty()
            && let Some(target) = handle::WaylandTarget::new(&self.conn, &surf.wl)
        {
            let context = WindowContext::new(&target, id, surf.scale);
            self.views.destroyed(&context);
        }
        self.visibility.unregister(id);
        if surf.drawable {
            self.host.on_surface_destroyed(id);
        }
        self.seat.surface_gone(id);
        self.dnd.surface_gone(id);
        #[cfg(feature = "a11y")]
        self.a11y.detach(id);
        if let Some(f) = surf.fractional {
            f.destroy();
        }
        if let Some(v) = surf.viewport {
            v.destroy();
        }
        for ti in surf.text_inputs {
            ti.destroy();
        }
        // The role object destroys itself, and its `wl_surface`, when dropped.
        drop(surf.role);
    }

    /// The compositor configured `id` to `logical` pixels: the first one is
    /// when the surface can be drawn into, a later one resizes it.
    pub(crate) fn configured(&mut self, id: SurfaceId, logical: (u32, u32)) {
        let Some(surf) = self.surfs.get_mut(id) else {
            return;
        };
        let first = !surf.configured;
        let changed = surf.logical != logical;
        surf.logical = logical;
        surf.configured = true;
        #[cfg(feature = "wayland")]
        if let Some(door) = &mut self.door {
            door.surface(id, surf, wayland::Hook::Configured);
        }
        self.apply_scale(id);
        if first {
            if let Err(e) = self.make_drawable(id) {
                self.fail(e);
                return;
            }
        } else if changed {
            let size = self.window_size(id);
            if let Some(size) = size {
                self.host.on_resize(id, size);
            }
        }
        self.apply_region(id);
        let Some(surf) = self.surfs.get_mut(id) else {
            return;
        };
        if first || changed || matches!(surf.role, Role::Lock(_)) {
            surf.want_draw = true;
            self.queued.push(id);
        } else {
            // Nothing to draw, and the compositor still expects the commit
            // that answers its configure.
            surf.role.commit();
        }
    }

    /// Makes the engine's surface for `id`, now that the compositor has said
    /// what size it is.
    fn make_drawable(&mut self, id: SurfaceId) -> Result<(), ByardError> {
        let Some(surf) = self.surfs.get(id) else {
            return Ok(());
        };
        let make = |instance: &wgpu::Instance| {
            let target = handle::WaylandTarget::new(&self.conn, &surf.wl).ok_or_else(|| {
                platform_error("the Wayland connection has no libwayland display")
            })?;
            instance
                .create_surface(target)
                .map_err(|e| platform_error(format!("a Wayland surface for wgpu: {e}")))
        };
        let wgpu_surface = if self.instance_chosen {
            make(&self.instance)?
        } else {
            crate::graphics::first_surface(&mut self.instance, make)?
        };
        self.instance_chosen = true;
        let transparent = surf.spec.transparent;
        let Some(size) = self.window_size(id) else {
            return Ok(());
        };
        if id == SurfaceId::MAIN && !self.host.is_multi_surface() {
            // The one window of a single-window program: the host starts its
            // engine on it, as the winit host does at resume.
            self.settings.tell(&mut *self.host);
            self.host
                .on_resume(&self.instance, wgpu_surface, size, self.waker.clone())?;
            // It was told of the screens before it had a program to tell.
            self.host.on_screens(self.screens_told.clone());
        } else {
            self.host
                .on_surface_created(&self.instance, id, wgpu_surface, size, transparent)?;
        }
        if let Some(surf) = self.surfs.get_mut(id) {
            surf.drawable = true;
        }
        Ok(())
    }

    /// The size the engine is given for a surface: physical pixels and the
    /// scale.
    fn window_size(&self, id: SurfaceId) -> Option<WindowSize> {
        let surf = self.surfs.get(id)?;
        let (width, height) = layer::physical_size(surf.logical, surf.scale);
        Some(WindowSize {
            width,
            height,
            scale_factor: surf.scale,
            refresh_rate_mhz: self.refresh_rate(&surf.spec),
        })
    }

    /// Tells the compositor how big a buffer pixel is: the viewport maps the
    /// buffer onto the logical size when the scale is fractional, and the
    /// buffer scale does it for an integer one.
    fn apply_scale(&self, id: SurfaceId) {
        let Some(surf) = self.surfs.get(id) else {
            return;
        };
        if let Some(viewport) = &surf.viewport {
            let w = i32::try_from(surf.logical.0).unwrap_or(i32::MAX);
            let h = i32::try_from(surf.logical.1).unwrap_or(i32::MAX);
            if w > 0 && h > 0 {
                viewport.set_destination(w, h);
            }
        } else {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an integer scale is a small positive whole number"
            )]
            let n = surf.scale.round().max(1.0) as u32;
            if surf.wl.version() >= 3 {
                surf.wl.set_buffer_scale(i32::try_from(n).unwrap_or(1));
            }
        }
    }

    /// The scale of a surface changed (`wp_fractional_scale_v1`, or the
    /// integer scale of its output).
    pub(crate) fn set_scale(&mut self, id: SurfaceId, scale: f64) {
        let Some(surf) = self.surfs.get_mut(id) else {
            return;
        };
        if (surf.scale - scale).abs() < 1.0e-6 {
            return;
        }
        surf.scale = scale;
        let configured = surf.configured;
        if configured {
            self.apply_scale(id);
            if let Some(size) = self.window_size(id) {
                if self.surfs.get(id).is_some_and(|s| s.drawable) {
                    self.host.on_resize(id, size);
                }
            }
            if let Some(surf) = self.surfs.get_mut(id) {
                surf.want_draw = true;
                self.queued.push(id);
            }
        }
        // The platform-view hosts keep the scale they were attached with:
        // tell them again, which is idempotent (RFC-0069 §1, §9).
        self.attach_views(id);
    }

    /// Sends the input region of `id` if it differs from the one it has.
    fn apply_region(&mut self, id: SurfaceId) {
        let Some(surf) = self.surfs.get_mut(id) else {
            return;
        };
        let Some(wanted) = surf.region.clone() else {
            return;
        };
        if !surf.configured {
            return;
        }
        let size = (
            i32::try_from(surf.logical.0).unwrap_or(i32::MAX),
            i32::try_from(surf.logical.1).unwrap_or(i32::MAX),
        );
        let plan = region::plan(&wanted, size);
        if plan == surf.region_sent {
            return;
        }
        match &plan {
            region::Plan::Whole => surf.wl.set_input_region(None),
            region::Plan::Rects(rects) => match Region::new(&self.compositor) {
                Ok(r) => {
                    for &(x, y, w, h) in rects {
                        r.add(x, y, w, h);
                    }
                    surf.wl.set_input_region(Some(r.wl_region()));
                }
                Err(_) => return,
            },
        }
        surf.region_sent = plan;
        // Applies on the next commit; the frame that follows carries it, and
        // a region that arrives with none behind it needs its own.
        surf.role.commit();
    }

    // ── drawing ─────────────────────────────────────────────────────────

    /// A surface may be able to draw: it is looked at at the end of the
    /// loop's round.
    fn queue(&mut self, id: SurfaceId) {
        if !self.queued.contains(&id) {
            self.queued.push(id);
        }
    }

    /// Draws the surfaces that have a newer frame and whose frame callback
    /// fired, as one round (so the glyph atlas is trimmed once, RFC-0068 §5).
    fn flush_round(&mut self) {
        if self.queued.is_empty() {
            return;
        }
        let mut ids = Vec::new();
        for id in std::mem::take(&mut self.queued) {
            let ready = !self.visibility.is_hidden(id)
                && self.surfs.get(id).is_some_and(|s| {
                    s.drawable && s.configured && s.want_draw && !s.callback_pending
                });
            // A surface with no frame yet keeps waiting: the first one the
            // logic thread publishes wakes the loop.
            if ready && self.host.frame_version(id).is_some() && !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return;
        }
        // The frame request goes in before the commit that presenting makes,
        // so its callback is that frame's.
        let now = Instant::now();
        for &id in &ids {
            if let Some(s) = self.surfs.get_mut(id) {
                s.want_draw = false;
                s.callback_pending = true;
                s.wl.frame(&self.qh, s.wl.clone());
            }
        }
        #[cfg(feature = "wayland")]
        let result = if let Some(door) = &mut self.door {
            self.host.redraw_with_hook(&ids, &mut |id| {
                if let Some(s) = self.surfs.get(id) {
                    door.surface(id, s, wayland::Hook::BeforeCommit);
                }
            })
        } else {
            self.host.on_redraw_round(&ids)
        };
        #[cfg(not(feature = "wayland"))]
        let result = self.host.on_redraw_round(&ids);
        if let Err(e) = result {
            self.fail(e);
            return;
        }
        self.reconcile_overlay_pointer_focus();
        let presented = self.host.take_presented().unwrap_or_else(|| ids.clone());
        for &id in &ids {
            let Some(s) = self.surfs.get_mut(id) else {
                continue;
            };
            if presented.contains(&id) {
                s.misses = 0;
                self.visibility.on_wayland_frame_pending(id, now);
                continue;
            }
            // Nothing was committed (a swapchain that had to be made again,
            // a surface the compositor is not showing), so no callback is
            // coming for this request. Try again, a few times.
            s.callback_pending = false;
            s.want_draw = true;
            s.misses = s.misses.saturating_add(1);
            if s.misses < 3 {
                self.retry = true;
                self.queue(id);
            }
        }
        self.refresh_keyboard_modes(&ids);
        self.sync_ime(&presented);
        self.sync_cursor();
        #[cfg(feature = "a11y")]
        self.sync_access(&ids);
        let _ = self.conn.flush();
    }

    /// On a layer shell that has no `on_demand`, the keyboard mode of a panel
    /// follows whether it has a focused text field (RFC-0068 §3). Looked at
    /// after each frame, which is when focus moves.
    fn refresh_keyboard_modes(&mut self, ids: &[SurfaceId]) {
        if self
            .layer_version
            .is_none_or(|v| v >= layer::ON_DEMAND_SINCE)
        {
            return;
        }
        for &id in ids {
            let Some(spec) = self.surfs.get(id).map(|s| s.spec.clone()) else {
                continue;
            };
            if spec
                .layer
                .as_ref()
                .is_some_and(|l| l.keyboard == byard_core::surface::KeyboardMode::OnDemand)
            {
                self.configure_surface(id, &spec);
            }
        }
    }

    /// Applies `xdg_toplevel::State::Suspended` from a Wayland window configure.
    pub(crate) fn set_suspended(&mut self, id: SurfaceId, suspended: bool) {
        if let Some(vis) = self.visibility.on_occluded(id, suspended, None) {
            self.host.on_surface_visibility(id, vis);
            if vis.is_visible()
                && let Some(s) = self.surfs.get_mut(id)
            {
                s.want_draw = true;
                self.queue(id);
            }
        }
    }

    /// The compositor's frame callback of `wl` fired: it is a good time to
    /// draw again, if there is something to draw.
    pub(crate) fn frame_done(&mut self, wl: &WlSurface) {
        let Some(id) = self.find(wl) else {
            return;
        };
        if let Some(s) = self.surfs.get_mut(id) {
            s.callback_pending = false;
            if let Some(vis) = self.visibility.on_wayland_frame_done(id) {
                self.host.on_surface_visibility(id, vis);
                s.want_draw = true;
            }
            if s.want_draw {
                self.queue(id);
            }
        }
    }

    /// The surface a `wl_surface` is of.
    pub(crate) fn find(&self, wl: &WlSurface) -> Option<SurfaceId> {
        self.surfs
            .iter()
            .find(|(_, s)| &s.wl == wl)
            .map(|(id, _)| id)
    }

    /// The owning surface and logical offset of `wl`, covering both the
    /// shell's own surfaces and any live Wayland promoted overlay subsurface.
    pub(crate) fn find_input(&self, wl: &WlSurface) -> Option<InputSurface> {
        if let Some(surface) = self.find(wl) {
            return Some(InputSurface {
                surface,
                origin: (0.0, 0.0),
                is_overlay: false,
            });
        }
        let route = crate::views::overlay_route(wl)?;
        self.surfs.get(route.surface)?;
        Some(InputSurface {
            surface: route.surface,
            origin: route.origin,
            is_overlay: true,
        })
    }
}

/// What a `wl_surface` maps to for pointer, touch, and gesture input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InputSurface {
    pub(crate) surface: SurfaceId,
    pub(crate) origin: (f32, f32),
    pub(crate) is_overlay: bool,
}

impl Surf {
    fn new(
        spec: SurfaceSpec,
        wire: Option<layer::Wire>,
        role: Role,
        wl: WlSurface,
        viewport: Option<WpViewport>,
        fractional: Option<WpFractionalScaleV1>,
        scale: f64,
    ) -> Self {
        Self {
            #[cfg(feature = "wayland")]
            press: None,
            #[cfg(feature = "wayland")]
            placement: wayland::Placement::Entered(Vec::new()),
            spec,
            wire,
            role,
            wl,
            viewport,
            fractional,
            scale,
            logical: (0, 0),
            configured: false,
            reposition: 0,
            drawable: false,
            // A surface made late (its screen was not there) has missed the
            // request the bookkeeping made for it when it was asked for.
            want_draw: true,
            callback_pending: false,
            misses: 0,
            region: None,
            region_sent: region::Plan::Whole,
            text_inputs: Vec::new(),
            ime: None,
            surrounding: None,
            maximized: false,
            last_drag_press: None,
        }
    }
}

/// A window's size limits, from its spec: a window that cannot be resized is
/// one whose smallest and largest are its size.
fn apply_window_bounds(window: &Window, spec: &SurfaceSpec) {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "window sizes are small positive logical pixels"
    )]
    let whole = |v: f32| v.max(0.0).round() as u32;
    if spec.resizable {
        window.set_min_size(
            (spec.min_size.0.is_some() || spec.min_size.1.is_some()).then(|| {
                (
                    spec.min_size.0.map_or(1, whole),
                    spec.min_size.1.map_or(1, whole),
                )
            }),
        );
        window.set_max_size(
            (spec.max_size.0.is_some() || spec.max_size.1.is_some()).then(|| {
                (
                    spec.max_size.0.map_or(0, whole),
                    spec.max_size.1.map_or(0, whole),
                )
            }),
        );
    } else {
        let size = (whole(spec.size.0), whole(spec.size.1));
        window.set_min_size(Some(size));
        window.set_max_size(Some(size));
    }
}

/// The shared window bookkeeping's backend: what each of its decisions does
/// to the Wayland objects.
pub(crate) struct Real<'a> {
    shell: &'a mut Shell,
}

impl Backend for Real<'_> {
    fn create(&mut self, id: SurfaceId, spec: &SurfaceSpec) -> Result<(), String> {
        self.shell.make_surface(id, spec)
    }

    fn configure(&mut self, id: SurfaceId, spec: &SurfaceSpec) {
        self.shell.configure_surface(id, spec);
    }

    fn destroy(&mut self, id: SurfaceId) {
        self.shell.destroy_surface(id);
    }

    fn request_redraw(&mut self, id: SurfaceId) {
        if let Some(s) = self.shell.surfs.get_mut(id) {
            s.want_draw = true;
            self.shell.queue(id);
        }
    }

    fn send_close(&mut self, id: SurfaceId) {
        self.shell.host.on_surface_close(id);
    }

    fn exit(&mut self) {
        self.shell.done = true;
    }

    fn input_region(&mut self, id: SurfaceId, region: &InputRegion) {
        if let Some(s) = self.shell.surfs.get_mut(id) {
            s.region = Some(region.clone());
        }
        self.shell.apply_region(id);
    }
}

// ── the role decisions, pure so they are testable without a compositor ──

/// The Wayland role a surface is made as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoleKind {
    /// A layer surface.
    Layer,
    /// An `xdg_toplevel`.
    Window,
    /// An `xdg_popup`.
    Popup,
}

/// The role a spec asks for, or why no role can be made of it. A surface kind
/// this backend has no way to make yet is the error; a new kind's arm goes in
/// the match.
fn role_kind(spec: &SurfaceSpec) -> Result<RoleKind, String> {
    match spec.kind {
        SurfaceKind::Panel => Ok(RoleKind::Layer),
        SurfaceKind::Window => Ok(RoleKind::Window),
        SurfaceKind::Popup => Ok(RoleKind::Popup),
        other => Err(format!(
            "this backend cannot make a surface of kind {other:?} yet"
        )),
    }
}

/// How a popup is parented to its parent's role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupParent {
    /// An `xdg_popup` of the parent's `xdg_surface`, when the parent is a
    /// window or another popup.
    Xdg,
    /// A popup of a layer surface, which the parent takes through
    /// `get_popup` instead.
    Layer,
}

/// The parent a popup of a parent of this role gets. A popup of a window is
/// an `xdg_popup` of that window's `xdg_surface`, never another toplevel:
/// that is what keeps a menu of a window from opening as a window of its own.
fn popup_parent(parent: RoleKind) -> PopupParent {
    match parent {
        RoleKind::Layer => PopupParent::Layer,
        RoleKind::Window | RoleKind::Popup => PopupParent::Xdg,
    }
}

#[cfg(test)]
pub(crate) struct TestShell {
    pub(crate) shell: Shell,
    pub(crate) queue: EventQueue<Shell>,
    _event_loop: EventLoop<'static, Shell>,
}

#[cfg(test)]
impl Shell {
    /// Connects to `WAYLAND_DISPLAY` for a real-compositor test, opens an
    /// unmapped `SurfaceId::MAIN` toplevel, and attaches `views`. Returns
    /// `None` when no Wayland compositor is reachable.
    pub(crate) fn connect_for_test(
        host: Box<dyn PlatformHost>,
        views: WindowViews,
    ) -> Option<TestShell> {
        std::env::var_os("WAYLAND_DISPLAY")?;
        let conn = Connection::connect_to_env().ok()?;
        Self::test_connection(
            host,
            views,
            conn,
            wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
            #[cfg(feature = "wayland")]
            wayland::Extensions::default(),
        )
    }
    fn test_connection(
        mut host: Box<dyn PlatformHost>,
        views: WindowViews,
        conn: Connection,
        descriptor: wgpu::InstanceDescriptor,
        #[cfg(feature = "wayland")] extensions: wayland::Extensions,
    ) -> Option<TestShell> {
        let waker: FrameWaker = Arc::new(|| {});
        let settings = SystemSettings::follow(&mut *host, Arc::clone(&waker));
        let (globals, mut queue) = registry_queue_init::<Shell>(&conn).ok()?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).ok()?;
        let shm = Shm::bind(&globals, &qh).ok()?;
        let event_loop: EventLoop<'static, Shell> = EventLoop::try_new().ok()?;
        let loop_handle = event_loop.handle();
        #[cfg(feature = "a11y")]
        let (a11y_tx, _a11y_rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
        let instance = wgpu::Instance::new(descriptor);

        let mut shell = Shell {
            #[cfg(feature = "wayland")]
            door: None,
            host,
            conn,
            qh: qh.clone(),
            loop_handle,
            instance,
            instance_chosen: false,
            registry: RegistryState::new(&globals),
            compositor,
            outputs: OutputState::new(&globals, &qh),
            seats: SeatState::new(&globals, &qh),
            layers: LayerShell::bind(&globals, &qh).ok(),
            layer_version: None,
            lock: lock::Lock::bind(&globals, &qh),
            xdg: XdgShell::bind(&globals, &qh).ok(),
            viewporter: globals.bind(&qh, 1..=1, ()).ok(),
            fractional_manager: globals.bind(&qh, 1..=1, ()).ok(),
            text_input: None,
            gestures: globals.bind(&qh, 1..=3, ()).ok(),
            shm,
            data_device_manager: DataDeviceManagerState::bind(&globals, &qh).ok(),
            dnd: dnd::DndState::default(),
            wins: Windows::for_shell(),
            surfs: PerSurface::new(),
            views,
            visibility: crate::visibility::VisibilityTracker::new(),
            waiting: Vec::new(),
            queued: Vec::new(),
            retry: false,
            screens_dirty: false,
            screens_told: Vec::new(),
            seat: seat::Devices::default(),
            settings,
            #[cfg(feature = "a11y")]
            a11y: a11y::Bridges::default(),
            #[cfg(feature = "a11y")]
            a11y_tx,
            app_id: "dev.byard.Test".to_string(),
            title: "test".to_string(),
            main_size: (400, 300),
            waker,
            done: false,
            fatal: None,
        };
        queue.roundtrip(&mut shell).ok()?;
        queue.roundtrip(&mut shell).ok()?;
        #[cfg(feature = "wayland")]
        shell.connect_extensions(extensions, globals, &event_loop, queue.handle());
        shell
            .make_toplevel(SurfaceId::MAIN, &SurfaceSpec::window("test"))
            .ok()?;
        queue.roundtrip(&mut shell).ok()?;
        Some(TestShell {
            shell,
            queue,
            _event_loop: event_loop,
        })
    }

    pub(crate) fn main_wl_surface(&self) -> Option<WlSurface> {
        self.surfs.get(SurfaceId::MAIN).map(|s| s.wl.clone())
    }

    pub(crate) fn foreign_wl_surface(&self, foreign: &WlSurface) -> Option<WlSurface> {
        handle::foreign_wl_surface(&self.conn, foreign)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_gets_the_role_its_kind_asks_for() {
        use byard_core::surface::popup::{Align, Side};
        use byard_core::surface::{PopupSpec, Rect};
        assert_eq!(role_kind(&SurfaceSpec::window("w")), Ok(RoleKind::Window));
        assert_eq!(role_kind(&SurfaceSpec::panel("ns")), Ok(RoleKind::Layer));
        let popup = PopupSpec::anchored(
            SurfaceId::MAIN,
            Rect::default(),
            Side::Below,
            Align::Start,
            0,
            true,
            false,
        );
        assert_eq!(
            role_kind(&SurfaceSpec::popup("ov", popup)),
            Ok(RoleKind::Popup)
        );
    }

    #[test]
    fn a_popup_of_a_window_is_an_xdg_popup_of_it_never_a_toplevel() {
        assert_eq!(popup_parent(RoleKind::Window), PopupParent::Xdg);
        assert_eq!(popup_parent(RoleKind::Popup), PopupParent::Xdg);
        assert_eq!(popup_parent(RoleKind::Layer), PopupParent::Layer);
    }

    #[test]
    fn a_handed_connection_is_reused_without_connecting_again() {
        let (client, _server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let expected = Connection::from_socket(client).expect("connection from socket");
        let host =
            ShellHost::new("test", "dev.byard.Test").with_connection(crate::WaylandConnection {
                inner: expected.clone(),
            });
        let got = resolve_connection::<std::convert::Infallible>(host.connection, || {
            panic!("ShellHost must not connect again when handed a connection")
        })
        .expect("handed connection");
        assert_eq!(got, expected);
    }

    #[test]
    fn without_a_handed_connection_it_connects_and_keeps_the_full_error() {
        use smithay_client_toolkit::reexports::client::ConnectError;

        let err = resolve_connection(None, || Err(ConnectError::NoCompositor))
            .expect_err("no handed connection falls back to connect");
        let detail = err.to_string();

        let ByardError::Platform(win_msg) = wayland_err(true, &detail) else {
            panic!("expected platform error");
        };
        assert!(!win_msg.starts_with("PanelsUnsupported:"), "{win_msg}");
        assert!(win_msg.contains(&detail), "{win_msg}");
        assert!(win_msg.contains("DISPLAY"), "{win_msg}");

        let ByardError::Platform(panel_msg) = wayland_err(false, &detail) else {
            panic!("expected platform error");
        };
        assert!(panel_msg.starts_with("PanelsUnsupported:"), "{panel_msg}");
        assert!(panel_msg.contains(&detail), "{panel_msg}");
    }
}
