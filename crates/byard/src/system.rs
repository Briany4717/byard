//! The native half of the `System` capability (RFC-0073 §5, §6): what an app
//! has with the `system` feature on, and `byard run` whatever the features
//! are, since it is the program of every project with no Rust.
//!
//! All of it is reached through the pointers of [`Parts`] and nowhere else, so
//! a program that never takes them links nothing of what they do.

use byard_platform::{ShellHost, WinitHost};

#[cfg(any(feature = "system", feature = "cli"))]
mod parts {
    use byard_platform::single_instance::{self, Claim, InstanceLock};

    use super::{ShellHost, WinitHost};

    /// That this is the first instance of an app, and where the next ones
    /// leave their arguments.
    pub(crate) type Lock = InstanceLock;

    #[derive(Clone, Copy)]
    pub(crate) struct Parts {
        claim: fn(&str, &[String]) -> Claim,
        shell: fn(ShellHost, Option<Lock>) -> ShellHost,
        window: fn(WinitHost, Option<Lock>) -> WinitHost,
    }

    impl Parts {
        pub(crate) const ALL: Self = Self {
            claim: single_instance::claim,
            shell: |host, lock| match lock {
                Some(lock) => host.with_system_bridge().with_single_instance(lock),
                None => host.with_system_bridge(),
            },
            window: |host, lock| match lock {
                Some(lock) => host.with_system_bridge().with_single_instance(lock),
                None => host.with_system_bridge(),
            },
        };

        /// Claims to be the first instance of the app `id`, or leaves this
        /// process's arguments to the one that is and gives nothing.
        pub(crate) fn claim(self, id: &str) -> Option<Lock> {
            let args: Vec<String> = std::env::args().skip(1).collect();
            match (self.claim)(id, &args) {
                Claim::Forwarded => None,
                Claim::Primary(lock) => Some(lock),
            }
        }

        pub(crate) fn shell(self, host: ShellHost, lock: Option<Lock>) -> ShellHost {
            (self.shell)(host, lock)
        }

        pub(crate) fn window(self, host: WinitHost, lock: Option<Lock>) -> WinitHost {
            (self.window)(host, lock)
        }
    }
}

#[cfg(not(any(feature = "system", feature = "cli")))]
mod parts {
    use std::convert::Infallible;

    use super::{ShellHost, WinitHost};

    /// Nothing in this build makes one.
    pub(crate) type Lock = Infallible;

    /// Nothing in this build makes one.
    #[derive(Clone, Copy)]
    pub(crate) struct Parts(Infallible);

    impl Parts {
        pub(crate) fn claim(self, _id: &str) -> Option<Lock> {
            match self.0 {}
        }

        pub(crate) fn shell(self, _host: ShellHost, _lock: Option<Lock>) -> ShellHost {
            match self.0 {}
        }

        pub(crate) fn window(self, _host: WinitHost, _lock: Option<Lock>) -> WinitHost {
            match self.0 {}
        }
    }
}

pub(crate) use parts::{Lock, Parts};

/// What an app has by itself.
#[cfg(feature = "system")]
pub(crate) const OF_AN_APP: Option<Parts> = Some(Parts::ALL);
/// What an app has by itself.
#[cfg(not(feature = "system"))]
pub(crate) const OF_AN_APP: Option<Parts> = None;
