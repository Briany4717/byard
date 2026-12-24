//! What a program takes of the keys and the wheel it shares with its host
//! (RFC-0082 §6): a page asks before it keeps them from the browser.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, InputPayload, KeyModifiers};

const SRC: &str = r#"
View Main() {
    var name: Str = ""
    var saved: Int = 0
    var heard: Int = 0
    var off: Float = 0.0
    shortcut "mod+s" => saved++
    Column {
        TextField #[value: name, width: 200, height: 40]
        Box #[width: 200, height: 40, a11y_role: "button", tap => heard++, key_down(k) => heard++] {}
        ScrollView #[width: 200, height: 100, offset: (0, off)] {
            Column { Box #[bg: 0xFF0000, width: 180, height: 300] {} }
        }
    }
}
"#;

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
}

impl App {
    fn new() -> Self {
        let parsed = parse(SRC);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &[]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self { interp, tree };
        app.tick(&[]);
        app
    }

    fn tick(&mut self, events: &[InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.interp
            .render(&self.tree, &mut RenderFrame::new(), 400.0, 300.0);
    }

    /// Presses the chord `keys` and says whether the program used it.
    fn takes(&mut self, keys: &str) -> bool {
        let (mods, key) = KeyModifiers::parse_chord(keys).unwrap();
        self.tick(&[InputEvent {
            kind: EventKind::KeyDown,
            payload: Some(InputPayload::Key(key)),
            mods,
            ..InputEvent::default()
        }]);
        self.interp.took_key()
    }
}

#[test]
fn a_chord_is_the_programs_only_when_it_says_so() {
    let mut app = App::new();
    assert!(app.takes("mod+s"), "it is a shortcut of the program");
    assert!(!app.takes("mod+r"), "nothing here wants it");
    assert!(!app.takes("F5"), "nothing here wants it");

    assert!(app.takes("Tab"), "focus moved to the field");
    assert!(app.takes("mod+a"), "the field selects its text");
    assert!(app.takes("a"));
    assert!(
        app.takes("mod+s"),
        "a field leaves the shortcut to the table"
    );
    assert!(!app.takes("mod+r"), "and the rest to the host");

    assert!(app.takes("Tab"), "focus moved to the box");
    assert!(app.takes("a"), "its handler is told of every key");
    assert!(
        !app.takes("mod+r"),
        "but does not say that it wants this one"
    );
}

#[test]
fn tab_leaves_after_the_last_stop_and_comes_back_to_the_first() {
    let mut app = App::new();
    assert!(!app.interp.tab_leaves(false), "nothing has focus yet");
    app.takes("Tab");
    assert!(!app.interp.tab_leaves(false));
    assert!(app.interp.tab_leaves(true), "backwards from the first");
    app.takes("Tab");
    assert!(app.interp.tab_leaves(false), "forwards from the last");

    app.interp.release_focus();
    assert!(!app.interp.tab_leaves(false));
    app.takes("Tab");
    assert!(!app.interp.tab_leaves(false), "the first of two");
}

#[test]
fn the_wheel_is_the_programs_while_something_under_it_can_move() {
    let mut app = App::new();
    let over = (100.0, 130.0);
    assert!(app.interp.takes_wheel(over, (0.0, -1.0), false));
    assert!(
        !app.interp.takes_wheel(over, (0.0, 1.0), false),
        "at the top"
    );
    assert!(!app.interp.takes_wheel((300.0, 130.0), (0.0, -1.0), false));

    let scrolled = InputEvent {
        kind: EventKind::Wheel,
        pos: over,
        delta: (0.0, -100.0),
        ..InputEvent::default()
    };
    app.tick(&[scrolled]);
    assert!(
        !app.interp.takes_wheel(over, (0.0, -1.0), false),
        "at the end"
    );
    assert!(app.interp.takes_wheel(over, (0.0, 1.0), false));
}
