//! The console: a screen with no session under it.
//!
//! The app draws into windows of a Wayland session, as any other. Here that session
//! is this one: the smallest there can be, with the app as its only program. What the
//! app gives for a screen is what the screen shows, without being drawn again, and
//! what a person does goes to the app as it would from any other session. So all that
//! works inside another session works here, and is the same code.
//!
//! - [`card`] has the screens, and puts the pictures on them.
//! - [`hands`] has the keyboard, the pointers and the fingers.
//! - This has what the app and both of them say to each other.

mod card;
mod hands;
mod keys;
mod picture;
#[cfg(test)]
mod tests;
mod wish;

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as Turned, Session as _};
use smithay::backend::udev::{UdevBackend, UdevEvent};
use smithay::input::keyboard::LedState;
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::channel::{Channel, Event as Said, Sender, channel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as Bar;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle};
use smithay::utils::{Clock, Logical, Monotonic, Point, Serial};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, with_states,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::drm_syncobj::{DrmSyncobjHandler, DrmSyncobjState};
use smithay::wayland::fractional_scale::{FractionalScaleHandler, FractionalScaleManagerState};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::pointer_constraints::{PointerConstraintsHandler, PointerConstraintsState};
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::viewporter::ViewporterState;

use crate::StartError;
use crate::scene::{Request, Scene};
use crate::waits::{Waits, wait_for_pictures};
use crate::windows::OutputInfo;
use card::{Card, Screen};
use hands::Hands;

/// The app, which is the only program of the console.
#[derive(Default)]
struct App {
    compositor: CompositorClientState,
}

impl ClientData for App {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

/// A window of the app, which is all that a screen shows.
struct Window {
    role: ToplevelSurface,
    /// The name of the screen it is on.
    on: Option<String>,
}

/// What the console knows.
pub(super) struct Console {
    display: DisplayHandle,
    handle: LoopHandle<'static, Console>,
    signal: LoopSignal,
    clock: Clock<Monotonic>,
    /// The way to the app, once there is one.
    scene: Option<Arc<Scene>>,
    session: LibSeatSession,

    compositor: CompositorState,
    shell: XdgShellState,
    shm: ShmState,
    seats: SeatState<Console>,
    dmabuf: DmabufState,
    syncobj: Option<DrmSyncobjState>,
    /// These answer by themselves, for as long as they are here.
    _others: Others,

