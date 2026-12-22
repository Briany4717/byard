//! Every integration test of `byard-inspect`, in one binary: a real server on
//! a real endpoint, with clients that connect to it as Glowjar would.

mod common;
mod element;
mod handshake;
mod program;
mod real_app;
#[cfg(unix)]
mod security;
// A client that stops reading is told by its socket's buffer filling, which
// these tests rely on a read timeout to watch.
#[cfg(unix)]
mod slow_client;
mod state;
mod telemetry;
mod tree;
