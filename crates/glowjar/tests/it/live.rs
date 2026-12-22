//! Attached to a running app over the inspect protocol: its window's size,
//! its version and its element tree, with the view instances and `for` rows
//! that drew each element (RFC-0077 §1 to §3, G07, G13).

use std::time::Duration;

use glowjar::Start;

use crate::common::{Glow, InspectedApp, SHOP, W, run_dir, scratch};

/// Glowjar attached to a running app, its tree shown, in a window `height`
/// tall.
fn attached(name: &str, height: f32) -> (Glow, InspectedApp) {
    let mut glow = Glow::start_in(
        &scratch(name).join("data"),
        &run_dir(name),
        Start::default(),
        W,
        height,
    );
    let app = InspectedApp::start(&glow.run, "shop", SHOP, 1100.0, 720.0);
    glow.wait_until("the app on the start screen", Duration::from_secs(2), |g| {
        g.shows("Attach")
    });
    glow.streams += 1;
    glow.tap("Attach");
    // `item 1` is a line of the element tree alone: the view names show in
    // the project's tool windows too.
    glow.wait_until("the tree", Duration::from_secs(10), |g| g.shows("item 1"));
    (glow, app)
}

#[test]
fn attaching_shows_the_window_size_and_the_byard_version() {
    let (glow, _app) = attached("live-size", crate::common::H);
    assert!(glow.shows("1100 × 720"), "{:?}", glow.texts());
    assert!(glow.shows("Attached"));
    assert!(
        glow.shows(&format!("Byard {}", env!("CARGO_PKG_VERSION"))),
        "the version the app's server says: {:?}",
        glow.texts()
    );
}

#[test]
fn the_tree_groups_each_row_under_its_view_and_for_item() {
    let (glow, _app) = attached("live-tree", 1000.0);
    for line in [
        "ProductList",
        "item 1",
        "item 3",
        "ProductRow",
        "\"9V battery\"",
        "\"Fuse\"",
    ] {
        assert!(glow.shows(line), "{line}: {:?}", glow.texts());
    }
    assert!(glow.shows("9 elements"), "{:?}", glow.texts());
}

#[test]
fn searching_the_tree_keeps_what_matches_and_the_rows_above_it() {
    let (mut glow, _app) = attached("live-search", crate::common::H);
    glow.tap("Views, elements and text");
    glow.type_text("fuse");
    glow.wait_until("the filtered tree", Duration::from_secs(10), |g| {
        g.shows("\"Fuse\"") && g.shows("item 3") && !g.shows("item 1") && !g.shows("item 2")
    });
    assert!(glow.shows("\"Fuse\""), "{:?}", glow.texts());
    assert!(glow.shows("item 3"), "{:?}", glow.texts());
    assert!(!glow.shows("item 1"), "{:?}", glow.texts());
    assert!(!glow.shows("item 2"));
}

#[test]
fn detaching_ends_the_session_and_the_app_goes_on() {
    let (mut glow, app) = attached("live-detach", crate::common::H);
    glow.tap("Detach");
    glow.settle();
    assert!(!glow.shows("1100 × 720"), "{:?}", glow.texts());
    // The app takes Glowjar's `bye` and closes the session; another client
    // can attach at once.
    glow.wait_until("attach again", Duration::from_secs(2), |g| {
        g.shows("Attach")
    });
    glow.tap("Attach");
    glow.wait_until("the tree again", Duration::from_secs(10), |g| {
        g.shows("1100 × 720")
    });
    drop(app);
}

#[test]
fn an_attached_app_that_closes_says_so() {
    let (mut glow, app) = attached("live-closes", crate::common::H);
    drop(app);
    glow.wait_until("the start screen", Duration::from_secs(5), |g| {
        g.shows_containing("shop stopped")
    });
}
