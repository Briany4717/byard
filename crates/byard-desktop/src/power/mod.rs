//! `Power`: `UPower` batteries, power profiles, `/sys/class/backlight` brightness
//! with logind `SetBrightness`, and logind session and machine actions
//! (RFC-0083 §7).
//!
//! `battery()` exposes `UPower`'s display device, which aggregates multiple
//! system batteries when present. `devices()` lists peripheral batteries
//! (mice, headsets, and similar devices). `profiles()` follows
//! `power-profiles-daemon` on either the `UPower` or legacy Hadess bus name.
//!
//! Backlights are read directly from `/sys/class/backlight` without polling
//! and written through logind's `SetBrightness`.

use std::sync::Arc;
use std::time::Duration;

use byard_core::bridge::Stream;
use byard_macro::{IntoHostValue, byard_controller};

use crate::{ServiceError, ServiceStatus};

#[cfg(all(unix, not(target_os = "macos")))]
mod backlight;
#[cfg(all(unix, not(target_os = "macos")))]
mod dbus;
#[cfg(all(unix, not(target_os = "macos")))]
mod parse;

/// Charging state of a battery reported by `UPower`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoHostValue)]
pub enum Charge {
    /// The battery is charging.
    Charging,
    /// The battery is discharging.
    Discharging,
    /// The battery is fully charged.
    Full,
    /// Charging or discharging is temporarily paused or pending.
    Holding,
    /// The charging state is unknown or not reported.
    Unknown,
}

/// Public snapshot of a battery or peripheral power device.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct Battery {
    /// Stable device identifier.
    pub id: String,
    /// Human-readable device name.
    pub name: String,
    /// Device kind (for example, `battery`, `mouse`, or `headset`).
    pub kind: String,
    /// Charge level from `0.0` to `1.0`.
    pub level: f64,
    /// Current charging state.
    pub charge: Charge,
    /// Estimated time remaining to empty or full, if known.
    pub left: Option<Duration>,
}

/// Public snapshot of power profiles from `power-profiles-daemon`.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct Profiles {
    /// Name of the currently active profile.
    pub active: String,
    /// All available profile names.
    pub all: Vec<String>,
    /// Reason the active profile is degraded or held back, if any.
    pub held_back: Option<String>,
}

/// Public snapshot of a display backlight under `/sys/class/backlight`.
#[derive(Clone, Debug, PartialEq, IntoHostValue)]
pub struct Backlight {
    /// Backlight directory name under `/sys/class/backlight`.
    pub id: String,
    /// Associated screen connector name, if known.
    pub screen: Option<String>,
    /// Current brightness level from `0.0` to `1.0`.
    pub level: f64,
}

/// System power, battery, backlight, and session control service.
#[byard_controller]
#[derive(Clone)]
pub struct Power {
    inner: Arc<system::Shared>,
}

#[byard_controller(needs("devices"))]
impl Power {
    /// Whether the power service can be used, and if not, why.
    #[byard(state)]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        self.inner.status()
    }

    /// The computer's own battery (`UPower`'s display device), or `none`.
    #[byard(state)]
    fn battery(&self) -> impl Stream<Item = Option<Battery>> {
        self.inner.battery()
    }

    /// The batteries of mice, headsets, and other peripheral devices.
    #[byard(state)]
    fn devices(&self) -> impl Stream<Item = Vec<Battery>> {
        self.inner.devices()
    }

    /// Available and active power profiles, or `none`.
    #[byard(state)]
    fn profiles(&self) -> impl Stream<Item = Option<Profiles>> {
        self.inner.profiles()
    }

    /// Changes the active power profile.
    #[byard(deadline = "2s")]
    async fn set_profile(&self, name: String) -> Result<(), ServiceError> {
        self.inner.set_profile(name).await
    }

    /// Display backlights whose brightness can be changed.
    #[byard(state)]
    fn backlights(&self) -> impl Stream<Item = Vec<Backlight>> {
        self.inner.backlights()
    }

    /// Sets a display backlight's brightness level from `0.0` to `1.0`.
    #[byard(deadline = "2s")]
    async fn set_backlight(&self, id: String, level: f64) -> Result<(), ServiceError> {
        self.inner.set_backlight(id, level).await
    }

    /// Asks the session's lock screen to lock.
    ///
    /// This sends the signal that lock screens listen to and cannot know
    /// whether one is present.
    #[byard(deadline = "2s")]
    async fn lock(&self) -> Result<(), ServiceError> {
        self.inner.lock().await
    }

    /// Ends the current user session.
    #[byard(deadline = "2s")]
    async fn log_out(&self) -> Result<(), ServiceError> {
        self.inner.log_out().await
    }

    /// Suspends the computer.
    #[byard(deadline = "2s")]
    async fn suspend(&self) -> Result<(), ServiceError> {
        self.inner.suspend().await
    }

    /// Hibernates the computer.
    #[byard(deadline = "2s")]
    async fn hibernate(&self) -> Result<(), ServiceError> {
        self.inner.hibernate().await
    }

    /// Restarts the computer.
    #[byard(deadline = "2s")]
    async fn restart(&self) -> Result<(), ServiceError> {
        self.inner.restart().await
    }

    /// Powers off the computer.
    #[byard(deadline = "2s")]
    async fn power_off(&self) -> Result<(), ServiceError> {
        self.inner.power_off().await
    }
}

