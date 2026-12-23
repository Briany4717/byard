//! `Bluetooth`: adapter radio state, paired/visible devices, battery levels,
//! and connect/disconnect control via `BlueZ` (RFC-0083 §7, Q7).
//!
//! One D-Bus monitor per service instance serves every reader of `status()`,
//! `radio()`, and `devices()`.

use std::sync::Arc;

use byard_core::bridge::Stream;
use byard_macro::{IntoHostValue, byard_controller};

use crate::error::ServiceError;
use crate::status::ServiceStatus;

#[cfg(all(unix, not(target_os = "macos")))]
mod dbus;
#[cfg(all(unix, not(target_os = "macos")))]
mod model;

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
    use byard_core::bridge::{Stream, feed};

    use super::BluetoothDevice;
    use crate::error::ServiceError;
    use crate::status::{ServiceState, ServiceStatus};

    #[derive(Clone)]
    pub(super) struct Backend;

    impl Backend {
        pub(super) fn system() -> Self {
            Self
        }

        pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + use<> {
            once(ServiceStatus::plain(ServiceState::Unsupported))
        }

        pub(super) fn radio(&self) -> impl Stream<Item = Option<bool>> + use<> {
            once(None)
        }

        pub(super) fn devices(&self) -> impl Stream<Item = Vec<BluetoothDevice>> + use<> {
            once(Vec::new())
        }

        pub(super) async fn set_radio(&self, _on: bool) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported("BlueZ is only on Linux"))
        }

        pub(super) async fn connect(&self, _id: String) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported("BlueZ is only on Linux"))
        }

        pub(super) async fn disconnect(&self, _id: String) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported("BlueZ is only on Linux"))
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

/// A Bluetooth device reported by `BlueZ`.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct BluetoothDevice {
    /// Stable identifier derived from the device address.
    pub id: String,
    /// Cleaned display name (`Alias`, falling back to `Name`, then `Address`).
    pub name: String,
    /// Icon name prefixed with `"icon:"`, or empty when `BlueZ` reports none.
    pub icon: String,
    /// Whether the device is currently connected.
    pub connected: bool,
    /// Whether the device is paired with an adapter.
    pub paired: bool,
    /// Battery charge fraction in `0.0..=1.0`, if `org.bluez.Battery1` is present.
    pub level: Option<f64>,
}

/// Bluetooth adapter radio control and device list.
#[byard_controller]
#[derive(Clone)]
pub struct Bluetooth {
    backend: Arc<Backend>,
}

impl Default for Bluetooth {
    fn default() -> Self {
        Self {
            backend: Arc::new(Backend::system()),
        }
    }
}

impl Bluetooth {
    /// Connects to a D-Bus daemon at `address`.
    #[cfg(all(test, unix, not(target_os = "macos")))]
    pub(crate) fn on_address(address: impl Into<Arc<str>>) -> Self {
        Self {
            backend: Arc::new(Backend::on_address(address)),
        }
    }
}

#[byard_controller(needs("devices"))]
impl Bluetooth {
    /// Whether `BlueZ` is available and ready.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.backend.status()
    }

    /// Whether any Bluetooth adapter is powered on, or `None` when there is no
    /// adapter.
    #[byard(state)]
    fn radio(&self) -> impl Stream<Item = Option<bool>> {
        self.backend.radio()
    }

    /// Turns all Bluetooth adapters on or off.
    #[byard(deadline = "2s")]
    async fn set_radio(&self, on: bool) -> Result<(), ServiceError> {
        self.backend.set_radio(on).await
    }

    /// Known Bluetooth devices, sorted with connected and paired devices first.
    #[byard(state)]
    fn devices(&self) -> impl Stream<Item = Vec<BluetoothDevice>> {
        self.backend.devices()
    }

    /// Connects a paired Bluetooth device by its `id`.
    #[byard(deadline = "25s")]
    async fn connect(&self, id: String) -> Result<(), ServiceError> {
        self.backend.connect(id).await
    }

    /// Disconnects a Bluetooth device by its `id`.
    #[byard(deadline = "2s")]
    async fn disconnect(&self, id: String) -> Result<(), ServiceError> {
        self.backend.disconnect(id).await
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests;
