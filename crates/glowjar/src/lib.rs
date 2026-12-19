//! Glowjar, Byard's design and inspection tool (RFC-0077, RFC-0078).
//!
//! The running apps come through [`running::AppSource`], the boundary the
//! inspect client (RFC-0077 §1, issue G06) plugs into.

pub mod discovery;
pub mod running;
