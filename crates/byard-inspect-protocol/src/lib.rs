//! The inspect protocol of a running Byard app (RFC-0077 §1 to §3).
//!
//! A Byard app with inspect on (`byard dev`, or `App::inspect(true)` with the
//! `inspect` feature) runs a server, `byard-inspect`, on a local endpoint only
//! the same user can open. This crate is what that server and every client
//! share, so a client (Glowjar, a test, a script) depends on it and never on
//! the server:
//!
//! - [`version`]: the `[major, minor]` version and [`negotiate`].
//! - [`message`]: the handshake ([`ServerHello`], [`ClientHello`]), the
//!   requests a client sends ([`ClientMessage`]) and what the server sends
//!   ([`ServerMessage`]).
//! - [`tree`]: the element tree on the wire and the operations that change
//!   it.
//! - [`detail`]: an element's layout and resolved style, and what picking
//!   found.
//! - [`state`]: view state and controller calls, and how a value reads.
//! - [`telemetry`]: frame times, reloads, faults, memory pressure and the
//!   trace.
//! - [`mirror`]: a client's copy of the tree, kept up to date from those
//!   messages.
//! - [`codec`]: JSON lines: [`encode_line`], [`decode_client`],
//!   [`decode_server`], the [`LineBuffer`] that splits a stream into lines,
//!   and the writers the server streams its frames with.
//! - [`discovery`]: where an app says it can be inspected, and the list of
//!   apps that are running.
//! - [`client`]: a blocking [`Client`].
//!
//! A session goes: the server sends its `hello`; the client answers with its
//! own; the server refuses a client of another major version and closes, or
//! the session runs at the lower minor with the features both listed. Then
//! the client sends requests, each with an `id` the answer echoes, and the
//! server pushes what the client watches. A reader ignores fields it does not
//! know, and the server answers a message it does not know with `unknown`, so
//! a minor version adds without breaking anyone.

pub mod client;
pub mod codec;
pub mod detail;
pub mod discovery;
pub mod message;
pub mod mirror;
#[cfg(windows)]
pub mod pipe;
pub mod state;
mod sys;
pub mod telemetry;
pub mod tree;
pub mod version;

pub use client::{Client, ClientError, ClientReader, ClientWriter, Duplicate};
pub use codec::{
    DecodeError, EncodeError, Incoming, LineBuffer, LineTooLong, MAX_LINE, decode_client,
    decode_server, encode_line,
};
pub use detail::{ElementInfo, LayoutInfo, Picked, StyleValue};
pub use discovery::{DirError, Discovery, Found, Scan, discovery_dir, prepare_dir};
pub use message::{
    ClientHello, ClientMessage, Feature, Reason, Refused, ServerHello, ServerMessage, Watch,
};
pub use mirror::{Mirror, MirrorError};
pub use state::{BindingInfo, CallInfo, PageInfo, StateInfo, Wrote};
pub use telemetry::{FaultInfo, PressureInfo, ReloadInfo, TelemetryInfo, Traced};
pub use tree::{Element, FileEntry, Instance, Op, Ops, Origin, ROOT, Row, Span, Tree};
pub use version::{PROTOCOL, Version, negotiate};

/// The encoding every side reads, and the only one this version writes.
pub const JSON: &str = "json";

/// How many clients one app takes at once (Glowjar, and three more for
/// scripts and tests). One more is refused with [`Reason::Clients`].
pub const MAX_CLIENTS: usize = 4;

/// How many bytes the server holds for one client that is not reading before
/// it stops sending it changes. Once they have drained it sends `dropped` and
/// a fresh `tree`.
pub const CLIENT_BUFFER: usize = 4 << 20;

/// How long the server waits for a client that is not reading, or that has
/// not finished its handshake, before it closes the connection.
pub const STALLED_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
