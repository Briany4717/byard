//! `OpenWindows` and `Workspaces`: what is on the screen that is not this
//! program's (RFC-0083 §8).
//!
//! Both stand on the protocols a compositor offers for it, and say
//! `unsupported` on one that has them not. What no protocol tells (which
//! workspace a window is on, how many windows one has) is nothing until an
//! adapter for a compositor's own socket says it.
//!
//! Each has a connection of its own while something reads it, and none while
//! nothing does.

use std::sync::Arc;

use byard_core::bridge::Stream;
use byard_macro::{IntoHostValue, byard_controller};

use crate::{ServiceError, ServiceStatus};

#[cfg(all(unix, not(target_os = "macos")))]
mod hyprland;
#[cfg(all(unix, not(target_os = "macos")))]
mod spaces;
#[cfg(all(unix, not(target_os = "macos")))]
mod toplevels;
#[cfg(all(unix, not(target_os = "macos")))]
mod wire;

/// A window of any program.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a window is each of these or not, and any of them together"
)]
pub struct OpenWindow {
    /// Made for `key`: it is the window's for as long as it is open. What a
    /// person's settings should name is `app_id`.
    pub id: Arc<str>,
    /// The program's id, which `Apps` knows it by.
    pub app_id: Arc<str>,
    /// What the window calls itself now.
    pub title: Arc<str>,
    /// The names of the screens it is on.
    pub screens: Vec<Arc<str>>,
    /// The `id` of the workspace it is on, where the compositor says so.
    pub workspace: Option<Arc<str>>,
    /// Whether it has the keyboard.
    pub active: bool,
    /// Whether it is minimised.
    pub minimized: bool,
    /// Whether it is maximised.
    pub maximized: bool,
    /// Whether it is full screen.
    pub fullscreen: bool,
    /// Whether it asks to be looked at.
    pub urgent: bool,
}

/// A workspace of the compositor.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a workspace is each of these or not, and any of them together"
)]
pub struct Workspace {
    /// Made for `key`: it is the workspace's for as long as it exists. What a
    /// person's settings should name is `name`.
    pub id: Arc<str>,
    /// What it is called.
    pub name: Arc<str>,
    /// The name of the screen it belongs to, when it belongs to one.
    pub screen: Option<Arc<str>>,
    /// Whether it is the one its screen shows.
    pub active: bool,
    /// Whether it is the one the keyboard is in, where the compositor says so.
    pub focused: Option<bool>,
    /// Whether a window in it asks to be looked at.
    pub urgent: bool,
    /// Whether the compositor asks not to show it in a list.
    pub hidden: bool,
    /// How many windows it has, where the compositor says so.
    pub windows: Option<i64>,
}

/// The windows of every program.
#[byard_controller]
#[derive(Clone, Default)]
pub struct OpenWindows {
    shared: Arc<system::Windows>,
}

#[byard_controller(needs("processes"))]
#[allow(
    clippy::unused_async,
    reason = "a request is written and not waited for, and a method is async"
)]
impl OpenWindows {
    /// Whether it can be used, and if not, why.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.shared.status()
    }

    /// Every window of every program, in the order they were opened.
    #[byard(state)]
    fn list(&self) -> impl Stream<Item = Vec<OpenWindow>> {
        self.shared.list()
    }

    /// The window that has the keyboard, or nothing.
    #[byard(state)]
    fn active(&self) -> impl Stream<Item = Option<OpenWindow>> {
        self.shared.active()
    }

    /// Brings a window forward.
    async fn activate(&self, id: String) -> Result<(), ServiceError> {
        self.shared.ask(id, system::Ask::Activate)
    }

    /// Asks a window to close.
    async fn close(&self, id: String) -> Result<(), ServiceError> {
        self.shared.ask(id, system::Ask::Close)
    }

    /// Minimises a window, or brings it back.
    async fn minimize(&self, id: String, on: bool) -> Result<(), ServiceError> {
        self.shared.ask(id, system::Ask::Minimize(on))
    }

    /// Maximises a window, or restores it.
    async fn maximize(&self, id: String, on: bool) -> Result<(), ServiceError> {
        self.shared.ask(id, system::Ask::Maximize(on))
    }

    /// Makes a window full screen, or stops.
    async fn fullscreen(&self, id: String, on: bool) -> Result<(), ServiceError> {
        self.shared.ask(id, system::Ask::Fullscreen(on))
    }
}

