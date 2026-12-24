//! The icon of an app whose `byard.toml` names none: Byard's own.
//!
//! Both are copies of `logo.png` at the repository's root, here because a published
//! crate has only what is under its own directory.

/// For a window: 256 pixels square, which is as large as a desktop shows one.
pub const WINDOW: &[u8] = include_bytes!("../assets/icon-256.png");

/// For a bundle, which has it at every size up to its own: 512 pixels square.
pub const BUNDLE: &[u8] = include_bytes!("../assets/icon-512.png");
