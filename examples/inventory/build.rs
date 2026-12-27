//! With the `native` feature, compiles the views for `stockroom-native`.
#[cfg(feature = "native")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    byard_project::native::build_script()
}

#[cfg(not(feature = "native"))]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
