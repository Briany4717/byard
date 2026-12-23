//! `Media`: MPRIS players, active player selection, local playback-position
//! tracking, and validated cover art (RFC-0083 §7, §9, §13).
//!
//! `player()` selects the active player: among playing players, the one that
//! started playing most recently; otherwise the one that played most recently;
//! otherwise the one added first. `playerctld` and its sub-names are ignored.
//!
//! Playback position is queried once per anchor (initial open, playback or
//! track change, rate change, explicit seek, or resume from suspend) and
//! extrapolated locally with monotonic time, waking only on whole seconds while
//! playing. Cover art accepts validated local `file://` files and, only when
//! `[desktop.media] remote_art = true`, size-bounded `https://` images cached
//! in a private directory.

use std::sync::Arc;
use std::time::Duration;

use byard_core::bridge::Stream;
use byard_macro::{IntoHostValue, byard_controller};
use byard_project::desktop::DesktopConfig;

use crate::{ServiceError, ServiceStatus};

#[cfg(all(unix, not(target_os = "macos")))]
mod art;
#[cfg(all(unix, not(target_os = "macos")))]
mod mpris;
#[cfg(all(unix, not(target_os = "macos")))]
mod parse;
#[cfg(all(unix, not(target_os = "macos")))]
mod position;
#[cfg(all(unix, not(target_os = "macos")))]
mod watch;

/// Playback state of an MPRIS player.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoHostValue)]
pub enum Playback {
    /// The player is actively playing media.
    Playing,
    /// Playback is paused.
    Paused,
    /// Playback is stopped.
    Stopped,
}

/// Public snapshot of an MPRIS media player.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct Player {
    /// The player's MPRIS well-known bus name.
    pub id: String,
    /// Human-readable player name (`Identity`, or derived from `id`).
    pub name: String,
    /// Cleaned desktop icon name (`DesktopEntry`), or empty if absent.
    pub icon: String,
    /// Current playback state.
    pub playback: Playback,
    /// Cleaned track title, or empty if absent.
    pub title: String,
    /// Cleaned track artist(s), or empty if absent.
    pub artist: String,
    /// Cleaned album title, or empty if absent.
    pub album: String,
    /// Local path to validated cover art, if available.
    pub art: Option<String>,
    /// Track length, if reported and positive.
    pub length: Option<Duration>,
    /// Player volume clamped to `0.0..=1.5`, if reported and finite.
    pub volume: Option<f64>,
    /// Whether the player supports seeking.
    pub can_seek: bool,
    /// Whether the player can advance to the next track.
    pub can_next: bool,
    /// Whether the player can return to the previous track.
    pub can_previous: bool,
}

/// MPRIS media players on the user's session bus.
#[byard_controller]
#[derive(Clone)]
pub struct Media {
    shared: Arc<system::Shared>,
}

#[byard_controller(needs("processes"))]
impl Media {
    /// Service availability status on the session bus.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.shared.status()
    }

    /// The active player, or `none` when no player is running.
    #[byard(state)]
    fn player(&self) -> impl Stream<Item = Option<Player>> {
        self.shared.player()
    }

    /// All tracked MPRIS players.
    #[byard(state)]
    fn players(&self) -> impl Stream<Item = Vec<Player>> {
        self.shared.players()
    }

    /// Playback position of player `id`, updated locally on whole seconds while
    /// playing.
    #[byard(state)]
    #[allow(
        clippy::needless_pass_by_value,
        reason = "byard_controller passes decoded arguments by value"
    )]
    fn position(&self, id: String) -> impl Stream<Item = Duration> {
        self.shared.position(&id)
    }

    /// Toggles playback (`PlayPause`) on player `id`.
    #[byard(deadline = "2s")]
    async fn toggle(&self, id: String) -> Result<(), ServiceError> {
        self.shared.simple_control(&id, "PlayPause").await
    }

    /// Advances player `id` to the next track (`Next`).
    #[byard(deadline = "2s")]
    async fn next(&self, id: String) -> Result<(), ServiceError> {
        self.shared.simple_control(&id, "Next").await
    }

    /// Returns player `id` to the previous track (`Previous`).
    #[byard(deadline = "2s")]
    async fn previous(&self, id: String) -> Result<(), ServiceError> {
        self.shared.simple_control(&id, "Previous").await
    }

    /// Seeks player `id` to position `to`.
    #[byard(deadline = "2s")]
    async fn seek(&self, id: String, to: Duration) -> Result<(), ServiceError> {
        self.shared.seek(&id, to).await
    }

    /// Asks player `id` to raise its window (`Raise`).
    #[byard(deadline = "2s")]
    async fn raise(&self, id: String) -> Result<(), ServiceError> {
        self.shared.simple_control(&id, "Raise").await
    }
}

