//! Why something asked of the bus did not happen.

use std::fmt;
use std::sync::Arc;

/// Why something asked of the bus did not happen.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// There is no bus to speak to, and why.
    NoBus(String),
    /// No answer came before the deadline.
    TimedOut,
    /// The connection, or the subscription, is over, and why.
    Closed(Arc<str>),
    /// The other side answered with an error: its name, and its message for a
    /// person.
    Refused {
        /// The error's name, `org.freedesktop.DBus.Error.ServiceUnknown`.
        name: String,
        /// What the other side says about it. May be empty.
        message: String,
    },
    /// What was to be sent is not something D-Bus can carry, and why.
    Invalid(&'static str),
    /// The answer is larger than this connection reads.
    TooLarge,
    /// The bus has not read what was sent before, and there is too much of it
    /// to add more.
    Busy,
}

impl Error {
    /// The name of the error the other side answered with, if it did.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Refused { name, .. } => Some(name),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBus(why) => write!(f, "there is no D-Bus bus: {why}"),
            Self::TimedOut => f.write_str("no answer came over D-Bus in time"),
            Self::Closed(why) => f.write_str(why),
            Self::Refused { name, message } if message.is_empty() => f.write_str(name),
            Self::Refused { name, message } => write!(f, "{message} ({name})"),
            Self::Invalid(why) => f.write_str(why),
            Self::TooLarge => f.write_str("the answer over D-Bus is too large"),
            Self::Busy => f.write_str("the D-Bus bus is not reading what it is sent"),
        }
    }
}

impl std::error::Error for Error {}

/// Why some bytes are not a message this side takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    /// They break the specification, and how. Whoever sent them cannot be
    /// understood any more, so the connection ends.
    Broken(&'static str),
    /// They are a message, larger than was asked to be read.
    TooLarge,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Broken(why) => why,
            Self::TooLarge => "the message is too large",
        })
    }
}
