//! The design canvas driven as a person drives it, through Iris's own
//! views, headless: a click on a preview selects, the Attributes panel
//! shows the element, and its controls write the file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use iris::Start;
use iris::layout::{Layout, Shelf};

use crate::canvas::inventory_copy;
use crate::common::{Glow, run_dir, scratch};

/// Iris on `root` with `file` open on the design canvas, its previews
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
        g.preview_drawn()
    });
    // At their actual size, so a point in a cell is a point in its preview
    // whatever room the sides leave.
    glow.tap_control("Actual size");
    glow.wait_until(
        "the previews were at their size",
        Duration::from_secs(10),
        |g| g.shows("100%"),
    );
    glow
}

/// The point `(right, down)` of the preview in the cell named `cell`, under
/// the cell's own line.
fn in_cell(glow: &mut Glow, cell: &str, right: f32, down: f32) -> (f32, f32) {
    let found = glow.controls(|n| n.name.as_deref() == Some(cell));
    let Some((_, at)) = found.first() else {
        panic!("no cell {cell:?}; on screen: {:?}", glow.texts());
    };
    (at.x + right, at.y + 30.0 + down)
}

/// In the padding of the Tile that `parts.byd` previews, under its texts: its
/// column.
fn in_tile(glow: &mut Glow) -> (f32, f32) {
    in_cell(glow, "Tile/stock value, 240 × 120, light", 24.0, 84.0)
}

/// Taps at `at` until the panel shows an element of `view`: the cell's first frame may
/// still be on its way.
fn select(glow: &mut Glow, at: (f32, f32), view: &str) {
    let text = format!("in {view}, ");
    for _ in 0..100 {
        glow.tap_at(at);
        if glow.shows_containing(&text) {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
        glow.answer_all();
        if glow.shows_containing(&text) {
            return;
        }
    }
    panic!("{text:?} never showed; on screen: {:?}", glow.texts());
}

#[test]
fn a_click_on_a_preview_selects_its_element_and_the_panel_lists_it() {
    let root: PathBuf = inventory_copy("ui-select");
    let mut glow = design("ui-select", &root, "src/parts.byd");
    assert!(glow.shows("Nothing is chosen"));
    let at = in_tile(&mut glow);
    select(&mut glow, at, "Tile");
    assert!(glow.shows("Column"), "{:?}", glow.texts());
    // The caret follows the selection: the status bar has its line.
    assert_eq!(glow.caret(), Some((19, 5)));
    assert!(glow.shows("Layout") && glow.shows("Look"));
    // Escape selects nothing again.
    glow.key("escape");
    glow.wait_until("the selection was dropped", Duration::from_secs(10), |g| {
        g.shows("Nothing is chosen")
    });
}

#[test]
fn dragging_an_attribute_name_writes_once_and_undo_takes_it_back() {
    let root: PathBuf = inventory_copy("ui-scrub");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-scrub", &root, "src/parts.byd");
    let at = in_tile(&mut glow);
    select(&mut glow, at, "Tile");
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
        g.has("parts.byd, modified")
    });
    glow.tap_control("Undo");
    glow.wait_until("the edit was undone", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t == original)
    });
    glow.wait_until("the tab is plain again", Duration::from_secs(10), |g| {
        !g.has("parts.byd, modified")
    });
    // The canvas has the same keys: once more, and back again.
    glow.key("mod+shift+z");
    glow.wait_until("the edit was made again", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t == written)
    });
    glow.key("mod+z");
    glow.wait_until("and undone again", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t == original)
    });
}

/// What was done on the canvas and what was typed are undone in the order they
/// were done, the canvas's in whatever file it was, and made again in the same.
#[test]
fn undo_takes_back_the_last_thing_done_wherever_it_was() {
    let root: PathBuf = inventory_copy("ui-order");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-order", &root, "src/parts.byd");
    let mut texts = vec![original];
    let changed = |glow: &mut Glow, texts: &mut Vec<String>| {
        let last = texts.last().unwrap();
        glow.wait_until("the file changed", Duration::from_secs(20), |g| {
            g.document_text(&file).is_some_and(|t| t != *last)
        });
        texts.push(glow.document_text(&file).unwrap());
    };
    let drag_gap = |glow: &mut Glow| {
        let at = in_tile(glow);
        select(glow, at, "Tile");
        glow.tap_control("Select the parent");
        glow.wait_until("the column was chosen", Duration::from_secs(20), |g| {
            g.shows("gap")
        });
        let gap = glow.place_of("gap");
        glow.drag(gap, (gap.0 + 12.0, gap.1));
    };
    drag_gap(&mut glow);
    changed(&mut glow, &mut texts);
    // A line typed at the top, as the code's keys type it.
    let key = iris::buffers::Buffers::key_of(&file.canonicalize().unwrap());
    let doc = glow.buffers.documents().get(&key).unwrap();
    doc.update(|b| {
        b.set_selection(byard_compiler::code::Selection::caret(
            byard_compiler::code::Pos::new(0, 0),
        ));
        b.type_text("/", 0)
    });
    changed(&mut glow, &mut texts);
    // Its line is one comment more, and the element is where it was.
    drag_gap(&mut glow);
    changed(&mut glow, &mut texts);
    for text in texts.iter().rev().skip(1) {
        glow.tap_control("Undo");
        glow.wait_until("one thing undone", Duration::from_secs(20), |g| {
            g.document_text(&file).as_ref() == Some(text)
        });
    }
    for text in &texts[1..] {
        glow.tap_control("Redo");
        glow.wait_until("one thing made again", Duration::from_secs(20), |g| {
            g.document_text(&file).as_ref() == Some(text)
        });
    }
}

