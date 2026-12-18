//! Shared immutable caches, Single-Writer Multi-Reader (SWMR) memory segments,
//! and lightweight local IPC for Byard (RFC-0076).
//!
//! Every mechanism in this crate follows a zero-config fallback rule: if a
//! cache or daemon is unavailable, callers fall back cleanly to local
//! initialization without errors or lost frames.

pub mod atlas_shared;
pub mod font_index;
pub mod ipc;
pub mod paths;
pub mod peer_cred;
pub mod pipeline_cache;
pub mod shm;
pub mod theme_snapshot;
