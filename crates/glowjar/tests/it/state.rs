//! A view instance's state and the app's controller calls in Glowjar (G14,
//! RFC-0077 §5): the state of the inspected element's view follows the app,
//! a `var` written from Glowjar changes the app, and the calls pane shows a
//! call with its arguments, pending until its answer comes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_core::bridge::{BoxFuture, Controller, ControllerRegistry, HostValue};
use byard_core::platform::{EventKind, InputEvent, InputPayload};
use glowjar::Start;

use crate::common::{Glow, InspectedApp, W, run_dir, scratch};

/// A search box in a view of its own, and a button that asks a controller.
const SEARCH: &str = r#"View Main() {
    inject Echo as echo
    var said = ""
    Column #[p: 10, gap: 8] {
        Search()
        Box #[width: 120, height: 40, bg: 0x303030, tap => {
            echo.say("hello", 2)
                ok v => { said = v }
        }] {}
        Text("said {said}")
    }
}

View Search() {
    var query = ""
    Column #[gap: 4] {
        TextField #[bind: query, width: 200, height: 30]
        Text("query {query}")
    }
}
"#;

/// Answers `say(text, n)` with `text` repeated `n` times, after a while,
/// and, with a gate, only once the test opens it.
struct Echo {
    gate: Option<Arc<tokio::sync::Semaphore>>,
}

impl Controller for Echo {
    fn type_name(&self) -> &'static str {
        "Echo"
    }

    fn invoke(
        &self,
        _method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let (text, times) = match args.as_slice() {
            [HostValue::Str(t), HostValue::Int(n)] => (t.clone(), usize::try_from(*n).unwrap_or(0)),
            _ => (String::new(), 0),
        };
        let gate = self.gate.as_ref().map(Arc::clone);
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if let Some(gate) = gate {
                // Closed only when the test drops the semaphore.
                let _ = gate.acquire().await;
            }
            Ok(HostValue::Str(text.repeat(times)))
        })
    }
}

fn attached(name: &str) -> (Glow, InspectedApp) {
    attached_with(name, None)
}

/// [`attached`], with `say` held until `gate` has a permit.
fn attached_with(name: &str, gate: Option<Arc<tokio::sync::Semaphore>>) -> (Glow, InspectedApp) {
    let mut glow = Glow::start_in(
        &scratch(name).join("data"),
        &run_dir(name),
        Start::default(),
        W,
        1400.0,
    );
    let mut registry = ControllerRegistry::new();
    registry.insert(Arc::new(Echo { gate }));
    let app = InspectedApp::start_with(&glow.run, "shop", SEARCH, (400.0, 300.0), Some(registry));
    glow.wait_until("the app", Duration::from_secs(2), |g| g.shows("Attach"));
    glow.streams += 1;
    glow.tap("Attach");
    glow.wait_until("the tree", Duration::from_secs(10), |g| g.shows("Attached"));
    (glow, app)
}

/// Waits until the accessibility tree names a node `name`, applying what
/// arrives meanwhile.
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

/// Waits until the app draws `text`.
fn app_draws(app: &InspectedApp, text: &str) {
    let start = Instant::now();
    while !app.drawn().texts.iter().any(|(t, _, _)| t == text) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the app did not draw {text:?}: {:?}",
            app.drawn().texts
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_state_of_the_inspected_elements_view_follows_the_app() {
    let (mut glow, app) = attached("state-follows");
    let line = glow.line_centre("Text query ");
    glow.tap_at(line);
    wait_for_named(&mut glow, "var query \"\"");
    // Typed in the app: Glowjar shows the new value.
    let (x, y) = app.place_of("query ");
    app.send(vec![
        InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: EventKind::PointerDown,
            pos: (x, y - 30.0),
            ..InputEvent::default()
        },
        InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: EventKind::PointerUp,
            pos: (x, y - 30.0),
            ..InputEvent::default()
        },
        InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind: EventKind::TextInput,
            payload: Some(InputPayload::Key("bat".into())),
            ..InputEvent::default()
        },
    ]);
    app_draws(&app, "query bat");
    wait_for_named(&mut glow, "var query \"bat\"");
}

#[test]
fn a_var_written_from_glowjar_changes_the_app() {
    let (mut glow, app) = attached("state-write");
    let line = glow.line_centre("Text query ");
    glow.tap_at(line);
    wait_for_named(&mut glow, "var query \"\"");
    glow.tap_control("Edit query");
    glow.settle();
    glow.tap_control("New value of query");
    // The field starts from the value as JSON, `""`: replace it.
    glow.press_key("ctrl+a");
    glow.type_text("\"fuse\"");
    glow.press_key("Enter");
    app_draws(&app, "query fuse");
    wait_for_named(&mut glow, "var query \"fuse\"");
}

#[test]
fn the_calls_pane_shows_a_call_pending_then_answered() {
    // The call is held until the pane has shown it pending, so a loaded
    // machine cannot answer it before the pane draws.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (mut glow, app) = attached_with("state-calls", Some(Arc::clone(&gate)));
    glow.tap_control("Show the calls");
    glow.wait_until("the pane", Duration::from_secs(5), |g| {
        g.shows_containing("No calls yet")
    });
    // Let the request to log calls reach the app before the call.
    std::thread::sleep(Duration::from_millis(100));
    app.press((60.0, 75.0));
    wait_for_named(&mut glow, "Echo.say pending 0 ms");
    assert!(glow.shows("(\"hello\", 2)"), "{:?}", glow.texts());
    gate.add_permits(1);
    app_draws(&app, "said hellohello");
    let start = Instant::now();
    loop {
        let done = glow.named("Echo.say done");
        if let Some(line) = done.first() {
            let ms: u64 = line
                .trim_start_matches("Echo.say done ")
                .trim_end_matches(" ms")
                .parse()
                .unwrap();
            assert!(ms >= 250, "{line}");
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            glow.texts()
        );
        glow.apply();
    }
    assert!(glow.shows("\"hellohello\""), "{:?}", glow.texts());
    // The pool's own times (RFC-0077 §5): it ran the call for as long as
    // the test held it.
    let ran = glow
        .texts()
        .into_iter()
        .find(|t| t.ends_with(" ms on the pool"))
        .unwrap_or_else(|| panic!("no pool times: {:?}", glow.texts()));
    let ms: u64 = ran
        .rsplit_once("ran ")
        .and_then(|(_, rest)| rest.strip_suffix(" ms on the pool"))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{ran}"));
    assert!(ms >= 250, "{ran}");
}
