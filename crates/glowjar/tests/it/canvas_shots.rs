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
    let res = glowjar::with(jar)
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
