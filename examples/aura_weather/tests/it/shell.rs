//! The app shell: the bar, the screens it opens, and the typeface they are in.

use crate::common;

use common::{App, Server};

/// What the forecast screen asks for, trimmed to the fields it reads.
const FORECAST: &str = include_str!("../fixtures/forecast.json");

#[test]
fn the_app_starts_on_the_forecast_and_every_tab_reaches_its_screen() {
    let server = Server::serve("200 OK", FORECAST);
    let mut app = App::start(&server);
    app.settle();
    assert!(app.shows("Now"), "{:?}", app.texts());
    assert!(app.shows("Current conditions and the next hours"));

    for (tab, subtitle) in [
        ("10 days", "The outlook, day by day"),
        ("Air", "What you are breathing"),
        ("Trends", "Temperature over the week"),
        ("Map", "Where it is"),
        ("Now", "Current conditions and the next hours"),
    ] {
        app.tap(tab);
        assert!(
            app.shows(subtitle),
            "tapping {tab} shows its screen: {:?}",
            app.texts()
        );
    }
}

/// Everything on the screen, from the heading to the figures, is in the kit's face.
#[test]
fn the_whole_frame_is_in_the_kits_typeface() {
    let server = Server::serve("200 OK", FORECAST);
    let mut app = App::start(&server);
    app.answer_all();
    // A variable face is named after its default weight, so only the start of
    // the name is the family.
    for text in app.frame.texts() {
        let family = text.family.as_deref().unwrap_or_default();
        assert!(family.starts_with("Mona Sans"), "{}: {family:?}", text.text);
    }
}
