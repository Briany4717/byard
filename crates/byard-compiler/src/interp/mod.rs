//! The Dev-mode tree-walking interpreter (RFC-0002 §"Dev-mode interpreter",
//! RFC-0004).
//!
//! Submodules are added milestone by milestone: [`mod@env`] (the per-View binding
//! environment + `inject`) lands first; the reactive core, eval driver,
//! intrinsics, style, events, and hot-reload follow.

pub mod anim;
pub mod bridge;
pub mod clock;
pub mod collections;
pub mod dates;
pub(crate) mod edit;
pub mod env;
pub mod eval;
pub mod events;
pub mod graphemes;
pub mod intrinsics;
pub mod nav;
pub mod reactive;
pub mod reload;
pub mod seed;
pub mod shape;
pub mod style;
pub mod theme;
pub mod views;

/// The most whole numbers `a..b` holds. A longer one is an empty list.
pub(crate) const MAX_RANGE: i128 = 1_000_000;
