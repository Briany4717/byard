//! The Frames pane of an attached app (G15, RFC-0077 §6): the same
//! per-scope figures the app's HUD shows for the same frames, each frame
//! charted against the budget, a reload with its kind and time, and a fault
//! with its message that opens its line in the editor.

use std::time::{Duration, Instant};

use byard_core::inspect::{Answer, FrameTimes, Reading};
use byard_core::telemetry::dev::{DevTelemetry, fixed_ms};
use glowjar::Start;

use crate::common::{Glow, InspectedApp, W, scratch};

/// A `DevTelemetry` as `byard dev` filled it for a frame of Stockroom's
/// Products screen with sixty products, with the HUD open and Glowjar
/// attached: the record the HUD drew that frame.
const RECORDED: DevTelemetry = DevTelemetry {
    fps: 60,
    frame_ns: 16_683_211,
    budget_ns: 16_666_666,
    work_ns: 3_472_910,
    interp_ns: 1_243_508,
    layout_ns: 318_044,
    encode_ns: 987_311,
    gpu_ns: 402_177,
    boxes: 164,
    texts: 112,
    vectors: 9,
    retained: 59,
    window: 64,
    spark: [0; 24],
    hud_cost_ns: 611_904,
    inspect_cost_ns: 12_870,
    faults: 0,
};

const FAULTY: &str = "View Main() {
    var zero = 0
    Column #[p: 10, gap: 8] {
        Text(\"total {10 / zero}\")
        Box #[width: 120, height: 40, bg: 0x303030, tap => { zero = 0 }] {}
    }
}
";

fn attached(name: &str, main: &str, settings: Option<&str>) -> (Glow, InspectedApp) {
    let data = scratch(name).join("data");
    if let Some(settings) = settings {
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("settings.json"), settings).unwrap();
    }
    let mut glow = Glow::start_in(
        &data,
        &crate::common::run_dir(name),
        Start::default(),
        W,
        1400.0,
    );
    let app = InspectedApp::start(&glow.run, "shop", main, 400.0, 300.0);
    glow.wait_until("the app", Duration::from_secs(2), |g| g.shows("Attach"));
    glow.streams += 1;
    glow.tap("Attach");
    glow.wait_until("the tree", Duration::from_secs(10), |g| g.shows("Attached"));
    glow.tap_control("Show the frames");
    let start = Instant::now();
    while !app.channel.telemetry().is_watched() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the app was not asked"
        );
        glow.apply();
        std::thread::sleep(Duration::from_millis(5));
    }
    (glow, app)
}

/// Waits until a node of the accessibility tree is named `name`.
fn wait_for_named(glow: &mut Glow, name: &str) {
    let start = Instant::now();
    while !glow.named(name).iter().any(|n| n == name) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no {name:?}: {:?}",
            glow.texts()
        );
        glow.apply();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_pane_shows_the_figures_the_hud_shows_for_the_same_frame() {
    let (mut glow, app) = attached("frames-hud", crate::common::SHOP, None);
    let mut frames = FrameTimes::default();
    for work in [3_100, 3_400, 21_000, 3_472] {
        frames.push(work);
    }
    app.channel.answer(Answer::Telemetry(Box::new(Reading {
        at_ms: 120_000,
        telemetry: RECORDED,
        frames,
    })));
    // The HUD writes each figure with `fixed_ms`, right-aligned in five
    // columns; the pane writes the same text without the padding.
    for (name, ns) in [
        ("work", RECORDED.work_ns),
        ("interpreter", RECORDED.interp_ns),
        ("layout", RECORDED.layout_ns),
        ("encode", RECORDED.encode_ns),
        ("gpu", RECORDED.gpu_ns),
        ("HUD", RECORDED.hud_cost_ns),
        ("inspect", RECORDED.inspect_cost_ns),
    ] {
        wait_for_named(&mut glow, &format!("{name} {} ms", fixed_ms(ns).trim()));
    }
    assert!(glow.shows("60 fps"), "{:?}", glow.texts());
    assert!(glow.shows("budget 16.7 ms"));
    assert!(glow.shows("164 boxes, 112 texts, 9 vectors"));
    assert!(glow.shows("retained layout 59 of 64"));
    assert_eq!(glow.named("Frames over budget"), ["Frames over budget"]);
    assert!(glow.shows("1 frame over"), "{:?}", glow.texts());
}

#[test]
fn the_app_measures_its_own_frames_while_the_pane_is_open() {
    let (mut glow, app) = attached("frames-measured", crate::common::SHOP, None);
    // Frames the app draws are measured and sent.
    app.press((5.0, 5.0));
    let start = Instant::now();
    while !glow.shows_containing(" fps") {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            glow.texts()
        );
        glow.apply();
        app.press((5.0, 5.0));
        std::thread::sleep(Duration::from_millis(30));
    }
    // Closed, nothing is measured for Glowjar any more.
    glow.tap_control("Hide the frames");
    let start = Instant::now();
    while app.channel.telemetry().is_watched() {
        assert!(start.elapsed() < Duration::from_secs(10));
        glow.apply();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_save_shows_a_reload_with_its_kind_and_time() {
    let (mut glow, app) = attached("frames-reload", crate::common::SHOP, None);
    app.reload(&crate::common::SHOP.replace("\"Products\"", "\"Stock\""));
    wait_for_named(&mut glow, "reload Reloaded");
    // Every view written after the edit moved, and was lowered again.
    let detail = glow
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Main, ProductList, ProductRow in src/main.byd ("))
        .unwrap_or_else(|| panic!("{:?}", glow.texts()));
    assert!(detail.ends_with(" ms)"), "{detail}");
    // A view whose state changes shape is mounted again.
    app.reload(&crate::common::SHOP.replace(
        "Column #[p: 10, gap: 8] {",
        "var n = 0\n    Column #[p: 10, gap: 8] {",
    ));
    wait_for_named(&mut glow, "reload Reloaded, state reset");
}

#[test]
fn a_fault_shows_its_message_and_opens_its_line() {
    let opened = scratch("frames-editor-opened");
    let command = format!(
        "cp {{file}} {}/at-{{line}}-{{column}}.byd",
        opened.display()
    );
    let settings = serde_json::json!({ "editor_command": command }).to_string();
    let (mut glow, app) = attached("frames-fault", FAULTY, Some(&settings));
    // It faulted on its first frame, before the pane opened: the next frame
    // tells the tool.
    app.press((60.0, 60.0));
    let start = Instant::now();
    while !glow.named("fault ").iter().any(|n| n.contains("answers 0")) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            glow.texts()
        );
        glow.apply();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(glow.shows("src/main.byd:4"), "{:?}", glow.texts());
    glow.tap_control("Open src/main.byd:4");
    let column = FAULTY.lines().nth(3).unwrap().find("10 / zero").unwrap() + 1;
    let copy = opened.join(format!("at-4-{column}.byd"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !copy.is_file() {
        assert!(
            Instant::now() < deadline,
            "the editor was not run for {}: {:?}",
            copy.display(),
            std::fs::read_dir(&opened).unwrap().collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), FAULTY);
}

#[test]
fn a_trace_is_started_and_stopped_from_the_pane() {
    let (mut glow, app) = attached("frames-trace", crate::common::SHOP, None);
    glow.tap_control("Start a trace");
    wait_for_named(&mut glow, "Stop the trace");
    let path = app
        .channel
        .telemetry()
        .trace_path()
        .expect("the app writes a trace");
    glow.tap_control("Stop the trace");
    wait_for_named(&mut glow, "Open the trace");
    assert!(app.channel.telemetry().trace_path().is_none());
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(written.is_array());
}
