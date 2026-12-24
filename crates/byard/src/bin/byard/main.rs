//! The `byard` command: `cargo install byard`, then `byard new`, `byard dev`,
//! `byard check` and the rest. It is `byard-cli`, run.
//!
//! What an app has no use for stays on this side of the library. An app links
//! `byard` with the `cli` feature on, since it is a default one, and what the
//! library names of the command would reach the app: the linker drops the code
//! nobody calls and keeps its unwind tables.

mod run;

fn main() {
    byard_cli::main(run::project);
}
