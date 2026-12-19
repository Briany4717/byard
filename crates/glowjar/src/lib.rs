//! Glowjar, Byard's design and inspection tool (RFC-0077, RFC-0078).
//!
//! What the window shows of a project is read here: its files as a tree
//! ([`tree`]), a file coloured by the compiler for the editor ([`source`]),
//! what `byard check` says about it ([`problems`]), and the layout and
//! settings kept between runs ([`layout`]). [`controller`] is what the
//! views call: the one place that touches the file system, the running
//! apps and other programs.
//!
//! The running apps come through [`running::AppSource`], the boundary the
//! inspect client (RFC-0077 §1, issue G06) plugs into.

pub mod controller;
pub mod discovery;
pub mod layout;
pub mod problems;
pub mod running;
pub mod source;
pub mod tree;

pub use controller::{Glowjar, Start};
