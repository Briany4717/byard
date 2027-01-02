//! The thread that speaks Wayland.
//!
//! It waits for programs and for the app, and while neither says anything it
//! does nothing.

mod also;
mod buffers;
mod capture;
mod focus;
mod games;
mod handlers;
mod lock;
mod pace;
mod screens;
mod shells;
mod supers;
mod target;
mod tell;
#[cfg(test)]
mod tests;
mod trees;
mod typing;
mod x11;

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::desktop::{PopupManager, Window};
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::channel::{Event as Said, channel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{
    EventLoop, Interest, LoopHandle, LoopSignal, Mode as Trigger, PostAction,
};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{Clock, Logical, Monotonic, Point};
use smithay::wayland::compositor::{CompositorClientState, CompositorState};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::{ext_data_control, wlr_data_control};
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::xdg_activation::XdgActivationState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use tokio::sync::watch;

use crate::StartError;
use crate::arrange::{Arrangement, Fill, Rect, ScreenId, WindowId};
use crate::nested::Names;
use crate::scene::{Act, Request, Scene, SurfaceId};
use crate::windows::{Desktop, OutputInfo};
use also::{Also, Listed};
use buffers::GpuBuffers;
use lock::Lock;
use pace::{Pace, Turn};
use screens::Monitor;
pub(crate) use screens::UNNAMED;
use supers::Supers;
use target::Target;
use x11::X11;

/// How long a program waits to be asked for its next picture when nobody draws
/// the one it gave: a window behind others goes on, slowly.
const UNSEEN: Duration = Duration::from_secs(1);

/// What a server that started leaves to the app.
pub(crate) struct Started {
    pub scene: Arc<Scene>,
    pub desktop: watch::Receiver<Desktop>,
    pub socket: OsString,
    pub thread: std::thread::JoinHandle<()>,
}

/// The clipboard for programs with no window, like `wl-copy` and a history of it.
struct Clipboards {
    wlr: wlr_data_control::DataControlState,
    ext: ext_data_control::DataControlState,
}

/// A window of a program.
struct Toplevel {
    window: Window,
    /// It has drawn something, so it is on the screen.
    mapped: bool,
    /// It was asked for a size, by a person or by how the screen is shared.
    sized: bool,
    /// The screen that its program knows it is on.
    on: Option<ScreenId>,
    /// What other programs have of it in their lists.
    listed: Option<Listed>,
}

impl Toplevel {
    fn new(window: Window) -> Self {
        Self {
            window,
            mapped: false,
            sized: false,
            on: None,
            listed: None,
        }
    }
}

/// What the server knows.
pub(crate) struct State {
    display: DisplayHandle,
    handle: LoopHandle<'static, State>,
    signal: LoopSignal,
    clock: Clock<Monotonic>,
    scene: Arc<Scene>,
    desktop: watch::Sender<Desktop>,

    compositor: CompositorState,
    xdg_shell: XdgShellState,
    layer_shell: WlrLayerShellState,
    shm: ShmState,
    seats: SeatState<State>,
    data_device: DataDeviceState,
    primary_selection: PrimarySelectionState,
    clipboards: Clipboards,
    activation: XdgActivationState,
    gpu: GpuBuffers,
    popups: PopupManager,

    seat: Seat<State>,
    /// The screens the app is told to draw on.
    outputs: Vec<OutputInfo>,
    monitors: Vec<Monitor>,
    next_screen: ScreenId,
    /// How many times it is drawn in a thousand seconds.
    refresh: i32,
    pace: Pace,
    /// What the app keeps of each side of every screen: left, top, right, bottom.
    reserved: [i32; 4],

    toplevels: HashMap<WindowId, Toplevel>,
    arrangement: Arrangement,
    /// The surface at the bottom of everything that is shown by itself: a window, a
    /// menu, a panel, a cursor.
    roots: HashMap<SurfaceId, WlSurface>,
    next_surface: SurfaceId,
    /// Where the pointer took a window by something its program drew.
    pulled_from: Option<(f32, f32)>,
    /// What has the pointer, and where its corner is among all the screens.
    under_pointer: Option<(Target, Point<f64, Logical>)>,
    supers: Supers,
    /// Who locked the session.
    lock: Option<Lock>,
    also: Also,
    /// The panel that was pressed, which has the keyboard until a window is.
    panel: Option<WlSurface>,
    /// Where a window would be, for who chooses a place for it.
    preview: Option<(WindowId, Fill)>,
    x11: X11,
    /// Somebody gave a picture that no view will draw, and a timer is set.
    unseen: bool,
    /// What is told to the app may have changed.
    changed: bool,
}

/// The clock that pictures are told by, as Linux numbers it.
fn clock_id() -> u32 {
    use smithay::utils::ClockSource as _;
    Monotonic::ID as u32
}

/// What is kept of each program.
#[derive(Default)]
struct Client {
    compositor: CompositorClientState,
}

impl ClientData for Client {
    fn initialized(&self, _client: ClientId) {}
    fn disconnected(&self, _client: ClientId, _reason: DisconnectReason) {}
}

/// Opens a socket, called `name` or as the first that is free, and starts the
/// thread.
pub(crate) fn start(names: Names, outputs: Vec<OutputInfo>) -> Result<Started, StartError> {
    let (requests, asked) = channel();
    let scene = Arc::new(Scene::new(requests));
    let (desktop, told) = watch::channel(Desktop {
        outputs: Vec::clone(&outputs),
        ..Desktop::default()
    });
    let (ready, started) = std::sync::mpsc::sync_channel(1);

    let shown = Arc::clone(&scene);
    let thread = std::thread::Builder::new()
        .name("byard-compositor".to_string())
        .spawn(
            move || match prepare(shown, desktop, asked, &names, outputs) {
                Ok((mut events, mut state, socket)) => {
                    if ready.send(Ok(socket)).is_err() {
                        return;
                    }
                    if let Err(why) = events.run(None, &mut state, State::settle) {
                        eprintln!("byard: the compositor stopped: {why}");
                    }
                }
                Err(why) => {
                    let _ = ready.send(Err(why));
                }
            },
        )
        .map_err(|why| StartError::new("its thread", why))?;
    let socket = started
        .recv()
        .map_err(|why| StartError::new("its thread", why))??;
    Ok(Started {
        scene,
        desktop: told,
        socket,
        thread,
    })
}

type Prepared = (EventLoop<'static, State>, State, OsString);

/// Opens the socket, and lets in who comes to it.
fn listen(
    handle: &LoopHandle<'static, State>,
    name: Option<&OsStr>,
) -> Result<OsString, StartError> {
    let listener = match name {
        Some(name) => ListeningSocketSource::with_name(&name.to_string_lossy()),
        None => ListeningSocketSource::new_auto(),
    }
    .map_err(|why| StartError::new("its socket", why))?;
    let socket = listener.socket_name().to_os_string();
    handle
        .insert_source(listener, |stream, (), state| {
            if let Err(why) = state
                .display
                .insert_client(stream, Arc::new(Client::default()))
            {
                eprintln!("byard: a program was not let in: {why}");
            }
        })
        .map_err(|why| StartError::new("its events", why))?;
    Ok(socket)
}

/// Everything there is before the first program connects.
#[allow(
    clippy::too_many_lines,
    reason = "one thing after another, each with the ones before"
)]
fn prepare(
    scene: Arc<Scene>,
    desktop: watch::Sender<Desktop>,
    asked: smithay::reexports::calloop::channel::Channel<Request>,
    names: &Names,
    outputs: Vec<OutputInfo>,
) -> Result<Prepared, StartError> {
    let events = EventLoop::<State>::try_new().map_err(|why| StartError::new("its events", why))?;
    let handle = events.handle();
    let display = Display::<State>::new().map_err(|why| StartError::new("Wayland", why))?;
    let dh = display.handle();

    let chosen = Some(names.socket.as_os_str()).filter(|name| !name.is_empty());
    let socket = listen(&handle, chosen)?;
    let source = |why: &dyn std::fmt::Display| StartError::new("its events", why);
    handle
        .insert_source(
            Generic::new(display, Interest::READ, Trigger::Level),
            |_, display, state| {
                // SAFETY: the display is not dropped nor replaced here, so the
                // descriptor the loop waits on stays open.
                #[allow(unsafe_code)]
                let served = unsafe { display.get_mut() }.dispatch_clients(state);
                if let Err(why) = served {
                    eprintln!("byard: a program was not served: {why}");
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|why| source(&why))?;
    handle
        .insert_source(asked, |said, (), state| match said {
            Said::Msg(request) => state.answer(request),
            Said::Closed => state.signal.stop(),
        })
        .map_err(|why| source(&why))?;

    let mut seats = SeatState::new();
    let mut seat = seats.new_wl_seat(&dh, "seat0");
    // What XKB_DEFAULT_LAYOUT and the rest of its variables say, which is how
    // every compositor is told the keyboard of its person.
    seat.add_keyboard(smithay::input::keyboard::XkbConfig::default(), 400, 30)
        .map_err(|why| StartError::new("the keyboard", why))?;
    seat.add_pointer();
    seat.add_touch();

    // These answer by themselves once they are there.
    OutputManagerState::new_with_xdg_output::<State>(&dh);
    XdgDecorationState::new::<State>(&dh);
    ViewporterState::new::<State>(&dh);
    FractionalScaleManagerState::new::<State>(&dh);
    SinglePixelBufferState::new::<State>(&dh);
    CursorShapeManagerState::new::<State>(&dh);
    capture::offer(&dh);
    let primary_selection = PrimarySelectionState::new::<State>(&dh);

    let mut state = State {
        clock: Clock::new(),
        signal: events.get_signal(),
        scene,
        desktop,
        compositor: CompositorState::new_v6::<State>(&dh),
        xdg_shell: XdgShellState::new::<State>(&dh),
        layer_shell: WlrLayerShellState::new::<State>(&dh),
        shm: ShmState::new::<State>(&dh, []),
        seats,
        data_device: DataDeviceState::new::<State>(&dh),
        clipboards: Clipboards {
            wlr: wlr_data_control::DataControlState::new::<State, _>(
                &dh,
                Some(&primary_selection),
                |_| true,
            ),
            ext: ext_data_control::DataControlState::new::<State, _>(
                &dh,
                Some(&primary_selection),
                |_| true,
            ),
        },
        primary_selection,
        activation: XdgActivationState::new::<State>(&dh),
        gpu: GpuBuffers::new(),
        popups: PopupManager::default(),
        seat,
        outputs,
        monitors: Vec::new(),
        next_screen: 0,
        refresh: 60_000,
        pace: Pace::default(),
        reserved: [0; 4],
        toplevels: HashMap::new(),
        arrangement: Arrangement::default(),
        roots: HashMap::new(),
        next_surface: 1,
        pulled_from: None,
        under_pointer: None,
        lock: None,
        supers: Supers::default(),
        also: Also::new(&dh, &handle),
        panel: None,
        preview: None,
        x11: X11::new(XWaylandShellState::new::<State>(&dh)),
        unseen: false,
        changed: false,
        display: dh,
        handle,
    };
    // Where windows are until the app says which screens there are.
    let guess = Rect::new(0, 0, 1280, 720);
    state.arrangement.set_screen(0, guess, guess);
    // A program may come before the app has drawn, and some do not start without one.
    state.expect_screens();
    if let Some(number) = names.display {
        state.open_door(number);
    }
    Ok((events, state, socket))
}

impl State {
    /// Does what the app asks.
    fn answer(&mut self, request: Request) {
        match request {
            Request::Screen {
                name,
                at,
                size,
                scale,
            } => self.set_screen(&name, at, size, scale),
            Request::ScreenGone(name) => self.drop_screen(&name),
            Request::Outputs(outputs) => {
                self.changed |= self.outputs != outputs;
                self.outputs = outputs;
            }
            Request::Reserve(sides) => {
                self.reserved = sides;
                self.measure();
            }
            Request::Gpu(support) => self.take_gpu_buffers(&support),
            Request::Drawn(id) => self.drawn(id),
            // What it is for is done after every round.
            Request::Flush => {}
            Request::Moved(motion) => self.moved(motion),
            Request::Pointer {
                on,
                local,
                at,
                gesture,
                finger,
                time,
            } => self.pointer(on, local, at, gesture, finger, time),
            Request::Key {
                code,
                pressed,
                mods,
                time,
            } => self.key(code, pressed, mods, time),
            Request::Stirred => self.stirred(),
            Request::Board { code, pressed } => self.board(code, pressed),
            Request::Keymap(keymap) => self.keymap(keymap),
            Request::Layout(layout) => self.layout(layout),
            Request::Refresh(refresh) => {
                self.refresh = refresh;
                self.tell_mode();
            }
            Request::KeysLost => self.let_go_of_keys(),
            Request::Act(id, act) => self.act(id, act),
            Request::Pull(dx, dy) => self.pull(dx, dy),
            Request::Release => self.release(),
            Request::Cycle { back } => {
                self.panel = None;
                self.arrangement.cycle(back);
                self.rearranged();
            }
            Request::Towards(side) => {
                let active = self.arrangement.active();
                if let Some(to) = active.and_then(|id| self.arrangement.neighbour(id, side)) {
                    self.act(to, Act::Focus);
                }
            }
            Request::Share(sharing) => self.rearrange(|all| all.share(sharing)),
            Request::Even => self.rearrange(Arrangement::even),
            Request::Go(space) => self.rearrange(|all| all.go(space)),
            Request::Step { back } => self.rearrange(|all| all.step(back)),
            Request::AddSpace(screen) => {
                let screen = screen
                    .and_then(|name| self.monitors.iter().find(|m| m.output.name() == name))
                    .map(|monitor| monitor.id);
                self.rearrange(|all| {
                    all.add_space(screen);
                });
            }
            Request::DropSpace(space) => self.rearrange(|all| all.drop_space(space)),
            Request::Spread(spread) => self.rearrange(|all| all.spread(spread)),
            Request::Preview(preview) => {
                self.changed |= self.preview != preview;
                self.preview = preview;
            }
            Request::Dress(dress) => self.rearrange(|all| all.dress(dress)),
            Request::Stop => self.signal.stop(),
        }
    }

    /// Changes where windows are, and tells it.
    fn rearrange(&mut self, change: impl FnOnce(&mut Arrangement)) {
        change(&mut self.arrangement);
        self.rearranged();
    }

    /// How long the screen shows each picture.
    fn period(&self) -> Duration {
        Duration::from_secs(1000) / self.refresh.max(1).unsigned_abs()
    }

    /// Asks for the next picture of what was drawn, no more often than the screen is.
    fn drawn(&mut self, id: SurfaceId) {
        self.cover_drawn(id);
        match self.pace.drawn(id, Instant::now(), self.period()) {
            Turn::Now => self.ask_for_next(id),
            Turn::Waits => {}
            Turn::At(next) => {
                let clock = Timer::from_deadline(next);
                let set = self.handle.insert_source(clock, |_: Instant, (), state| {
                    state.ask_the_due();
                    TimeoutAction::Drop
                });
                if set.is_err() {
                    self.ask_the_due();
                }
            }
        }
    }

    fn ask_the_due(&mut self) {
        for id in self.pace.take(Instant::now(), self.period()) {
            self.ask_for_next(id);
        }
    }

    /// Tells the programs of what they show here, and asks for the next picture.
    fn ask_for_next(&mut self, id: SurfaceId) {
        self.tell_seen(id);
        if let (Some(surface), Some(output)) = (self.roots.get(&id), self.screen_of_tree(id)) {
            smithay::desktop::utils::send_frames_surface_tree(
                surface,
                output,
                self.clock.now(),
                None,
                |_, _| Some(Output::clone(output)),
            );
        }
    }

    /// The screen that what is at the bottom of a tree is on.
    fn screen_of_tree(&self, id: SurfaceId) -> Option<&Output> {
        let on = self.monitor_of(id).or_else(|| self.front_monitor());
        on.map(|monitor| &monitor.output)
    }

    /// Sees that a picture nobody draws does not stop its program for ever.
    fn mind_unseen(&mut self, id: SurfaceId) {
        if self.unseen || self.scene.is_watched(id) {
            return;
        }
        let later = Timer::from_duration(UNSEEN);
        self.unseen = self
            .handle
            .insert_source(later, |_: Instant, (), state| {
                state.unseen = false;
                let unseen: Vec<SurfaceId> = state
                    .roots
                    .keys()
                    .copied()
                    .filter(|id| !state.scene.is_watched(*id))
                    .collect();
                for id in unseen {
                    state.ask_for_next(id);
                }
                TimeoutAction::Drop
            })
            .is_ok();
    }

    /// After each round: what changed is told, and what was written is sent.
    fn settle(&mut self) {
        self.popups.cleanup();
        if std::mem::take(&mut self.changed) {
            let now = self.describe();
            self.desktop.send_if_modified(|told| {
                let changed = *told != now;
                if changed {
                    *told = now;
                }
                changed
            });
        }
        if let Err(why) = self.display.flush_clients() {
            eprintln!("byard: a program was not answered: {why}");
        }
    }
}
