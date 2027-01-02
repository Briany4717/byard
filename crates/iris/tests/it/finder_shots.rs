//! Search Everywhere, Recent Locations and the sticky lines drawn by
//! `App::shot`, the program `App::run` opens, driven by its keys. Where there
//! is no GPU the shot cannot be taken and the test says so and passes. With
//! `IRIS_SHOTS` set, the pictures are written there to be looked at.

use std::path::Path;
use std::sync::Arc;

use byard::{ByardError, Shot};
use iris::layout::{Layout, Shelf};
use iris::running::DiscoverySource;
use iris::{Iris, Start};

use crate::canvas_shots::picture;
use crate::common::{inventory, run_dir, scratch};

/// A chord as `Shot::key_with` takes it.
fn chord(plan: Shot, chord: &str) -> Shot {
    let (mods, key) = byard_core::KeyModifiers::parse_chord(chord).unwrap();
    plan.key_with(&key, mods)
}

/// Iris on the inventory example in `mode`, driven by `plan`, drawn into `png`.
/// False when there is no GPU.
fn shoot(name: &str, mode: &str, png: &Path, plan: &Shot) -> bool {
    let dir = scratch(name);
    Shelf::at(dir.join("data"))
        .save_layout(
            &inventory(),
            &Layout {
                mode: mode.to_string(),
                ..Layout::default()
            },
        )
        .unwrap();
    let iris = Iris::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(run_dir(name))),
        Start {
            project: Some(inventory()),
            attach: None,
        },
    )
    .with_system_language(iris::words::Language::En);
    let res = iris::with(iris).size(1280, 800).shot(png, plan);
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return false;
        }
    }
    res.unwrap();
    let img = image::open(png).unwrap();
    assert_eq!((img.width(), img.height()), (1280, 800));
    true
}

/// Opens Search Everywhere on its Views tab, types `view` and opens it.
fn open_view(plan: Shot, view: &str) -> Shot {
    let plan = chord(plan, "mod+shift+n").wait(1000);
    chord(plan, "ctrl+tab")
        .wait(500)
        .type_text(view)
        .wait(1500)
        .key("Enter")
        .wait(3000)
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn search_everywhere_draws_its_ranked_results() {
    let _gpu = crate::common::shot_turn();
    let png = picture("search-everywhere");
    // The Files tab, then round to All, and a few letters of a view.
    let mut plan = chord(
        Shot::after(3000).system_dark(true).wait(1500),
        "mod+shift+n",
    )
    .wait(1000);
    for _ in 0..5 {
        plan = chord(plan, "ctrl+tab").wait(100);
    }
    let plan = plan
        .type_text("prodl")
        .wait(2000)
        .key("Down")
        .wait(200)
        .scale(1.0);
    shoot("shot-search", "design", &png, &plan);
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn recent_locations_draws_the_places_with_their_lines() {
    let _gpu = crate::common::shot_turn();
    let png = picture("recent-locations");
    let plan = open_view(Shot::after(3000).system_dark(true).wait(1500), "ProductRow");
    let plan = open_view(plan, "StockBadge");
    let plan = open_view(plan, "Dashboard");
    let plan = chord(plan, "mod+shift+e").wait(2000).scale(1.0);
    shoot("shot-recent", "design", &png, &plan);
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_code_view_keeps_the_blocks_of_its_first_line_at_the_top() {
    let _gpu = crate::common::shot_turn();
    let png = picture("sticky-lines");
    let plan = chord(
        Shot::after(3000).system_dark(true).wait(1500),
        "mod+shift+n",
    )
    .wait(1000);
    let plan = chord(plan, "ctrl+tab").wait(100);
    let plan = chord(plan, "ctrl+tab").wait(100);
    let plan = plan
        .type_text("empty")
        .wait(1500)
        .key("Enter")
        .wait(2000)
        .scale(1.0);
    shoot("shot-sticky", "code", &png, &plan);
}
