//! The 10-day outlook and the air quality screen, over a local server that
//! answers both hosts the app declares.

use crate::common;

use byard_core::frame::{CANVAS_SHAPE_ARC, GradientKind};
use common::{App, Server};

const FORECAST: &str = include_str!("../fixtures/forecast.json");
const OUTLOOK: &str = include_str!("../fixtures/outlook.json");
const AIR: &str = include_str!("../fixtures/air.json");

fn server() -> Server {
    Server::routes(vec![
        ("/v1/air-quality", "200 OK", AIR),
        ("forecast_days=10", "200 OK", OUTLOOK),
        ("/v1/forecast", "200 OK", FORECAST),
    ])
}

/// The app, answered, on the tab labelled `tab`.
fn on_tab(tab: &str) -> (App, Server) {
    let server = server();
    let mut app = App::start(&server);
    app.answer_all(); // the forecast, which opens first, and the stored place
    app.tap(tab);
    app.answer_all();
    (app, server)
}

#[test]
fn missing_rain_does_not_turn_into_a_zero_percent_forecast() {
    let server = Server::routes(vec![
        (
            "forecast_days=10",
            "200 OK",
            r#"{"daily":{"time":["2026-09-30"],"weather_code":[3],"temperature_2m_max":[8.0],"temperature_2m_min":[5.0],"precipitation_probability_max":[]}}"#,
        ),
        ("/v1/forecast", "200 OK", FORECAST),
    ]);
    let mut app = App::start(&server);
    app.answer_all();
    app.tap("10 days");
    app.answer_all();
    assert!(app.shows("The forecast is missing daily readings."));
}

#[test]
fn the_outlook_lists_ten_days_each_with_its_own_readings() {
    let (app, server) = on_tab("10 days");
    assert!(
        server
            .requests()
            .iter()
            .any(|r| r.contains("forecast_days=10") && r.contains("latitude=40.42")),
        "{:?}",
        server.requests()
    );
    // The rows, without the days that stand out in the pane beside them.
    let shown: Vec<&str> = app
        .frame
        .texts()
        .iter()
        .filter(|t| t.y > 76.0 && t.x > 372.0)
        .map(|t| t.text.as_str())
        .collect();
    // Today, then each date written out with its weekday.
    for text in ["Today", "Thu 1", "Fri 9"] {
        assert!(shown.contains(&text), "{text} in {shown:?}");
    }
    // A row keeps its own values: the third day is a storm, 63% rain,
    // 16 to 23.
    let at = shown.iter().position(|t| *t == "Fri 2").unwrap_or(0);
    assert_eq!(shown[at..at + 5], ["Fri 2", "Storms", "63%", "16°", "23°"]);
    let days = shown
        .iter()
        .filter(|t| {
            **t == "Today"
                || ["Mon ", "Tue ", "Wed ", "Thu ", "Fri ", "Sat ", "Sun "]
                    .iter()
                    .any(|d| t.starts_with(d))
        })
        .count();
    assert_eq!(days, 10, "{shown:?}");
}

#[test]
fn the_air_screen_asks_the_air_host_and_names_the_reading() {
    let (app, server) = on_tab("Air");
    assert!(
        server
            .requests()
            .iter()
            .any(|r| r.starts_with("GET /v1/air-quality?latitude=40.42")),
        "the named host, resolved to the local server: {:?}",
        server.requests()
    );
    let shown = app.texts();
    for text in [
        "55",
        "Moderate",
        "12.8 µg/m³",
        "18.7 µg/m³",
        "13 µg/m³",
        "42 µg/m³",
    ] {
        assert!(app.shows(text), "{text} in {shown:?}");
    }
}

/// The gauge's room: the box whose light is behind it, which goes out all round from
/// the middle of the arcs.
fn gauge_card(app: &App) -> [f32; 4] {
    app.frame
        .decorated()
        .iter()
        .find(|d| {
            d.gradient.is_some_and(|g| {
                g.kind == GradientKind::Radial && (g.center[1] - 0.42).abs() < 1e-6
            })
        })
        .map(|d| d.base.rect)
        .unwrap()
}

#[test]
fn the_gauge_is_drawn_inside_its_card_and_centred() {
    let (mut app, _server) = on_tab("Air");
    for width in [1280.0, 900.0, 1920.0] {
        app.resize(width);
        let card = gauge_card(&app);
        let (left, top, card_w, card_h) = (card[0], card[1], card[2], card[3]);
        for s in app
            .frame
            .canvas_shapes()
            .iter()
            .filter(|s| s.kind == CANVAS_SHAPE_ARC)
        {
            let (cx, cy, r) = (s.params[0], s.params[1], s.params[2]);
            assert!(
                (cx - (left + card_w / 2.0)).abs() < 1.0,
                "at {width}: centred in the card {card:?}, arc at {cx}"
            );
            assert!(
                cy - r >= top && cy + r <= top + card_h,
                "at {width}: inside the card {card:?}, arc {cx},{cy} r {r}"
            );
        }
    }
}

#[test]
fn the_gauge_reads_the_aqi() {
    let (app, _server) = on_tab("Air");
    let sweeps: Vec<f32> = app
        .frame
        .canvas_shapes()
        .iter()
        .filter(|s| s.kind == CANVAS_SHAPE_ARC)
        .map(|s| s.params[4].to_degrees())
        .collect();
    assert_eq!(sweeps.len(), 2, "a track and a value: {sweeps:?}");
    assert!(
        (sweeps[0] - 270.0).abs() < 0.01,
        "the track is the full 270°"
    );
    assert!(
        (sweeps[1] - 55.0 * 0.9).abs() < 0.01,
        "55 on a 300 scale over 270°: {sweeps:?}"
    );
}
