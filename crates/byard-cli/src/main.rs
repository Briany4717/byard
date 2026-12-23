//! The `byard` command, as this repository's tests and `cargo run -p
//! byard-cli` run it. Installed, it is the `byard` crate's binary.

fn main() {
    byard_cli::main(|_| {
        Err(
            "`byard run` runs a project as an app does, which this build of the command cannot: \
             use `cargo run -p byard -- run`"
                .into(),
        )
    });
}
