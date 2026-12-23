//! The fuzz targets of byld, as functions (see `targets.rs`), and of what
//! Byard reads from other programs (`dbus.rs`).

#[cfg(target_os = "linux")]
pub mod dbus;
mod targets;

pub use targets::*;
