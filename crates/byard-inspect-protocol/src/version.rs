//! The protocol's version and how two sides agree on one (RFC-0077 §1).

use serde::{Deserialize, Serialize};

/// A protocol version, `[major, minor]` on the wire.
///
/// A minor version adds fields and messages and never changes what an
/// existing one means; a major version may. Two sides with the same major
/// talk at the lower minor; two with different majors do not talk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(from = "(u16, u16)", into = "(u16, u16)")]
pub struct Version {
    /// Changes when an existing message or field changes meaning.
    pub major: u16,
    /// Changes when a message or a field is added.
    pub minor: u16,
}

impl Version {
    /// The version `major.minor`.
    #[must_use]
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }
}

impl From<(u16, u16)> for Version {
    fn from((major, minor): (u16, u16)) -> Self {
        Self { major, minor }
    }
}

impl From<Version> for (u16, u16) {
    fn from(v: Version) -> Self {
        (v.major, v.minor)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// The version this crate speaks.
pub const PROTOCOL: Version = Version::new(1, 1);

/// The version a session runs at: the lower minor of the two, when the
/// majors match, or `None` when they differ and the server refuses.
#[must_use]
pub fn negotiate(server: Version, client: Version) -> Option<Version> {
    (server.major == client.major)
        .then(|| Version::new(server.major, server.minor.min(client.minor)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_a_pair_on_the_wire() {
        let json = serde_json::to_string(&Version::new(1, 3)).unwrap();
        assert_eq!(json, "[1,3]");
        let back: Version = serde_json::from_str("[2,0]").unwrap();
        assert_eq!(back, Version::new(2, 0));
    }

    #[test]
    fn matching_majors_use_the_lower_minor() {
        assert_eq!(
            negotiate(Version::new(1, 4), Version::new(1, 2)),
            Some(Version::new(1, 2))
        );
        assert_eq!(
            negotiate(Version::new(1, 0), Version::new(1, 7)),
            Some(Version::new(1, 0))
        );
    }

    #[test]
    fn different_majors_do_not_talk() {
        assert_eq!(negotiate(Version::new(1, 0), Version::new(2, 0)), None);
    }
}
