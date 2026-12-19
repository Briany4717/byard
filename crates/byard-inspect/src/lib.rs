//! The inspect server of a running Byard app (RFC-0077 §1, §3, §9).
//!
//! `byard dev` runs one in every app, and an app built with `byard`'s
//! `inspect` feature runs one when it asks with `App::inspect(true)`. A tool
//! (Glowjar, a test, a script) finds the app through its discovery file,
//! connects to its endpoint, and speaks the protocol of
//! [`byard_inspect_protocol`]: the tree of what the app draws, where each
//! element is written, and what changes from frame to frame.
//!
//! ```no_run
//! use std::sync::Arc;
//! use byard_core::inspect::InspectChannel;
//! use byard_inspect::{InspectServer, ServerConfig};
//!
//! # fn main() -> Result<(), byard_inspect::StartError> {
//! // The app's own channel, which its interpreter fills (`Engine::inspect_channel`).
//! let channel = Arc::new(InspectChannel::detached());
//! let server = InspectServer::start(
//!     ServerConfig::new("stockroom", "/home/ana/stockroom", "src/main.byd"),
//!     channel,
//! )?;
//! println!("inspect: {}", server.endpoint());
//! // Dropped when the app closes: says `bye` and removes its files.
//! # Ok(())
//! # }
//! ```
//!
//! # Who may connect
//!
//! On Unix the endpoint is a socket of mode `0600` in a directory of mode
//! `0700` that the user owns (the server refuses to listen in one that is
//! not), and the uid of every peer is checked before a byte is read. On
//! Windows it is a named pipe whose security descriptor grants the user's
//! SID alone, made with `FILE_FLAG_FIRST_PIPE_INSTANCE` and refusing remote
//! clients, under a name with 64 random bits in it.
//!
//! # What it costs the app
//!
//! The server runs on a thread of its own, parked until a client connects.
//! Until a client watches the tree it never touches the app's
//! [`InspectChannel`](byard_core::inspect::InspectChannel): nothing is
//! recorded and the logic thread is never woken. While one watches, each
//! frame the app records is diffed here, on the server's thread, once for all
//! clients, and a client that stops reading is skipped rather than waited
//! for.

mod diff;
mod hub;
mod outbox;
mod server;
mod session;
mod telemetry;
mod transport;
mod wire;

pub use diff::TreeState;
pub use server::{InspectServer, Limits, ServerConfig, StartError};

/// A string kept in every binary that links the server, so a tool that
/// packages an app can tell that it would ship one (RFC-0077 §10).
#[used]
pub static MARKER: [u8; 20] = *b"byard-inspect-server";
