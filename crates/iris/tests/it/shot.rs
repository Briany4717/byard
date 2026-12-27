//! Iris drawn by `App::shot`, the same program `App::run` opens, with the
//! real controller: it draws without a fault. Where there is no GPU the
//! shot cannot be taken and the test says so and passes; `pictures` checks
//! the layout without one.

use std::sync::Arc;

use byard::{ByardError, Shot};
use iris::running::DiscoverySource;
use iris::{Iris, Start};

use crate::common::{inventory, run_dir, scratch};

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn iris_with_a_project_draws_without_a_fault() {
    let _gpu = crate::common::shot_turn();
    let dir = scratch("shot");
    let iris = Iris::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(run_dir("shot"))),
        Start {
            project: Some(inventory()),
            attach: None,
        },
    )
    .with_system_language(iris::words::Language::En);
    let png = dir.join("iris.png");
    let res = iris::with(iris)
        .size(1280, 720)
        .shot(&png, &Shot::after(1500).system_dark(true).scale(2.0));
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

/// Iris attached to a running app, its window and element tree in the
/// Live side, drawn by `App::shot`. With `IRIS_SHOTS` set to a
/// folder, the picture is kept there.
#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn iris_attached_to_an_app_draws_its_tree() {
    let _gpu = crate::common::shot_turn();
    let dir = scratch("shot-live");
    let run = run_dir("shot-live");
    let app = crate::common::InspectedApp::start(&run, "shop", crate::common::SHOP, 1100.0, 720.0);
    let iris = Iris::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(&run)),
        Start {
            project: Some(app.root.clone()),
            attach: Some(std::process::id()),
        },
    )
    .with_system_language(iris::words::Language::En);
    let png = dir.join("iris-live.png");
    let res = iris::with(iris)
        .size(1280, 720)
        .shot(&png, &Shot::after(3000).system_dark(true).scale(2.0));
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return;
        }
    }
    res.unwrap();
    let img = image::open(&png).unwrap();
    assert_eq!((img.width(), img.height()), (2560, 1440));
    if let Some(keep) = std::env::var_os("IRIS_SHOTS") {
        let keep = std::path::PathBuf::from(keep);
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::copy(&png, keep.join("live-tree.png")).unwrap();
    }
}

/// Iris inspecting an element of an attached app: the element selected in
/// the tree, outlined in the wireframe, and its attributes under the tree,
/// each style value with its tier and line. The tap lands where the same
/// screen, run headless, puts the element's line.
#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn iris_inspecting_an_element_draws_its_attributes() {
    let _gpu = crate::common::shot_turn();
    let dir = scratch("shot-attributes");
    let run = run_dir("shot-attributes");
    let app = crate::common::InspectedApp::start(&run, "shop", crate::common::SHOP, 1100.0, 720.0);
    let start = || Start {
        project: Some(app.root.clone()),
        attach: Some(std::process::id()),
    };
    let line = {
        let mut glow =
            crate::common::Glow::start_in(&dir.join("probe"), &run, start(), 1280.0, 720.0);
        glow.wait_until("the tree", std::time::Duration::from_secs(10), |g| {
            g.shows("item 1")
        });
        glow.line_centre("Text 9V battery")
    };
    let iris = Iris::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(&run)),
        start(),
    )
    .with_system_language(iris::words::Language::En);
    let png = dir.join("iris-attributes.png");
    let res = iris::with(iris).size(1280, 720).shot(
        &png,
        &Shot::after(4000)
            .system_dark(true)
            .wait(3000)
            .tap(line.0, line.1)
            .scale(2.0),
    );
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return;
        }
    }
    res.unwrap();
    let img = image::open(&png).unwrap();
    assert_eq!((img.width(), img.height()), (2560, 1440));
    if let Some(keep) = std::env::var_os("IRIS_SHOTS") {
        let keep = std::path::PathBuf::from(keep);
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::copy(&png, keep.join("inspector-attributes.png")).unwrap();
    }
}
