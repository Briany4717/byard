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

/// A view that says nothing of its `offset` keeps where it is: the wheel, the
/// keyboard and a reader move it, along the axis it scrolls and no other.
#[test]
fn a_view_with_no_offset_scrolls_by_itself() {
    let mut run = Run::new(
        "View Main() {
            var picked = 0
            ScrollView #[width: 100, height: 100] {
                Column #[gap: 0] {
                    Button(\"one\") #[height: 100, width: 140] => picked = 1
                    Button(\"two\") #[height: 100] => picked = 2
                    Button(\"three\") #[height: 100] => picked = 3
                }
            }
        }",
        true,
    );
    let at = |run: &Run| run.tree().to_text().lines().next().map(str::to_owned);
    assert_eq!(
        at(&run).as_deref(),
        Some("ScrollView = scroll 0,0 of 0,200 @ 0,0 100x100")
    );
    run.wheel(-2.0);
    assert_eq!(
        at(&run).as_deref(),
        Some("ScrollView = scroll 0,80 of 0,200 @ 0,0 100x100")
    );
    for _ in 0..3 {
        run.key("Tab", false);
    }
    assert_eq!(run.pressed(), 3);
    assert_eq!(
        at(&run).as_deref(),
        Some("ScrollView = scroll 0,200 of 0,200 @ 0,0 100x100")
    );
}

/// Two of them, and one inside a view called twice, each keep their own place.
/// A list built by the window follows it.
#[test]
fn each_view_with_no_offset_has_a_place_of_its_own() {
    let mut run = Run::new(
        "View Main() {
            Column { List() List() }
        }
        View List() {
            ScrollView #[width: 100, height: 100, windowed: true, row_height: 50] {
                Column { for i in 0..40 { Text(\"row {i}\") #[height: 50] } }
            }
        }",
        true,
    );
    run.wheel(-25.0);
    let text = run.tree().to_text();
    let lists: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("ScrollView"))
        .collect();
    assert_eq!(
        lists,
        [
            "ScrollView = scroll 0,1000 of 0,1900 @ 0,0 100x100",
            "ScrollView = scroll 0,0 of 0,1900 @ 0,100 100x100",
        ]
    );
    assert!(text.contains("\"row 20\" @ 0,0 "), "{text}");
    assert!(text.contains("\"row 0\" @ 0,100 "), "{text}");
}

/// What is right inside a view keeps the height it is written with, however
/// little of it there is room for: that is what there is to scroll.
#[test]
fn a_view_does_not_squeeze_what_it_holds() {
    let height = |held: &str| {
        let run = Run::new(
            &format!("View Main() {{ ScrollView #[width: 100, height: 100] {{ {held} }} }}"),
            true,
        );
        let text = run.tree().to_text();
        text.lines().next().map(str::to_owned).unwrap_or_default()
    };
    let to_go = |px: u32| format!("ScrollView = scroll 0,0 of 0,{px} @ 0,0 100x100");
    assert_eq!(height("Text(\"a\") #[height: 300]"), to_go(200));
    assert_eq!(height("Box #[height: 300] {}"), to_go(200));
    assert_eq!(height("Box #[basis: 300] {}"), to_go(200));
    assert_eq!(
        height("Row #[height: 60] {} Row #[height: 60] {}"),
        to_go(20)
    );
    assert_eq!(
        height("Image(\"a.png\") Image(\"b.png\") #[height: 30]"),
        to_go(30)
    );
    assert_eq!(height("for i in 0..4 { Box #[height: 50] {} }"), to_go(100));
    // One that asks to be squeezed is.
    assert_eq!(height("Box #[height: 300, shrink: 1] {}"), to_go(0));
}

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

/// A list that a branch brings to the screen builds only the rows in view from its
/// first frame, however long it is.
#[test]
fn a_windowed_list_that_appears_builds_no_more_than_its_window() {
    let scopes = |rows: usize| {
        let text = vec!["row"; rows].join(",");
        let mut run = Run::new(
            &format!(
                r#"View Main() {{
                    var y = 0.0
                    var open = false
                    var picked = 0
                    let rows = "{text}".split(",")
                    Column {{
                        Button("open") #[width: 80, height: 20] => open = true
                        when open {{
                            ScrollView #[width: 200, height: 100, offset: (0, y),
                                         windowed: true, row_height: 20] {{
                                Column {{
                                    for r in rows {{ Text(r) #[height: 20] }}
                                }}
                            }}
                        }}
                    }}
                }}"#
            ),
            false,
        );
        run.key("Tab", false);
        run.key("Enter", false);
        let drawn = run.frame.texts().iter().filter(|t| t.text == "row").count();
        assert!((5..12).contains(&drawn), "{drawn} rows drawn");
        run.interp.live_scope_count()
    };
    assert_eq!(scopes(40), scopes(4000));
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
