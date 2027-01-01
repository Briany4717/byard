//! The windows, from `wlr-foreign-toplevel-management`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_core::bridge::Stream;
use tokio::sync::watch;
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self as handle, ZwlrForeignToplevelHandleV1 as Handle,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self as manager, ZwlrForeignToplevelManagerV1 as Manager,
};

use super::OpenWindow;
use super::hyprland::mapping::{
    hyprland_toplevel_mapping_manager_v1::{
        self as mapping, HyprlandToplevelMappingManagerV1 as Mapping,
    },
    hyprland_toplevel_window_mapping_handle_v1::{
        self as mapped, HyprlandToplevelWindowMappingHandleV1 as Mapped,
    },
};
use super::hyprland::{self, Desk};
use super::wire::{Outputs, Session, Wire, words};
use crate::shared::{Reader, Say, Sources};
use crate::{ServiceError, ServiceState, ServiceStatus};

const NOT_TOLD: &str = "this compositor does not tell which windows are open";

/// What is asked of a window.
#[derive(Clone, Copy, Debug)]
pub(super) enum Ask {
    Activate,
    Close,
    Minimize(bool),
    Maximize(bool),
    Fullscreen(bool),
}

/// What the readers are told. Each part is shared, so a window that changes is
/// copied and the others are not.
#[derive(PartialEq)]
struct Told {
    status: Arc<ServiceStatus>,
    windows: Arc<Vec<Arc<OpenWindow>>>,
    active: Arc<Option<Arc<OpenWindow>>>,
}

impl Told {
    fn nothing(status: ServiceStatus) -> Self {
        Self {
            status: Arc::new(status),
            windows: Arc::default(),
            active: Arc::default(),
        }
    }
}

/// What a call needs of the connection that is being read.
#[derive(Default)]
struct Live {
    connection: Option<Connection>,
    seat: Option<WlSeat>,
    handles: Vec<(u64, Handle)>,
}

type Shared = Arc<Mutex<Live>>;

fn lock(live: &Mutex<Live>) -> MutexGuard<'_, Live> {
    live.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets go of the connection with the task that read it.
struct Ending(Shared);

impl Drop for Ending {
    fn drop(&mut self) {
        *lock(&self.0) = Live::default();
    }
}

pub(super) struct Windows {
    session: Arc<Session>,
    told: Sources<(), Told>,
    live: Shared,
}

impl Default for Windows {
    fn default() -> Self {
        Self::of(Session::here())
    }
}

impl Windows {
    pub fn of(session: Session) -> Self {
        Self {
            session: Arc::new(session),
            told: Sources::default(),
            live: Shared::default(),
        }
    }

    fn follow(&self) -> Reader<Told> {
        let (session, live) = (Arc::clone(&self.session), Arc::clone(&self.live));
        self.told.follow((), move |say| follow(session, live, say))
    }

    pub fn status(&self) -> impl Stream<Item = ServiceStatus> + Send + use<> {
        self.follow()
            .part(|told| Some(&told.status), ServiceStatus::clone)
    }

    pub fn list(&self) -> impl Stream<Item = Vec<OpenWindow>> + Send + use<> {
        self.follow().part(
            |told| Some(&told.windows),
            |windows| windows.iter().map(|w| OpenWindow::clone(w)).collect(),
        )
    }

    pub fn active(&self) -> impl Stream<Item = Option<OpenWindow>> + Send + use<> {
        self.follow().part(
            |told| Some(&told.active),
            |active| active.as_deref().cloned(),
        )
    }

    pub fn ask(&self, id: String, ask: Ask) -> Result<(), ServiceError> {
        let live = lock(&self.live);
        let asked = match id.strip_prefix("0x") {
            Some(address) => hyprland::address(address),
            None => id.parse().ok(),
        };
        let window = live.handles.iter().find(|(id, _)| Some(*id) == asked);
        let (Some((_, window)), Some(connection)) = (window, &live.connection) else {
            return Err(ServiceError::Gone { id });
        };
        match ask {
            Ask::Activate => match &live.seat {
                Some(seat) => window.activate(seat),
                None => return Err(ServiceError::refused("there is no keyboard or pointer")),
            },
            Ask::Close => window.close(),
            Ask::Minimize(true) => window.set_minimized(),
            Ask::Minimize(false) => window.unset_minimized(),
            Ask::Maximize(true) => window.set_maximized(),
            Ask::Maximize(false) => window.unset_maximized(),
            // Since the second version, which the service asks for.
            Ask::Fullscreen(true) => window.set_fullscreen(None),
            Ask::Fullscreen(false) => window.unset_fullscreen(),
        }
        connection
            .flush()
            .map_err(|e| ServiceError::refused(e.to_string()))
    }
}

