//! `Network`: network state, Wi-Fi list, join/leave, and radio control via
//! `NetworkManager` (RFC-0083 §7).
//!
//! One D-Bus monitor per service instance serves every reader of `status()`,
//! `connection()`, `wifi()`, and `radio()`. Active Wi-Fi scanning runs only
//! while at least one `wifi()` stream is open, and stops immediately when the
//! last one closes.

use std::sync::Arc;
use std::time::Duration;

use byard_core::bridge::Stream;
use byard_macro::{IntoHostValue, byard_controller};

use crate::error::ServiceError;
use crate::status::ServiceStatus;

#[cfg(all(unix, not(target_os = "macos")))]
mod model;

#[cfg(all(unix, not(target_os = "macos")))]
mod sync;

#[cfg(all(unix, not(target_os = "macos")))]
mod dbus;

#[cfg(all(unix, not(target_os = "macos")))]
use dbus::Backend;

#[cfg(not(all(unix, not(target_os = "macos"))))]
#[allow(
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    clippy::unused_self,
    reason = "what answers `unsupported` has the shape of what answers"
)]
mod unsupported {
    use std::time::Duration;

    use byard_core::bridge::{Stream, feed};

    use super::{Connection, WifiNetwork};
    use crate::error::ServiceError;
    use crate::status::{ServiceState, ServiceStatus};

    #[derive(Clone)]
    pub(super) struct Backend;

    impl Backend {
        pub(super) fn system(_scan_interval: Duration) -> Self {
            Self
        }

        pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + use<> {
            once(ServiceStatus::plain(ServiceState::Unsupported))
        }

        pub(super) fn connection(&self) -> impl Stream<Item = Option<Connection>> + use<> {
            once(None)
        }

        pub(super) fn wifi(&self) -> impl Stream<Item = Vec<WifiNetwork>> + use<> {
            once(Vec::new())
        }

        pub(super) fn radio(&self) -> impl Stream<Item = Option<bool>> + use<> {
            once(None)
        }

        pub(super) async fn join(
            &self,
            _id: String,
            _password: Option<String>,
        ) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported("NetworkManager is only on Linux"))
        }

        pub(super) async fn leave(&self, _id: String) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported("NetworkManager is only on Linux"))
        }

        pub(super) async fn set_radio(&self, _on: bool) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported("NetworkManager is only on Linux"))
        }
    }

    fn once<T: Send + 'static>(value: T) -> impl Stream<Item = T> + use<T> {
        feed(move |tx| async move {
            let _ = tx.send(value).await;
            std::future::pending::<()>().await;
        })
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
use unsupported::Backend;

/// Default interval between `RequestScan` calls while a `wifi()` stream is open.
const DEFAULT_SCAN_INTERVAL: Duration = Duration::from_secs(30);

/// How far the active connection can reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoHostValue)]
pub enum Reach {
    /// No network connectivity.
    None,
    /// Connected to a local network or subnet only.
    Local,
    /// Behind a captive portal.
    Portal,
    /// Full internet connectivity.
    Internet,
}

/// The active primary network connection.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct Connection {
    /// Link kind such as `"wifi"`, `"ethernet"`, `"cellular"`, or `"vpn"`.
    pub kind: String,
    /// Cleaned human-readable name (SSID for Wi-Fi, profile ID otherwise).
    pub name: String,
    /// Signal bars in `0..=4` (always `4` for connected non-Wi-Fi links).
    pub bars: i64,
    /// Reachability reported by `NetworkManager`.
    pub reach: Reach,
    /// Whether the primary connection or another active connection is a VPN.
    pub vpn: bool,
}

/// A visible Wi-Fi network, deduplicated across access points.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct WifiNetwork {
    /// Stable identifier derived from security class and cleaned SSID.
    pub id: String,
    /// Cleaned SSID.
    pub name: String,
    /// Signal bars in `0..=4`.
    pub bars: i64,
    /// Whether the network requires authentication.
    pub secure: bool,
    /// Whether a saved connection profile exists for this network.
    pub known: bool,
    /// Whether this network is currently active.
    pub active: bool,
}

/// Network status, Wi-Fi networks, and radio control.
#[byard_controller]
#[derive(Clone)]
pub struct Network {
    backend: Arc<Backend>,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            backend: Arc::new(Backend::system(DEFAULT_SCAN_INTERVAL)),
        }
    }
}

impl Network {
    /// Connects to a D-Bus daemon at `address` with a custom scan interval.
    #[cfg(all(test, unix, not(target_os = "macos")))]
    pub(crate) fn on_address(address: impl Into<Arc<str>>, scan_interval: Duration) -> Self {
        Self {
            backend: Arc::new(Backend::on_address(address, scan_interval)),
        }
    }
}

#[byard_controller(needs("network"))]
impl Network {
    /// Whether `NetworkManager` is available and ready.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.backend.status()
    }

    /// The primary active connection, or `None` when disconnected.
    #[byard(state)]
    fn connection(&self) -> impl Stream<Item = Option<Connection>> {
        self.backend.connection()
    }

    /// Visible Wi-Fi networks. Active scanning runs while at least one reader
    /// holds this stream.
    #[byard(state)]
    fn wifi(&self) -> impl Stream<Item = Vec<WifiNetwork>> {
        self.backend.wifi()
    }

    /// Joins a Wi-Fi network by its `id`, optionally supplying or updating its
    /// password.
    #[byard(deadline = "25s")]
    async fn join(
        &self,
        id: String,
        #[byard(secret)] password: Option<String>,
    ) -> Result<(), ServiceError> {
        self.backend.join(id, password).await
    }

    /// Disconnects an active connection by network `id` or connection name.
    #[byard(deadline = "2s")]
    async fn leave(&self, id: String) -> Result<(), ServiceError> {
        self.backend.leave(id).await
    }

    /// Whether the Wi-Fi radio is enabled, or `None` if there is no Wi-Fi
    /// device.
    #[byard(state)]
    fn radio(&self) -> impl Stream<Item = Option<bool>> {
        self.backend.radio()
    }

    /// Turns the Wi-Fi radio on or off.
    #[byard(deadline = "2s")]
    async fn set_radio(&self, on: bool) -> Result<(), ServiceError> {
        self.backend.set_radio(on).await
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests;
