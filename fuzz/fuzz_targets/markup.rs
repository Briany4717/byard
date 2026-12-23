#![no_main]

#[path = "../src/markup.rs"]
mod check;
#[path = "../../crates/byard-desktop/src/notifications/text.rs"]
mod text;
use text::{body, line};

libfuzzer_sys::fuzz_target!(|bytes: &[u8]| check::markup(bytes));
