//! What a `ScrollView` has scrolled out of sight stays within reach: of the
//! keyboard, which moves the view to where focus goes, and of an assistive
//! technology, whose tree holds all of the content.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::access::{AccessAction, AccessNode, AccessRequest, AccessTree};
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, InputPayload, KeyModifiers, SurfaceId};

struct Run {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    reader: bool,
    t: u64,
}

impl Run {
    fn new(src: &str, reader: bool) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut run = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            reader,
            t: 0,
        };
        run.settle();
        run
    }

    fn render(&mut self) {
        self.interp.tick();
        self.frame.clear();
        self.frame.set_access_wanted(self.reader);
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 600.0);
    }

    fn settle(&mut self) {
        self.render();
        self.render();
    }

    fn event(&self, kind: EventKind, payload: Option<InputPayload>) -> InputEvent {
        InputEvent {
            surface: SurfaceId::MAIN,
            kind,
            pos: (20.0, 20.0),
            delta: (0.0, 0.0),
            payload,
            time_ms: self.t,
            mods: KeyModifiers::default(),
            ..byard_core::InputEvent::default()
        }
    }

    fn key(&mut self, name: &str, shift: bool) {
        self.t += 500;
        let mut down = self.event(EventKind::KeyDown, Some(InputPayload::Key(name.into())));
        down.mods.shift = shift;
        let mut up = down.clone();
        up.kind = EventKind::KeyUp;
        self.interp.dispatch_events(&[down, up]);
        self.settle();
    }

    fn wheel(&mut self, lines: f32) {
        self.t += 500;
        let mut ev = self.event(EventKind::Wheel, None);
        ev.delta = (0.0, lines);
        self.interp.dispatch_events(&[ev]);
        self.settle();
    }

    fn int(&self, name: &str) -> i64 {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        match self.interp.peek(sig) {
            Value::Int(v) => v,
            #[allow(clippy::cast_possible_truncation)]
            Value::Float(v) => v.round() as i64,
            other => panic!("{name} is {other:?}"),
        }
    }

    /// Presses Space and says which button took it.
    fn pressed(&mut self) -> i64 {
        self.key("Space", false);
        self.int("picked")
    }

    fn tree(&self) -> &AccessTree {
        self.frame.access().unwrap()
    }

    fn named(&self, name: &str) -> &AccessNode {
        self.tree()
            .nodes
            .iter()
            .find(|n| n.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("nothing named {name:?} in\n{}", self.tree().to_text()))
    }

    fn ask(&mut self, name: &str, action: AccessAction) {
        self.t += 500;
        let target = self.named(name).id;
        let events = AccessRequest { target, action }.to_events(self.tree(), self.t);
        assert!(!events.is_empty(), "the request produced nothing to do");
        self.interp.dispatch_events(&events);
        self.settle();
    }

    fn assert_in_view(&self, name: &str) {
        let b = self.named(name).bounds;
        assert!(
            b.y >= -0.5 && b.y + b.height <= 100.5,
            "{name} at {b:?} in\n{}",
            self.tree().to_text()
        );
    }
}

/// Twelve buttons in a view that shows about two.
const LIST: &str = r#"
View Main() {
    var y = 0.0
    var picked = -1
    ScrollView #[width: 200, height: 100, offset: (0, y)] {
        Column {
            for i in 0..12 {
                Column #[height: 44] {
                    Text("row {i}")
                    Button("b{i}") #[width: 80, height: 24] => picked = i
                }
            }
        }
    }
}
"#;

#[test]
fn tab_goes_through_every_button_of_a_list_and_wraps() {
    let mut run = Run::new(LIST, false);
    for expected in (0..12).chain(0..3) {
        run.key("Tab", false);
        assert_eq!(run.pressed(), expected);
    }
    for expected in [1, 0, 11, 10] {
        run.key("Tab", true);
        assert_eq!(run.pressed(), expected);
    }
}

#[test]
fn the_view_moves_to_show_where_focus_goes() {
    let mut run = Run::new(LIST, true);
    run.key("Tab", true);
    run.assert_in_view("b11");
    assert!(run.int("y") > 300, "{}", run.int("y"));
    run.key("Tab", false);
    run.assert_in_view("b0");
}

