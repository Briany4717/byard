//! Telemetry, reloads, faults, memory pressure and the trace (RFC-0077 §6):
//! what the app's threads hand the channel reaches the clients that watch
//! telemetry, and nothing is asked of the app while none does.

use byard_core::MemoryPressure;
use byard_core::inspect::{
    Answer, FaultEvent, FileSpan, FrameTimes, PressureEvent, Reading, ReloadEvent,
};
use byard_core::telemetry::ScopeKind;
use byard_core::telemetry::dev::DevTelemetry;
use byard_inspect_protocol::{ClientMessage, Feature, ServerMessage, Watch};

use crate::common::{App, recv, wait_until};

fn watch(
    client: &mut byard_inspect_protocol::Client<byard_inspect_protocol::client::LocalStream>,
    on: bool,
) {
    let message = if on {
        ClientMessage::Watch {
            id: 1,
            what: Watch::Telemetry,
            key: None,
        }
    } else {
        ClientMessage::Unwatch {
            id: 2,
            what: Watch::Telemetry,
            key: None,
        }
    };
    client.send(&message).unwrap();
}

fn reading(interp_ns: u64) -> Reading {
    let mut frames = FrameTimes::default();
    frames.push(1_500);
    frames.push(1_700);
    Reading {
        at_ms: 42,
        telemetry: DevTelemetry {
            budget_ns: 16_667_000,
            interp_ns,
            ..DevTelemetry::default()
        },
        frames,
    }
}

#[test]
fn the_tap_is_on_only_while_a_client_watches_telemetry() {
    let app = App::start("tap");
    let mut client = app.connect(vec![Feature::Telemetry]);
    assert!(!app.channel.telemetry().is_watched());
    watch(&mut client, true);
    wait_until("the tap to turn on", || {
        app.channel.telemetry().is_watched()
    });
    watch(&mut client, false);
    wait_until("the tap to turn off", || {
        !app.channel.telemetry().is_watched()
    });
    watch(&mut client, true);
    wait_until("the tap to turn on again", || {
        app.channel.telemetry().is_watched()
    });
    drop(client);
    wait_until("a client that left to turn it off", || {
        !app.channel.telemetry().is_watched()
    });
    assert_eq!(
        app.logic_wakes.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "the logic thread is never woken for telemetry"
    );
}

#[test]
fn what_the_app_hands_over_reaches_a_watching_client() {
    let app = App::start("feeds");
    let mut client = app.connect(vec![Feature::Telemetry]);
    watch(&mut client, true);
    wait_until("the tap to turn on", || {
        app.channel.telemetry().is_watched()
    });

    app.channel
        .answer(Answer::Telemetry(Box::new(reading(1_200_000))));
    let ServerMessage::Telemetry(info) = recv(&mut client) else {
        panic!("a reading");
    };
    assert_eq!(info.at, 42);
    assert_eq!(info.interp_ns, 1_200_000);
    assert_eq!(info.budget_ns, 16_667_000);
    assert_eq!(info.frames, [1_500, 1_700]);

    app.channel.answer(Answer::Reload(Box::new(ReloadEvent {
        at_ms: 50,
        remount: false,
        deferred: false,
        files: vec!["src/main.byd".into()],
        views: vec!["ProductList".into()],
        apply_us: 900,
    })));
    let ServerMessage::Reload(reload) = recv(&mut client) else {
        panic!("a reload");
    };
    assert_eq!(reload.kind, "reactive");
    assert_eq!(reload.files, ["src/main.byd"]);
    assert_eq!(reload.apply_us, 900);

    app.channel.answer(Answer::Fault(Box::new(FaultEvent {
        at_ms: 60,
        message: "division by zero".into(),
        kind: "DivisionByZero".into(),
        span: Some(FileSpan {
            file: 0,
            start: 30,
            end: 35,
        }),
    })));
    let ServerMessage::Fault(fault) = recv(&mut client) else {
        panic!("a fault");
    };
    assert_eq!(fault.message, "division by zero");
    assert_eq!(
        fault.span.map(|s| (s.file, s.start, s.end)),
        Some((0, 30, 35))
    );

    app.channel.answer(Answer::Pressure(PressureEvent {
        at_ms: 70,
        level: MemoryPressure::Critical,
        resident_before: Some(200),
        resident_after: Some(150),
    }));
    let ServerMessage::Pressure(pressure) = recv(&mut client) else {
        panic!("a pressure event");
    };
    assert_eq!(pressure.level, "critical");
    assert_eq!(pressure.resident_after, Some(150));
}