impl Media {
    /// Creates the service using the session bus and `[desktop.media]`
    /// settings from `config`.
    #[must_use]
    pub fn new(config: &DesktopConfig) -> Self {
        Self {
            shared: Arc::new(system::Shared::new(config.media_remote_art)),
        }
    }

    /// Creates the service backed by a specific bus address for testing.
    #[cfg(all(test, unix, not(target_os = "macos")))]
    #[must_use]
    pub(crate) fn with_bus(bus: crate::dbus::Bus, remote_art: bool) -> Self {
        Self {
            shared: Arc::new(system::Shared::with_bus(bus, remote_art)),
        }
    }

    /// Number of running snapshot sources (for tests).
    #[cfg(all(test, unix, not(target_os = "macos")))]
    #[must_use]
    pub(crate) fn snapshot_sources_running(&self) -> usize {
        self.shared.snapshot_sources_running()
    }

    /// Number of running position sources (for tests).
    #[cfg(all(test, unix, not(target_os = "macos")))]
    #[must_use]
    pub(crate) fn position_sources_running(&self) -> usize {
        self.shared.position_sources_running()
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod system {
    use std::sync::Arc;
    use std::time::Duration;

    use byard_core::bridge::Stream;

    use super::{Player, mpris};
    use crate::dbus::Bus;
    use crate::{ServiceError, ServiceStatus};

    pub(super) struct Shared(Arc<mpris::Shared>);

    impl Shared {
        pub(super) fn new(remote_art: bool) -> Self {
            Self(Arc::new(mpris::Shared::new(Bus::Session, remote_art)))
        }

        #[cfg(test)]
        pub(super) fn with_bus(bus: Bus, remote_art: bool) -> Self {
            Self(Arc::new(mpris::Shared::new(bus, remote_art)))
        }

        #[cfg(test)]
        pub(super) fn snapshot_sources_running(&self) -> usize {
            self.0.snapshot_sources_running()
        }

        #[cfg(test)]
        pub(super) fn position_sources_running(&self) -> usize {
            self.0.position_sources_running()
        }

        pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + Send {
            self.0.status()
        }

        pub(super) fn player(&self) -> impl Stream<Item = Option<Player>> + Send {
            self.0.player()
        }

        pub(super) fn players(&self) -> impl Stream<Item = Vec<Player>> + Send {
            self.0.players()
        }

        pub(super) fn position(&self, id: &str) -> impl Stream<Item = Duration> + Send + use<> {
            self.0.position(id)
        }

        pub(super) async fn simple_control(
            &self,
            id: &str,
            method: &str,
        ) -> Result<(), ServiceError> {
            self.0.simple_control(id, method).await
        }

        pub(super) async fn seek(&self, id: &str, to: Duration) -> Result<(), ServiceError> {
            self.0.seek(id, to).await
        }
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
#[allow(
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    clippy::unused_self,
    reason = "what answers `unsupported` has the shape of what answers"
)]
mod system {
    use std::time::Duration;

    use byard_core::bridge::{Stream, feed};

    use super::Player;
    use crate::{ServiceError, ServiceState, ServiceStatus};

    const NOT_SUPPORTED: &str = "`Media` is not on this system";

    pub(super) struct Shared;

    impl Shared {
        pub(super) fn new(_remote_art: bool) -> Self {
            Self
        }

        pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + Send {
            feed(|tx| async move {
                let status = ServiceStatus {
                    state: ServiceState::Unsupported,
                    message: String::from(NOT_SUPPORTED),
                    owner: None,
                };
                if tx.send(status).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) fn player(&self) -> impl Stream<Item = Option<Player>> + Send {
            feed(|tx| async move {
                if tx.send(None).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) fn players(&self) -> impl Stream<Item = Vec<Player>> + Send {
            feed(|tx| async move {
                if tx.send(Vec::new()).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) fn position(&self, _id: &str) -> impl Stream<Item = Duration> + Send + use<> {
            feed(|tx| async move {
                let _keep = tx;
                std::future::pending::<()>().await;
            })
        }

        pub(super) async fn simple_control(
            &self,
            _id: &str,
            _method: &str,
        ) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(NOT_SUPPORTED))
        }

        pub(super) async fn seek(&self, _id: &str, _to: Duration) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(NOT_SUPPORTED))
        }
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests;