async fn follow(session: Arc<Session>, live: Shared, say: Say<Told>) {
    let unsupported = |why: String| {
        Told::nothing(ServiceStatus {
            message: why,
            ..ServiceStatus::plain(ServiceState::Unsupported)
        })
    };
    let wire = match Wire::<State>::open(Arc::clone(&session)).await {
        Ok(wire) => wire,
        Err(why) => return say.tell(unsupported(why)),
    };
    let ending = Ending(live);
    let qh = wire.queue.handle();
    // Before what is told of them: a compositor names only the screens it knows
    // this program has.
    let outputs = Outputs::bind(&wire.globals, &qh);
    let Ok(_manager) = wire.globals.bind::<Manager, _, _>(&qh, 2..=3, ()) else {
        return say.tell(unsupported(NOT_TOLD.into()));
    };
    {
        let mut live = lock(&ending.0);
        live.connection = Some(Connection::clone(&wire.connection));
        live.seat = wire.globals.bind(&qh, 1..=1, ()).ok();
    }
    // Where it is Hyprland and says which of its windows each one is.
    let mapping: Option<Mapping> = wire.globals.bind(&qh, 1..=1, ()).ok();
    let sockets = session.hyprland.as_deref().filter(|_| mapping.is_some());
    let (desk, knows) = watch::channel(Desk {
        heard: sockets.is_none(),
        ..Desk::default()
    });
    let mut state = State {
        mapping,
        outputs,
        windows: Vec::new(),
        next: 1,
        live: Arc::clone(&ending.0),
        heard: false,
        over: false,
    };
    // What there was before it asked comes before the answer to this.
    wire.connection.display().sync(&qh, ());
    let reading = wire.read(&mut state, knows, |state, desk| state.tell(desk, &say));
    tokio::select! {
        _ = reading => {}
        () = hyprland::beside(sockets, &desk) => {}
    }
    say.tell(Told::nothing(ServiceStatus::plain(ServiceState::Missing)));
}

/// A window as the compositor is telling it.
struct Toplevel {
    /// The number it was given, until its address is known.
    id: u64,
    /// The question of which window of Hyprland it is, while it has no answer.
    asked: Option<Mapped>,
    /// Whether `id` is its address.
    known: bool,
    handle: Handle,
    now: Arc<OpenWindow>,
    outputs: Vec<WlOutput>,
    /// Whether the last thing said of it was that there is no more for now.
    settled: bool,
}

struct State {
    mapping: Option<Mapping>,
    outputs: Outputs,
    windows: Vec<Toplevel>,
    next: u64,
    live: Shared,
    /// Whether what was there at the start has been said.
    heard: bool,
    /// Whether the compositor will say no more.
    over: bool,
}

impl State {
    fn window(&mut self, handle: &Handle) -> Option<&mut Toplevel> {
        self.windows.iter_mut().find(|w| w.handle == *handle)
    }

    /// Writes the names of the screens of every window again.
    fn name_screens(&mut self) {
        for w in &mut self.windows {
            let names = || w.outputs.iter().filter_map(|o| self.outputs.name(o));
            if !names().eq(&w.now.screens) {
                let names = names().map(Arc::clone).collect();
                Arc::make_mut(&mut w.now).screens = names;
            }
        }
    }

    /// Writes what Hyprland knows of every window.
    fn place(&mut self, desk: &Desk) {
        for w in self.windows.iter_mut().filter(|w| w.known) {
            let space = desk.windows.get(&w.id);
            let urgent = desk.urgent.contains(&w.id);
            let written = w.now.workspace.as_ref().and_then(|id| id.parse().ok());
            if written.as_ref() != space || w.now.urgent != urgent {
                let now = Arc::make_mut(&mut w.now);
                now.workspace = space.map(|id| id.to_string().into());
                now.urgent = urgent;
            }
        }
    }

    fn windows(&self) -> impl Iterator<Item = &Arc<OpenWindow>> {
        self.windows.iter().map(|w| &w.now)
    }

