//! A project made from the start screen, and what stands in its way.

use std::path::PathBuf;
use std::time::Duration;

use iris::Start;
use iris::layout::Shelf;

use crate::common::{Glow, run_dir, scratch};

/// The start screen with the form open, and the folder of the one project that
/// was opened before.
fn asked(what: &str) -> (Glow, PathBuf) {
    let base = scratch(what);
    let work = base.join("work");
    std::fs::create_dir_all(work.join("shop")).unwrap();
    let data = base.join("data");
    Shelf::at(&data)
        .remember("shop", &work.join("shop"))
        .unwrap();
    let mut glow = Glow::start_in(&data, &run_dir(what), Start::default(), 800.0, 450.0);
    glow.answer_all();
    glow.tap_control("Create a project");
    glow.answer_all();
    assert!(glow.shows("New project"), "{:?}", glow.texts());
    (glow, work)
}

#[test]
fn a_project_is_made_beside_the_last_one_and_opens() {
    let (mut glow, work) = asked("new-project");
    // The name is what is asked first.
    glow.type_text("Tea list");
    glow.answer_all();
    let folder = work.join("tea-list").display().to_string();
    assert!(glow.shows_containing(&folder), "{:?}", glow.texts());
    glow.tap_control("A list");
    glow.tap_control("Create");
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd")
    });
    let made = std::fs::read_to_string(work.join("tea-list/main.byd")).unwrap();
    assert!(made.contains("store Tasks"), "{made}");
    let manifest = std::fs::read_to_string(work.join("tea-list/byard.toml")).unwrap();
    assert!(manifest.contains("name = \"Tea list\""), "{manifest}");
}

#[test]
fn a_name_that_is_taken_is_told_before_anything_is_made() {
    let (mut glow, work) = asked("new-project-taken");
    glow.type_text("Shop");
    glow.answer_all();
    assert!(
        glow.shows("There is a shop there already."),
        "{:?}",
        glow.texts()
    );
    glow.key("enter");
    glow.answer_all();
    assert!(!work.join("shop/main.byd").exists());
    // What was opened before is there again.
    glow.key("escape");
    glow.answer_all();
    assert!(glow.shows("Recent projects"), "{:?}", glow.texts());
}
