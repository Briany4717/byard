//! Compiles the view at build time. The executable only links the window host.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    byard_project::native::build_script()
}
