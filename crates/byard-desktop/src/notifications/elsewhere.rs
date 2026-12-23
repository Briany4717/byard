//! macOS and Windows show the notifications themselves, and no program can
//! take their place (RFC-0083 §14).

use std::future::{Ready, pending, ready};

use byard_core::bridge::{Stream, feed};
use byard_project::desktop::NotificationsConfig;

use super::Notification;
use crate::{ServiceError, ServiceState, ServiceStatus};

fn unsupported() -> ServiceError {
    ServiceError::unsupported("this system shows the notifications itself")
}

pub(super) struct Server;

// As the one there is on Linux, so that who calls it does not ask which it is.
#[allow(
    clippy::unused_self,
    clippy::needless_pass_by_value,
    reason = "it has the methods of the one there is on Linux"
)]
impl Server {
    pub fn new(_: NotificationsConfig, _: &str) -> Self {
        Self
    }

    pub fn status(&self) -> impl Stream<Item = ServiceStatus> + use<> {
        feed(|tx| async move {
            let _ = tx
                .send(ServiceStatus::plain(ServiceState::Unsupported))
                .await;
            pending::<()>().await;
        })
    }

    pub fn list(&self) -> impl Stream<Item = Vec<Notification>> + use<> {
        feed(|_| pending())
    }

    pub fn dismiss(&self, _: String) -> Result<(), ServiceError> {
        Err(unsupported())
    }

    pub fn dismiss_all(&self) -> Result<(), ServiceError> {
        Err(unsupported())
    }

    pub fn invoke(&self, _: String, _: String) -> Ready<Result<(), ServiceError>> {
        ready(Err(unsupported()))
    }

    pub fn reply(&self, _: String, _: String) -> Ready<Result<(), ServiceError>> {
        ready(Err(unsupported()))
    }

    pub fn hold(&self, _: String, _: bool) -> Result<(), ServiceError> {
        Err(unsupported())
    }
}
