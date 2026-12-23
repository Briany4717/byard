#![no_main]

#[path = "../src/picture.rs"]
mod check;
#[path = "../../crates/byard-desktop/src/icons/header.rs"]
mod header;

libfuzzer_sys::fuzz_target!(|bytes: &[u8]| check::picture(bytes));
