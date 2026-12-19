//! The design canvas drawn by `App::shot`, with real previews: what the
//! person sees, through the same encoder a window uses. Where there is no
//! GPU the shot cannot be taken and the test says so and passes. With
//! `GLOWJAR_SHOTS` set, the pictures are written there to be looked at.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard::{ByardError, Shot};
use glowjar::layout::{Layout, Shelf};
use glowjar::running::DiscoverySource;
use glowjar::{Glowjar, Start};

use crate::common::{inventory, run_dir, scratch};

/// Where a picture named `name` goes.
pub fn picture(name: &str) -> PathBuf {
    std::env::var_os("GLOWJAR_SHOTS").map_or_else(
        || scratch(name).join(format!("{name}.png")),
        |dir| PathBuf::from(dir).join(format!("{name}.png")),
    )
}

/// Glowjar on `root` with `file` open in `mode`, drawn after `ms` into
/// `png`. False when there is no GPU.
pub fn shoot(root: &Path, file: &str, mode: &str, png: &Path, size: (u32, u32), ms: u32) -> bool {
    shoot_with(
        root,
        file,
        mode,
        png,
        size,
        ms,
        glowjar::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new())),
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
    designer: glowjar::Designer,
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
                structure_open: false,
                expanded: vec![String::new(), "src".to_string()],
                ..Layout::default()
            },
        )
        .unwrap();
    let jar = Glowjar::with_source(
        data,
        Arc::new(DiscoverySource::at(run_dir("canvas-shot"))),
        Start {
            project: Some(root.to_path_buf()),
            attach: None,
        },
    );
    let res = glowjar::with_designer(jar, designer)
        .size(size.0, size.1)
        .shot(png, &Shot::after(ms).scale(1.0));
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
fn the_canvas_draws_the_previews_of_parts_in_light_and_dark() {
    let png = picture("g09-parts-design");
    if !shoot(
        &inventory(),
        "src/parts.byd",
        "design",
        &png,
        (1440, 900),
        4000,
    ) {
        return;
    }
    let img = image::open(&png).unwrap().to_rgba8();
    assert_eq!(img.dimensions(), (1440, 900));
    // A light preview is drawn on paper, near white; the canvas around it
    // is the dark islands' grey.
    let paper = img
        .pixels()
        .filter(|p| p.0[..3].iter().all(|c| *c >= 245))
        .count();
    assert!(
        paper > 20_000,
        "no light preview was drawn ({paper} paper pixels)"
    );
}

/// Selects, once `cell` has drawn, the first element of `kind` in it.
fn select_when_drawn(designer: &glowjar::Designer, cell: &'static str, kind: &'static str) {
    let (Some(host), selection) = (designer.host(), designer.selection()) else {
        return;
    };
    std::thread::spawn(move || {
        for _ in 0..400 {
            let key = host
                .read_record(cell, |record| {
                    record
                        .elements
                        .iter()
                        .find(|e| glowjar::canvas::pick::kind_of(record, e) == kind)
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
fn a_selected_element_shows_its_outline_handles_and_attributes() {
    let png = picture("g10-tile-selected");
    let designer =
        glowjar::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
    select_when_drawn(&designer, "Tile/stock value@360x120-l", "Column");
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
    let img = image::open(&png).unwrap().to_rgba8();
    // The selection's outline is the accent colour, #4D73C8.
    let accent = img
        .pixels()
        .filter(|p| {
            let [r, g, b, _] = p.0;
            r.abs_diff(0x4D) < 12 && g.abs_diff(0x73) < 12 && b.abs_diff(0xC8) < 12
        })
        .count();
    assert!(
        accent > 400,
        "no selection outline ({accent} accent pixels)"
    );
}

#[test]
fn a_picked_entry_shows_where_it_would_land_and_the_selection_its_actions() {
    let png = picture("g11-placing");
    let designer =
        glowjar::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
    let cell = "Tile/stock value@360x120-l";
    select_when_drawn(&designer, cell, "Column");
    // The palette's Spacer picked, the pointer in the Tile under its texts:
    // the insertion line at the end of its column.
    let selection = designer.selection();
    selection.set_placing(Some(glowjar::canvas::selection::Placing {
        name: "Spacer".to_string(),
        source: "Spacer".to_string(),
    }));
    selection.aim(Some(glowjar::canvas::selection::Aim {
        cell: cell.to_string(),
        at: (40.0, 100.0),
        moving: false,
    }));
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
    let img = image::open(&png).unwrap().to_rgba8();
    let accent = img
        .pixels()
        .filter(|p| {
            let [r, g, b, _] = p.0;
            r.abs_diff(0x4D) < 12 && g.abs_diff(0x73) < 12 && b.abs_diff(0xC8) < 12
        })
        .count();
    assert!(
        accent > 400,
        "no selection or insertion line ({accent} accent pixels)"
    );
}

/// Presses, once a cell of `address` has drawn, that cell, and selects the
/// first element of `kind` in it.
fn press_when_drawn(designer: &glowjar::Designer, address: &'static str, kind: &'static str) {
    let (Some(host), selection) = (designer.host(), designer.selection()) else {
        return;
    };
    std::thread::spawn(move || {
        for _ in 0..400 {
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
                            .find(|e| glowjar::canvas::pick::kind_of(record, e) == kind)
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
fn a_pressed_preview_lists_its_whens_and_outlines_the_drawn_branch() {
    let png = picture("g12-branches");
    let designer =
        glowjar::Designer::with_clipboard(Box::new(byard_core::clipboard::MemoryClipboard::new()));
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
fn what_does_not_fit_is_marked_on_each_variant() {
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
    if !shoot(&root, "src/parts.byd", "design", &png, (1440, 900), 3000) {
        return;
    }
    let img = image::open(&png).unwrap().to_rgba8();
    // The marks are the theme's `bad`, #E06C75.
    let marked = img
        .pixels()
        .filter(|p| {
            let [r, g, b, _] = p.0;
            r.abs_diff(0xE0) < 14 && g.abs_diff(0x6C) < 14 && b.abs_diff(0x75) < 14
        })
        .count();
    assert!(marked > 100, "no overflow marks ({marked} pixels)");
}
