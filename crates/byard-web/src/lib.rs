//! The web target (RFC-0082): a byld program drawn on a `<canvas>` in a
//! browser tab, by the same interpreter and the same engine as on the desktop.
//!
//! [`bundle`] is what `byard build --web` writes and the page reads. The rest
//! is the host, for `wasm32` only: it owns the canvas, turns DOM events into
//! the engine's own, and calls the logic loop and the renderer in turn from
//! one animation frame, asking for another only while there is something to
//! do.
//!
//! With the `playground` feature the module also makes a bundle of a source
//! written in the page.

pub mod bundle;

#[cfg(target_family = "wasm")]
mod cursor;
#[cfg(target_family = "wasm")]
mod field;
#[cfg(target_family = "wasm")]
mod input;
#[cfg(target_family = "wasm")]
mod listen;
#[cfg(target_family = "wasm")]
mod mirror;
#[cfg(target_family = "wasm")]
mod page;
#[cfg(feature = "playground")]
pub mod playground;
#[cfg(target_family = "wasm")]
mod program;
#[cfg(not(target_family = "wasm"))]
pub mod site;
#[cfg(target_family = "wasm")]
pub use page::{App, start};
