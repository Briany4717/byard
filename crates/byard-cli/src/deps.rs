//! A project's packages, for the commands of this crate.

pub use byard_project::deps::*;
use byard_project::error::ProjectError;
use byard_project::manifest::Manifest;

/// [`byard_project::deps::resolve_project`], with the services this command
/// links known to it (RFC-0083 §3).
pub fn resolve_project(
    manifest: &Manifest,
) -> Result<(byard_compiler::resolve::ResolvedProgram, FsProvider), ProjectError> {
    byard_desktop::link();
    byard_project::deps::resolve_project(manifest)
}
