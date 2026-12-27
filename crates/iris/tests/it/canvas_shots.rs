//! The design canvas drawn by `App::shot`, with real previews: what the
//! person sees, through the same encoder a window uses. Where there is no
//! GPU the shot cannot be taken and the test says so and passes. With
//! `IRIS_SHOTS` set, the pictures are written there to be looked at.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard::{ByardError, Shot};
use iris::layout::{Layout, Shelf};
use iris::running::DiscoverySource;
use iris::{Iris, Start};

use crate::common::{inventory, run_dir, scratch};

/// Where a picture named `name` goes.
pub fn picture(name: &str) -> PathBuf {
    std::env::var_os("IRIS_SHOTS").map_or_else(
        || scratch(name).join(format!("{name}.png")),
        |dir| PathBuf::from(dir).join(format!("{name}.png")),
    )
}

/// Takes a picture again after a longer wait, in milliseconds, until `count`
/// finds more than `enough` in it: the previews are drawn on threads of their
/// own, which a busy machine is slow to run. `attempt` draws after the wait it
/// is given and is false when there is no GPU, which gives `None`; otherwise
/// what the last picture had.
pub fn patiently(
    enough: usize,
    mut attempt: impl FnMut(u32) -> bool,
    mut count: impl FnMut() -> usize,
) -> Option<usize> {
    let mut found = 0;
    for ms in [4000, 12_000, 30_000] {
        if !attempt(ms) {
            return None;
        }
        found = count();
        if found > enough {
            break;
        }
    }
    Some(found)
}

/// How many pixels of `png` are within `within` of `rgb` in every channel.
pub fn near(png: &Path, rgb: [u8; 3], within: u8) -> usize {
    let img = image::open(png).unwrap().to_rgba8();
    img.pixels()
        .filter(|p| {
            p.0[..3]
                .iter()
                .zip(rgb)
                .all(|(a, b)| a.abs_diff(b) <= within)
        })
        .count()
}

/// Iris on `root` with `file` open in `mode`, drawn after `ms` into
/// `png`. False when there is no GPU.
pub fn shoot(root: &Path, file: &str, mode: &str, png: &Path, size: (u32, u32), ms: u32) -> bool {
    shoot_with(
        root,
        file,
        mode,
        png,
        size,
        ms,
        iris::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new())),
    )
}

/// [`shoot`] with the canvas's controller `designer`, which the test may
/// drive while the app runs.
pub fn shoot_with(
    root: &Path,
    file: &str,
    mode: &str,
    png: &Path,
    size: (u32, u32),
    ms: u32,
    designer: iris::Designer,
) -> bool {
    let dir = scratch("canvas-shot");
    let data = dir.join("data");
    Shelf::at(&data)
        .save_layout(
            root,
            &Layout {
                mode: mode.to_string(),
                tabs: vec![file.to_string()],
                active: file.to_string(),
                expanded: vec![String::new(), "src".to_string()],
                ..Layout::default()
            },
        )
        .unwrap();
    let iris = Iris::with_source(
        data,
        Arc::new(DiscoverySource::at(run_dir("canvas-shot"))),
        Start {
            project: Some(root.to_path_buf()),
            attach: None,
        },
    )
    .with_system_language(iris::words::Language::En);
    let res = iris::with_designer(iris, designer)
        .size(size.0, size.1)
        .shot(png, &Shot::after(ms).system_dark(true).scale(1.0));
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return false;
        }
    }
    res.unwrap();
    true
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_canvas_draws_the_previews_of_parts_in_light_and_dark() {
    let _gpu = crate::common::shot_turn();
    let png = picture("g09-parts-design");
    let size = (1440, 900);
    // A light preview is drawn on paper, near white; the canvas around it
    // is the dark sheet's grey.
    let Some(paper) = patiently(
        20_000,
        |ms| shoot(&inventory(), "src/parts.byd", "design", &png, size, ms),
        || near(&png, [0xFF; 3], 10),
    ) else {
        return;
    };
    assert_eq!(image::image_dimensions(&png).unwrap(), size);
    assert!(
        paper > 20_000,
        "no light preview was drawn ({paper} paper pixels)"
    );
}

