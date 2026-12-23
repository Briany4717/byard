//! The `byard` command: `cargo install byard`, then `byard new`, `byard dev`,
//! `byard check` and the rest. It is `byard-cli`, run.

fn main() {
    byard_cli::main(byard::run::project);
}
