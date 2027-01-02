//! Stockroom with its views compiled to Rust: no interpreter, and no `.byd` file to
//! read. From the repository root:
//!
//! ```text
//! cargo build --release -p stockroom --features native --bin stockroom-native
//! byard bundle --aot --bin target/release/stockroom-native examples/inventory
//! ```

// The views, `APP` and `services()`.
include!(concat!(env!("OUT_DIR"), "/window.rs"));

fn main() -> Result<(), byard::ByardError> {
    let mut registry = services();
    registry.insert(std::sync::Arc::new(stockroom::Stockroom::for_app(
        stockroom::APP_ID,
    )));
    APP.run(View::with_clock(byard_platform::aot::local_now), registry)
}