    fn tell(&mut self, desk: &Desk, say: &Say<Told>) {
        if self.over {
            return say.tell(Told::nothing(ServiceStatus::plain(ServiceState::Missing)));
        }
        // Half of a change is not shown: the rest is on its way.
        let whole = |w: &Toplevel| w.settled && w.asked.is_none();
        if !self.heard || !desk.heard || !self.windows.iter().all(whole) {
            return;
        }
        self.name_screens();
        self.place(desk);
        say.tell(Told {
            status: Arc::new(ServiceStatus::plain(ServiceState::Ready)),
            active: Arc::new(self.windows().find(|w| w.active).map(Arc::clone)),
            windows: Arc::new(self.windows().map(Arc::clone).collect()),
        });
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        state.outputs.changed(registry, &event, qh);
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.outputs.said(output, event);
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.heard = true;
    }
}

impl Dispatch<Manager, ()> for State {
    fn event(
        state: &mut Self,
        _: &Manager,
        event: manager::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            manager::Event::Toplevel { toplevel } => {
                let id = state.next;
                state.next += 1;
                let asks = |m: &Mapping| m.get_window_for_toplevel_wlr(&toplevel, qh, id);
                let asked = state.mapping.as_ref().map(asks);
                lock(&state.live)
                    .handles
                    .push((id, Handle::clone(&toplevel)));
                state.windows.push(Toplevel {
                    id,
                    asked,
                    known: false,
                    handle: toplevel,
                    now: Arc::new(OpenWindow {
                        id: id.to_string().into(),
                        app_id: "".into(),
                        title: "".into(),
                        screens: Vec::new(),
                        workspace: None,
                        active: false,
                        minimized: false,
                        maximized: false,
                        fullscreen: false,
                        urgent: false,
                    }),
                    outputs: Vec::new(),
                    settled: false,
                });
            }
            manager::Event::Finished => state.over = true,
            _ => {}
        }
    }

    event_created_child!(State, Manager, [
        manager::EVT_TOPLEVEL_OPCODE => (Handle, ()),
    ]);
}

impl Dispatch<Mapping, ()> for State {
    fn event(
        _: &mut Self,
        _: &Mapping,
        _: mapping::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The answer about the window that was given this number.
impl Dispatch<Mapped, u64> for State {
    fn event(
        state: &mut Self,
        answer: &Mapped,
        event: mapped::Event,
        given: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        answer.destroy();
        let asked = |w: &&mut Toplevel| !w.known && w.id == *given;
        let Some(window) = state.windows.iter_mut().find(asked) else {
            return;
        };
        window.asked = None;
        if let mapped::Event::WindowAddress {
            address_hi,
            address,
        } = event
        {
            window.id = u64::from(address_hi) << 32 | u64::from(address);
            window.known = true;
            Arc::make_mut(&mut window.now).id = format!("{:#x}", window.id).into();
            let mut live = lock(&state.live);
            if let Some(handle) = live.handles.iter_mut().find(|(id, _)| id == given) {
                handle.0 = window.id;
            }
        }
    }
}

impl Dispatch<Handle, ()> for State {
    fn event(
        state: &mut Self,
        handle: &Handle,
        event: handle::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, handle::Event::Closed) {
            handle.destroy();
            if let Some(at) = state.windows.iter().position(|w| w.handle == *handle) {
                let Toplevel { id, asked, .. } = state.windows.remove(at);
                if let Some(asked) = asked {
                    asked.destroy();
                }
                lock(&state.live).handles.retain(|(other, _)| *other != id);
            }
            return;
        }
        let Some(window) = state.window(handle) else {
            return;
        };
        window.settled = matches!(event, handle::Event::Done);
        match event {
            handle::Event::Title { title } => Arc::make_mut(&mut window.now).title = title.into(),
            handle::Event::AppId { app_id } => {
                Arc::make_mut(&mut window.now).app_id = app_id.into();
            }
            handle::Event::OutputEnter { output } => window.outputs.push(output),
            handle::Event::OutputLeave { output } => window.outputs.retain(|o| *o != output),
            handle::Event::State { state } => {
                let is = |what: handle::State| words(&state).any(|word| word == what as u32);
                let now = Arc::make_mut(&mut window.now);
                now.active = is(handle::State::Activated);
                now.minimized = is(handle::State::Minimized);
                now.maximized = is(handle::State::Maximized);
                now.fullscreen = is(handle::State::Fullscreen);
            }
            _ => {}
        }
    }
}