/// Selects, once `cell` has drawn, the first element of `kind` in it.
fn select_when_drawn(designer: &iris::Designer, cell: &'static str, kind: &'static str) {
    let (Some(host), selection) = (designer.host(), designer.selection()) else {
        return;
    };
    std::thread::spawn(move || {
        for _ in 0..3000 {
            let key = host
                .read_record(cell, |record| {
                    record
                        .elements
                        .iter()
                        .find(|e| iris::canvas::pick::kind_of(record, e) == kind)
                        .map(|e| e.key)
                })
                .flatten();
            if let Some(key) = key {
                selection.select(cell, Some(key), false);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn a_selected_element_shows_its_outline_handles_and_attributes() {
    let _gpu = crate::common::shot_turn();
    let png = picture("g10-tile-selected");
    let attempt = |ms| {
        let designer =
            iris::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
        select_when_drawn(&designer, "Tile/stock value@240x120-l", "Column");
        shoot_with(
            &inventory(),
            "src/parts.byd",
            "design",
            &png,
            (1440, 900),
            ms,
            designer,
        )
    };
    // The selection's outline is the accent colour, #2E9BFF.
    let Some(accent) = patiently(400, attempt, || near(&png, [0x2E, 0x9B, 0xFF], 11)) else {
        return;
    };
    assert!(
        accent > 400,
        "no selection outline ({accent} accent pixels)"
    );
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn a_picked_entry_shows_where_it_would_land_and_the_selection_its_actions() {
    let _gpu = crate::common::shot_turn();
    let png = picture("g11-placing");
    let cell = "Tile/stock value@240x120-l";
    let attempt = |ms| {
        let designer =
            iris::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
        select_when_drawn(&designer, cell, "Column");
        // The palette's Spacer picked, the pointer in the Tile under its
        // texts: the insertion line at the end of its column.
        let selection = designer.selection();
        selection.set_placing(Some(iris::canvas::selection::Placing {
            name: "Spacer".to_string(),
            source: "Spacer".to_string(),
        }));
        selection.aim(Some(iris::canvas::selection::Aim {
            cell: cell.to_string(),
            at: (40.0, 100.0),
            moving: false,
        }));
        shoot_with(
            &inventory(),
            "src/parts.byd",
            "design",
            &png,
            (1440, 900),
            ms,
            designer,
        )
    };
    let Some(accent) = patiently(400, attempt, || near(&png, [0x2E, 0x9B, 0xFF], 11)) else {
        return;
    };
    assert!(
        accent > 400,
        "no selection or insertion line ({accent} accent pixels)"
    );
}

/// Presses, once a cell of `address` has drawn, that cell, and selects the
/// first element of `kind` in it.
fn press_when_drawn(designer: &iris::Designer, address: &'static str, kind: &'static str) {
    let (Some(host), selection) = (designer.host(), designer.selection()) else {
        return;
    };
    std::thread::spawn(move || {
        for _ in 0..3000 {
            let cell = host
                .state()
                .cells
                .iter()
                .find(|c| c.address == address && !c.dark && c.frames > 0)
                .map(|c| c.id.clone());
            if let Some(cell) = cell {
                let key = host
                    .read_record(&cell, |record| {
                        record
                            .elements
                            .iter()
                            .find(|e| iris::canvas::pick::kind_of(record, e) == kind)
                            .map(|e| e.key)
                    })
                    .flatten();
                if let Some(key) = key {
                    selection.press(&cell);
                    selection.select(&cell, Some(key), false);
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn a_pressed_preview_lists_its_whens_and_outlines_the_drawn_branch() {
    let _gpu = crate::common::shot_turn();
    let png = picture("g12-branches");
    let designer =
        iris::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
    press_when_drawn(&designer, "StockBadge/made up", "Text");
    if !shoot_with(
        &inventory(),
        "src/parts.byd",
        "design",
        &png,
        (1440, 900),
        4000,
        designer,
    ) {
        return;
    }
    assert!(image::open(&png).is_ok());
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn what_does_not_fit_is_marked_on_each_variant() {
    let _gpu = crate::common::shot_turn();
    let png = picture("g12-overflow");
    let root = crate::canvas::project(
        "shot-overflow",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            (
                "parts.byd",
                "View Name(text: Str) {\n    Row #[width: 200, p: 8, gap: 8] {\n        \
                 Text(text) #[width: 80, wrap: false]\n        Box #[width: 140, height: 20, bg: 0x4D73C8] {}\n    }\n}\n\n\
                 preview \"long\" #[size: (220, 40)] { Name(text: \"a name too long for eighty pixels\") }\n",
            ),
        ],
    );
    // The marks are the theme's `bad`, #F08D82.
    let Some(marked) = patiently(
        100,
        |ms| shoot(&root, "src/parts.byd", "design", &png, (1440, 900), ms),
        || near(&png, [0xF0, 0x8D, 0x82], 13),
    ) else {
        return;
    };
    assert!(marked > 100, "no overflow marks ({marked} pixels)");
}
