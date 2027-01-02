//! Integration tests of the `byard` façade, in one binary.

mod controller_calls;
mod controller_contract;
#[cfg(feature = "external-textures")]
mod external_texture;
mod host_value;
#[cfg(all(unix, feature = "cli"))]
mod inside;
#[cfg(feature = "cli")]
mod run;
mod shot;
mod wake;
