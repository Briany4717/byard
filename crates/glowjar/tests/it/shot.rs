//! Glowjar drawn by `App::shot`, the same program `App::run` opens, with the
//! real controller: it draws without a fault. Where there is no GPU the
//! shot cannot be taken and the test says so and passes; `pictures` checks
//! the layout without one.

use std::sync::Arc;

use byard::{ByardError, Shot};
use glowjar::running::DiscoverySource;
use glowjar::{Glowjar, Start};

use crate::common::{inventory, run_dir, scratch};

#[test]
fn glowjar_with_a_project_draws_without_a_fault() {
    let dir = scratch("shot");
    let jar = Glowjar::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(run_dir("shot"))),
        Start {
            project: Some(inventory()),
            attach: None,
        },
    );
    let png = dir.join("glowjar.png");
    let res = glowjar::with(jar)
        .size(1280, 720)
        .shot(&png, &Shot::after(1500).scale(2.0));
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return;
        }
    }
    res.unwrap();
    let img = image::open(&png).unwrap();
    assert_eq!((img.width(), img.height()), (2560, 1440));
}

/// Glowjar attached to a running app, its window and element tree in the
/// Live tool window, drawn by `App::shot`. With `GLOWJAR_SHOTS` set to a
/// folder, the picture is kept there.
#[test]
fn glowjar_attached_to_an_app_draws_its_tree() {
    let dir = scratch("shot-live");
    let run = run_dir("shot-live");
    let app = crate::common::InspectedApp::start(&run, "shop", crate::common::SHOP, 1100.0, 720.0);
    let jar = Glowjar::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(&run)),
        Start {
            project: Some(app.root.clone()),
            attach: Some(std::process::id()),
        },
    );
    let png = dir.join("glowjar-live.png");
    let res = glowjar::with(jar)
        .size(1280, 720)
        .shot(&png, &Shot::after(3000).scale(2.0));
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return;
        }
    }
    res.unwrap();
    let img = image::open(&png).unwrap();
    assert_eq!((img.width(), img.height()), (2560, 1440));
    if let Some(keep) = std::env::var_os("GLOWJAR_SHOTS") {
        let keep = std::path::PathBuf::from(keep);
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::copy(&png, keep.join("live-tree.png")).unwrap();
    }
}
