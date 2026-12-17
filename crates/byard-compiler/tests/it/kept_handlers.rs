//! Handlers lowered on one frame are handed out again on the next, while
//! nothing they were lowered among has changed: a frame that changes nothing
//! lowers none, and a handler still acts on the row it is drawn in, and on
//! what that row holds now.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent};

/// A program running headless: load it, tap it, read what it draws.
struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    t: u64,
}

impl App {
    fn start(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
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
            t: 0,
        };
        app.send(&[]);
        app
    }

    fn send(&mut self, events: &[InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 600.0);
    }

    fn idle(&mut self, frames: usize) {
        for _ in 0..frames {
            self.send(&[]);
        }
    }

    fn tap(&mut self, label: &str) {
        let line = self
            .frame
            .texts()
            .iter()
            .find(|t| t.text == label)
            .unwrap_or_else(|| panic!("a text {label}: {:?}", self.texts()));
        let pos = (line.x + 2.0, line.y + 1.0);
        for kind in [EventKind::PointerDown, EventKind::PointerUp] {
            self.t += 50;
            let e = InputEvent {
                surface: byard_core::SurfaceId::MAIN,
                kind,
                pos,
                time_ms: self.t,
                ..InputEvent::default()
            };
            self.send(&[e]);
        }
        self.idle(2);
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    fn shows(&self, text: &str) -> bool {
        self.frame.texts().iter().any(|t| t.text == text)
    }
}

const ROWS: &str = r#"
type Row = { id: Int, name: Str }

fn label(row: Row, n: Int) -> Str => "{row.name} #{n}"

View Main() {
    var rows: List<Row> = [{ id: 1, name: "ann" }, { id: 2, name: "bob" }, { id: 3, name: "cy" }]
    var picked = "none"
    var taps = 0
    Column {
        for row in rows key row.id {
            Box #[height: 40, width: 200, tap => {
                taps = taps + 1
                picked = label(row, taps)
            }] {
                Text(row.name)
            }
        }
        Text("picked {picked}")
        Box #[height: 40, width: 200, tap => rows = rows.map(r => r.id == 2 ? { ..r, name: "bea" } : r)] {
            Text("rename bob")
        }
        Box #[height: 40, width: 200, tap => rows = rows.filter(r => r.id != 1)] {
            Text("drop ann")
        }
    }
}
"#;

#[test]
fn a_frame_that_changes_nothing_lowers_no_handler() {
    let mut app = App::start(ROWS);
    app.idle(3);
    let settled = app.interp.actions_lowered();
    assert!(settled > 0, "the handlers were lowered once");
    app.idle(20);
    assert_eq!(
        app.interp.actions_lowered(),
        settled,
        "twenty idle frames lowered handlers again"
    );
}

#[test]
fn each_row_keeps_acting_on_its_own_row() {
    let mut app = App::start(ROWS);
    app.idle(5);
    app.tap("bob");
    assert!(app.shows("picked bob #1"), "{:?}", app.texts());
    app.tap("cy");
    assert!(app.shows("picked cy #2"), "{:?}", app.texts());
    app.tap("ann");
    assert!(app.shows("picked ann #3"), "{:?}", app.texts());
}

#[test]
fn a_row_that_changes_is_acted_on_as_it_is_now() {
    let mut app = App::start(ROWS);
    app.idle(5);
    app.tap("rename bob");
    app.tap("bea");
    assert!(app.shows("picked bea #1"), "{:?}", app.texts());
}

#[test]
fn rows_that_move_keep_their_own_handlers() {
    let mut app = App::start(ROWS);
    app.idle(5);
    app.tap("drop ann");
    assert!(!app.shows("ann"), "{:?}", app.texts());
    app.tap("bob");
    assert!(app.shows("picked bob #1"), "{:?}", app.texts());
    app.tap("cy");
    assert!(app.shows("picked cy #2"), "{:?}", app.texts());
}

/// A route body is lowered among its route's parameters, held as values:
/// going from one item to the next lowers the same expression, at the same
/// place, among other values.
const ITEMS: &str = r#"
View Main() {
    var navPath = "/item/1"
    var picked = "none"
    Column #[grow: 1] {
        Text("picked {picked}")
        Box #[height: 40, width: 200, tap => navPath = "/item/2"] {
            Text("next")
        }
        NavStack(path: navPath) #[grow: 1] {
            route "/item/:id" {|params|
                Box #[height: 40, width: 200, tap => picked = params.id] {
                    Text("item {params.id}")
                }
            }
        }
    }
}
"#;

#[test]
fn a_route_body_acts_on_the_parameters_it_is_drawn_with() {
    let mut app = App::start(ITEMS);
    app.idle(5);
    app.tap("item 1");
    assert!(app.shows("picked 1"), "{:?}", app.texts());
    app.tap("next");
    app.idle(30);
    app.tap("item 2");
    assert!(app.shows("picked 2"), "{:?}", app.texts());
}

/// A view instance's parameter, and a callback it was given.
const PICK_VIEW: &str = r#"
View Pick(name: Str, on_pick: Fn(Str)) {
    Box #[height: 40, width: 200, tap => on_pick(name)] {
        Text(name)
    }
}

View Main() {
    var who = "ann"
    var picked = "none"
    Column {
        Pick(name: who, on_pick: {|n| picked = n })
        Text("picked {picked}")
        Box #[height: 40, width: 200, tap => who = "bea"] {
            Text("rename")
        }
    }
}
"#;

#[test]
fn a_view_acts_on_the_parameter_it_is_drawn_with() {
    let mut app = App::start(PICK_VIEW);
    app.idle(5);
    app.tap("ann");
    assert!(app.shows("picked ann"), "{:?}", app.texts());
    app.tap("rename");
    app.tap("bea");
    assert!(app.shows("picked bea"), "{:?}", app.texts());
}

/// Rows with no key: each is told apart by its place in the list.
const UNKEYED: &str = r#"
View Main() {
    var rows = ["ann", "bob"]
    var picked = "none"
    Column {
        for row in rows {
            Box #[height: 40, width: 200, tap => picked = row] {
                Text(row)
            }
        }
        Text("picked {picked}")
        Box #[height: 40, width: 200, tap => rows = ["bea", "bob"]] {
            Text("rename")
        }
    }
}
"#;

#[test]
fn an_unkeyed_row_acts_on_what_it_holds_now() {
    let mut app = App::start(UNKEYED);
    app.idle(5);
    app.tap("ann");
    assert!(app.shows("picked ann"), "{:?}", app.texts());
    app.tap("rename");
    app.tap("bea");
    assert!(app.shows("picked bea"), "{:?}", app.texts());
}
