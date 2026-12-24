//! macOS and Windows, whose sound is not reached yet (RFC-0083 §14).

use super::{Heard, Shared};
use crate::shared::Say;
use crate::{ServiceError, ServiceState};

const WHY: &str = "`Audio` is only on Linux";

pub(super) struct Place;

impl Place {
    pub const fn of_session() -> Self {
        Self
    }
}

pub(super) async fn serve(shared: &Shared, say: &Say<Heard>) {
    let Place = shared.place;
    let mut asks = shared.asked.lock().await;
    say.tell(Heard::silent(ServiceState::Unsupported, WHY));
    while let Some(ask) = asks.recv().await {
        let _ = ask.answer.send(Err(ServiceError::unsupported(WHY)));
    }
}

#[cfg(test)]
mod tests {
    use byard_core::bridge::HostValue;

    use super::super::Audio;
    use crate::testing::{call, field, kind, open, text};

    #[tokio::test]
    async fn it_says_that_it_is_not_there() {
        let audio = Audio::default();
        let mut status = open(&audio, "status", Vec::new());
        let status = status.next().await.unwrap().unwrap();
        assert_eq!(*field(&status, "state"), text("unsupported"));
        let mut output = open(&audio, "output", Vec::new());
        assert_eq!(output.next().await, Some(Ok(HostValue::Unit)));
        let louder = vec![text("output:one"), HostValue::Float(0.5)];
        let answer = call(&audio, "setVolume", louder).await;
        assert_eq!(kind(&answer.unwrap_err()), "unsupported");
    }
}
