//! Opening a project: its views in the tree, a file in the editor.

use std::time::Duration;

use iris::Start;
use iris::layout::{Layout, Shelf};

use crate::common::{Glow, H, W, inventory, run_dir, scratch};

fn open_inventory(name: &str) -> Glow {
    Glow::start(
        name,
        Start {
            project: Some(inventory()),
            attach: None,
        },
    )
}

#[test]
fn iris_with_a_path_opens_the_project_and_lists_its_views() {
    let mut glow = open_inventory("opens");
    glow.wait_until("the tree", Duration::from_secs(5), |g| g.shows("main.byd"));
    // The project, named as its manifest names it, its folders, and the
    // views of the entry file, which opens in the editor.
    for row in ["stockroom", "src", "main.byd", "Main", "dashboard.byd"] {
        assert!(glow.shows(row), "no row {row:?}: {:?}", glow.texts());
    }
}

/// The start window is small and Iris's own; a project has a larger one in its
/// place, named after it, and closing the project gives the first back.
#[test]
fn the_start_window_gives_way_to_the_projects_and_comes_back() {
    let data = scratch("windows").join("data");
    let root = inventory();
    Shelf::at(&data).remember("stockroom", &root).unwrap();
    let mut glow = Glow::start_in(&data, &run_dir("windows"), Start::default(), W, H);
    // Whether the one window there is has this title.
    let only = |g: &Glow, title: &str| {
        let ids = g.interp.surface_ids();
        ids.len() == 1
            && g.interp
                .surface_spec(ids[0])
                .is_some_and(|spec| spec.title == title)
    };
    assert!(only(&glow, "Iris"));
    glow.tap_control("Open stockroom");
    glow.wait_until("the project's window", Duration::from_secs(5), |g| {
        only(g, "stockroom - Iris") && g.shows("main.byd")
    });
    glow.tap_control("stockroom, main menu");
    glow.tap("Close the project");
    glow.wait_until("the start window again", Duration::from_secs(5), |g| {
        only(g, "Iris") && g.has("Open stockroom")
    });
}

/// The top right of the code counts the file's problems, and its arrow takes the
/// caret to the next one.
#[test]
fn the_code_counts_the_problems_of_the_file_and_goes_to_them() {
    let data = scratch("widget").join("data");
    let root = inventory();
    Shelf::at(&data)
        .save_layout(
            &root,
            &Layout {
                mode: "code".to_string(),
                tabs: vec!["src/settings.byd".to_string()],
                active: "src/settings.byd".to_string(),
                ..Layout::default()
            },
        )
        .unwrap();
    let mut glow = Glow::start_in(
        &data,
        &run_dir("widget"),
        Start {
            project: Some(root),
            attach: None,
        },
        W,
        H,
    );
    glow.wait_until("the file and its check", Duration::from_secs(5), |g| {
        g.shows("settings.byd") && g.shows_containing("1 warning")
    });
    // `settings.byd` has the project's one warning, at 14:5.
    assert!(glow.has("1 warning in this file"), "{:?}", glow.texts());
    glow.tap_control("Next problem");
    glow.wait_until("the caret", Duration::from_secs(2), |g| {
        g.caret() == Some((14, 5))
    });
}
