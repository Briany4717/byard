//! What a caller and the program say to each other: one line of JSON each.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// How long a caller waits (RFC-0083 §5).
pub(super) const WAIT: Duration = Duration::from_secs(2);

/// The longest line. A system gives a program about two of these in all its
/// arguments.
pub(super) const LINE: usize = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Request {
    /// The names somebody listens to.
    List,
    /// A command.
    Call { name: String, args: Vec<String> },
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Answer {
    /// The names somebody listens to.
    Names(Vec<String>),
    /// It was done, and this is what `reply` was given.
    Done(Option<String>),
    /// Nobody listens to it. These are the names somebody does.
    Unknown(Vec<String>),
    /// It was not done in time.
    Late,
}

/// `message` as its line.
pub(super) fn line(message: &impl Serialize) -> std::io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    Ok(line)
}
