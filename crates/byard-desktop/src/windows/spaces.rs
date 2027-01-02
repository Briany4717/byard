//! The workspaces, from `ext-workspace-v1`.

use std::cmp::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_core::bridge::Stream;
use tokio::sync::watch;
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_group_handle_v1::{
    self as group, ExtWorkspaceGroupHandleV1 as Group,
};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_handle_v1::{
    self as handle, ExtWorkspaceHandleV1 as Handle,
};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_manager_v1::{
    self as manager, ExtWorkspaceManagerV1 as Manager,
};

use super::Workspace;
use super::hyprland::{self, Desk};
use super::wire::{Outputs, Session, Wire, words};
use crate::shared::{Reader, Say, Sources};
use crate::{ServiceError, ServiceState, ServiceStatus};

const NOT_TOLD: &str = "this compositor does not tell which workspaces it has";

/// What the readers are told.
#[derive(PartialEq)]
struct Told {
    status: Arc<ServiceStatus>,
    spaces: Arc<Vec<Arc<Workspace>>>,
}

impl Told {
    fn nothing(status: ServiceStatus) -> Self {
        Self {
            status: Arc::new(status),
            spaces: Arc::default(),
        }
    }
}

/// What a call needs of the connection that is being read.
#[derive(Default)]
struct Live {
    connection: Option<Connection>,
    manager: Option<Manager>,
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

pub(super) struct Spaces {
    session: Arc<Session>,
    told: Sources<(), Told>,
    live: Shared,
}

impl Default for Spaces {
    fn default() -> Self {
        Self::of(Session::here())
    }
}

impl Spaces {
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

    pub fn list(&self) -> impl Stream<Item = Vec<Workspace>> + Send + use<> {
        self.follow().part(
            |told| Some(&told.spaces),
            |spaces| spaces.iter().map(|s| Workspace::clone(s)).collect(),
        )
    }

    pub async fn activate(&self, id: String) -> Result<(), ServiceError> {
        if let Some(asked) = self.ask(&id) {
            return asked;
        }
        match self.session.hyprland.as_deref() {
            Some(sockets) => hyprland::go(sockets, id).await,
            None => Err(ServiceError::Gone { id }),
        }
    }

    /// Goes to `id` by the protocol, when it is what is being read.
    fn ask(&self, id: &str) -> Option<Result<(), ServiceError>> {
        let live = lock(&self.live);
        let (manager, connection) = (live.manager.as_ref()?, live.connection.as_ref()?);
        let asked = id.parse::<u64>().ok();
        let space = live.handles.iter().find(|(id, _)| Some(*id) == asked);
        let Some((_, space)) = space else {
            return Some(Err(ServiceError::Gone { id: id.into() }));
        };
        space.activate();
        manager.commit();
        let sent = connection.flush();
        Some(sent.map_err(|e| ServiceError::refused(e.to_string())))
    }

