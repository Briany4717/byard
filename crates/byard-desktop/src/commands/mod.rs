//! `Commands`: what other programs ask of the one that is running (RFC-0083
//! §5), and being the only instance of it (§12).

use std::sync::Arc;

use byard_core::bridge::{HostValue, ItemGuard, Stream, feed};
use byard_macro::{IntoHostValue, byard_controller};

use crate::shared::Sources;
use crate::{ServiceError, ServiceStatus};

mod caller;
mod listeners;
mod server;
mod wire;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

pub use caller::call;
use listeners::Listeners;
pub use system::Instance;

/// One call of a command, from outside the program.
#[derive(Debug, IntoHostValue)]
pub struct Command {
    /// Names the call, for `reply`.
    pub id: String,
    /// The words that came after its name.
    pub args: Vec<String>,
}

/// The commands of the app: `desk --call volume 0.05` reaches `on("volume")`.
#[byard_controller]
#[derive(Clone)]
pub struct Commands {
    shared: Arc<Shared>,
}

struct Shared {
    /// The app they are asked of.
    app: String,
    instance: server::Held,
    listeners: Arc<Listeners>,
    serving: Sources<(), ServiceStatus>,
}

#[byard_controller(needs("processes"), follow = Commands::follow)]
impl Commands {
    /// Whether commands reach this program, and if not, why.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.serving().each(ServiceStatus::clone)
    }

    /// Each call of the command `name`.
    fn on(&self, name: String) -> impl Stream<Item = Command> {
        let this = self.same();
        feed(move |tx| async move {
            // It is served for as long as somebody listens.
            let _serving = this.serving();
            let mut listener = this.shared.listeners.listen(name);
            while let Some(call) = listener.next().await {
                let command = Command {
                    id: call.id().into(),
                    args: call.args(),
                };
                this.shared.listeners.hand(call);
                if tx.send(command).await.is_err() {
                    return;
                }
            }
        })
    }

    /// Answers the call `id`, whose caller prints `text`. The first answer
    /// counts, and one nobody waits for ends with `gone`.
    fn reply(&self, id: String, text: String) -> Result<(), ServiceError> {
        if self.shared.listeners.reply(&id, text) {
            Ok(())
        } else {
            Err(ServiceError::Gone { id })
        }
    }
}

impl Commands {
    /// The service of the app `app`, which other programs call it by.
    #[must_use]
    pub fn new(app: &str) -> Self {
        Self::made(app, server::Held::default())
    }

    /// The service of an app that has shown already that it is the only one.
    #[must_use]
    pub fn of(app: &str, instance: Instance) -> Self {
        Self::made(app, server::Held::with(instance))
    }

    fn made(app: &str, instance: server::Held) -> Self {
        Self {
            shared: Arc::new(Shared {
                app: app.into(),
                instance,
                listeners: Arc::default(),
                serving: Sources::default(),
            }),
        }
    }

    fn same(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Serves the commands for as long as what it returns is there, and a
    /// while longer.
    fn serving(&self) -> crate::shared::Reader<ServiceStatus> {
        let shared = Arc::clone(&self.shared);
        self.shared
            .serving
            .follow((), |say| async move { server::serve(&shared, &say).await })
    }

    /// What tells the caller that a view is done with its call.
    fn follow(&self, method: &str, item: &HostValue) -> Option<ItemGuard> {
        match (method, item.field("id")) {
            ("on", Some(HostValue::Str(id))) => self.shared.listeners.take(id),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