/// The workspaces of the compositor.
#[byard_controller]
#[derive(Clone, Default)]
pub struct Workspaces {
    shared: Arc<system::Spaces>,
}

#[byard_controller(needs("processes"))]
impl Workspaces {
    /// Whether it can be used, and if not, why.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.shared.status()
    }

    /// Every workspace, in the compositor's order.
    #[byard(state)]
    fn list(&self) -> impl Stream<Item = Vec<Workspace>> {
        self.shared.list()
    }

    /// Goes to one.
    async fn activate(&self, id: String) -> Result<(), ServiceError> {
        self.shared.activate(id).await
    }

    /// Moves a window to one, without going there.
    async fn send(&self, window: String, id: String) -> Result<(), ServiceError> {
        self.shared.send(window, id).await
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
impl OpenWindows {
    /// The windows of the compositor of `session`.
    fn of(session: wire::Session) -> Self {
        Self {
            shared: Arc::new(system::Windows::of(session)),
        }
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
impl Workspaces {
    /// The workspaces of the compositor of `session`.
    fn of(session: wire::Session) -> Self {
        Self {
            shared: Arc::new(system::Spaces::of(session)),
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod system {
    pub(super) use super::spaces::Spaces;
    pub(super) use super::toplevels::{Ask, Windows};
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
mod system {
    use byard_core::bridge::{Stream, feed};

    use super::{OpenWindow, Workspace};
    use crate::{ServiceError, ServiceState, ServiceStatus};

    fn unsupported() -> ServiceError {
        ServiceError::unsupported("the windows of other programs are not told on this system")
    }

    /// A stream of one value, which stays as it is.
    fn only<T: Send + 'static>(value: T) -> impl Stream<Item = T> + Send {
        feed(|tx| async move {
            if tx.send(value).await.is_ok() {
                std::future::pending::<()>().await;
            }
        })
    }

    fn status() -> impl Stream<Item = ServiceStatus> + Send {
        only(ServiceStatus {
            message: unsupported().to_string(),
            ..ServiceStatus::plain(ServiceState::Unsupported)
        })
    }

    #[derive(Clone, Copy)]
    pub(super) enum Ask {
        Activate,
        Close,
        Minimize(bool),
        Maximize(bool),
        Fullscreen(bool),
    }

    #[derive(Default)]
    pub(super) struct Windows;

    #[allow(clippy::unused_self, reason = "the shape of the one that answers")]
    impl Windows {
        pub fn status(&self) -> impl Stream<Item = ServiceStatus> + Send + use<> {
            status()
        }

        pub fn list(&self) -> impl Stream<Item = Vec<OpenWindow>> + Send + use<> {
            only(Vec::new())
        }

        pub fn active(&self) -> impl Stream<Item = Option<OpenWindow>> + Send + use<> {
            only(None)
        }

        pub fn ask(&self, _id: String, ask: Ask) -> Result<(), ServiceError> {
            match ask {
                Ask::Activate | Ask::Close => {}
                Ask::Minimize(_on) | Ask::Maximize(_on) | Ask::Fullscreen(_on) => {}
            }
            Err(unsupported())
        }
    }

    #[derive(Default)]
    pub(super) struct Spaces;

    #[allow(clippy::unused_self, reason = "the shape of the one that answers")]
    impl Spaces {
        pub fn status(&self) -> impl Stream<Item = ServiceStatus> + Send + use<> {
            status()
        }

        pub fn list(&self) -> impl Stream<Item = Vec<Workspace>> + Send + use<> {
            only(Vec::new())
        }

        pub fn activate(&self, _id: String) -> std::future::Ready<Result<(), ServiceError>> {
            std::future::ready(Err(unsupported()))
        }

        pub fn send(
            &self,
            _window: String,
            _id: String,
        ) -> std::future::Ready<Result<(), ServiceError>> {
            std::future::ready(Err(unsupported()))
        }
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
pub(crate) mod tests;
