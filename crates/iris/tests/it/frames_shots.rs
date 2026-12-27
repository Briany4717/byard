//! The Frames pane drawn by `App::shot` (G15): Iris attached to an app
//! that sends a minute of frames with a stutter, a reload and a fault. With
//! `IRIS_SHOTS` set to a folder, the picture is kept there.

use std::sync::Arc;
use std::time::Duration;

use byard::{ByardError, Shot};
use byard_core::inspect::{Answer, FaultEvent, FileSpan, FrameTimes, Reading, ReloadEvent};
use byard_core::telemetry::dev::DevTelemetry;
use iris::running::DiscoverySource;
use iris::{Iris, Start};

use crate::common::{Glow, InspectedApp, SHOP, run_dir, scratch};

/// What the app sends once Iris watches: a minute of readings at four a
/// second, each with fifteen frames of 2.4 to 4 ms and a stutter of 31 ms
/// at the 41st second, then a reload and a fault.
fn feed(app: &InspectedApp) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (stop, stopped) = std::sync::mpsc::channel();
    let channel = Arc::clone(&app.channel);
    let worker = std::thread::spawn(move || {
        while !channel.telemetry().is_watched() {
            // The shot may end before a GPU or an attachment is available.
            if !matches!(
                stopped.recv_timeout(Duration::from_millis(5)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                return;
            }
        }
        for n in 0..240u64 {
            let mut frames = FrameTimes::default();
            for f in 0..15u64 {
                let wobble = u32::try_from((n * 7 + f * 13) % 17).unwrap_or(0) * 95;
                let work = if n == 164 && f == 6 {
                    31_400
                } else {
                    2_400 + wobble
                };
                frames.push(work);
            }
            channel.answer(Answer::Telemetry(Box::new(Reading {
                at_ms: 10_000 + n * 250,
                telemetry: DevTelemetry {
                    fps: 60,
                    frame_ns: 16_670_000,
                    budget_ns: 16_666_666,
                    work_ns: 3_472_910,
                    interp_ns: 1_243_508,
                    layout_ns: 318_044,
                    encode_ns: 987_311,
                    gpu_ns: 402_177,
                    boxes: 52,
                    texts: 65,
                    vectors: 4,
                    retained: 63,
                    window: 64,
                    hud_cost_ns: 0,
                    inspect_cost_ns: 12_870,
                    ..DevTelemetry::default()
                },
                frames,
            })));
        }
        channel.answer(Answer::Reload(Box::new(ReloadEvent {
            at_ms: 41_200,
            remount: false,
            deferred: false,
            files: vec!["src/main.byd".into()],
            views: vec!["ProductRow".into()],
            apply_us: 1_840,
        })));
        channel.answer(Answer::Fault(Box::new(FaultEvent {
            at_ms: 52_700,
            message: "`/ 0` answers 0, since a number cannot be divided by nothing".into(),
            kind: "DivisionByZero".into(),
            span: Some(FileSpan {
                file: 0,
                start: 40,
                end: 50,
            }),
        })));
    });
    (stop, worker)
}

#[test]
#[cfg_attr(windows, ignore = "minutes on a software GPU; Linux and macOS draw it")]
fn iris_shows_the_frames_of_an_attached_app() {
    let _gpu = crate::common::shot_turn();
    let dir = scratch("shot-frames");
    let run = run_dir("shot-frames");
    let app = InspectedApp::start(&run, "shop", SHOP, 1100.0, 720.0);
    let start = || Start {
        project: Some(app.root.clone()),
        attach: Some(std::process::id()),
    };
    let (width, height) = (1600.0, 1200.0);
    let button = {
        let mut glow = Glow::start_in(&dir.join("probe"), &run, start(), width, height);
        glow.wait_until("the tree", Duration::from_secs(60), |g| g.shows("item 1"));
        let centre = |glow: &mut Glow, name: &str| {
            let found = glow.controls(|n| n.name.as_deref() == Some(name));
            let (_, at) = found.last().unwrap_or_else(|| panic!("no {name}")).clone();
            (at.x + at.width * 0.5, at.y + at.height * 0.5)
        };
        centre(&mut glow, "Frames")
    };
    let (stop, worker) = feed(&app);
    let iris = Iris::with_source(
        dir.join("data"),
        Arc::new(DiscoverySource::at(&run)),
        start(),
    )
    .with_system_language(iris::words::Language::En);
    let png = dir.join("iris-frames.png");
    let tree = dir.join("frames.txt");
    let res = iris::with(iris).size(1600, 1200).shot(
        &png,
        &Shot::after(4000)
            .system_dark(true)
            .wait(3000)
            .tap(button.0, button.1)
            .wait(3000)
            .access(&tree)
            .scale(2.0),
    );
    drop(stop);
    worker.join().unwrap();
    if let Err(ByardError::Platform(msg)) = &res {
        if msg.starts_with("no GPU") {
            println!("skipped: {msg}");
            return;
        }
    }
    res.unwrap();
    // The probe and the picture attach independently. Check what the
    // picture itself received, down to the last event of the feed.
    let pane = std::fs::read_to_string(tree).unwrap();
    assert!(pane.contains("reload Reloaded"), "{pane}");
    assert!(pane.contains("answers 0"), "{pane}");
    let img = image::open(&png).unwrap();
    assert_eq!((img.width(), img.height()), (3200, 2400));
    if let Some(keep) = std::env::var_os("IRIS_SHOTS") {
        let keep = std::path::PathBuf::from(keep);
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::copy(&png, keep.join("frames-pane.png")).unwrap();
    }
}
