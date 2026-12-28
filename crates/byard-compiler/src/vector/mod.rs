//! The MSDF vector/icon generator (RFC-0009 §2, §5).
//!
//! Compiler-side only, `byard-core` never depends on this module. It
//! only ever produces a finished [`generate::MsdfGlyph`] that crosses
//! `frame.rs` as data; the actual multi-channel signed-distance-field math is
//! delegated to the vendored `bymsdfgen-core` generator.
//!
//! What reads SVG files ([`document`], [`validate`], [`aot`]) is not built for
//! a page: `byard build --web` has read them, and an SVG parser is a tenth of
//! what a page would download.

#[cfg(not(target_family = "wasm"))]
pub mod aot;
pub mod cache;
#[cfg(not(target_family = "wasm"))]
pub mod document;
pub mod generate;
pub mod jit;
pub mod pack;
#[cfg(not(target_family = "wasm"))]
pub mod validate;

#[cfg(not(target_family = "wasm"))]
pub use aot::{BakedGlyph, BakedVectorAtlas, bake_atlas, bake_fields, collect_static_vector_refs};
pub use cache::cache_key;
#[cfg(not(target_family = "wasm"))]
pub use document::{generate, generate_cached};
pub use generate::{
    EDGE_ANGLE_DEGREES, GENERATOR_VERSION, GRID_SIZE, MAX_NODES, MsdfGlyph, PX_RANGE, generate_path,
};
pub use jit::{ResidentGlyph, VectorJit};
#[cfg(not(target_family = "wasm"))]
pub use validate::validate_vector_complexity;

/// Resident canvas paths share a field only at the same design size.
pub(crate) fn canvas_path_key(d: &str, (w, h): (f32, f32)) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    d.hash(&mut hasher);
    w.to_bits().hash(&mut hasher);
    h.to_bits().hash(&mut hasher);
    format!("canvas-path:{:016x}", hasher.finish())
}
