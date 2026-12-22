//! Every integration test of `byard-macro`, in one binary.
//!
//! One file per subject, as before, but compiled and linked once: each
//! `tests/*.rs` used to be its own executable linking the whole engine, and
//! relinking all of them was most of the time an edit spent before a test
//! could run.

mod commands;
mod controller;
mod descriptor;
mod host_value;
#[cfg(feature = "inspect")]
mod inspect;
mod native_view;
mod platform_view;