#[test]
fn a_client_that_does_not_watch_telemetry_is_sent_none_of_it() {
    let app = App::start("quiet");
    let mut watcher = app.connect(vec![Feature::Telemetry]);
    let mut other = app.connect(vec![Feature::Telemetry, Feature::Tree]);
    watch(&mut watcher, true);
    wait_until("the tap to turn on", || {
        app.channel.telemetry().is_watched()
    });
    app.channel.answer(Answer::Telemetry(Box::new(reading(1))));
    assert!(matches!(recv(&mut watcher), ServerMessage::Telemetry(_)));
    // The other client's next message is the answer to its own request.
    other.send(&ClientMessage::Bye).unwrap();
    assert_eq!(recv(&mut other), ServerMessage::Bye);
}

#[test]
fn a_session_without_the_feature_cannot_watch_it() {
    let app = App::start("nofeat");
    let mut client = app.connect(vec![Feature::Tree]);
    watch(&mut client, true);
    match recv(&mut client) {
        ServerMessage::Refused(r) => assert_eq!(r.feature, Some(Feature::Telemetry)),
        other => panic!("{other:?}"),
    }
    client
        .send(&ClientMessage::Trace { id: 5, on: true })
        .unwrap();
    match recv(&mut client) {
        ServerMessage::Refused(r) => {
            assert_eq!(r.id, Some(5));
            assert_eq!(r.feature, Some(Feature::Telemetry));
        }
        other => panic!("{other:?}"),
    }
    assert!(!app.channel.telemetry().is_watched());
}

#[test]
fn a_trace_is_started_and_stopped_and_names_its_file() {
    let app = App::start("trace");
    let mut client = app.connect(vec![Feature::Telemetry]);
    client
        .send(&ClientMessage::Trace { id: 7, on: true })
        .unwrap();
    let ServerMessage::Traced(started) = recv(&mut client) else {
        panic!("traced");
    };
    assert_eq!(started.id, 7);
    assert!(started.on, "{started:?}");
    let path = std::path::PathBuf::from(started.path.expect("a path"));
    assert!(
        path.starts_with(app.dir.run()),
        "in the server's own directory"
    );
    assert!(path.exists(), "the file is made at once");
    // Frames presented while it is open are added to it.
    app.channel
        .telemetry()
        .write_trace(None, &byard_core::telemetry::SampleBlock::default());
    client
        .send(&ClientMessage::Trace { id: 8, on: false })
        .unwrap();
    let ServerMessage::Traced(stopped) = recv(&mut client) else {
        panic!("traced");
    };
    assert_eq!(stopped.id, 8);
    assert!(!stopped.on);
    assert_eq!(stopped.path.as_deref(), path.to_str());
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(written.is_array(), "a complete trace: {written}");
    assert_eq!(app.channel.telemetry().trace_path(), None);
}

#[test]
fn a_trace_whose_client_leaves_is_closed() {
    let app = App::start("tleave");
    let mut client = app.connect(vec![Feature::Telemetry]);
    client
        .send(&ClientMessage::Trace { id: 1, on: true })
        .unwrap();
    assert!(matches!(recv(&mut client), ServerMessage::Traced(t) if t.on));
    assert!(app.channel.telemetry().trace_path().is_some());
    drop(client);
    wait_until("the trace to close", || {
        app.channel.telemetry().trace_path().is_none()
    });
}