#[test]
fn an_entry_picked_in_the_palette_is_written_where_the_preview_is_clicked() {
    let root: PathBuf = inventory_copy("ui-place");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-place", &root, "src/parts.byd");
    glow.tap_control("Everything that can be placed");
    glow.wait_until("the palette opened", Duration::from_secs(20), |g| {
        g.has("Search the palette")
    });
    glow.tap_control("Search the palette");
    glow.type_text("spacer");
    glow.wait_until("the palette was searched", Duration::from_secs(20), |g| {
        g.has("Place Spacer") && !g.shows("Checkbox")
    });
    glow.tap_control("Place Spacer");
    glow.wait_until("the entry was picked", Duration::from_secs(10), |g| {
        g.shows_containing("Press where Spacer goes.")
    });
    let at = in_tile(&mut glow);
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
        !g.shows_containing("Press where Spacer goes.")
    });
}

#[test]
fn a_double_click_enters_tile_from_the_dashboard_and_back_selects_it_again() {
    let root: PathBuf = inventory_copy("ui-enter");
    let mut glow = design("ui-enter", &root, "src/dashboard.byd");
    // The first tile of the dashboard: under its heading, inside its padding.
    let at = in_cell(
        &mut glow,
        "Dashboard/made up, 1280 × 720, light",
        60.0,
        170.0,
    );
    select(&mut glow, at, "Tile");
    glow.double_tap_at(at);
    glow.wait_until(
        "Tile's file opened on the canvas",
        Duration::from_secs(30),
        |g| g.shows("stock value") && g.shows("dashboard.byd"),
    );
    // The trail names where it came from.
    glow.tap_control("Back to dashboard.byd");
    glow.wait_until(
        "the dashboard came back with its selection",
        Duration::from_secs(30),
        |g| g.shows_containing("in Tile, ") && !g.shows("stock value"),
    );
}

/// The list of problems is empty, and what is drawn after it stays in its own place.
#[test]
fn the_panel_under_the_file_moves_nothing_beside_it() {
    let root = scratch("ui-foot-project").canonicalize().unwrap();
    std::fs::write(
        root.join("byard.toml"),
        "[project]\nname = \"hello\"\nentry = \"main.byd\"\nedition = \"2027\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("main.byd"),
        "View Main() { Text(\"Hello\") }\n\npreview \"it\" #[size: (120, 60)] { Main() }\n",
    )
    .unwrap();
    let mut glow = design("ui-foot", &root, "main.byd");
    glow.wait_until("it was checked", Duration::from_secs(30), |g| {
        g.shows("No problems")
    });
    let beside =
        |g: &Glow| ["Attributes", "Live", "Nothing is chosen", "byld"].map(|t| g.place_of(t));
    let was = beside(&glow);
    glow.tap_control("No problems");
    glow.wait_until("the panel opened", Duration::from_secs(10), |g| {
        g.shows_containing("No problems in ")
    });
    assert_eq!(beside(&glow), was);
}

/// The canvas is scrolled first, so what is dragged is where it shows and not where it was
/// laid out, and nothing is selected before: one press picks it and takes it along.
#[test]
fn an_element_is_dragged_in_one_go_on_a_canvas_that_is_scrolled() {
    let root: PathBuf = inventory_copy("ui-drag");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-drag", &root, "src/parts.byd");
    let cell = "Tile/stock value, 240 × 120, light";
    let was = in_cell(&mut glow, cell, 0.0, 0.0);
    glow.wheel_at(was, -2.0);
    let top = in_cell(&mut glow, cell, 0.0, 0.0);
    assert!((was.1 - top.1 - 80.0).abs() < 1.0, "{was:?} {top:?}");
    glow.answer_all();

    // The label, which is under the value, to over it.
    let label = in_cell(&mut glow, cell, 40.0, 66.0);
    let over = in_cell(&mut glow, cell, 40.0, 18.0);
    glow.hold_and_move(label, over);
    let held = in_cell(&mut glow, cell, 0.0, 0.0);
    assert!(
        (held.1 - top.1).abs() < 0.5,
        "the canvas moved: {held:?} {top:?}"
    );
    glow.release_at(over);
    glow.wait_until("the move was written", Duration::from_secs(20), |g| {
        g.document_text(&file).is_some_and(|t| t != original)
    });
    let written = glow.document_text(&file).unwrap();
    let at = |text: &str| written.find(text).unwrap();
    assert!(at("Text(label)") < at("Text(value)"), "{written}");
}

#[test]
fn dragging_a_handle_on_the_canvas_sends_its_travel_and_writes_on_release() {
    let root: PathBuf = inventory_copy("ui-handle");
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let mut glow = design("ui-handle", &root, "src/parts.byd");
    let at = in_tile(&mut glow);
    select(&mut glow, at, "Tile");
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
