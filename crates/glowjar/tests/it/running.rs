//! Running apps: found on the start screen, attached, and gone again.

use std::time::Duration;

use glowjar::Start;

use crate::common::{Glow, Sleeper, announce, inventory, withdraw};

#[test]
fn the_start_screen_says_how_to_start_an_app_when_none_is_running() {
    let glow = Glow::start("none-running", Start::default());
    assert!(
        glow.shows("No app is running with inspect."),
        "{:?}",
        glow.texts()
    );
    assert!(glow.shows("Running apps"));
    assert!(glow.shows("Recent projects"));
}

#[test]
fn a_running_app_appears_on_the_start_screen_within_a_second() {
    let app = Sleeper::start();
    let mut glow = Glow::start("appears", Start::default());
    assert!(glow.shows("No app is running with inspect."));
    announce(&glow.run, "stockroom", app.pid(), &inventory());
    let took = glow.wait_until("the app on the start screen", Duration::from_secs(1), |g| {
        g.shows("stockroom")
    });
    println!("listed after {took:?}");
    let line = format!("Byard 0.9.3, process {}", app.pid());
    assert!(glow.shows(&line), "{:?}", glow.texts());
    assert!(glow.shows("Attach"));
}

#[test]
fn attaching_opens_the_app_project_and_shows_its_byard_version() {
    let app = Sleeper::start();
    let mut glow = Glow::start("attach", Start::default());
    announce(&glow.run, "stockroom", app.pid(), &inventory());
    glow.wait_until("the app", Duration::from_secs(5), |g| g.shows("Attach"));
    glow.tap("Attach");
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd")
    });
    // The Live tool window, docked on the right, with the app's facts.
    assert!(glow.shows("Live"), "{:?}", glow.texts());
    assert!(glow.shows("Attached"));
    assert!(glow.shows("0.9.3"), "the Byard version: {:?}", glow.texts());
    assert!(glow.shows(&app.pid().to_string()));
}

#[test]
fn an_attached_app_that_stops_sends_glowjar_back_to_the_start_screen_with_a_line() {
    let app = Sleeper::start();
    let mut glow = Glow::start("stops", Start::default());
    announce(&glow.run, "stockroom", app.pid(), &inventory());
    glow.wait_until("the app", Duration::from_secs(5), |g| g.shows("Attach"));
    glow.tap("Attach");
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd")
    });

    // The app exits and removes its file, as an app does.
    withdraw(&glow.run, "stockroom", app.pid());
    let line = format!("stockroom stopped (process {}).", app.pid());
    glow.wait_until("the start screen", Duration::from_secs(2), |g| {
        g.shows(&line)
    });
    assert!(
        glow.shows("No app is running with inspect."),
        "{:?}",
        glow.texts()
    );
    // A line on the start screen, not a dialog: the rest of it is there.
    assert!(glow.shows("Recent projects"));
}

#[test]
fn an_app_that_dies_without_removing_its_file_is_noticed() {
    let mut app = Sleeper::start();
    let mut glow = Glow::start("dies", Start::default());
    announce(&glow.run, "stockroom", app.pid(), &inventory());
    glow.wait_until("the app", Duration::from_secs(5), |g| g.shows("Attach"));
    glow.tap("Attach");
    glow.wait_until("the project", Duration::from_secs(5), |g| {
        g.shows("main.byd")
    });

    // `kill -9`: the file stays, the process is gone.
    app.end();
    let line = format!("stockroom stopped (process {}).", app.pid());
    glow.wait_until(
        "the start screen",
        glowjar::running::RECHECK + Duration::from_secs(2),
        |g| g.shows(&line),
    );
    // The file left behind is removed, as RFC-0077 asks of a client.
    assert!(
        !glow
            .run
            .join(format!("stockroom-{}.json", app.pid()))
            .exists()
    );
}

#[test]
fn attach_by_process_id_attaches_when_the_app_appears() {
    let app = Sleeper::start();
    let mut glow = Glow::start(
        "attach-pid",
        Start {
            project: None,
            attach: Some(app.pid()),
        },
    );
    announce(&glow.run, "stockroom", app.pid(), &inventory());
    glow.wait_until("the attached app", Duration::from_secs(5), |g| {
        g.shows("Attached") && g.shows("main.byd")
    });
}

#[test]
fn a_damaged_discovery_file_is_listed_as_a_problem_not_an_app() {
    let mut glow = Glow::start("damaged", Start::default());
    std::fs::write(glow.run.join("broken-12.json"), "{ not json").unwrap();
    glow.wait_until("the problem line", Duration::from_secs(1), |g| {
        g.shows_containing("broken-12.json is not a discovery file")
    });
    assert!(
        glow.shows("No app is running with inspect."),
        "{:?}",
        glow.texts()
    );
}
