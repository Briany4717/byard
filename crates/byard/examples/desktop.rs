//! The bar of `desk_bar` as a program of its own, for a shell that also has
//! controllers in Rust: `with` gives its views the services `byard.toml`
//! declares, and `desktop --call say hello` reaches the one that is running.
//!
//! ```sh
//! cargo run -p byard --example desktop
//! ```
//!
//! Compiled with `BYARD_PLAIN` in the environment it takes none, which is how
//! `ci/budgets.toml` knows what the services weigh.

use byard::App;

const BAR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../byard-cli/examples/desk_bar"
);

fn main() -> Result<(), byard::ByardError> {
    let app = App::new(BAR).app_id("desktop").title("desktop");
    if option_env!("BYARD_PLAIN").is_some() {
        return app.run();
    }
    app.with(byard_desktop::services()).run()
}
