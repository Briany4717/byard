//! Glowjar with nothing attached does not wake: no timer, no poll, no tick.

use std::time::{Duration, Instant};

use glowjar::Start;

use crate::common::{Glow, ceiling, inventory};

/// Counts the wakes of the logic thread over a second of real time, and
/// holds them to the idle budget.
fn hold_to_the_idle_budget(glow: &mut Glow, what: &str) {
    let allowed = ceiling("idle", "logic_wakes_per_second");
    let started = Instant::now();
    let mut wakes = 0;
    while started.elapsed() < Duration::from_secs(1) {
        wakes += glow.wakes();
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("{what}: {wakes} wakes in a second, ceiling {allowed}");
    assert!(
        wakes as u64 <= allowed,
        "{what}: {wakes} wakes in a second, the ceiling is {allowed}"
    );
}

/// Settles, with the changes made just before a folder was watched read:
/// macOS reports those once, a moment after the watch starts.
fn settle_the_watch(glow: &mut Glow) {
    if cfg!(target_os = "macos") {
        std::thread::sleep(Duration::from_secs(1));
        glow.apply();
    }
    glow.answer_all();
    glow.icons_ready();
    // What starting asked for, the first listing and the icons, is done: a
    // busy machine takes its time. Something that polls never gets here, or
    // is counted afterwards.
    let started = Instant::now();
    let mut last = started;
    while last.elapsed() < Duration::from_millis(250) {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "it still wakes 20 s after it started"
        );
        if glow.wakes() > 0 {
            last = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_start_screen_with_no_app_running_does_not_wake() {
    let mut glow = Glow::start("idle-welcome", Start::default());
    settle_the_watch(&mut glow);
    hold_to_the_idle_budget(&mut glow, "the start screen");
}

#[test]
fn an_open_project_with_nothing_attached_does_not_wake() {
    let mut glow = Glow::start(
        "idle-project",
        Start {
            project: Some(inventory()),
            attach: None,
        },
    );
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd") && g.shows_containing("errors")
    });
    settle_the_watch(&mut glow);
    hold_to_the_idle_budget(&mut glow, "an open project");
}