    card: Option<Card>,
    windows: Vec<Window>,
    seat: Seat<Console>,
    hands: Hands,
}

struct Others {
    _outputs: OutputManagerState,
    _viewporter: ViewporterState,
    _scale: FractionalScaleManagerState,
    _bars: XdgDecorationState,
    _gestures: PointerGesturesState,
    _motions: RelativePointerManagerState,
    _holds: PointerConstraintsState,
}

/// A console that runs, for as long as this is kept.
pub(crate) struct Running {
    scene: Sender<Arc<Scene>>,
    /// The screens it began with.
    pub(crate) outputs: Vec<OutputInfo>,
}

impl Running {
    /// Has it tell the app when the screens are others.
    pub(crate) fn tell(&self, scene: Arc<Scene>) {
        if self.scene.send(scene).is_err() {
            eprintln!("byard: the console stopped as it started");
        }
    }
}

/// Takes the screens and the hands, with the app at the other end of `app`, on a
/// thread of its own.
pub(crate) fn start(app: OwnedFd) -> Result<Running, StartError> {
    let (scene, known) = channel();
    let (ready, started) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("byard-console".to_string())
        .spawn(move || match Console::prepare(app, known) {
            Ok((mut events, mut console)) => {
                if ready.send(Ok(console.outputs())).is_err() {
                    return;
                }
                if let Err(why) = events.run(None, &mut console, Console::settle) {
                    eprintln!("byard: the console stopped: {why}");
                }
            }
            Err(why) => {
                let _ = ready.send(Err(why));
            }
        })
        .map_err(|why| StartError::new("the console", why))?;
    let outputs = started
        .recv()
        .map_err(|why| StartError::new("the console", why))??;
    Ok(Running { scene, outputs })
}

impl Console {
    fn prepare(
        app: OwnedFd,
        known: Channel<Arc<Scene>>,
    ) -> Result<(EventLoop<'static, Self>, Self), StartError> {
        let failed = |what: &str, why: Box<dyn std::error::Error>| StartError::new(what, why);
        let events = EventLoop::try_new().map_err(|why| failed("its loop", why.into()))?;
        let handle: LoopHandle<'static, Self> = events.handle();
        let display = Display::<Self>::new().map_err(|why| failed("its display", why.into()))?;
        let mut dh = display.handle();
        dh.insert_client(UnixStream::from(app), Arc::new(App::default()))
            .map_err(|why| failed("the app", why.into()))?;
        handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, console| {
                    // SAFETY: the display is not dropped here, which is all that is
                    // asked of who borrows it.
                    #[allow(unsafe_code)]
                    let display = unsafe { display.get_mut() };
                    display.dispatch_clients(console)?;
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|why| failed("its display", why.error.into()))?;

        handle
            .insert_source(known, |said, &mut (), console| match said {
                Said::Msg(scene) => {
                    console.scene = Some(scene);
                    console.tell_screens();
                }
                Said::Closed => console.signal.stop(),
            })
            .map_err(|why| failed("the app", why.error.into()))?;

        let (session, turned) =
            LibSeatSession::new().map_err(|why| failed("the seat", why.into()))?;
        handle
            .insert_source(turned, |turned, &mut (), console| console.turned(turned))
            .map_err(|why| failed("the seat", why.error.into()))?;

        let mut seats = SeatState::new();
        let mut seat = seats.new_wl_seat(&dh, session.seat());
        let hands = Hands::new(&mut seat, &session, &handle)?;
        let others = Others {
            _outputs: OutputManagerState::new_with_xdg_output::<Self>(&dh),
            _viewporter: ViewporterState::new::<Self>(&dh),
            _scale: FractionalScaleManagerState::new::<Self>(&dh),
            _bars: XdgDecorationState::new::<Self>(&dh),
            _gestures: PointerGesturesState::new::<Self>(&dh),
            _motions: RelativePointerManagerState::new::<Self>(&dh),
            _holds: PointerConstraintsState::new::<Self>(&dh),
        };
        let mut console = Self {
            compositor: CompositorState::new::<Self>(&dh),
            shell: XdgShellState::new::<Self>(&dh),
            shm: ShmState::new::<Self>(&dh, []),
            seats,
            dmabuf: DmabufState::new(),
            syncobj: None,
            _others: others,
            clock: Clock::new(),
            signal: events.get_signal(),
            scene: None,
            card: None,
            windows: Vec::new(),
            seat,
            hands,
            session,
            display: dh,
            handle,
        };
        console.open_card()?;
        console.watch_cards()?;
        Ok((events, console))
    }

    /// Hears when a screen is plugged in or out.
    fn watch_cards(&self) -> Result<(), StartError> {
        let cards = UdevBackend::new(self.session.seat())
            .map_err(|why| StartError::new("the graphics cards", why))?;
        self.handle
            .insert_source(cards, |event, &mut (), console| {
                if let UdevEvent::Changed { device_id } = event
                    && console.card.as_ref().is_some_and(|card| card.is(device_id))
                {
                    console.look_at_screens();
                }
            })
            .map(drop)
            .map_err(|why| StartError::new("the graphics cards", why.error))
    }

    /// The person went to another session of the computer, or came back.
    fn turned(&mut self, turned: Turned) {
        match turned {
            Turned::PauseSession => {
                self.hands.rest();
                if let Some(card) = &mut self.card {
                    card.rest();
                }
            }
            Turned::ActivateSession => {
                self.hands.wake();
                if let Some(Err(why)) = self.card.as_mut().map(Card::wake) {
                    eprintln!("byard: the screens did not come back: {why}");
                }
                self.look_at_screens();
                self.show_all();
            }
        }
    }

    /// Puts each window of the app on the screen it is for: the one of its title, or
    /// the first that has none.
    fn place_windows(&mut self) {
        let Some(card) = &self.card else { return };
        let mut free: Vec<String> = card.screens.iter().map(|s| s.output.name()).collect();
        let titles: Vec<Option<String>> = self.windows.iter().map(|w| title(&w.role)).collect();
        for (window, title) in self.windows.iter_mut().zip(&titles) {
            let asked = title
                .as_ref()
                .and_then(|title| free.iter().position(|n| n == title));
            window.on = asked.map(|place| free.remove(place));
        }
        for window in self.windows.iter_mut().filter(|window| window.on.is_none()) {
            if !free.is_empty() {
                window.on = Some(free.remove(0));
            }
        }
        for window in &self.windows {
            let screen = card
                .screens
                .iter()
                .find(|s| Some(s.output.name()) == window.on);
            if let Some(screen) = screen {
                fit(&window.role, screen);
            }
        }
        self.look_for_pointer();
    }