    pub async fn send(&self, window: String, id: String) -> Result<(), ServiceError> {
        match self.session.hyprland.as_deref() {
            Some(sockets) => hyprland::send(sockets, window, id).await,
            None => Err(ServiceError::unsupported(
                "this compositor does not take a window to another workspace",
            )),
        }
    }
}

async fn follow(session: Arc<Session>, live: Shared, say: Say<Told>) {
    if let Some(sockets) = session.hyprland.as_deref() {
        // It says all of it there, and more than by the protocol.
        let (desk, knows) = watch::channel(Desk::default());
        tokio::select! {
            _ = hyprland::read(sockets, &desk) => {}
            () = tell_desk(knows, &say) => {}
        }
    }
    follow_protocol(session, live, say).await;
}

/// Says what Hyprland does, whenever it is another thing.
async fn tell_desk(mut desk: watch::Receiver<Desk>, say: &Say<Told>) {
    while desk.changed().await.is_ok() {
        let spaces = desk.borrow_and_update().workspaces();
        say.tell(Told {
            status: Arc::new(ServiceStatus::plain(ServiceState::Ready)),
            spaces: Arc::new(spaces),
        });
    }
}

async fn follow_protocol(session: Arc<Session>, live: Shared, say: Say<Told>) {
    let unsupported = |why: String| {
        Told::nothing(ServiceStatus {
            message: why,
            ..ServiceStatus::plain(ServiceState::Unsupported)
        })
    };
    let wire = match Wire::<State>::open(session).await {
        Ok(wire) => wire,
        Err(why) => return say.tell(unsupported(why)),
    };
    let ending = Ending(live);
    let qh = wire.queue.handle();
    // Before what is told of them: a compositor names only the screens it knows
    // this program has.
    let outputs = Outputs::bind(&wire.globals, &qh);
    let Ok(manager) = wire.globals.bind::<Manager, _, _>(&qh, 1..=1, ()) else {
        return say.tell(unsupported(NOT_TOLD.into()));
    };
    {
        let mut live = lock(&ending.0);
        live.connection = Some(Connection::clone(&wire.connection));
        live.manager = Some(manager);
    }
    let mut state = State {
        outputs,
        groups: Vec::new(),
        spaces: Vec::new(),
        next: 1,
        live: Arc::clone(&ending.0),
        heard: false,
        settled: true,
        over: false,
    };
    // What there was before it asked comes before the answer to this.
    wire.connection.display().sync(&qh, ());
    let (_desk, nothing) = watch::channel(Desk::default());
    let reading = wire.read(&mut state, nothing, |state, _| state.tell(&say));
    // However it ended, it will say no more.
    let _ = reading.await;
    say.tell(Told::nothing(ServiceStatus::plain(ServiceState::Missing)));
}

/// The workspaces that are shown on some screens together.
struct Screens {
    group: Group,
    outputs: Vec<WlOutput>,
    spaces: Vec<Handle>,
}

struct Space {
    id: u64,
    handle: Handle,
    /// Where it is among the others: a place in a line, or in a table.
    coordinates: Vec<u32>,
    now: Arc<Workspace>,
}

struct State {
    outputs: Outputs,
    groups: Vec<Screens>,
    spaces: Vec<Space>,
    next: u64,
    live: Shared,
    /// Whether what was there at the start has been said.
    heard: bool,
    /// Whether the compositor said that there is no more for now.
    settled: bool,
    /// Whether it will say no more.
    over: bool,
}

/// The order of the compositor: by where it says they are, and as they came
/// when it says nothing.
fn order(a: &Space, b: &Space) -> Ordering {
    a.coordinates
        .cmp(&b.coordinates)
        .then_with(|| a.id.cmp(&b.id))
}

impl State {
    fn space(&mut self, handle: &Handle) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|s| s.handle == *handle)
    }

    fn group(&mut self, group: &Group) -> Option<&mut Screens> {
        self.groups.iter_mut().find(|g| g.group == *group)
    }

    /// Writes the name of the screen of every workspace again.
    fn name_screens(&mut self) {
        for s in &mut self.spaces {
            let group = self.groups.iter().find(|g| g.spaces.contains(&s.handle));
            // One that is on many screens belongs to none.
            let screen = match group.map(|g| g.outputs.as_slice()) {
                Some([output]) => self.outputs.name(output),
                _ => None,
            };
            if s.now.screen.as_ref() != screen {
                Arc::make_mut(&mut s.now).screen = screen.map(Arc::clone);
            }
        }
    }

    fn tell(&mut self, say: &Say<Told>) {
        if self.over {
            return say.tell(Told::nothing(ServiceStatus::plain(ServiceState::Missing)));
        }
        if !self.heard || !self.settled {
            return;
        }
        self.name_screens();
        self.spaces.sort_by(order);
        say.tell(Told {
            status: Arc::new(ServiceStatus::plain(ServiceState::Ready)),
            spaces: Arc::new(self.spaces.iter().map(|s| Arc::clone(&s.now)).collect()),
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
        _: &QueueHandle<Self>,
    ) {
        state.settled = matches!(event, manager::Event::Done);
        match event {
            manager::Event::WorkspaceGroup { workspace_group } => state.groups.push(Screens {
                group: workspace_group,
                outputs: Vec::new(),
                spaces: Vec::new(),
            }),
            manager::Event::Workspace { workspace } => {
                let id = state.next;
                state.next += 1;
                lock(&state.live)
                    .handles
                    .push((id, Handle::clone(&workspace)));
                state.spaces.push(Space {
                    id,
                    handle: workspace,
                    coordinates: Vec::new(),
                    now: Arc::new(Workspace {
                        id: id.to_string().into(),
                        name: "".into(),
                        screen: None,
                        active: false,
                        focused: None,
                        urgent: false,
                        hidden: false,
                        windows: None,
                    }),
                });
            }
            manager::Event::Finished => state.over = true,
            _ => {}
        }
    }

    event_created_child!(State, Manager, [
        manager::EVT_WORKSPACE_GROUP_OPCODE => (Group, ()),
        manager::EVT_WORKSPACE_OPCODE => (Handle, ()),
    ]);
}

impl Dispatch<Group, ()> for State {
    fn event(
        state: &mut Self,
        group: &Group,
        event: group::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.settled = false;
        if matches!(event, group::Event::Removed) {
            group.destroy();
            state.groups.retain(|g| g.group != *group);
            return;
        }
        let Some(known) = state.group(group) else {
            return;
        };
        match event {
            group::Event::OutputEnter { output } => known.outputs.push(output),
            group::Event::OutputLeave { output } => known.outputs.retain(|o| *o != output),
            group::Event::WorkspaceEnter { workspace } => known.spaces.push(workspace),
            group::Event::WorkspaceLeave { workspace } => {
                known.spaces.retain(|s| *s != workspace);
            }
            _ => {}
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
        state.settled = false;
        if matches!(event, handle::Event::Removed) {
            handle.destroy();
            for group in &mut state.groups {
                group.spaces.retain(|s| *s != *handle);
            }
            if let Some(at) = state.spaces.iter().position(|s| s.handle == *handle) {
                let id = state.spaces.remove(at).id;
                lock(&state.live).handles.retain(|(other, _)| *other != id);
            }
            return;
        }
        let Some(space) = state.space(handle) else {
            return;
        };
        match event {
            handle::Event::Name { name } => Arc::make_mut(&mut space.now).name = name.into(),
            handle::Event::Coordinates { coordinates } => {
                space.coordinates.clear();
                space.coordinates.extend(words(&coordinates));
            }
            handle::Event::State {
                state: WEnum::Value(is),
            } => {
                let now = Arc::make_mut(&mut space.now);
                now.active = is.contains(handle::State::Active);
                now.urgent = is.contains(handle::State::Urgent);
                now.hidden = is.contains(handle::State::Hidden);
            }
            _ => {}
        }
    }
}
