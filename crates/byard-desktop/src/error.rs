//! What a call to a service ends with when it does not end well (RFC-0083 §4).

use std::fmt;

use byard_macro::HostError;

/// The error of every method of every service, besides the kinds Byard answers
/// any call with (`bad_argument`, `timed_out` and the others of RFC-0080).
#[derive(Clone, Debug, PartialEq, Eq, HostError)]
pub enum ServiceError {
    /// What is behind the service is not running.
    #[host(message = "`{service}` is not running")]
    Unavailable {
        /// What did not answer.
        service: String,
    },
    /// This system has no such thing.
    #[host(message = "{what}")]
    Unsupported {
        /// What is missing, in words.
        what: String,
    },
    /// The manifest does not allow it, or the system refused.
    #[host(message = "{what}")]
    Denied {
        /// What was refused and the line that would allow it, in words.
        what: String,
    },
    /// What the call was about is no longer there. A call with no arms that ends
    /// this way is not reported.
    #[host(message = "`{id}` is gone")]
    Gone {
        /// What it was about.
        id: String,
    },
    /// The other side said no.
    #[host(message = "{reason}")]
    Refused {
        /// Why, in its words.
        reason: String,
    },
    /// A program whose lines were read ended badly.
    #[host(message = "the program ended with code {code}: {stderr}")]
    Exited {
        /// Its exit code, or 128 and the signal that ended it.
        code: i64,
        /// The last 4 KiB of what it wrote on standard error.
        stderr: String,
    },
}

impl ServiceError {
    pub(crate) fn refused(reason: impl Into<String>) -> Self {
        Self::Refused {
            reason: reason.into(),
        }
    }

    pub(crate) fn denied(what: impl Into<String>) -> Self {
        Self::Denied { what: what.into() }
    }

    pub(crate) fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }
}

/// The same words as the `message` a view is given.
impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable { service } => write!(f, "`{service}` is not running"),
            Self::Unsupported { what } | Self::Denied { what } => f.write_str(what),
            Self::Gone { id } => write!(f, "`{id}` is gone"),
            Self::Refused { reason } => f.write_str(reason),
            Self::Exited { code, stderr } => {
                write!(f, "the program ended with code {code}: {stderr}")
            }
        }
    }
}

impl std::error::Error for ServiceError {}
