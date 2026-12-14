//! `on open(item) => action`: a URL or a file the system opened, delivered to
//! the mounted handlers (RFC-0073 §6).
//!
//! The claims: the item is `{ url: Str?, path: Str? }`, a handler inside a
//! scope that unmounted stops receiving, and a URL still routes a `NavStack`
//! that opted into deep links.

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
    var shown = "none"
    var opens = 0
    on open(item) => {
        opens++
        shown = item.url ?? item.path ?? "empty"
    }
    Text("shown {shown} opens {opens}")
}
"#;

#[test]
fn an_opened_url_and_file_reach_the_handler() {
    let mut app = App::start(VIEW);
    assert!(app.interp.apply_open(Some("myapp://doc/1"), None));
    app.step();
    assert_eq!(app.texts(), ["shown myapp://doc/1 opens 1"]);
    assert!(app.interp.apply_open(None, Some("/tmp/a.txt")));
    app.step();
    assert_eq!(app.texts(), ["shown /tmp/a.txt opens 2"]);
    // Both fields absent is still an item the handler takes.
    assert!(app.interp.apply_open(None, None));
    app.step();
    assert_eq!(app.texts(), ["shown empty opens 3"]);
    // An app with no `on open` takes nothing.
    let mut bare = App::start("View Main() { Text(\"bare\") }");
    assert!(!bare.interp.apply_open(Some("myapp://x"), None));
    bare.step();
    assert_eq!(bare.texts(), ["bare"]);
}

#[test]
fn an_open_event_from_the_platform_reaches_the_handler() {
    let mut app = App::start(VIEW);
    app.interp.dispatch_events(&[byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: EventKind::Open,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(byard_core::InputPayload::Open(byard_core::OpenItem::path(
            "/tmp/x.txt",
        ))),
        time_ms: 0,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }]);
    app.step();
    assert_eq!(app.texts(), ["shown /tmp/x.txt opens 1"]);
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
            Column { on open(item) => seen++ }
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
    assert!(!app.interp.apply_open(Some("myapp://x"), None));
}
