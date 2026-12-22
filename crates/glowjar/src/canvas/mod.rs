//! The design canvas (RFC-0077 §7, RFC-0078): the previews of the file in
//! focus, drawn by Glowjar itself.
//!
//! - [`project`] resolves the project with the texts Glowjar holds in place
//!   of its files.
//! - [`made_up`] makes values for a view that has no preview.
//! - [`variants`] says which sizes and schemes a preview is shown in.
//! - [`host`] plans the cells and hands them to the lanes, the threads
//!   that run them: one interpreter per preview and variant, reloaded in
//!   place on a change.
//! - [`view`] is `PreviewCanvas`, the native view that draws one of them.
//! - [`inspector`], [`structure`] and [`flow`] read a frame's record for
//!   the panel, the structural edits and the parts that cannot be edited.

pub mod cell;
pub mod code;
pub mod edits;
pub mod flow;
pub mod host;
pub mod inspector;
mod lane;
pub mod made_up;
mod outputs;
pub mod overflow;
pub mod pick;
mod plan;
pub mod project;
pub mod props;
mod seen;
pub mod selection;
pub mod snap;
pub mod state;
pub mod structure;
pub mod variants;
pub mod view;

pub use host::{PreviewHost, Show, Shown};
pub use state::{CanvasState, CellState};
pub use variants::{SizePreset, Variant, VariantSet};
