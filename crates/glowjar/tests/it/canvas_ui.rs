//! The design canvas driven as a person drives it, through Glowjar's own
//! views, headless: a click on a preview selects, the Attributes panel
//! shows the element, and its controls write the file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use glowjar::Start;
use glowjar::layout::{Layout, Shelf};

use crate::canvas::inventory_copy;
use crate::common::{Glow, run_dir, scratch};

/// Glowjar on `root` with `file` open on the design canvas, its previews
/// drawn.
fn design(name: &str, root: &Path, file: &str) -> Glow {
    let data = scratch(name).join("data");
    Shelf::at(&data)
        .save_layout(
            root,
            &Layout {
                mode: "design".to_string(),
                tabs: vec![file.to_string()],
                active: file.to_string(),
                structure_open: false,
                expanded: vec![String::new(), "src".to_string()],
                ..Layout::default()
            },
        )
        .unwrap();
    let start = Start {
        project: Some(root.to_path_buf()),
        attach: None,
    };
    let mut glow = Glow::start_in(&data, &run_dir(name), start, 1440.0, 900.0);
    glow.answer_all();
    glow.wait_until("a preview drew", Duration::from_secs(30), |g| {
        g.shows_containing(" previews") && g.preview_drawn()
    });
    // At their actual size, so a point in a cell is a point in its preview
    // whatever room the palette and the panel leave.
    // The zoom's "1:1", not the caret's place in the status bar below it.
    let actual = glow
        .places_of("1:1")
        .into_iter()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    glow.tap_at(actual);
    glow.wait_until(
        "the previews were at their size",
        Duration::from_secs(10),
        |g| g.shows("100%"),
    );
    glow
}

/// A point inside the cell under the label `label`, `down` pixels below it.
fn in_cell(glow: &Glow, label: &str, down: f32) -> (f32, f32) {
    let (x, y) = glow.place_of(label);
    (x + 20.0, y + down)
}

/// Taps at `at` until the panel shows `text`: the cell's first frame may
/// still be on its way.
fn select(glow: &mut Glow, at: (f32, f32), text: &str) {
    for _ in 0..100 {
        glow.tap_at(at);
        if glow.shows(text) {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
        glow.answer_all();
        if glow.shows(text) {
            return;
        }
    }
    panic!("{text:?} never showed; on screen: {:?}", glow.texts());
}

#[test]
fn a_click_on_a_preview_selects_its_element_and_the_panel_lists_it() {
    let root: PathBuf = inventory_copy("ui-select");
    let mut glow = design("ui-select", &root, "src/parts.byd");
    assert!(glow.shows("Select an element on a preview"));
    // In the Tile's padding, under its texts: its column.
    let at = in_cell(&glow, "360 × 120, light", 128.0);
    select(&mut glow, at, "in Tile");
    assert!(glow.shows("Column"), "{:?}", glow.texts());
    // The caret follows the selection: the status bar has its line.
    assert!(glow.shows("19:5"), "{:?}", glow.texts());
    assert!(glow.shows("Layout") && glow.shows("Look"));
    // Escape selects nothing again.
    glow.key("escape");
    glow.wait_until("the selection was dropped", Duration::from_secs(10), |g| {
        g.shows("Select an element on a preview")
    });
}

#[test]
fn dragging_an_attribute_name_writes_once_and_undo_takes_it_back() {
    let root: PathBuf = inventory_copy("ui-scrub");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-scrub", &root, "src/parts.byd");
    let at = in_cell(&glow, "360 × 120, light", 128.0);
    select(&mut glow, at, "in Tile");
    // `gap` is 4; twelve pixels to the right is 16, a step of 4 the project
    // also uses.
    let gap = glow.place_of("gap");
    glow.drag(gap, (gap.0 + 12.0, gap.1));
    // The file is open, so the edit lands in its document, unsaved.
    glow.wait_until("the drag was written", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t != original)
    });
    let written = glow.document_text(&file).unwrap();
    assert_eq!(
        written,
        original.replacen("p: 16,\n        gap: 4,", "p: 16,\n        gap: 16,", 1)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    glow.wait_until("the tab is marked", Duration::from_secs(10), |g| {
        g.shows("*parts.byd")
    });
    // Undo is the first of the two buttons at the right of the panel's
    // header (its 300 pixels, 10 of padding, two 24 pixel buttons 6 apart).
    let (x, y) = glow.place_of("Attributes");
    glow.tap_at((x - 4.0 - 10.0 + 300.0 - 10.0 - 24.0 - 6.0 - 12.0, y));
    glow.wait_until("the edit was undone", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t == original)
    });
    glow.wait_until("the tab is plain again", Duration::from_secs(10), |g| {
        g.shows("parts.byd") && !g.shows("*parts.byd")
    });
}

