//! Every integration test of `byard-inspect`, in one binary: a real server on
//! a real endpoint, with clients that connect to it as Glowjar would. The
//! server listens on Unix only for now.
#![cfg(unix)]

mod common;
mod handshake;
mod real_app;
#[cfg(unix)]
mod security;
// A client that stops reading is told by its socket's buffer filling, which
// these tests rely on a read timeout to watch.
#[cfg(unix)]
mod slow_client;
mod tree;