#[test]
fn focus_scrolled_away_by_the_wheel_is_where_tab_carries_on_from() {
    let mut run = Run::new(LIST, false);
    run.key("Tab", false);
    run.key("Tab", false);
    run.wheel(-30.0);
    assert!(run.int("y") > 300);
    run.key("Tab", false);
    assert_eq!(run.pressed(), 2);
    assert!(run.int("y") < 150, "{}", run.int("y"));
}

#[test]
fn a_list_costs_little_more_than_what_it_shows() {
    let run = Run::new(LIST, false);
    // The rows in view, and the few that keep the keyboard going.
    assert!(run.frame.texts().len() <= 16, "{}", run.frame.texts().len());
    let plain = Run::new(
        &LIST.replace(
            "Button(\"b{i}\") #[width: 80, height: 24] => picked = i",
            "",
        ),
        false,
    );
    assert!(
        plain.frame.texts().len() <= 3,
        "{}",
        plain.frame.texts().len()
    );
}

#[test]
fn a_reader_finds_all_of_the_content_and_can_bring_it_into_view() {
    let mut run = Run::new(LIST, true);
    run.named("row 11");
    let below = run.named("b9").bounds;
    assert!(below.y > 100.0, "{below:?}");
    run.ask("b9", AccessAction::ScrollIntoView);
    run.assert_in_view("b9");
    run.ask("row 0", AccessAction::ScrollIntoView);
    run.assert_in_view("row 0");
}

#[test]
fn a_reader_presses_a_button_it_cannot_see() {
    let mut run = Run::new(LIST, true);
    run.ask("b7", AccessAction::Press);
    assert_eq!(run.int("picked"), 7);
    run.assert_in_view("b7");
    run.ask("b0", AccessAction::Focus);
    run.assert_in_view("b0");
    assert_eq!(run.pressed(), 0);
}

#[test]
fn a_field_asking_for_focus_out_of_sight_gets_it_and_is_shown() {
    let mut run = Run::new(
        r#"View Main() {
            var y = 0.0
            var name = ""
            ScrollView #[width: 200, height: 100, offset: (0, y)] {
                Column {
                    Box #[height: 400]
                    TextField #[value: name, width: 180, height: 40, autofocus: true,
                                      a11y_label: "Name"]
                    Box #[height: 400]
                }
            }
        }"#,
        true,
    );
    run.settle();
    run.assert_in_view("Name");
    assert_eq!(run.tree().focus, Some(run.named("Name").id));

    // The same with no reader to paint everything for.
    let mut run = Run::new(
        r#"View Main() {
            var y = 0.0
            var name = ""
            ScrollView #[width: 200, height: 100, offset: (0, y)] {
                Column {
                    Box #[height: 400]
                    TextField #[value: name, width: 180, height: 40, autofocus: true]
                    Box #[height: 400]
                }
            }
        }"#,
        false,
    );
    run.settle();
    assert!(run.int("y") > 300, "{}", run.int("y"));
}

#[test]
fn focus_reaches_into_a_scroll_view_inside_another() {
    let mut run = Run::new(
        r#"View Main() {
            var outer = 0.0
            var inner = 0.0
            var picked = -1
            ScrollView #[width: 200, height: 100, offset: (0, outer)] {
                Column {
                    Box #[height: 300]
                    ScrollView #[width: 200, height: 60, offset: (0, inner)] {
                        Column {
                            for i in 0..6 {
                                Button("n{i}") #[width: 80, height: 44] => picked = i
                            }
                        }
                    }
                    Button("last") #[width: 80, height: 44] => picked = 99
                }
            }
        }"#,
        true,
    );
    run.key("Tab", true);
    run.assert_in_view("last");
    run.key("Tab", true);
    run.assert_in_view("n5");
    assert_eq!(run.pressed(), 5);
}

#[test]
fn tab_walks_down_a_windowed_list_past_the_rows_it_was_built_with() {
    let mut run = Run::new(
        r#"View Main() {
            var y = 0.0
            var picked = -1
            ScrollView #[width: 200, height: 100, offset: (0, y), windowed: true,
                         row_height: 44] {
                Column {
                    for i in 0..60 {
                        Button("b{i}") #[width: 80, height: 44] => picked = i
                    }
                }
            }
        }"#,
        false,
    );
    for expected in 0..30 {
        run.key("Tab", false);
        assert_eq!(run.pressed(), expected);
    }
}
