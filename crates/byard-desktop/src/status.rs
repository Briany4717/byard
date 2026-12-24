//! Whether a service can be used, said the same way by all of them (RFC-0083
//! §4).

use byard_macro::IntoHostValue;

/// How a service is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoHostValue)]
pub enum ServiceState {
    /// It has not heard yet.
    Starting,
    /// It works.
    Ready,
    /// The program behind it is not running. It waits for it.
    Missing,
    /// Another program has what it wants. It waits in line.
    Taken,
    /// There is no such thing on this system, and there will not be.
    Unsupported,
    /// The system refused.
    Denied,
}

/// What `status()` gives.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct ServiceStatus {
    /// How the service is.
    pub state: ServiceState,
    /// Why, for a person. Empty when there is nothing to say.
    pub message: String,
    /// The program that has what this one wanted, when the state is `taken`.
    pub owner: Option<String>,
}

impl ServiceStatus {
    /// `state`, with nothing more to say about it.
    #[must_use]
    pub const fn plain(state: ServiceState) -> Self {
        Self {
            state,
            message: String::new(),
            owner: None,
        }
    }
}
