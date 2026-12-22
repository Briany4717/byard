//! Integration tests of the `byard` façade, in one binary.

mod controller_calls;
#[cfg(feature = "external-textures")]
mod external_texture;
mod host_value;
mod shot;
mod wake;