impl Power {
    /// Creates the service using the system bus and `/sys/class/backlight`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(system::Shared::new()),
        }
    }

    /// Creates the service backed by a specific bus address and backlight
    /// directory for testing.
    #[cfg(all(test, unix, not(target_os = "macos")))]
    #[must_use]
    pub(crate) fn with_bus(bus: crate::dbus::Bus, backlight_root: std::path::PathBuf) -> Self {
        Self {
            inner: Arc::new(system::Shared::with_bus(bus, backlight_root)),
        }
    }

    /// Returns the number of active D-Bus snapshot sources (for tests).
    #[cfg(all(test, unix, not(target_os = "macos")))]
    pub(crate) fn snapshot_sources_running(&self) -> usize {
        self.inner.snapshot_sources_running()
    }

    /// Returns the number of active backlight sources (for tests).
    #[cfg(all(test, unix, not(target_os = "macos")))]
    pub(crate) fn backlight_sources_running(&self) -> usize {
        self.inner.backlight_sources_running()
    }
}

impl Default for Power {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod system {
    use std::path::PathBuf;
    use std::sync::Arc;

    use byard_core::bridge::Stream;

    use super::{Backlight, Battery, Profiles, backlight, dbus};
    use crate::dbus::Bus;
    use crate::{ServiceError, ServiceStatus};

    pub(super) struct Shared {
        inner: Arc<dbus::Shared>,
    }

    impl Shared {
        pub(super) fn new() -> Self {
            Self {
                inner: Arc::new(dbus::Shared::new(
                    Bus::System,
                    PathBuf::from(backlight::DEFAULT_SYSFS_BACKLIGHT),
                )),
            }
        }

        #[cfg(test)]
        pub(super) fn with_bus(bus: Bus, backlight_root: PathBuf) -> Self {
            Self {
                inner: Arc::new(dbus::Shared::new(bus, backlight_root)),
            }
        }

        #[cfg(test)]
        pub(super) fn snapshot_sources_running(&self) -> usize {
            self.inner.snapshot_sources_running()
        }

        #[cfg(test)]
        pub(super) fn backlight_sources_running(&self) -> usize {
            self.inner.backlight_sources_running()
        }

        pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + Send {
            self.inner.status()
        }

        pub(super) fn battery(&self) -> impl Stream<Item = Option<Battery>> + Send {
            self.inner.battery()
        }

        pub(super) fn devices(&self) -> impl Stream<Item = Vec<Battery>> + Send {
            self.inner.devices()
        }

        pub(super) fn profiles(&self) -> impl Stream<Item = Option<Profiles>> + Send {
            self.inner.profiles()
        }

        pub(super) async fn set_profile(&self, name: String) -> Result<(), ServiceError> {
            self.inner.set_profile(name).await
        }

        pub(super) fn backlights(&self) -> impl Stream<Item = Vec<Backlight>> + Send {
            self.inner.backlights()
        }

        pub(super) async fn set_backlight(
            &self,
            id: String,
            level: f64,
        ) -> Result<(), ServiceError> {
            self.inner.set_backlight(id, level).await
        }

        pub(super) async fn lock(&self) -> Result<(), ServiceError> {
            self.inner.lock().await
        }

        pub(super) async fn log_out(&self) -> Result<(), ServiceError> {
            self.inner.log_out().await
        }

        pub(super) async fn suspend(&self) -> Result<(), ServiceError> {
            self.inner.suspend().await
        }

        pub(super) async fn hibernate(&self) -> Result<(), ServiceError> {
            self.inner.hibernate().await
        }

        pub(super) async fn restart(&self) -> Result<(), ServiceError> {
            self.inner.restart().await
        }

        pub(super) async fn power_off(&self) -> Result<(), ServiceError> {
            self.inner.power_off().await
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
    use byard_core::bridge::{Stream, feed};

    use super::{Backlight, Battery, Profiles};
    use crate::{ServiceError, ServiceState, ServiceStatus};

    const UNSUPPORTED: &str = "`Power` is not on this system";

    pub(super) struct Shared;

    impl Shared {
        pub(super) const fn new() -> Self {
            Self
        }

        pub(super) fn status(&self) -> impl Stream<Item = ServiceStatus> + Send {
            feed(|tx| async move {
                let status = ServiceStatus {
                    state: ServiceState::Unsupported,
                    message: String::from(UNSUPPORTED),
                    owner: None,
                };
                if tx.send(status).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) fn battery(&self) -> impl Stream<Item = Option<Battery>> + Send {
            feed(|tx| async move {
                if tx.send(None).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) fn devices(&self) -> impl Stream<Item = Vec<Battery>> + Send {
            feed(|tx| async move {
                if tx.send(Vec::new()).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) fn profiles(&self) -> impl Stream<Item = Option<Profiles>> + Send {
            feed(|tx| async move {
                if tx.send(None).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) async fn set_profile(&self, _name: String) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }

        pub(super) fn backlights(&self) -> impl Stream<Item = Vec<Backlight>> + Send {
            feed(|tx| async move {
                if tx.send(Vec::new()).await.is_ok() {
                    std::future::pending::<()>().await;
                }
            })
        }

        pub(super) async fn set_backlight(
            &self,
            _id: String,
            _level: f64,
        ) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }

        pub(super) async fn lock(&self) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }

        pub(super) async fn log_out(&self) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }

        pub(super) async fn suspend(&self) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }

        pub(super) async fn hibernate(&self) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }

        pub(super) async fn restart(&self) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }

        pub(super) async fn power_off(&self) -> Result<(), ServiceError> {
            Err(ServiceError::unsupported(UNSUPPORTED))
        }
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests;
