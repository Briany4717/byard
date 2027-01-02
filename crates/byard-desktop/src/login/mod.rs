//! `Login`: whether a password is the one of the person who is here, for a lock
//! screen.
//!
//! PAM says so, which is what every program that asks for the password of a
//! person goes through: it knows of fingerprints, of homes that are encrypted
//! and of too many wrong tries.

use byard_macro::byard_controller;

use crate::ServiceError;

#[cfg(target_os = "linux")]
mod pam;

/// Whether a password is the one of the person who is here.
#[byard_controller]
#[derive(Clone, Copy, Debug, Default)]
pub struct Login;

#[byard_controller(needs("processes"))]
#[cfg_attr(
    not(target_os = "linux"),
    allow(clippy::unused_async, reason = "the shape of the one that answers")
)]
impl Login {
    /// Ends well when `password` is the one of the person whose session this
    /// is, and with `denied` when it is not. Anything else that keeps it from
    /// being checked is `refused`.
    ///
    /// A wrong one takes a while to be told so, a couple of seconds on most
    /// systems.
    #[byard(deadline = "60s")]
    async fn check(&self, #[byard(secret)] password: String) -> Result<(), ServiceError> {
        #[cfg(target_os = "linux")]
        {
            let password = zeroize::Zeroizing::new(password);
            let checked = tokio::task::spawn_blocking(move || pam::check(&password)).await;
            checked.unwrap_or_else(|e| Err(ServiceError::refused(e.to_string())))
        }
        #[cfg(not(target_os = "linux"))]
        {
            drop(password);
            Err(ServiceError::unsupported(
                "the password of a person is not checked on this system",
            ))
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
