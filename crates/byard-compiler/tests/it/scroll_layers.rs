//! What a wheel or a drag scrolls when one thing is drawn over another
//! (RFC-0005, RFC-0017), and where a view is when what it shows gets shorter.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent};

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    now: u64,
}

impl App {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views[..]);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            now: 0,
        };
        app.send(&[]);
        app
    }

    /// One frame, with no other after it: what it draws is what is looked at.
    fn send(&mut self, events: &[InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
    }

    fn event(&mut self, kind: EventKind, pos: (f32, f32), dy: f32) -> InputEvent {
        self.now += 16;
        InputEvent {
            kind,
            pos,
            delta: (0.0, dy),
            time_ms: self.now,
            ..InputEvent::default()
        }
    }

    fn wheel(&mut self, pos: (f32, f32), lines: f32) {
        let turn = self.event(EventKind::Wheel, pos, lines);
        self.send(&[turn]);
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        let down = self.event(EventKind::PointerDown, from, 0.0);
        self.send(&[down]);
        for part in [0.5, 1.0] {
            let at = (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            );
            let step = self.event(EventKind::PointerMove, at, 0.0);
            self.send(&[step]);
        }
        let up = self.event(EventKind::PointerUp, to, 0.0);
        self.send(&[up]);
    }

    fn set(&mut self, name: &str, value: Value) {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        self.interp.write_var(sig, value);
    }

    fn at(&self, name: &str) -> f64 {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        match self.interp.peek(sig) {
            Value::Float(v) => v,
            other => panic!("{name} is {other:?}"),
        }
    }

    /// The lines drawn between `top` and `bottom` of the window.
    fn lines(&self, top: f32, bottom: f32) -> Vec<&str> {
        let texts = self.frame.texts().iter();
        texts
            .filter(|t| t.y + t.font_size > top && t.y < bottom)
            .map(|t| t.text.as_str())
            .collect()
    }
}

/// A page that scrolls, with a panel over it whose list scrolls beside a part
/// that does not.
const PANEL: &str = r"
View Main() {
    var page = 0.0
    var list = 0.0
    var open = true

    ZStack #[width: 400, height: 300] {
        ScrollView #[width: 400, height: 300, offset: (0, page)] {
            Column { Box #[width: 400, height: 2000, bg: 0x202020] }
        }
        when open {
            Overlay #[scrim: 0x80000000, dismiss => open = false] {
                Row #[anchor: center, width: 200, height: 100, bg: 0x303030] {
                    Box #[width: 60, height: 100]
                    ScrollView #[width: 140, height: 100, offset: (0, list)] {
                        Column { Box #[width: 140, height: 180, bg: 0x404040] }
                    }
                }
            }
        }
    }
}
";
const LIST: (f32, f32) = (240.0, 150.0);
const BESIDE: (f32, f32) = (130.0, 150.0);
const SCRIM: (f32, f32) = (20.0, 20.0);

#[test]
fn a_wheel_over_a_panel_is_never_the_pages() {
    let mut app = App::new(PANEL);
    app.wheel(LIST, -1.0);
    assert!((app.at("list") - 40.0).abs() < 0.5, "{}", app.at("list"));
    // At its end it still keeps the wheel from the page.
    for _ in 0..4 {
        app.wheel(LIST, -1.0);
    }
    assert!((app.at("list") - 80.0).abs() < 0.5, "{}", app.at("list"));
    // So do the part that does not scroll and what covers the page.
    app.wheel(BESIDE, -1.0);
    app.wheel(SCRIM, -1.0);
    assert!(app.at("page").abs() < 0.5, "{}", app.at("page"));

    app.set("open", Value::Bool(false));
    app.send(&[]);
    app.wheel(LIST, -1.0);
    assert!((app.at("page") - 40.0).abs() < 0.5, "{}", app.at("page"));
}

#[test]
fn a_drag_over_a_panel_is_never_the_pages() {
    let mut app = App::new(PANEL);
    app.drag((240.0, 180.0), (240.0, 130.0));
    assert!((app.at("list") - 50.0).abs() < 0.5, "{}", app.at("list"));
    app.drag((130.0, 180.0), (130.0, 130.0));
    app.drag((20.0, 180.0), (20.0, 60.0));
    assert!(app.at("page").abs() < 0.5, "{}", app.at("page"));
}

#[test]
fn a_wheel_the_program_does_not_use_is_said_so() {
    let mut app = App::new(PANEL);
    assert!(app.interp.takes_wheel(LIST, (0.0, -1.0), false));
    assert!(!app.interp.takes_wheel(BESIDE, (0.0, -1.0), false));
    app.set("open", Value::Bool(false));
    app.send(&[]);
    assert!(app.interp.takes_wheel(BESIDE, (0.0, -1.0), false));
}

#[test]
fn a_list_over_a_field_takes_its_wheel() {
    let mut app = App::new(
        r#"
View Main() {
    var list = 0.0
    var text = "1\n2\n3\n4\n5\n6\n7\n8\n9"
    ZStack #[width: 400, height: 300, alignment: top_start] {
        TextField #[bind: text, lines: 3, width: 300]
        ScrollView #[width: 100, height: 40, offset: (0, list)] {
            Column { Box #[width: 100, height: 400, bg: 0x404040] }
        }
    }
}
"#,
    );
    app.wheel((50.0, 20.0), -1.0);
    assert!((app.at("list") - 40.0).abs() < 0.5, "{}", app.at("list"));
}

/// A list of `many` rows of 20 in a view of 100.
fn list(attrs: &str) -> App {
    App::new(&format!(
        r#"
View Main() {{
    var many = 40
    var y = 0.0
    ScrollView #[width: 200, height: 100, offset: (0, y){attrs}] {{
        Column {{
            for i in 0..many {{
                Box #[height: 20, width: 200] {{ Text("row {{i}}") #[size: 12] }}
            }}
        }}
    }}
}}
"#
    ))
}

