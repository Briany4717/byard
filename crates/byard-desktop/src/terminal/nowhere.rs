//! A system whose terminals this does not know how to open.

use alacritty_terminal::vte::ansi::Processor;
use tokio::sync::mpsc::UnboundedReceiver;

use super::Allowed;
use super::session::{Attended, Begin, Order};
use crate::ServiceError;

/// A program that runs in a terminal, of which there are none.
pub(super) enum Running {}

pub(super) fn run(_: &Begin, _: &Allowed) -> Result<Running, ServiceError> {
    Err(ServiceError::Unsupported {
        what: String::from("a `TerminalView` runs its program on Linux and macOS"),
    })
}

impl Running {
    pub async fn follow(
        self,
        _: &Attended,
        _: &mut Processor,
        _: &mut UnboundedReceiver<Order>,
    ) -> Option<i64> {
        match self {}
    }
}
