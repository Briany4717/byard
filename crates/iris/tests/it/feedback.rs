//! What a person thinks, on the form: the numbers are the ones that go with it,
//! and nothing is counted before they say yes.

use std::time::Duration;

use iris::Start;

use crate::common::{Glow, inventory};

#[test]
fn the_form_shows_what_goes_with_the_words_and_counts_from_a_yes_to_a_no() {
    let start = Start {
        project: Some(inventory()),
        attach: None,
    };
    let mut glow = Glow::start("feedback", start);
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd")
    });
    glow.tap_control("stockroom, main menu");
    glow.tap("Say what you think");
    glow.answer_all();
    let version = format!("Iris {}", env!("CARGO_PKG_VERSION"));
    assert!(glow.shows_containing(&version), "{:?}", glow.texts());
    let usage = glow.data.join("usage.json");
    assert!(!usage.exists());
    glow.tap_control("Count how I use Iris");
    glow.answer_all();
    glow.key("escape");
    glow.key("mod+k");
    glow.key("escape");
    glow.answer_all();
    assert!(usage.exists());
    glow.tap_control("stockroom, main menu");
    glow.tap("Say what you think");
    glow.answer_all();
    assert!(glow.shows_containing("Done: "), "{:?}", glow.texts());
    glow.tap_control("Count how I use Iris");
    glow.answer_all();
    assert!(!usage.exists());
    assert!(!glow.shows_containing("Done: "), "{:?}", glow.texts());
}
