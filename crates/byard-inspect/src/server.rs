//! Starting and stopping the server (RFC-0077 §1, §9): its thread, its
//! endpoint and its discovery file.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use byard_core::inspect::InspectChannel;
use byard_inspect_protocol::message::ServerHello;
use byard_inspect_protocol::{
    CLIENT_BUFFER, DirError, Discovery, Feature, JSON, MAX_CLIENTS, PROTOCOL, STALLED_AFTER,
    discovery,
};
use tokio::sync::{Notify, oneshot};

use crate::hub::Hub;
use crate::session::{self, Session};
use crate::telemetry::Traces;
use crate::transport::{self, Listener};

/// What this server answers (RFC-0077 §1): the tree, an instance's state,
/// controller calls, telemetry and the trace, writes to a `var` and picking.
const OFFERED: [Feature; 6] = [
    Feature::Tree,
    Feature::State,
    Feature::Calls,
    Feature::Telemetry,
    Feature::Write,
    Feature::Pick,
];
/// What one server allows each client and all of them together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How many clients it takes at once. One more is refused.
    pub max_clients: usize,
    /// How many bytes it holds for one client that is not reading before it
    /// stops sending it changes.
    pub client_buffer: usize,
    /// How long a client may take to finish its handshake, or to read what
    /// it was sent, before it is closed.
    pub stalled_after: Duration,
}

impl Default for Limits {
    /// The protocol's: [`MAX_CLIENTS`], [`CLIENT_BUFFER`] and
    /// [`STALLED_AFTER`].
    fn default() -> Self {
        Self {
            max_clients: MAX_CLIENTS,
            client_buffer: CLIENT_BUFFER,
            stalled_after: STALLED_AFTER,
        }
    }
}

/// What the server says about the app it serves, and where it listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    /// The app's name: in the `hello`, the discovery file and the endpoint's
    /// name.
    pub app: String,
    /// The project's directory.
    pub project: PathBuf,
    /// The entry file, relative to the project, with `/` between its parts.
    pub entry: String,
    /// Where the discovery file and, on Unix, the socket go. `None` is
    /// [`discovery::discovery_dir`], where clients look.
    pub dir: Option<PathBuf>,
    /// What each client is allowed.
    pub limits: Limits,
}

impl ServerConfig {
    /// A server for the app `app` of the project in `project`, whose entry
    /// is `entry`, listening where clients look, with the protocol's limits.
    #[must_use]
    pub fn new(
        app: impl Into<String>,
        project: impl Into<PathBuf>,
        entry: impl Into<String>,
    ) -> Self {
        Self {
            app: app.into(),
            project: project.into(),
            entry: entry.into(),
            dir: None,
            limits: Limits::default(),
        }
    }

    /// Listens in `dir` instead of where clients look: for a test, which
    /// should not show its apps to a Glowjar that is running.
    #[must_use]
    pub fn in_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = Some(dir.into());
        self
    }

    /// Allows each client `limits` instead of the protocol's.
    #[must_use]
    pub const fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
}

/// Why the server did not start. The app runs on without it.
#[derive(Debug)]
pub enum StartError {
    /// This platform has no directory that only the user can open (Windows
    /// without `LOCALAPPDATA`).
    NoDirectory,
    /// The directory exists and someone other than the user could open it,
    /// so a socket in it could be taken over.
    UnsafeDirectory {
        /// The directory.
        path: PathBuf,
        /// What is wrong with it.
        why: &'static str,
    },
    /// Another running server answers on the endpoint this one would take.
    InUse {
        /// The endpoint.
        path: PathBuf,
    },
    /// A file system or pipe operation failed.
    Io {
        /// What the server was doing.
        what: &'static str,
        /// The path it was doing it to.
        path: PathBuf,
        /// The error.
        source: std::io::Error,
    },
    /// The server's thread or its runtime could not be made.
    Thread(std::io::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDirectory => f.write_str(
                "inspect has nowhere to listen: there is no directory only this user can open",
            ),
            Self::UnsafeDirectory { path, why } => {
                write!(f, "inspect will not listen in {}: {why}", path.display())
            }
            Self::InUse { path } => write!(
                f,
                "another inspect server already listens on {}",
                path.display()
            ),
            Self::Io { what, path, source } => {
                write!(f, "inspect could not {what} ({}): {source}", path.display())
            }
            Self::Thread(e) => write!(f, "inspect could not start its thread: {e}"),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Thread(e) => Some(e),
            _ => None,
        }
    }
}

/// How long a closing server gives its clients to read their `bye`.
const BYE_GRACE: Duration = Duration::from_millis(250);

/// How long a change waits for a frame to be presented. An app that is
/// covered, or on another workspace, presents none and still changes.
const UNSEEN_AFTER: Duration = Duration::from_millis(250);

