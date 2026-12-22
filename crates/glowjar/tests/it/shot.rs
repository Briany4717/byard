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
    let _gpu = crate::common::shot_turn();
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