    /// The window that a screen shows.
    fn window_on(&self, name: &str) -> Option<&WlSurface> {
        self.windows
            .iter()
            .find(|window| window.on.as_deref() == Some(name))
            .map(|window| window.role.wl_surface())
    }

    /// The screen whose window a surface is.
    fn screen_of(&mut self, surface: &WlSurface) -> Option<&mut Screen> {
        let window = self
            .windows
            .iter()
            .find(|w| w.role.wl_surface() == surface)?;
        let name = window.on.as_deref()?;
        let screens = &mut self.card.as_mut()?.screens;
        screens
            .iter_mut()
            .find(|screen| screen.output.name() == name)
    }

    /// The screens there are.
    fn screens(&self) -> impl Iterator<Item = &Screen> {
        self.card.iter().flat_map(|card| &card.screens)
    }

    /// Gives every screen what it is to show, again.
    fn show_all(&mut self) {
        let names: Vec<_> = self.screens().map(|screen| screen.output.name()).collect();
        for name in names {
            self.show(&name);
        }
    }

    /// Tells the app which screens there are, for it to have a window on each.
    fn tell_screens(&self) {
        // With none at all it keeps the windows it has.
        if let Some(scene) = &self.scene
            && let outputs = self.outputs()
            && !outputs.is_empty()
        {
            scene.send(Request::Outputs(outputs));
        }
    }

    fn outputs(&self) -> Vec<OutputInfo> {
        self.screens()
            .map(|screen| OutputInfo {
                name: screen.output.name(),
                x: screen.at.x.into(),
                y: screen.at.y.into(),
                width: screen.size.w.into(),
                height: screen.size.h.into(),
            })
            .collect()
    }

    /// A screen showed what it was given: the app may make the next picture.
    fn shown(&mut self, name: &str, at: Duration) {
        let Some(surface) = self.window_on(name).cloned() else {
            return;
        };
        let Some(screen) = self.screen_of(&surface) else {
            return;
        };
        let output = Output::clone(&screen.output);
        smithay::desktop::utils::send_frames_surface_tree(&surface, &output, at, None, |_, _| {
            Some(Output::clone(&output))
        });
    }

    /// After each round: what was written is sent.
    fn settle(&mut self) {
        if let Err(why) = self.display.flush_clients() {
            eprintln!("byard: the app was not answered: {why}");
        }
    }
}

/// What a window calls itself.
fn title(window: &ToplevelSurface) -> Option<String> {
    with_states(window.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
        data.lock().ok()?.title.as_deref().map(String::from)
    })
}

/// Has a window take all of a screen.
fn fit(window: &ToplevelSurface, screen: &Screen) {
    window.with_pending_state(|state| {
        state.size = Some(screen.size);
        state.states.set(xdg_toplevel::State::Fullscreen);
        state.states.set(xdg_toplevel::State::Activated);
        state.decoration_mode = Some(Bar::ServerSide);
    });
    let surface = window.wl_surface();
    screen.output.enter(surface);
    let scale = screen.output.current_scale();
    with_states(surface, |states| {
        smithay::wayland::compositor::send_surface_state(
            surface,
            states,
            scale.integer_scale(),
            screen.output.current_transform(),
        );
        smithay::wayland::fractional_scale::with_fractional_scale(states, |f| {
            f.set_preferred_scale(scale.fractional_scale());
        });
    });
    if window.is_initial_configure_sent() {
        window.send_pending_configure();
    }
}

impl CompositorHandler for Console {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        static STRANGER: std::sync::LazyLock<CompositorClientState> =
            std::sync::LazyLock::new(CompositorClientState::default);
        client
            .get_data::<App>()
            .map_or(&STRANGER, |app| &app.compositor)
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        wait_for_pictures::<Self>(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        let window = self.windows.iter().find(|w| w.role.wl_surface() == surface);
        if let Some(window) = window {
            if !window.role.is_initial_configure_sent() {
                // Its title, which says the screen it is for, came with this.
                let window = ToplevelSurface::clone(&window.role);
                self.place_windows();
                window.send_configure();
                return;
            }
            if let Some(screen) = self.screen_of(surface) {
                screen.give(surface);
                let name = screen.output.name();
                self.show(&name);
            }
        } else {
            self.cursor_committed(surface);
        }
    }
}

