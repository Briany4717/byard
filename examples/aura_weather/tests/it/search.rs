//! Location search: typing in the field opens the places found, hanging from
//! the field, and picking one moves every screen there.

use crate::common;

use common::{App, Server};

const FORECAST: &str = include_str!("../fixtures/forecast.json");
const LISBON: &str = include_str!("../fixtures/geocode.json");
const LIMA: &str = include_str!("../fixtures/geocode_lima.json");
const NOTHING: &str = include_str!("../fixtures/geocode_none.json");

/// The gap `main.byd` leaves between the field and its results.
const GAP: f32 = 6.0;
/// The room the kit's sheet leaves round what is in it.
const PAD: f32 = 8.0;

fn server(places: &'static str) -> Server {
    Server::routes(vec![
        ("/v1/search", "200 OK", places),
        ("", "200 OK", FORECAST),
    ])
}

/// Starts the app, lets the forecast arrive, and puts the caret in the field.
fn searching(server: &Server) -> App {
    let mut app = App::start(server);
    app.answer_all();
    app.tap("Search for a city");
    app
}

#[test]
fn typing_opens_the_places_found() {
    let server = server(LISBON);
    let mut app = searching(&server);
    assert!(!app.shows("Portugal"), "closed until something is typed");
    app.type_text("lis");
    app.answer_all();
    assert!(app.shows("Lisbon"), "{:?}", app.texts());
    assert!(app.shows("Portugal"), "{:?}", app.texts());
    assert!(app.shows("Ukraine"), "{:?}", app.texts());
    assert!(
        server
            .requests()
            .iter()
            .any(|r| r.contains("/v1/search?name=lis&")),
        "{:?}",
        server.requests()
    );
}

/// What is typed is one value of the query, whatever it holds.
#[test]
fn what_is_typed_is_sent_as_one_value() {
    let server = server(NOTHING);
    let mut app = searching(&server);
    app.type_text("a&b c");
    app.answer_all();
    let asked = server.requests();
    assert!(
        asked
            .iter()
            .any(|r| r.contains("/v1/search?name=a%26b%20c&count=5")),
        "{asked:?}"
    );
}

/// The field is set in the theme's body style and the theme's colours: its
/// size comes from `typo: t.body`, and its text starts at its padding.
#[test]
fn the_field_reads_its_type_and_its_padding() {
    let server = server(LISBON);
    let mut app = searching(&server);
    let field = app.named("Search for a city");
    let hint = app
        .frame
        .texts()
        .iter()
        .find(|t| t.text == "Search for a city")
        .expect("the placeholder")
        .clone();
    assert!((hint.font_size - 15.0).abs() < 0.01, "{}", hint.font_size);
    assert!(
        (hint.x - (field[0] + 18.0)).abs() < 0.01,
        "{} in {field:?}",
        hint.x
    );
    let family = hint.family.as_deref().unwrap_or_default();
    assert!(family.starts_with("Mona Sans"), "{family}");
}

/// One letter is not a search: nothing is asked and nothing opens.
#[test]
fn one_letter_asks_nothing() {
    let server = server(LISBON);
    let mut app = searching(&server);
    app.type_text("l");
    app.settle();
    assert!(
        !server.requests().iter().any(|r| r.contains("/v1/search")),
        "{:?}",
        server.requests()
    );
    assert!(!app.shows("Looking for l"), "{:?}", app.texts());
}

/// The places hang from the field: the first one a gap under the field's bottom,
/// their left edges aligned, and as wide as the field, at any window width.
#[test]
fn the_results_hang_from_the_field_at_two_window_sizes() {
    let server = server(LISBON);
    let mut app = searching(&server);
    app.type_text("lis");
    app.answer_all();
    for window in [common::W, 900.0] {
        app.resize(window);
        let field = app.named("Search for a city");
        let first = app.named("Lisbon, Portugal");
        assert!(
            (first[1] - PAD - (field[1] + field[3] + GAP)).abs() < 0.5,
            "at {window}: one gap under the field: field {field:?} first {first:?}"
        );
        assert!(
            (first[0] - PAD - field[0]).abs() < 0.5,
            "at {window}: left edges aligned: field {field:?} first {first:?}"
        );
        assert!(
            (first[2] + PAD * 2.0 - field[2]).abs() < 0.5,
            "at {window}: as wide as the field: field {field:?} first {first:?}"
        );
    }
}

