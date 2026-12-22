//! Running apps: found on the start screen, attached, and gone again.

use std::time::Duration;

use glowjar::Start;

use crate::common::{Glow, InspectedApp, SHOP, Sleeper, announce, inventory, withdraw};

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
    let mut glow = Glow::start("attach", Start::default());
    let app = InspectedApp::start(&glow.run, "shop", SHOP, 800.0, 600.0);
    glow.wait_until("the app", Duration::from_secs(1), |g| g.shows("Attach"));
    glow.streams = 2;
    glow.tap("Attach");
    glow.wait_until("the attached app", Duration::from_secs(10), |g| {
        g.shows("Attached") && g.shows("main.byd")
    });
    // The Live tool window, docked on the right, with what the app's server
    // says of it.
    assert!(glow.shows("Live"), "{:?}", glow.texts());
    assert!(glow.shows(&format!("Byard {}", env!("CARGO_PKG_VERSION"))));
    assert!(glow.shows("800 × 600"));
    assert!(app.root.ends_with("shop"));
}

#[test]
fn an_app_that_does_not_answer_is_not_attached_and_says_why() {
    let app = Sleeper::start();
    let mut glow = Glow::start("no-answer", Start::default());
    announce(&glow.run, "stockroom", app.pid(), &inventory());
    glow.wait_until("the app", Duration::from_secs(5), |g| g.shows("Attach"));
    glow.tap("Attach");
    glow.wait_until("the line", Duration::from_secs(5), |g| {
        g.shows_containing("cannot attach to stockroom")
    });
    assert!(glow.shows("Not attached"), "{:?}", glow.texts());
    // What the discovery file says is still shown.
    assert!(
        glow.shows("Byard 0.9.3"),
        "the Byard version: {:?}",
        glow.texts()
    );
    assert!(glow.shows(&app.pid().to_string()));
    assert!(glow.shows("main.byd"), "the app's project is open");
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
    // The app runs in this process, as the test's own server.
    let mut glow = Glow::start(
        "attach-pid",
        Start {
            project: None,
            attach: Some(std::process::id()),
        },
    );
    glow.streams = 2;
    let _app = InspectedApp::start(&glow.run, "shop", SHOP, 800.0, 600.0);
    glow.wait_until("the attached app", Duration::from_secs(10), |g| {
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