impl Waits for Console {
    fn events(&self) -> &LoopHandle<'static, Self> {
        &self.handle
    }

    fn finished(&mut self, client: &Client) {
        let display = DisplayHandle::clone(&self.display);
        if let Some(app) = client.get_data::<App>() {
            app.compositor.blocker_cleared(self, &display);
        }
    }
}

impl BufferHandler for Console {
    fn buffer_destroyed(&mut self, _: &WlBuffer) {}
}

impl ShmHandler for Console {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl DmabufHandler for Console {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf
    }

    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        // One that no screen takes is refused now, while the app can still choose
        // another kind.
        if self.card.as_mut().is_some_and(|card| card.takes(&dmabuf)) {
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

impl DrmSyncobjHandler for Console {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.syncobj.as_mut()
    }
}

impl SeatHandler for Console {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }

    fn cursor_image(&mut self, _: &Seat<Self>, image: CursorImageStatus) {
        let cursor = match image {
            CursorImageStatus::Surface(surface) => {
                let hot = with_states(&surface, |states| {
                    let data = states.data_map.get::<CursorImageSurfaceData>()?;
                    data.lock().ok().map(|data| data.hotspot)
                });
                Some((surface, hot.unwrap_or_default()))
            }
            // The app is not offered the others by name, and gives its own.
            CursorImageStatus::Hidden | CursorImageStatus::Named(_) => None,
        };
        self.change_cursor(cursor);
    }

    fn led_state_changed(&mut self, _: &Seat<Self>, lit: LedState) {
        self.hands.light(lit);
    }
}

impl PointerConstraintsHandler for Console {
    fn new_constraint(&mut self, _: &WlSurface, _: &smithay::input::pointer::PointerHandle<Self>) {
        self.mind_hold();
    }

    fn cursor_position_hint(
        &mut self,
        _: &WlSurface,
        _: &smithay::input::pointer::PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        self.hands.left_at = Some(location);
    }
}

impl XdgShellHandler for Console {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }

    fn new_toplevel(&mut self, role: ToplevelSurface) {
        self.windows.push(Window { role, on: None });
    }

    fn toplevel_destroyed(&mut self, role: ToplevelSurface) {
        if let Some(screen) = self.screen_of(role.wl_surface()) {
            screen.forget();
        }
        self.windows.retain(|window| window.role != role);
        self.place_windows();
    }

    fn title_changed(&mut self, role: ToplevelSurface) {
        if role.is_initial_configure_sent() {
            self.place_windows();
        }
    }

    // The app opens its menus in its own windows when it has no panels, and has none
    // here.
    fn new_popup(&mut self, popup: PopupSurface, _: PositionerState) {
        popup.send_popup_done();
    }

    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {}

    fn grab(&mut self, _: PopupSurface, _: WlSeat, _: Serial) {}
}

impl XdgDecorationHandler for Console {
    fn new_decoration(&mut self, window: ToplevelSurface) {
        window.with_pending_state(|state| state.decoration_mode = Some(Bar::ServerSide));
    }

    fn request_mode(&mut self, window: ToplevelSurface, _: Bar) {
        if window.is_initial_configure_sent() {
            window.send_configure();
        }
    }

    fn unset_mode(&mut self, _: ToplevelSurface) {}
}

impl FractionalScaleHandler for Console {
    fn new_fractional_scale(&mut self, _: WlSurface) {
        self.place_windows();
    }
}

impl OutputHandler for Console {}

smithay::delegate_compositor!(Console);
smithay::delegate_shm!(Console);
smithay::delegate_dmabuf!(Console);
smithay::delegate_drm_syncobj!(Console);
smithay::delegate_seat!(Console);
smithay::delegate_output!(Console);
smithay::delegate_xdg_shell!(Console);
smithay::delegate_xdg_decoration!(Console);
smithay::delegate_viewporter!(Console);
smithay::delegate_fractional_scale!(Console);
smithay::delegate_pointer_constraints!(Console);
smithay::delegate_relative_pointer!(Console);
smithay::delegate_pointer_gestures!(Console);
