//! The D-Bus client Byard uses on Linux (RFC-0083 §10).
//!
//! One connection to each bus ([`session`], [`system`]), on one task of the
//! tokio runtime the program has, and on its `UnixStream`: no thread, no
//! timer, and no wake while nothing arrives. On it:
//!
//! - [calls](Connection::call) that always end, by their deadline at the
//!   latest;
//! - [signals](Connection::subscribe), a rule on the bus for however many
//!   listen, in one stream with who the sender is, so that a program that
//!   starts, ends or starts again is seen in its place among what it says;
//! - [names](Connection::own) owned, waited for or lost, and
//!   [names](Connection::watch) of others followed;
//! - [interfaces](Connection::serve) served by a function from a request to
//!   its answer.
//!
//! What it leaves out, on purpose:
//!
//! - *Hearing others.* A program can listen to signals and to nothing else:
//!   `BecomeMonitor` and `eavesdrop` cannot be asked for (RFC-0083 §3).
//! - *File descriptors.* None of the services of RFC-0083 takes or gives one,
//!   and tokio's socket cannot carry them. They are never negotiated, so a bus
//!   refuses to deliver a message that has some.
//! - *Proxies made from XML, macros and a blocking interface*, which is where
//!   the size of larger libraries is.
//!
//! Every message is read as the D-Bus specification says and no other way:
//! what breaks it ends the connection. Sizes are checked before anything is
//! made for them, and a body nobody asked for is never kept.
//!
//! The crate is empty where there is no D-Bus, on macOS and Windows.

// What the text above links to is not there either.
#![cfg_attr(
    any(not(unix), target_os = "macos"),
    allow(rustdoc::broken_intra_doc_links)
)]
#![cfg(all(unix, not(target_os = "macos")))]

mod address;
mod auth;
mod bus;
mod connection;
mod error;
mod inbox;
mod incoming;
mod message;
mod names;
mod rule;
mod serve;
mod signature;
mod tables;
#[cfg(feature = "testing")]
pub mod testing;
mod value;
mod wire;

pub use address::{session_socket, socket_file, system_socket};
pub use bus::{session, system};
pub use connection::{Connection, DEADLINE, OwnedName, PATIENCE, RETRIES, Subscription};
pub use error::{Error, Malformed};
pub use inbox::{Event, Ownership};
pub use message::{Kind, Limits, Message};
pub use rule::Rule;
pub use serve::{Answer, Ask, Fault, Request, Served};
pub use value::{Array, Dict, Value};
pub use wire::Order;
