//! The notifications of every program, shown by the shell (RFC-0083 §6).
//!
//! `System.notify` sends one and has nothing to do with this: here the program
//! is the server the others send theirs to, as the freedesktop specification
//! 1.3 has it.

use std::sync::Arc;

use byard_core::bridge::Stream;
use byard_macro::{IntoHostValue, byard_controller};
use byard_project::desktop::NotificationsConfig;

use crate::{ServiceError, ServiceStatus};

#[cfg(all(test, target_os = "linux"))]
mod burst;
#[cfg(target_os = "linux")]
mod looks;
#[cfg(target_os = "linux")]
mod message;
#[cfg_attr(not(target_os = "linux"), path = "elsewhere.rs")]
mod server;
#[cfg(target_os = "linux")]
mod shelf;
#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(target_os = "linux")]
mod text;

use server::Server;

/// What a program told the person. Every text in it is what that program says,
/// its own name too.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct Notification {
    /// Its number, kept when its sender replaces it.
    pub id: String,
    /// The program, as it calls itself.
    pub app: String,
    /// The program's desktop file without `.desktop`, when it says it.
    pub app_id: Option<String>,
    /// The program's icon, for `Image`. Empty when it has none.
    pub icon: String,
    /// The picture of the message, for `Image`: a face, a cover.
    pub image: Option<String>,
    /// What it is about, in one line.
    pub summary: String,
    /// The message, as plain text.
    pub body: String,
    /// How much it matters.
    pub urgency: Urgency,
    /// What kind it is, as `email.arrived`.
    pub category: String,
    /// The buttons it has.
    pub actions: Vec<NotificationAction>,
    /// When it came, in local time: `2026-12-22T14:30:05`.
    pub at: String,
    /// Whether it is new enough to pop up.
    pub fresh: bool,
    /// How far something is, from 0 to 1: a download, the volume.
    pub progress: Option<f64>,
    /// What a field for an answer says while it is empty, when it takes one.
    pub reply: Option<String>,
}

/// A button of a notification.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct NotificationAction {
    /// What `invoke` takes.
    pub id: String,
    /// What the button says.
    pub label: String,
    /// Its icon, for `Image`, when its program would have one there.
    pub icon: Option<String>,
}

/// How much a notification matters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, IntoHostValue)]
pub enum Urgency {
    /// It can wait.
    Low,
    /// Most are.
    #[default]
    Normal,
    /// It stays until a person has seen to it.
    Critical,
}

/// The notifications of every program. Only one program of a session shows
/// them, and `status()` says whether it is this one.
#[byard_controller]
#[derive(Clone)]
pub struct Notifications {
    server: Arc<Server>,
}

impl Notifications {
    /// The service of the app `app_id`, which is the name it gives to the
    /// programs that ask who shows their notifications.
    #[must_use]
    pub fn new(config: NotificationsConfig, app_id: &str) -> Self {
        Self {
            server: Arc::new(Server::new(config, app_id)),
        }
    }

    /// One on a bus of its own, with presses that give `token`.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn private(
        config: NotificationsConfig,
        address: String,
        token: fn() -> Option<String>,
    ) -> Self {
        Self {
            server: Arc::new(Server::private(config, "desk", address, token)),
        }
    }
}

#[byard_controller(needs("processes"))]
impl Notifications {
    /// Whether the notifications come here, and if not, why.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.server.status()
    }

    /// Every notification that has not been put away, the newest first. They
    /// come while this is read: keep it open for as long as the shell runs.
    #[byard(state)]
    fn list(&self) -> impl Stream<Item = Vec<Notification>> {
        self.server.list()
    }

    /// Puts one away, as the person who read it.
    #[byard(complete)]
    fn dismiss(&self, id: String) -> Result<(), ServiceError> {
        self.server.dismiss(id)
    }

    /// Puts them all away.
    #[byard(complete)]
    fn dismiss_all(&self) -> Result<(), ServiceError> {
        self.server.dismiss_all()
    }

    /// Runs one of its actions. `default` is the one of a click on the card,
    /// and does nothing when it has none.
    #[byard(complete, deadline = "2s")]
    async fn invoke(&self, id: String, action: String) -> Result<(), ServiceError> {
        self.server.invoke(id, action).await
    }

    /// Answers a message where it is.
    #[byard(complete, deadline = "2s")]
    async fn reply(&self, id: String, text: String) -> Result<(), ServiceError> {
        self.server.reply(id, text).await
    }

    /// Keeps one fresh while the pointer is on it.
    #[byard(complete)]
    fn hold(&self, id: String, on: bool) -> Result<(), ServiceError> {
        self.server.hold(id, on)
    }
}