/// A running inspect server. Dropping it says `bye` to every client, stops
/// its thread, and removes its endpoint and discovery file.
#[derive(Debug)]
pub struct InspectServer {
    endpoint: String,
    discovery: PathBuf,
    channel: Arc<InspectChannel>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl InspectServer {
    /// Starts the server for the app whose frame records arrive on
    /// `channel`: makes or checks its directory, listens, writes the
    /// discovery file, and runs on a thread of its own.
    ///
    /// Until a client watches the tree it leaves `channel` alone, so the app
    /// records nothing and its logic thread is never woken for it.
    ///
    /// # Errors
    ///
    /// [`StartError`] when it cannot listen safely or at all.
    pub fn start(config: ServerConfig, channel: Arc<InspectChannel>) -> Result<Self, StartError> {
        let dir = match config.dir {
            Some(dir) => dir,
            None => discovery::discovery_dir().ok_or(StartError::NoDirectory)?,
        };
        discovery::prepare_dir(&dir).map_err(|e| match e {
            DirError::Io { what, source } => StartError::Io {
                what,
                path: dir.clone(),
                source,
            },
            DirError::Unsafe(why) => StartError::UnsafeDirectory {
                path: dir.clone(),
                why,
            },
        })?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .map_err(StartError::Thread)?;
        let pid = std::process::id();
        let stem = discovery::file_stem(&config.app, pid);
        let (listener, endpoint) = {
            // The listener registers with the runtime that will poll it.
            let _entered = runtime.enter();
            transport::bind(&dir, &stem)?
        };
        let found = Discovery {
            protocol: PROTOCOL,
            byard: env!("CARGO_PKG_VERSION").to_owned(),
            app: config.app,
            pid,
            project: config.project.to_string_lossy().into_owned(),
            entry: config.entry,
            endpoint,
        };
        let discovery = found
            .publish(&dir, &stem)
            .map_err(|source| StartError::Io {
                what: "write the discovery file",
                path: dir.join(format!("{stem}.json")),
                source,
            })?;
        let Discovery {
            protocol,
            byard,
            app,
            project,
            entry,
            endpoint,
            ..
        } = found;
        let hello = ServerHello {
            protocol,
            byard,
            app,
            pid,
            project,
            entry,
            encodings: vec![JSON.to_owned()],
            features: OFFERED.to_vec(),
        };

        let traces = Traces::new(&dir, &stem);
        let wake = Arc::new(Notify::new());
        let waker = Arc::clone(&wake);
        channel.set_server_waker(Arc::new(move || waker.notify_one()));
        let (stop, stopped) = oneshot::channel();
        let limits = config.limits;
        let records = Arc::clone(&channel);
        let thread = std::thread::Builder::new()
            .name("byard-inspect".to_owned())
            .spawn(move || {
                // Everything the tasks share lives on this thread only.
                let session = Rc::new(Session {
                    hub: Hub::new(records, limits.max_clients, traces),
                    hello,
                    max_clients: limits.max_clients,
                    client_buffer: limits.client_buffer,
                    stalled_after: limits.stalled_after,
                });
                let local = tokio::task::LocalSet::new();
                local.block_on(&runtime, serve(listener, session, wake, stopped));
            });
        let thread = match thread {
            Ok(thread) => thread,
            Err(e) => {
                channel.clear_server_waker();
                let _ = std::fs::remove_file(&discovery);
                return Err(StartError::Thread(e));
            }
        };
        Ok(Self {
            endpoint,
            discovery,
            channel,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// Where clients connect: the socket's path, or the pipe's name.
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// The discovery file that lists this app.
    #[must_use]
    pub fn discovery_file(&self) -> &Path {
        &self.discovery
    }
}

impl Drop for InspectServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            // The thread may already have stopped; there is nothing to tell.
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            // A panic on the server's thread has been printed already, and
            // the app goes on closing either way.
            let _ = thread.join();
        }
        self.channel.clear_server_waker();
        self.channel.set_active(false);
        let _ = std::fs::remove_file(&self.discovery);
    }
}

/// The server's one task that accepts: it runs a session for each client,
/// hands records to the hub as they arrive, and says `bye` when told to
/// stop.
async fn serve(
    mut listener: Listener,
    session: Rc<Session>,
    wake: Arc<Notify>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut next_id = 0u64;
    // When the change that waits is sent all the same.
    let mut unseen: Option<tokio::time::Instant> = None;
    loop {
        let late = async {
            match unseen {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = &mut stop => break,
            () = wake.notified() => {
                session.hub.on_wake();
                unseen = session.hub.holds_frame().then(|| {
                    unseen.unwrap_or_else(|| tokio::time::Instant::now() + UNSEEN_AFTER)
                });
            }
            () = late => {
                unseen = None;
                session.hub.send_unseen();
            }
            accepted = listener.accept() => match accepted {
                Ok(connection) => {
                    next_id += 1;
                    tokio::task::spawn_local(session::run(
                        connection,
                        next_id,
                        Rc::clone(&session),
                    ));
                }
                // Out of descriptors, or a client that went away during
                // accept: wait a moment rather than spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
        }
    }
    session.hub.close_all();
    let _ = tokio::time::timeout(BYE_GRACE, session.hub.sessions_ended()).await;
}
