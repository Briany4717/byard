//! The layout, kept for each project between runs.

use std::time::Duration;

use iris::Start;

use crate::common::{Glow, H, W, inventory, run_dir, scratch};

/// The tree at the left, by what chooses what it lists.
const TREE: &str = "Project, choose what it shows";

/// The x of the editor tab of `main.byd`, in the row under the bar.
fn tab_x(glow: &Glow) -> f32 {
    glow.text_at("main.byd", 48.0, 90.0).0
}

fn open(data: &std::path::Path, run: &std::path::Path) -> Glow {
    let mut glow = Glow::start_in(
        data,
        run,
        Start {
            project: Some(inventory()),
            attach: None,
        },
        W,
        H,
    );
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd")
    });
    glow
}

#[test]
fn a_resized_and_hidden_panel_is_where_it_was_left_when_the_project_opens_again() {
    let data = scratch("layout").join("data");
    let run = run_dir("layout");
    let mut glow = open(&data, &run);
    assert!(glow.has(TREE), "{:?}", glow.texts());
    // The editor's tab, right of the tree.
    let before = tab_x(&glow);

    // What is between the tree, 248 wide, and the editor.
    glow.drag((252.0, 300.0), (312.0, 300.0));
    let moved = tab_x(&glow);
    assert!(
        (moved - before - 60.0).abs() < 2.0,
        "the editor moved from {before} to {moved}"
    );
    // The tree is hidden, and the editor takes its room.
    glow.key("mod+1");
    assert!(!glow.has(TREE), "{:?}", glow.texts());
    drop(glow);

    let mut glow = open(&data, &run);
    assert!(!glow.has(TREE), "the tree stayed hidden");
    glow.key("mod+1");
    let again = tab_x(&glow);
    assert!(
        (again - moved).abs() < 1.0,
        "the editor is at {again}, it was left at {moved}"
    );
}

#[test]
fn another_project_keeps_a_layout_of_its_own() {
    let data = scratch("layout-other").join("data");
    let run = run_dir("layout-other");
    let mut glow = open(&data, &run);
    glow.key("mod+1");
    assert!(!glow.has(TREE));
    drop(glow);

    let other = crate::common::repo()
        .join("examples/aura_weather")
        .canonicalize()
        .unwrap();
    let mut glow = Glow::start_in(
        &data,
        &run,
        Start {
            project: Some(other),
            attach: None,
        },
        W,
        H,
    );
    glow.wait_until("the project", Duration::from_secs(5), |g| g.has(TREE));
}
