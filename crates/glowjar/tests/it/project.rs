//! Opening a project: its views in the tree, a file in the editor.

use std::time::Duration;

use glowjar::Start;
use glowjar::layout::{Layout, Shelf};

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
fn glowjar_with_a_path_opens_the_project_and_lists_its_views() {
    let mut glow = open_inventory("opens");
    glow.wait_until("the tree", Duration::from_secs(5), |g| g.shows("main.byd"));
    // The project, named as its manifest names it, its folders, and the
    // views of the entry file, which opens in the editor.
    for row in ["stockroom", "src", "main.byd", "Main", "products.byd"] {
        assert!(glow.shows(row), "no row {row:?}: {:?}", glow.texts());
    }
}

/// The inspection widget at the top right of the code counts the file's
/// problems, and its arrow takes the caret to the next one.
#[test]
fn the_inspection_widget_counts_the_problems_of_the_file_and_goes_to_them() {
    let data = scratch("widget").join("data");
    let root = inventory();
    Shelf::at(&data)
        .save_layout(
            &root,
            &Layout {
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
    let x = glow
        .frame
        .texts()
        .iter()
        .filter(|t| t.text == "1" && t.y >= 86.0 && t.y < 112.0)
        .map(|t| t.x)
        .fold(0.0_f32, f32::max);
    assert!(x > 1100.0, "the count is at the right of the code, at {x}");
    // The arrows are the last two icons of the row: up, then down.
    let mut arrows: Vec<[f32; 4]> = glow
        .frame
        .vector_instances()
        .iter()
        .map(|v| v.screen_rect)
        .filter(|r| r[0] > x && r[1] > 86.0 && r[1] < 112.0)
        .collect();
    arrows.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let down = arrows.last().copied().expect("the arrows of the widget");
    glow.tap_at((down[0] + down[2] / 2.0, down[1] + down[3] / 2.0));
    glow.wait_until("the caret", Duration::from_secs(2), |g| g.shows("14:5"));
}
