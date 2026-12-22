//! What a controller offers, written down (RFC-0080 §2 to §4).
//!
//! It has two forms. The [`Descriptor`] is the one `#[byard_controller]`
//! writes: a constant, built by the compiler, that costs an app nothing until
//! something asks for it. The [`Interface`] is the one that is compared and
//! saved: owned, with its types by name, made from a descriptor or read from a
//! project's `controllers/<Name>.json` (which `byard-project` reads and
//! writes).
//!
//! [`differences`] says what would break for views written against one
//! interface and run against another.

mod compare;
mod descriptor;
mod interface;
#[cfg(test)]
mod tests;

pub use compare::{Difference, Mismatch, differences};
pub use descriptor::{AnswerRef, CaseRef, Descriptor, FieldRef, MethodRef, ShapeRef, TypeRef};
#[doc(hidden)]
pub use descriptor::{Outcome, doc, same};
pub use interface::{
    Answer, BUILT_IN, Case, DescribeError, Field, Interface, Method, Range, Shape, Text, Type,
};

/// What a controller touches outside the app (RFC-0080 §15), as it says itself:
/// `#[byard_controller(needs("files"))]`. A statement and not a permission:
/// nothing stops a controller that did not make it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Need {
    /// A device: a camera, a serial port, a printer.
    Devices,
    /// Files on the disk.
    Files,
    /// The network.
    Network,
    /// Other programs, which it starts or talks to.
    Processes,
}

impl Need {
    /// Every need there is, in the order of their names.
    pub const ALL: [Self; 4] = [Self::Devices, Self::Files, Self::Network, Self::Processes];

    /// How it is written: `files`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Devices => "devices",
            Self::Files => "files",
            Self::Network => "network",
            Self::Processes => "processes",
        }
    }

    /// The need written `name`, if there is one.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|need| need.as_str() == name)
    }
}

/// The one word a method may say about itself (RFC-0080 §10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// A call that changes nothing.
    Read,
    /// A call that runs to its end whatever unmounts.
    Complete,
    /// A stream of which a view gets the newest item of each tick.
    Latest,
    /// A [`Latest`](Self::Latest) stream that sends its current value first
    /// each time it is opened.
    State,
}

impl Mode {
    /// Every mode there is.
    pub const ALL: [Self; 4] = [Self::Read, Self::Complete, Self::Latest, Self::State];

    /// How it is written: `complete`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Complete => "complete",
            Self::Latest => "latest",
            Self::State => "state",
        }
    }

    /// The mode written `name`, if there is one.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == name)
    }

    /// Whether it is said of a stream, and not of a method that answers once.
    #[must_use]
    pub const fn is_of_a_stream(self) -> bool {
        matches!(self, Self::Latest | Self::State)
    }
}