#[test]
fn an_entry_picked_in_the_palette_is_written_where_the_preview_is_clicked() {
    let root: PathBuf = inventory_copy("ui-place");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-place", &root, "src/parts.byd");
    glow.wait_until("the palette was listed", Duration::from_secs(20), |g| {
        g.shows("Spacer")
    });
    let entry = glow.place_of("Spacer");
    glow.tap_at(entry);
    glow.wait_until("the entry was picked", Duration::from_secs(10), |g| {
        g.shows_containing("to place Spacer")
    });
    // In the Tile's padding, under its texts: into its column.
    let at = in_cell(&glow, "360 × 120, light", 128.0);
    glow.tap_at(at);
    glow.wait_until("the entry was written", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t != original)
    });
    let written = glow.document_text(&file).unwrap();
    assert_eq!(
        written.matches("Spacer").count(),
        original.matches("Spacer").count() + 1
    );
    // Saving writes it.
    glow.key("mod+s");
    glow.wait_until("the file was saved", Duration::from_secs(10), |_| {
        std::fs::read_to_string(&file).unwrap() == written
    });
    // A plain click puts the entry down once it is written.
    glow.wait_until("the entry was put down", Duration::from_secs(10), |g| {
        !g.shows_containing("to place Spacer")
    });
}

#[test]
fn a_double_click_enters_tile_from_the_dashboard_and_back_selects_it_again() {
    let root: PathBuf = inventory_copy("ui-enter");
    let mut glow = design("ui-enter", &root, "src/dashboard.byd");
    // The first tile of the dashboard: under its heading, inside its padding.
    let label = glow.place_of("1280 × 720, light");
    let at = (label.0 + 66.0, label.1 + 140.0);
    select(&mut glow, at, "in Tile");
    glow.double_tap_at(at);
    glow.wait_until(
        "Tile's file opened on the canvas",
        Duration::from_secs(30),
        |g| g.shows("stock value") && g.shows("dashboard.byd"),
    );
    // The trail names where it came from; its Back button is left of it.
    let palette = glow.place_of("Palette");
    let crumb = glow
        .places_of("dashboard.byd")
        .into_iter()
        .find(|p| p.0 > palette.0 && p.1 > palette.1)
        .unwrap();
    glow.tap_at((crumb.0 - 4.0 - 6.0 - 11.0, crumb.1));
    glow.wait_until(
        "the dashboard came back with its selection",
        Duration::from_secs(30),
        |g| g.shows("in Tile") && !g.shows("stock value"),
    );
}

#[test]
fn dragging_a_handle_on_the_canvas_sends_its_travel_and_writes_on_release() {
    let root: PathBuf = inventory_copy("ui-handle");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-handle", &root, "src/parts.byd");
    let at = in_cell(&glow, "360 × 120, light", 128.0);
    select(&mut glow, at, "in Tile");
    // The Tile's column has `gap: 4` between its two texts, so its handle
    // sits between them and a drag down widens it.
    let found = glow.controls(|n| n.name.as_deref() == Some("gap, 4"));
    let Some((_, dot)) = found.last() else {
        panic!("no gap handle; on screen: {:?}", glow.texts());
    };
    let from = (dot.x + dot.width * 0.5, dot.y + dot.height * 0.5);
    let to = (from.0, from.1 + 12.0);
    glow.hold_and_move(from, to);
    // Twelve pixels at 100% is twelve: `dragHandle` was given the travel, so
    // the selection's label shows the value it would write. A handle given
    // nothing stays at 4.
    glow.wait_until("the drag was shown", Duration::from_secs(20), |g| {
        g.shows("gap 16")
    });
    glow.release_at(to);
    glow.wait_until("the release was written", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t != original)
    });
    assert_eq!(
        glow.document_text(&file).unwrap(),
        original.replacen("p: 16,\n        gap: 4,", "p: 16,\n        gap: 16,", 1)
    );
}