#[test]
fn picking_a_place_moves_every_screen_there() {
    let server = server(LISBON);
    let mut app = searching(&server);
    app.type_text("lis");
    app.answer_all();
    app.tap("Portugal");
    // The forecast asks again, for the new place.
    app.answer_all();
    assert!(app.shows("Lisbon"), "the heading: {:?}", app.texts());
    assert!(!app.shows("Madrid"), "{:?}", app.texts());
    assert!(!app.shows("Portugal"), "the list closed: {:?}", app.texts());
    assert!(
        app.shows("Search for a city"),
        "the field is empty again: {:?}",
        app.texts()
    );
    let asked = server.requests();
    assert!(
        asked
            .iter()
            .any(|r| r.contains("/v1/forecast?latitude=38.72509&longitude=-9.1498")),
        "{asked:?}"
    );

    // A screen opened afterwards asks for the new place too.
    app.tap("10 days");
    let asked = server.requests();
    assert!(
        asked
            .last()
            .is_some_and(|r| r.contains("latitude=38.72509")),
        "{asked:?}"
    );
}

/// The geocoder leaves `results` out when it finds nothing.
#[test]
fn a_name_nobody_has_says_so() {
    let server = server(NOTHING);
    let mut app = searching(&server);
    app.type_text("zzqq");
    app.answer_all();
    assert!(app.shows("No place by that name"), "{:?}", app.texts());
}

#[test]
fn a_press_elsewhere_closes_the_results() {
    let server = server(LISBON);
    let mut app = searching(&server);
    app.type_text("lis");
    app.answer_all();
    assert!(app.shows("Portugal"));
    app.tap_at((common::W / 2.0, 600.0));
    assert!(!app.shows("Portugal"), "{:?}", app.texts());
}

/// A reply for what the field no longer says is dropped. The answer to "li"
/// is held back until the one to "lis" is on the screen.
#[test]
fn an_answer_to_an_older_question_is_dropped() {
    let older = "/v1/search?name=li&";
    let server = Server::holding(
        older,
        vec![
            ("/v1/search?name=lis&", "200 OK", LISBON),
            (older, "200 OK", LIMA),
            ("", "200 OK", FORECAST),
        ],
    );
    let mut app = searching(&server);
    app.type_text("lis");
    app.answer();
    assert!(app.shows("Lisbon"), "{:?}", app.texts());
    // The late answer, to a question nobody is asking any more.
    server.let_go();
    app.answer();
    assert!(app.shows("Lisbon"), "{:?}", app.texts());
    assert!(!app.shows("Lima"), "{:?}", app.texts());
}

/// The place chosen is the place the app opens on next time.
#[test]
fn the_place_chosen_is_kept_between_runs() {
    let server = server(LISBON);
    let store = std::env::temp_dir().join(format!("aura-kept-place-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&store);

    let mut first = App::start_with_store(&server, &store);
    first.answer_all();
    first.tap("Search for a city");
    first.type_text("lis");
    first.answer_all();
    first.tap("Portugal");
    first.answer_all();
    assert!(first.shows("Lisbon"), "{:?}", first.texts());

    // A second run of the app, the same store, after the first has quit:
    // quitting is what waits for the write.
    drop(first);
    let mut second = App::start_with_store(&server, &store);
    second.answer_all();
    assert!(
        second.shows("Lisbon"),
        "it opens on Lisbon: {:?}",
        second.texts()
    );
    assert!(!second.shows("Madrid"), "{:?}", second.texts());
    assert!(
        server
            .requests()
            .iter()
            .filter(|r| r.contains("/v1/forecast?latitude=38.72509"))
            .count()
            >= 2,
        "and asks for Lisbon's forecast: {:?}",
        server.requests()
    );
    let _ = std::fs::remove_file(&store);
}
