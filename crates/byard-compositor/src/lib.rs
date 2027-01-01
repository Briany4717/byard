//! A Wayland compositor whose windows are views of a Byard app.
//!
//! The app that depends on this is the whole desktop: it draws the windows of
//! other programs with [`ClientSurface`], around them whatever it likes, and one
//! process and one GPU device do all of it. A panel, a launcher or a menu is an
//! element over the windows, and not one more program that talks to the one that
//! draws them.
//!
//! ```rust,ignore
//! fn main() -> Result<(), byard::ByardError> {
//!     let compositor = byard_compositor::Compositor::nested()?;
//!     compositor.install(byard::App::new(env!("CARGO_MANIFEST_DIR"))).run()
//! }
//! ```
//!
//! # Who does what
//!
//! - A thread of its own speaks Wayland, with Smithay, and keeps what the
//!   windows are and where. It draws nothing and has no GPU.
//! - [`ClientSurface`] draws one window, menu or panel of a program from the
//!   buffers it gave, and passes on what a person does on it.
//! - [`ClientScreen`] stands for the screen: its size is the one programs see, and
//!   the keys nobody has in the app are for the window in front.
//! - [`ClientCursor`] draws the pointer a program made itself, and what is being
//!   dragged.
//! - [`ClientWindows`] tells byld what there is, and takes what a person decides.
//!
//! The app's own window is the screen, so a session can be tried inside another. With the
//! feature `console` it can be the only one there is: a second server, whose one program
//! is the app, puts what the app draws on the screens as it is.

#![cfg(target_os = "linux")]

mod arrange;
#[cfg(feature = "console")]
mod console;
mod gpu;
mod host;
mod input;
mod memory;
mod nested;
mod scene;
mod server;
mod view;
mod waits;
mod windows;
mod xdoor;

pub use view::{ClientCursor, ClientScreen, ClientSurface};
pub use windows::{
    ClientWindows, Desktop, HintInfo, LayerInfo, MenuInfo, OutputInfo, ScreenInfo, SpaceInfo,
    WindowInfo,
};

use std::ffi::{OsStr, OsString};
use std::sync::Arc;

use scene::{Request, Scene};

/// Why a compositor did not start.
#[derive(Debug)]
pub struct StartError(String);

impl StartError {
    fn new(what: &str, why: impl std::fmt::Display) -> Self {
        Self(format!("{what}: {why}"))
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the compositor did not start: {}", self.0)
    }
}

impl std::error::Error for StartError {}

/// A compositor that runs, until it is dropped.
pub struct Compositor {
    scene: Arc<Scene>,
    windows: ClientWindows,
    socket: OsString,
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(feature = "console")]
    console: Option<console::Running>,
}

impl Compositor {
    /// Opens a socket for programs and starts to answer them, on a thread of its
    /// own.
    ///
    /// # Errors
    ///
    /// When there is no `XDG_RUNTIME_DIR` to open a socket in, the keyboard the
    /// environment names is not one xkb knows, or the thread does not start.
    pub fn start() -> Result<Self, StartError> {
        Self::called(nested::Names::default())
    }

    /// Like [`start`](Self::start), for an app that runs inside another Wayland
    /// session, in a window of it.
    ///
    /// Whatever the app starts afterwards, by any way, is a program of this
    /// session, while the app's own window stays in the other. The process
    /// becomes itself again for that, with the same arguments and the same id, so
    /// this is the first thing to call in `main`: what was done before is done
    /// twice.
    ///
    /// With the feature `console`, and where there is no session at all, it takes the
    /// screens, the keyboard and the pointers of the computer, and is the session.
    ///
    /// # Errors
    ///
    /// As [`start`](Self::start), when `WAYLAND_DISPLAY` names no session, and when the
    /// screens are not given, which a session manager like logind does.
    pub fn nested() -> Result<Self, StartError> {
        Self::called(nested::enter()?)
    }

    fn called(names: nested::Names) -> Result<Self, StartError> {
        let display = names.display;
        #[cfg(feature = "console")]
        let mut console = names
            .console
            .as_ref()
            .map(|app| {
                let app = app.try_clone();
                let app = app.map_err(|why| StartError::new("the console", why))?;
                console::start(app)
            })
            .transpose()?;
        #[cfg(feature = "console")]
        let outputs = console
            .as_mut()
            .map(|console| std::mem::take(&mut console.outputs));
        #[cfg(not(feature = "console"))]
        let outputs: Option<Vec<OutputInfo>> = None;
        let outputs = outputs
            .filter(|outputs| !outputs.is_empty())
            .unwrap_or_else(|| {
                vec![OutputInfo {
                    name: server::UNNAMED.to_string(),
                    width: 1280,
                    height: 720,
                    ..OutputInfo::default()
                }]
            });
        let server::Started {
            scene,
            desktop,
            socket,
            thread,
        } = server::start(names, outputs)?;
        #[cfg(feature = "console")]
        if let Some(console) = &console {
            console.tell(Arc::clone(&scene));
        }
        let windows = ClientWindows::new(
            Arc::clone(&scene),
            desktop,
            OsString::clone(&socket),
            display,
        );
        Ok(Self {
            scene,
            windows,
            socket,
            thread: Some(thread),
            #[cfg(feature = "console")]
            console,
        })
    }

    /// Whether the screens are its own, and not a window in another session.
    #[must_use]
    pub fn is_console(&self) -> bool {
        #[cfg(feature = "console")]
        return self.console.is_some();
        #[cfg(not(feature = "console"))]
        false
    }

    /// What a program connects to, as `WAYLAND_DISPLAY` says it.
    #[must_use]
    pub fn socket(&self) -> &OsStr {
        &self.socket
    }

    /// Gives `app` the views and the controller of this compositor.
    #[must_use]
    pub fn install(&self, app: byard::App) -> byard::App {
        app.native_view::<ClientSurface>()
            .native_view::<ClientScreen>()
            .native_view::<ClientCursor>()
            .share(Arc::clone(&self.scene))
            .wayland(host::Host::new(Arc::clone(&self.scene)))
            .provide(ClientWindows::clone(&self.windows))
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        self.scene.send(Request::Stop);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("byard: the compositor's thread ended in a panic");
        }
    }
}
