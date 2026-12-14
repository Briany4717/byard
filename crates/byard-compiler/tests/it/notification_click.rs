//! `on notification_click(id) => action`: a system notification the app
//! posted, delivered to the mounted handlers (RFC-0073 §5).
//!
//! The claims: the id binds as `Str`, a handler inside a scope that unmounted
//! stops receiving, and the event the platform pushes takes the same path.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::EventKind;
use byard_core::frame::RenderFrame;

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    now: u32,
}

impl App {
    fn start(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let checked = byard_compiler::infer::check_views(&parsed.views).errors;
        assert!(checked.is_empty(), "the type checker: {checked:?}");
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&parsed.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            now: 0,
        };
        app.step();
        app
    }

    fn step(&mut self) {
        self.interp.set_now_ms(self.now);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
        self.now += 16;
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }
}

const VIEW: &str = r#"
View Main() {
    var last = "none"
    var clicks = 0
    on notification_click(id) => {
        clicks++
        last = id
    }
    Text("last {last} clicks {clicks}")
}
"#;

#[test]
fn a_clicked_notifications_id_reaches_the_handler() {
    let mut app = App::start(VIEW);
    assert!(app.interp.apply_notification_click("download-1"));
    app.step();
    assert_eq!(app.texts(), ["last download-1 clicks 1"]);
    assert!(app.interp.apply_notification_click(""));
    app.step();
    assert_eq!(app.texts(), ["last  clicks 2"]);
    // An app with no handler takes nothing.
    let mut bare = App::start("View Main() { Text(\"bare\") }");
    assert!(!bare.interp.apply_notification_click("x"));
    bare.step();
    assert_eq!(bare.texts(), ["bare"]);
}

#[test]
fn a_click_event_from_the_platform_reaches_the_handler() {
    let mut app = App::start(VIEW);
    app.interp.dispatch_events(&[byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: EventKind::NotificationClick,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(byard_core::InputPayload::NotificationClick(
            "build-42".to_string(),
        )),
        time_ms: 0,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }]);
    app.step();
    assert_eq!(app.texts(), ["last build-42 clicks 1"]);
}

#[test]
fn the_id_is_text_and_the_binding_is_optional() {
    // `on notification_click =>` binds the id as `id`, and it is a `Str`:
    // `.len` is a field of a string, and no other payload field exists.
    let mut app = App::start(
        r#"
View Main() {
    var seen = ""
    on notification_click => { seen = id }
    Text("{seen.len}")
}
"#,
    );
    assert!(app.interp.apply_notification_click("abc"));
    app.step();
    assert_eq!(app.texts(), ["3"]);
}

#[test]
fn a_handler_in_a_scope_that_unmounted_stops_receiving() {
    let mut app = App::start(
        r#"
View Main() {
    var live = true
    var seen = 0
    Column {
        when live {
            Column { on notification_click(id) => seen++ }
        }
        Text("seen {seen}")
        Button("off") => live = false
    }
}
"#,
    );
    let button = app
        .frame
        .texts()
        .iter()
        .find(|t| t.text == "off")
        .map(|t| (t.x + 2.0, t.y + t.font_size * 0.5))
        .expect("the button");
    let at = |kind, t| byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind,
        pos: button,
        delta: (0.0, 0.0),
        payload: None,
        time_ms: t,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    };
    let t = u64::from(app.now);
    app.interp.dispatch_events(&[
        at(EventKind::PointerDown, t),
        at(EventKind::PointerUp, t + 8),
    ]);
    app.step();
    assert!(
        app.texts().contains(&"seen 0".to_string()),
        "{:?}",
        app.texts()
    );
    assert!(!app.interp.apply_notification_click("late"));
}
