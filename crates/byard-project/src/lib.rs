//! A Byard project on disk (RFC-0008, RFC-0022): its `byard.toml`, the theme
//! and fonts it declares, its dependencies and their packages, the lockfile,
//! and the archives `byard publish` writes.
//!
//! One library rather than code inside the `byard` command-line tool, because
//! two things need it: the development runner, and a shipped application
//! (`byard::App`). A project that read its theme, fonts and packages
//! in `byard dev` and none of them once shipped would be two different
//! programs wearing one name.

pub mod archive;
pub mod controllers;
pub mod deps;
pub mod desktop;
pub mod error;
pub mod extension;
pub mod icon;
pub mod live;
pub mod manifest;
pub mod native;
pub mod solve;
pub mod starter;
pub mod words;

pub use byard_compiler::check;
pub use error::{ProjectError, ResolveError};
