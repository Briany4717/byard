//! What a person meets first, drawn by `App::shot`: the form of a new project,
//! the first steps, and the form to say what they think. Where there is no GPU
//! the shot cannot be taken and the test says so and passes. With `IRIS_SHOTS`
//! set, the pictures are written there to be looked at.

use std::path::Path;
use std::sync::Arc;

use byard::{ByardError, Shot};
use iris::running::DiscoverySource;
use iris::{Iris, Start};

use crate::canvas_shots::picture;
use crate::common::{Glow, run_dir, scratch};

/// Iris with its data in `data`, showing the first steps, driven by `plan`.
fn shoot(name: &str, data: &Path, start: Start, (w, h): (u32, u32), plan: &Shot) {
    let png = picture(name);
    let apps = Arc::new(DiscoverySource::at(run_dir(name)));
    let iris = Iris::with_source(data, apps, start)
        .with_system_language(iris::words::Language::En)
        .guiding();
    let res = iris::with(iris).size(w, h).shot(&png, plan);
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return;
        }
    }
    res.unwrap();
    let img = image::open(&png).unwrap();
    assert_eq!((img.width(), img.height()), (w, h));
}

/// A project made as Iris makes it, in `base`.
fn made(base: &Path) -> Start {
    let within = base.join("work");
    let root = iris::projects::create("Tea list", &within.to_string_lossy(), "screen").unwrap();
    Start {
        project: Some(root),
        attach: None,
    }
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_form_of_a_new_project_is_drawn_in_the_start_window() {
    let _gpu = crate::common::shot_turn();
    let data = scratch("start-new-project").join("data");
    // Where its button is, from the same window.
    let probe = run_dir("start-new-project-probe");
    let glow = Glow::start_in(&data, &probe, Start::default(), 800.0, 450.0);
    let (x, y) = glow.place_of("Create a project");
    let plan = Shot::after(1500)
        .system_dark(true)
        .wait(500)
        .tap(x, y)
        .wait(500)
        .type_text("Tea list")
        .wait(1000)
        .scale(1.0);
    shoot(
        "start-new-project",
        &data,
        Start::default(),
        (800, 450),
        &plan,
    );
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_first_step_is_beside_the_first_picture_of_a_new_project() {
    let _gpu = crate::common::shot_turn();
    let base = scratch("first-step");
    let plan = Shot::after(4000).system_dark(true).wait(3000).scale(1.0);
    shoot(
        "first-step",
        &base.join("data"),
        made(&base),
        (1280, 720),
        &plan,
    );
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn the_form_to_say_what_one_thinks_shows_the_numbers_that_go_with_it() {
    let _gpu = crate::common::shot_turn();
    let base = scratch("say-what-you-think");
    let data = base.join("data");
    iris::layout::Shelf::at(&data).keep_steps(6).unwrap();
    let (mods, key) = byard_core::KeyModifiers::parse_chord("mod+shift+p").unwrap();
    let plan = Shot::after(3000)
        .system_dark(true)
        .wait(1500)
        .key_with(&key, mods)
        .wait(1000)
        .type_text("say what")
        .wait(1500)
        .key("Enter")
        .wait(1500)
        .type_text("The canvas went white when I pressed Split.")
        .wait(500)
        .scale(1.0);
    shoot("say-what-you-think", &data, made(&base), (1280, 720), &plan);
}