#[test]
fn a_view_whose_content_got_shorter_shows_its_end_in_that_same_frame() {
    for attrs in ["", ", windowed: true, row_height: 20"] {
        let mut app = list(attrs);
        app.set("y", Value::Float(700.0));
        app.send(&[]);
        assert!(app.lines(0.0, 100.0).contains(&"row 39"), "{attrs}");

        // Eight rows are 160 high, so their end is 60 down.
        app.set("many", Value::Int(8));
        app.send(&[]);
        let shown = app.lines(0.0, 100.0);
        assert!(shown.contains(&"row 7"), "{attrs}: {shown:?}");
        assert!(shown.contains(&"row 4"), "{attrs}: {shown:?}");
        assert!((app.at("y") - 60.0).abs() < 0.6, "{attrs}: {}", app.at("y"));
        assert!(app.interp.needs_another_frame(), "who reads `y` is drawn");
        app.send(&[]);
        assert!(!app.interp.needs_another_frame(), "{attrs}: once");

        // Fewer than fill it, and it is at its top.
        app.set("many", Value::Int(2));
        app.send(&[]);
        assert_eq!(app.lines(0.0, 100.0), ["row 0", "row 1"], "{attrs}");
        assert!(app.at("y").abs() < 0.6, "{attrs}: {}", app.at("y"));
    }
}

#[test]
fn of_two_views_with_one_offset_the_longer_goes_to_its_end() {
    let mut app = App::new(
        r#"
View Main() {
    var y = 0.0
    Row #[width: 400, height: 100] {
        ScrollView #[width: 100, height: 100, offset: (0, y)] {
            Column {
                Box #[width: 100, height: 100]
                Box #[width: 100, height: 50] { Text("side") }
            }
        }
        ScrollView #[width: 300, height: 100, offset: (0, y)] {
            Column { Box #[width: 300, height: 400] }
        }
    }
}
"#,
    );
    for _ in 0..10 {
        app.wheel((200.0, 50.0), -1.0);
    }
    assert!((app.at("y") - 300.0).abs() < 0.5, "{}", app.at("y"));
    // The shorter is at its own end, and moves at once when it is the one under
    // the pointer.
    let side = |app: &App| app.frame.texts()[0].y;
    let end = side(&app);
    app.wheel((50.0, 50.0), 0.5);
    assert!((app.at("y") - 30.0).abs() < 0.5, "{}", app.at("y"));
    assert!(
        (side(&app) - end - 20.0).abs() < 0.5,
        "{}",
        side(&app) - end
    );
}

#[test]
fn where_a_view_is_put_before_its_content_comes_is_kept() {
    let mut app = list("");
    app.set("many", Value::Int(0));
    app.set("y", Value::Float(300.0));
    app.send(&[]);
    assert!((app.at("y") - 300.0).abs() < 0.5, "{}", app.at("y"));
    app.set("many", Value::Int(40));
    app.send(&[]);
    assert!(app.lines(0.0, 100.0).contains(&"row 17"));
}

#[test]
fn a_number_past_the_end_goes_to_the_end() {
    let mut app = list("");
    app.set("y", Value::Float(1e6));
    app.send(&[]);
    assert!(app.lines(0.0, 100.0).contains(&"row 39"));
    assert!((app.at("y") - 700.0).abs() < 0.6, "{}", app.at("y"));
}

#[test]
fn in_a_box_that_is_moved_the_wheel_is_where_the_view_shows() {
    let mut app = App::new(
        r"
View Main() {
    var page = 0.0
    var list = 0.0
    ZStack #[width: 400, height: 300, alignment: top_start] {
        ScrollView #[width: 400, height: 300, offset: (0, page)] {
            Column { Box #[width: 400, height: 900] }
        }
        Box #[width: 100, height: 100, translate: (200, 40), scale: 2, origin: (0, 0)] {
            ScrollView #[width: 100, height: 100, offset: (0, list)] {
                Column { Box #[width: 100, height: 400, bg: 0x404040] }
            }
        }
    }
}
",
    );
    // Where it was laid out, which is not where it shows.
    app.wheel((50.0, 50.0), -1.0);
    assert!((app.at("page") - 40.0).abs() < 0.5, "{}", app.at("page"));
    assert!(app.at("list").abs() < 0.5, "{}", app.at("list"));
    // Its last corner in the window, twice as far from the first as laid out.
    app.wheel((390.0, 230.0), -1.0);
    assert!((app.at("list") - 40.0).abs() < 0.5, "{}", app.at("list"));
    assert!((app.at("page") - 40.0).abs() < 0.5, "{}", app.at("page"));
    app.wheel((390.0, 250.0), -1.0);
    assert!((app.at("page") - 80.0).abs() < 0.5, "{}", app.at("page"));
}

#[test]
fn a_translated_pass_through_list_leaves_the_wheel_to_the_page() {
    let mut app = App::new(
        r"
View Main() {
    var page = 0.0
    var list = 0.0
    ZStack #[width: 400, height: 300, alignment: top_start] {
        ScrollView #[width: 400, height: 300, offset: (0, page)] {
            Column { Box #[width: 400, height: 900] }
        }
        Box #[width: 100, height: 100, translate: (160, 80), interactive: false] {
            ScrollView #[width: 100, height: 100, offset: (0, list)] {
                Column { Box #[width: 100, height: 500] }
            }
        }
    }
}
",
    );
    let pos = (200.0, 120.0);
    app.wheel(pos, -1.0);
    assert!((app.at("page") - 40.0).abs() < 0.5);
    assert!(app.at("list").abs() < 0.5);
}
