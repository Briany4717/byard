//! The first steps: one tip at a time, which gives way when what it says is
//! done, and is not shown again.

use std::path::Path;
use std::time::Duration;

use iris::Start;
use iris::layout::Shelf;

use crate::common::{Glow, run_dir, scratch};

/// Iris on a new project, for who has seen `seen` of the steps.
fn start(what: &str, seen: i64) -> Glow {
    let base = scratch(what);
    let within = base.join("work");
    let root = iris::projects::create("Tea list", &within.to_string_lossy(), "screen").unwrap();
    let data = base.join("data");
    Shelf::at(&data).keep_steps(seen).unwrap();
    let start = Start {
        project: Some(root),
        attach: None,
    };
    let mut glow = Glow::start_in(&data, &run_dir(what), start, 1280.0, 720.0);
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd")
    });
    glow
}

fn seen(glow: &Glow) -> i64 {
    Shelf::at(Path::new(&glow.data)).steps()
}

#[test]
fn a_step_is_done_or_passed_and_the_last_asks() {
    let mut glow = start("steps", 0);
    glow.wait_until("the first picture", Duration::from_secs(10), |g| {
        g.shows("This is your app, drawn")
    });
    glow.tap_control("Next");
    glow.answer_all();
    assert!(glow.shows("Change what you chose"), "{:?}", glow.texts());
    glow.tap_control("Next");
    glow.answer_all();
    assert!(glow.shows("The same file, as code"), "{:?}", glow.texts());
    // What it says is done, and the next one comes.
    glow.tap_control("Split");
    glow.answer_all();
    assert!(glow.shows("Run it"), "{:?}", glow.texts());
    assert_eq!(seen(&glow), 3);
    glow.tap_control("Next");
    glow.answer_all();
    glow.key("mod+k");
    glow.key("escape");
    assert!(glow.shows("May Iris count?"), "{:?}", glow.texts());
    assert!(!glow.data.join("usage.json").exists());
    glow.tap_control("Yes");
    glow.answer_all();
    assert!(!glow.shows("May Iris count?"));
    assert_eq!(seen(&glow), 6);
    glow.key("mod+k");
    glow.answer_all();
    let counted = std::fs::read_to_string(glow.data.join("usage.json")).unwrap();
    assert!(counted.contains("\"search\": 1"), "{counted}");
}

#[test]
fn who_saw_them_or_skips_them_is_not_told_again() {
    let mut glow = start("steps-seen", 6);
    glow.rest();
    assert!(!glow.has("Skip the first steps"));
    drop(glow);
    let mut glow = start("steps-skip", 3);
    glow.answer_all();
    assert!(glow.shows("Run it"), "{:?}", glow.texts());
    glow.tap_control("Skip the first steps");
    glow.answer_all();
    assert!(!glow.shows("Run it"));
    assert_eq!(seen(&glow), 6);
}
