//! The channel between `byld-lsp` and Glowjar (RFC-0077 §8).
//!
//! The editor starts `byld-lsp` over its standard streams, as it always has.
//! After `initialize`, the server also listens on a local endpoint of its
//! own, in the directory the inspect protocol uses (RFC-0077 §1) and with the
//! same rules about who may open it, and writes a discovery file beside it.
//! Glowjar connects to the server whose workspace holds its project, and the
//! two speak the language server's base protocol (headers, then JSON-RPC)
//! with the methods in [`methods`]:
//!
//! - the server sends Glowjar the editor's open documents and every change to
//!   them, so previews draw the text being typed, not the last save;
//! - Glowjar sends its edits as a `WorkspaceEdit`, which the server hands to
//!   the editor as `workspace/applyEdit`, so they land in its buffer and its
//!   undo;
//! - the editor's cursor comes to Glowjar, and Glowjar's selection goes to
//!   the editor as `window/showDocument`.
//!
//! This crate is what both sides share:
//!
//! - [`methods`]: the method names and their parameters.
//! - [`frame`]: reading and writing one message of the base protocol.
//! - [`discovery`]: the discovery file and where it is written.
//! - [`transport`]: the endpoint, a Unix socket or a named pipe.
//! - [`text`]: positions in UTF-16 code units and byte offsets, and a text
//!   with the editor's changes applied.

pub mod discovery;
pub mod frame;
pub mod methods;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;
pub mod transport;

pub use byard_inspect_protocol::version::Version;

/// The version of the channel this crate speaks. A minor version adds
/// methods and fields; a major version changes what one means, and two
/// sides of different majors do not talk.
pub const CHANNEL: Version = Version::new(1, 1);
