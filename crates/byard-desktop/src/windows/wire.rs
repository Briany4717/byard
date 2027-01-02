//! A connection to the compositor, read by a task: no thread waits for it, and
//! nothing wakes while it has nothing to say.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::path::PathBuf;
use std::sync::Arc;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use tokio::io::unix::AsyncFd;
use tokio::sync::watch;
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

use super::hyprland::{self, Desk};

/// How a connection is made.
type Connect = dyn Fn() -> Result<Connection, String> + Send + Sync;

/// The compositor that is read: the one of this session, or one of a test's own.
pub(super) struct Session {
    pub connect: Box<Connect>,
    /// Where its own sockets are, when it is Hyprland.
    pub hyprland: Option<PathBuf>,
}

impl Session {
    /// The one this program runs in.
    pub fn here() -> Self {
        let connect = || Connection::connect_to_env().map_err(|_| NONE.into());
        Self {
            connect: Box::new(connect),
            hyprland: hyprland::sockets(),
        }
    }
}

const NONE: &str = "there is no Wayland compositor";

/// A connection with what it offers, and the queue a state of `S` is told by.
pub(super) struct Wire<S> {
    pub connection: Connection,
    pub globals: GlobalList,
    pub queue: EventQueue<S>,
}

/// The socket, as the runtime watches it. The connection closes it.
struct Socket(Connection);

impl AsRawFd for Socket {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_fd().as_raw_fd()
    }
}

impl AsFd for Socket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl<S> Wire<S>
where
    S: Dispatch<WlRegistry, GlobalListContents> + Send + 'static,
{
    /// Connects and asks what there is, which takes a round trip: on a thread
    /// that may wait for one.
    pub async fn open(session: Arc<Session>) -> Result<Self, String> {
        tokio::task::spawn_blocking(move || {
            let connection = (session.connect)()?;
            let (globals, queue) =
                registry_queue_init::<S>(&connection).map_err(|e| e.to_string())?;
            Ok(Self {
                connection,
                globals,
                queue,
            })
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    }

    /// Hands `state` what the compositor says for as long as it is there, and
    /// calls `told` after each time it said something, or `desk` changed.
    pub async fn read(
        mut self,
        state: &mut S,
        mut desk: watch::Receiver<Desk>,
        mut told: impl FnMut(&mut S, &Desk),
    ) -> io::Result<()> {
        let socket = AsyncFd::new(Socket(self.connection))?;
        let broken = |e: &dyn std::error::Error| io::Error::other(e.to_string());
        loop {
            self.queue.dispatch_pending(state).map_err(|e| broken(&e))?;
            told(state, &desk.borrow_and_update());
            self.queue.flush().map_err(|e| broken(&e))?;
            let mut ready = tokio::select! {
                ready = socket.readable() => ready?,
                // Its other end is held for as long as this is read.
                _ = desk.changed() => continue,
            };
            // Nobody else reads this queue, so there is nothing in it here.
            let Some(reading) = self.queue.prepare_read() else {
                continue;
            };
            match reading.read() {
                // The C library says that there was nothing as it says that what
                // there was is for nobody, so the socket is asked which.
                Ok(0) if waiting(socket.as_fd())? => {}
                Ok(0) => ready.clear_ready(),
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                    ready.clear_ready();
                }
                Err(e) => return Err(broken(&e)),
            }
        }
    }
}

/// Whether something waits to be read in `socket`.
fn waiting(socket: BorrowedFd<'_>) -> io::Result<bool> {
    let mut asked = [PollFd::new(&socket, PollFlags::IN)];
    Ok(poll(&mut asked, Some(&Timespec::default()))? > 0)
}

/// The numbers in an array of the protocol.
pub(super) fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    let word = |word: &[u8]| Some(u32::from_ne_bytes(word.try_into().ok()?));
    bytes.chunks_exact(4).filter_map(word)
}

/// The screens, by the names `screens` gives them.
#[derive(Default)]
pub(super) struct Outputs(Vec<Output>);

struct Output {
    global: u32,
    proxy: WlOutput,
    name: Option<Arc<str>>,
}

/// The version of `wl_output` that says its name.
const NAMED: u32 = 4;

impl Outputs {
    /// Binds the screens there are. One of an older compositor has no name, and
    /// is left out of what is said.
    pub fn bind<S: Dispatch<WlOutput, ()> + 'static>(
        globals: &GlobalList,
        qh: &QueueHandle<S>,
    ) -> Self {
        let mut all = Self::default();
        for global in globals.contents().clone_list() {
            if global.interface == WlOutput::interface().name {
                all.add(globals.registry(), global.name, global.version, qh);
            }
        }
        all
    }

    fn add<S: Dispatch<WlOutput, ()> + 'static>(
        &mut self,
        registry: &WlRegistry,
        global: u32,
        version: u32,
        qh: &QueueHandle<S>,
    ) {
        if version >= NAMED {
            self.0.push(Output {
                global,
                proxy: registry.bind(global, NAMED, qh, ()),
                name: None,
            });
        }
    }

    /// Follows the screens as they come and go.
    pub fn changed<S: Dispatch<WlOutput, ()> + 'static>(
        &mut self,
        registry: &WlRegistry,
        event: &wl_registry::Event,
        qh: &QueueHandle<S>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if *interface == WlOutput::interface().name => {
                self.add(registry, *name, *version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                self.0.retain(|o| {
                    let stays = o.global != *name;
                    if !stays {
                        o.proxy.release();
                    }
                    stays
                });
            }
            _ => {}
        }
    }

    /// Takes what a screen says of itself, and whether its name changed.
    pub fn said(&mut self, output: &WlOutput, event: wl_output::Event) -> bool {
        let wl_output::Event::Name { name } = event else {
            return false;
        };
        let Some(known) = self.0.iter_mut().find(|o| o.proxy == *output) else {
            return false;
        };
        known.name = Some(name.into());
        true
    }

    /// The name of `output`, once it has said it.
    pub fn name(&self, output: &WlOutput) -> Option<&Arc<str>> {
        let known = self.0.iter().find(|o| o.proxy == *output)?;
        known.name.as_ref()
    }
}