/// A frame's samples as a busy screen leaves them: `count` scopes on the
/// thread, nested two deep, under the names the readings add up.
/// A block of app samples over `names`, each tagged with the kind its call
/// site in the runtime gives it (a scope's kind is fixed at registration).
fn busy_block(
    names: &[(&'static str, byard_core::telemetry::ScopeKind)],
    count: usize,
) -> byard_core::telemetry::SampleBlock {
    use byard_core::telemetry::{Owner, Sample, scope_id_tagged};
    let ids: Vec<_> = names
        .iter()
        .map(|&(name, kind)| scope_id_tagged(name, kind))
        .collect();
    let mut samples = Vec::with_capacity(count);
    for n in 0..count {
        let start = n as u64 * 1_000;
        let depth = u8::from(n % 3 != 0);
        samples.push(Sample::owned(
            ids[n % ids.len()],
            Owner::App,
            depth,
            start,
            start + 800,
        ));
    }
    byard_core::telemetry::SampleBlock {
        samples,
        ..byard_core::telemetry::SampleBlock::default()
    }
}

/// RFC-0030's erratum and G15: what the app's frames pay for a tool that
/// watches telemetry is timed under `Owner::Inspect` on the thread that pays
/// it, and stays under 1 % of the frame budget. Measured as the tool's own
/// samples report it, over enough frames for several readings, with a real
/// server sending every reading to a real client.
#[test]
#[ignore = "a time, measured alone by CI's budgets step"]
#[allow(
    clippy::cast_precision_loss,
    reason = "nanoseconds and frame counts as a percentage"
)]
fn a_watched_frame_costs_under_one_percent_of_its_budget() {
    use byard_core::inspect::{FrameInput, TelemetryMeter};
    use byard_core::telemetry::{Owner, drain_samples};

    let ceiling: f64 = {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../ci/budgets.toml"
        ))
        .unwrap();
        let table: toml::Table = text.parse().unwrap();
        let value = &table["inspect"]["telemetry_frame_percent"];
        value
            .as_float()
            .or_else(|| value.as_integer().map(|n| n as f64))
            .unwrap()
    };
    let app = App::start("cost");
    let mut client = app.connect(vec![Feature::Telemetry]);
    watch(&mut client, true);
    wait_until("the tap to turn on", || {
        app.channel.telemetry().is_watched()
    });
    let budget_ns = 16_667_000u64;
    let logic = busy_block(
        &[
            ("interp.render", ScopeKind::Interpreter),
            ("layout.taffy", ScopeKind::Native),
            ("interp.tick", ScopeKind::Interpreter),
        ],
        120,
    );
    let render = busy_block(
        &[
            ("encode.frame", ScopeKind::Native),
            ("present.acquire", ScopeKind::Native),
            ("encode.glyphs", ScopeKind::Native),
        ],
        80,
    );
    let mut meter = TelemetryMeter::new(budget_ns);
    let mut per_frame = f64::INFINITY;
    let mut frames = 0u64;
    // Whatever else the machine runs only adds to the time, so the cheapest of
    // three runs counts, and one under the ceiling is enough.
    for _ in 0..3 {
        let client_thread = std::thread::spawn(move || {
            let mut readings = 0u32;
            while let Ok(byard_inspect_protocol::Incoming::Message(m)) = client.recv() {
                if matches!(m, ServerMessage::Telemetry(_)) {
                    readings += 1;
                    if readings == 4 {
                        break;
                    }
                }
            }
            (client, readings)
        });
        let _ = drain_samples();
        let started = std::time::Instant::now();
        let mut tool_ns = 0u64;
        frames = 0;
        // A second of frames at 240 Hz, four readings.
        while started.elapsed() < std::time::Duration::from_millis(1_050) {
            meter.on_frame(
                &app.channel,
                &FrameInput {
                    frame_ns: budget_ns,
                    logic: &logic,
                    render: &render,
                    census: byard_core::Census::default(),
                    atlas: byard_core::atlas::layout::path_counters::Counts::default(),
                    faults: 0,
                },
            );
            tool_ns += drain_samples().owner_total_ns(Owner::Inspect);
            frames += 1;
            std::thread::sleep(std::time::Duration::from_micros(4_000));
        }
        let readings;
        (client, readings) = client_thread.join().unwrap();
        assert_eq!(readings, 4, "every reading reached the client");
        per_frame = per_frame.min(tool_ns as f64 / frames as f64);
        if per_frame * 100.0 < ceiling * budget_ns as f64 {
            break;
        }
    }
    let percent = per_frame * 100.0 / budget_ns as f64;
    println!(
        "inspect telemetry_frame_percent: {percent:.4} % ({per_frame:.0} ns a frame over {frames} \
         frames), ceiling {ceiling} % ({})",
        if cfg!(debug_assertions) {
            "debug build"
        } else {
            "release build"
        }
    );
    assert!(
        percent < ceiling,
        "a watched frame costs {percent:.3} % of its budget, over the ceiling of {ceiling} %"
    );
}
