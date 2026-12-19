//! The layout, kept for each project between runs.

use std::time::Duration;

use glowjar::Start;

use crate::common::{Glow, H, W, inventory, run_dir, scratch};

/// The x of the editor tab of `main.byd`, in the row under the toolbar.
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
    assert!(glow.shows("Structure"), "{:?}", glow.texts());
    // The editor's tab, right of the Project tool window.
    let before = tab_x(&glow);

    // The splitter between the Project tool window and the editor sits
    // after the stripe (40) and the window (278).
    glow.drag((320.5, 300.0), (380.5, 300.0));
    let moved = tab_x(&glow);
    assert!(
        (moved - before - 60.0).abs() < 2.0,
        "the editor moved from {before} to {moved}"
    );
    // Hides the Structure tool window.
    glow.key("mod+7");
    assert!(!glow.shows("Structure"), "{:?}", glow.texts());
    drop(glow);

    let glow = open(&data, &run);
    assert!(!glow.shows("Structure"), "Structure stayed hidden");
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
    glow.key("mod+7");
    assert!(!glow.shows("Structure"));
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
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("Structure")
    });
}
