//! Test support for the inspect protocol's acceptance tests (RFC-0077): an
//! app run as its own process, listed where tools look and attached to, and
//! its window driven by a real press and real typing.
//!
//! [`Inspected`] starts the process with a runtime and data directory of
//! its own, so a test neither sees nor disturbs a session's apps and their
//! saved data, waits for it to list itself, and attaches clients. On Linux
//! and the BSDs, `Inspected::window` finds its X11 window and returns a
//! `Window` that moves the pointer, presses and types through the XTEST
//! extension: the events come from the X server as a person's would, so the
//! app's whole input path runs, the platform layer included.

use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use byard_inspect_protocol::discovery::{self, Discovery};
use byard_inspect_protocol::{
    Client, ClientError, ClientHello, ClientMessage, Element, Feature, Incoming, Mirror,
    MirrorError, ServerMessage,
};

#[cfg(all(unix, not(target_os = "macos")))]
mod x11;
#[cfg(all(unix, not(target_os = "macos")))]
pub use x11::Window;

/// How long a process may take to list itself, or a window to appear: a
/// debug build of an app compiles its views at start.
pub const START: Duration = Duration::from_secs(120);

/// What went wrong.
#[derive(Debug)]
pub enum Error {
    /// The process or its directories could not be set up.
    Io(std::io::Error),
    /// The process exited before it listed itself.
    Exited(std::process::ExitStatus),
    /// Waiting for something took longer than [`START`].
    TimedOut(&'static str),
    /// Attaching to the app failed.
    Client(ClientError),
    /// The display could not be used.
    Display(String),
    /// A character has no key on the display's keyboard map.
    NoKey(char),
    /// The tree the app sent did not apply.
    Mirror(MirrorError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Exited(status) => write!(f, "the app exited before it listed itself ({status})"),
            Self::TimedOut(what) => write!(f, "timed out waiting for {what}"),
            Self::Client(e) => write!(f, "attaching: {e}"),
            Self::Display(e) => write!(f, "the display: {e}"),
            Self::NoKey(c) => write!(f, "no key types {c:?}"),
            Self::Mirror(e) => write!(f, "the tree: {e:?}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ClientError> for Error {
    fn from(e: ClientError) -> Self {
        Self::Client(e)
    }
}

impl From<MirrorError> for Error {
    fn from(e: MirrorError) -> Self {
        Self::Mirror(e)
    }
}

/// How long [`Tool::until`] waits.
pub const WAIT: Duration = Duration::from_secs(60);

/// An attached client and the element tree it mirrors, kept current from
/// every message it reads, as a tool keeps its own.
pub struct Tool {
    /// The connection.
    pub client: Client,
    /// The app's element tree, as of the last message read.
    pub mirror: Mirror,
}

impl Tool {
    /// A tool reading through `client`.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            mirror: Mirror::new(),
        }
    }

    /// Sends `message`.
    ///
    /// # Errors
    ///
    /// When the connection fails.
    pub fn send(&mut self, message: &ClientMessage) -> Result<(), Error> {
        Ok(self.client.send(message)?)
    }

    /// Reads messages, keeping the mirror current, until `found` answers:
    /// it is given each message other than the tree's, and `None` after the
    /// tree changed. A message this version does not know is skipped.
    ///
    /// # Errors
    ///
    /// When the connection fails, the tree does not apply, or nothing
    /// answers within [`WAIT`] (`what` names what was waited for).
    pub fn until<T>(
        &mut self,
        what: &'static str,
        mut found: impl FnMut(&Self, Option<&ServerMessage>) -> Option<T>,
    ) -> Result<T, Error> {
        let start = Instant::now();
        while start.elapsed() < WAIT {
            let message = match self.client.recv() {
                Ok(Incoming::Message(message)) => message,
                Ok(Incoming::Unknown(_)) => continue,
                // The app said nothing more: name what never came.
                Err(ClientError::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    return Err(Error::TimedOut(what));
                }
                Err(e) => return Err(e.into()),
            };
            match message {
                ServerMessage::Tree(tree) => self.mirror.set_tree(tree)?,
                ServerMessage::Ops(ops) => self.mirror.apply(ops)?,
                other => {
                    if let Some(answer) = found(self, Some(&other)) {
                        return Ok(answer);
                    }
                    continue;
                }
            }
            // The tree changed: what is waited for may be in it now.
            if let Some(answer) = found(self, None) {
                return Ok(answer);
            }
        }
        Err(Error::TimedOut(what))
    }

    /// The name of the view whose body draws the element `handle`.
    #[must_use]
    pub fn view_of(&self, handle: u32) -> Option<&str> {
        let element = self.mirror.get(handle)?;
        let instance = self.mirror.instance(element.inst)?;
        self.mirror.name(instance.view)
    }

    /// The kind of the element `handle` (`Text`, `Row`, a native view's
    /// name).
    #[must_use]
    pub fn kind_of(&self, handle: u32) -> Option<&str> {
        self.mirror.name(self.mirror.get(handle)?.kind)
    }

    /// The first element, in tree order, that `pick` accepts.
    #[must_use]
    pub fn find(&self, pick: impl Fn(&Self, &Element<'static>) -> bool) -> Option<u32> {
        self.mirror.walk().find(|e| pick(self, e)).map(|e| e.handle)
    }

    /// The first instance of the view `name`.
    #[must_use]
    pub fn instance(&self, name: &str) -> Option<u32> {
        self.mirror
            .instances()
            .iter()
            .find(|i| self.mirror.name(i.view) == Some(name))
            .map(|i| i.id)
    }

    /// The centre of the element `handle`, in the window's logical pixels.
    #[must_use]
    pub fn centre(&self, handle: u32) -> Option<(f32, f32)> {
        let [x, y, w, h] = self.mirror.get(handle)?.rect;
        Some((x + w / 2.0, y + h / 2.0))
    }

    /// Whether the element `handle` is `ancestor` or inside it.
    #[must_use]
    pub fn is_within(&self, mut handle: u32, ancestor: u32) -> bool {
        while handle != ancestor {
            match self.mirror.get(handle) {
                Some(element) => handle = element.parent,
                None => return false,
            }
        }
        true
    }
}

/// A process this crate started, killed and its directory removed when
/// dropped, however the test ends.
struct Process {
    child: Child,
    /// The process's runtime, temporary and data directory.
    home: PathBuf,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

impl Process {
    /// Where the server lists itself under this process's directory.
    fn listing(&self) -> PathBuf {
        if cfg!(windows) {
            self.home.join("byard").join("run")
        } else {
            self.home.join("byard")
        }
    }

    fn wait_listed(&mut self) -> Result<Discovery, Error> {
        let dir = self.listing();
        let start = Instant::now();
        loop {
            if let Some(found) = discovery::find(&dir, self.child.id()) {
                return Ok(found.discovery);
            }
            if let Some(status) = self.child.try_wait()? {
                return Err(Error::Exited(status));
            }
            if start.elapsed() > START {
                return Err(Error::TimedOut("the app to list itself"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// An app running as its own process, listed where tools look. Killed, and
/// its directory removed, when dropped.
pub struct Inspected {
    process: Process,
    discovery: Discovery,
}

impl Inspected {
    /// Starts `command` with a directory of its own under the system's
    /// temporary directory, named after `label` and this process, as its
    /// runtime, temporary, data and configuration directory, and waits until
    /// it lists itself.
    ///
    /// The window's scale is fixed at 1, so the logical pixels of the tree
    /// the app sends are the window's pixels.
    ///
    /// # Errors
    ///
    /// When the directory cannot be made, the process does not start, it
    /// exits first, or it has not listed itself within [`START`].
    pub fn spawn(mut command: Command, label: &str) -> Result<Self, Error> {
        let home = std::env::temp_dir().join(format!("{label}-{}", std::process::id()));
        if home.exists() {
            std::fs::remove_dir_all(&home)?;
        }
        std::fs::create_dir_all(&home)?;
        #[cfg(unix)]
        std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let child = command
            .env("XDG_RUNTIME_DIR", &home)
            .env("TMPDIR", &home)
            .env("LOCALAPPDATA", &home)
            .env("APPDATA", &home)
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("WINIT_X11_SCALE_FACTOR", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut process = Process { child, home };
        let discovery = process.wait_listed()?;
        Ok(Self { process, discovery })
    }

    /// The process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.process.child.id()
    }

    /// What the app listed.
    #[must_use]
    pub const fn discovery(&self) -> &Discovery {
        &self.discovery
    }

    /// The directory the process was given.
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.process.home
    }

    /// Attaches a client named `name` asking for `features`, which waits at
    /// most a minute for each message.
    ///
    /// # Errors
    ///
    /// When the connection or the handshake fails.
    pub fn attach(&self, name: &str, features: Vec<Feature>) -> Result<Client, Error> {
        let hello = ClientHello::new(name, "0.0.0", features);
        let client = Client::attach(&self.discovery, &hello)?;
        #[cfg(unix)]
        client
            .stream()
            .set_read_timeout(Some(Duration::from_secs(60)))?;
        Ok(client)
    }

    /// The app's window, once it is on screen.
    ///
    /// # Errors
    ///
    /// When the display cannot be opened, or no window of this process is
    /// on screen within [`START`].
    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn window(&self) -> Result<Window, Error> {
        Window::of_process(self.pid())
    }
}
