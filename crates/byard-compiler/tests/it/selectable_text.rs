//! A `Text` with `selectable`: the pointer selects in it, the keys extend the
//! selection and copy it, and nothing else about the program changes.

use std::sync::{Arc, Mutex};

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{Clipboard, CursorIcon, EventKind, InputEvent, InputPayload, KeyModifiers};

const SRC: &str = r#"
View Main() {
    var log: Str = "one two\nthree four\nfive"
    var taps: Int = 0
    var on_copy: Int = 0
    shortcut "mod+c" => on_copy++
    Column #[width: 400, height: 300, p: 20] {
        Text(log) #[selectable: true, selection: 0x800000FF, size: 20, tap => taps++]
        Text("plain") #[size: 20]
        TextField #[bind: log, width: 200, height: 40]
    }
}
"#;

const LEFT: f32 = 20.0;
/// The middle of each of the first lines: 24 tall from 20 down.
const LINES: [f32; 3] = [32.0, 56.0, 80.0];

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<String>>);

impl Clipboard for Shared {
    fn read_text(&mut self) -> Option<String> {
        Some(self.0.lock().unwrap().to_string())
    }
    fn write_text(&mut self, text: &str) {
        *self.0.lock().unwrap() = text.to_string();
    }
}

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    copied: Shared,
    t: u64,
}

impl App {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        let copied = Shared::default();
        interp.set_clipboard(Box::new(copied.clone()));
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            copied,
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
            .render(&self.tree, &mut self.frame, 400.0, 300.0);
    }

    fn one(&mut self, kind: EventKind, pos: (f32, f32), key: Option<&str>, mods: KeyModifiers) {
        self.t += 50;
        let event = InputEvent {
            kind,
            pos,
            payload: key.map(|k| InputPayload::Key(k.into())),
            time_ms: self.t,
            mods,
            ..InputEvent::default()
        };
        self.send(&[event]);
    }

    fn press(&mut self, pos: (f32, f32), mods: KeyModifiers) {
        self.one(EventKind::PointerDown, pos, None, mods);
        self.one(EventKind::PointerUp, pos, None, mods);
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.t += 1000;
        self.one(EventKind::PointerDown, from, None, KeyModifiers::default());
        self.one(EventKind::PointerMove, to, None, KeyModifiers::default());
        self.one(EventKind::PointerUp, to, None, KeyModifiers::default());
    }

    fn key(&mut self, key: &str, mods: KeyModifiers) {
        self.one(EventKind::KeyDown, (0.0, 0.0), Some(key), mods);
    }

    /// What copying what is selected puts in the clipboard.
    fn copy(&mut self) -> String {
        self.copied.0.lock().unwrap().clear();
        self.key("c", modk());
        self.copied.0.lock().unwrap().to_string()
    }

    fn set(&mut self, name: &str, value: &str) {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        self.interp.write_var(sig, Value::Str(value.into()));
        self.send(&[]);
    }

    fn count(&self, name: &str) -> i64 {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        self.interp.peek(sig).as_int().unwrap()
    }

    /// The rectangles of the selection, by the colour the program gave it.
    fn painted(&self) -> Vec<[f32; 4]> {
        self.frame
            .decorated()
            .iter()
            .map(|d| d.base)
            .filter(|b| b.color[2] > 0.9 && b.color[0] < 0.1)
            .map(|b| b.rect)
            .collect()
    }
}

fn modk() -> KeyModifiers {
    KeyModifiers::parse_chord("mod+a").unwrap().0
}

fn shift() -> KeyModifiers {
    KeyModifiers {
        shift: true,
        ..KeyModifiers::default()
    }
}

#[test]
fn a_drag_over_lines_selects_and_copies_them() {
    let mut app = App::new(SRC);
    app.drag((LEFT, LINES[0]), (390.0, LINES[1]));
    assert_eq!(app.copy(), "one two\nthree four");
    let painted = app.painted();
    assert_eq!(painted.len(), 2, "{painted:?}");
    assert!((painted[0][0] - LEFT).abs() < 1.0 && (painted[1][1] - 44.0).abs() < 1.0);
    assert_eq!(app.count("on_copy"), 0, "the shortcut is the text's");
}

#[test]
fn two_presses_select_a_word_and_three_its_line() {
    let mut app = App::new(SRC);
    let at = (LEFT + 4.0, LINES[1]);
    app.press(at, KeyModifiers::default());
    app.press(at, KeyModifiers::default());
    assert_eq!(app.copy(), "three");
    app.press(at, KeyModifiers::default());
    assert_eq!(app.copy(), "three four");
}

#[test]
fn shift_extends_and_the_shortcut_selects_it_all() {
    let mut app = App::new(SRC);
    app.press((LEFT, LINES[0]), KeyModifiers::default());
    app.t += 1000;
    app.press((LEFT + 85.0, LINES[0]), shift());
    assert_eq!(app.copy(), "one two");
    app.key("ArrowDown", shift());
    app.key("Home", shift());
    app.key("ArrowRight", shift());
    assert_eq!(app.copy(), "one two\nt");
    app.key("a", modk());
    assert_eq!(app.copy(), "one two\nthree four\nfive");
}

#[test]
fn it_is_read_and_not_written() {
    let mut app = App::new(SRC);
    app.press((LEFT, LINES[0]), KeyModifiers::default());
    app.key("a", modk());
    app.key("x", modk());
    app.key("Backspace", KeyModifiers::default());
    app.one(
        EventKind::TextInput,
        (0.0, 0.0),
        Some("z"),
        KeyModifiers::default(),
    );
    assert_eq!(app.copy(), "one two\nthree four\nfive");
    assert_eq!(app.count("taps"), 1, "what the text says itself still runs");
}

#[test]
fn what_is_selected_stays_while_the_text_grows_and_goes_when_it_changes() {
    let mut app = App::new(SRC);
    app.drag((LEFT, LINES[1]), (390.0, LINES[1]));
    app.set("log", "one two\nthree four\nfive\nsix");
    assert_eq!(app.copy(), "three four");
    assert_eq!(app.painted().len(), 1);
    app.set("log", "other");
    assert_eq!(app.painted().len(), 0);
    assert_eq!(app.copy(), "");
}

#[test]
fn a_press_elsewhere_lets_go_of_it() {
    let mut app = App::new(SRC);
    app.drag((LEFT, LINES[0]), (390.0, LINES[1]));
    assert!(app.interp.edit_state_count() == 0, "it is no field");
    // On a text that cannot be selected.
    app.press((30.0, 104.0), KeyModifiers::default());
    assert_eq!(app.painted().len(), 0);
    app.key("c", modk());
    assert_eq!(app.count("on_copy"), 1);
}

#[test]
fn tab_goes_past_it_and_the_pointer_says_it_is_text() {
    let mut app = App::new(SRC);
    app.key("Tab", KeyModifiers::default());
    app.one(
        EventKind::TextInput,
        (0.0, 0.0),
        Some("!"),
        KeyModifiers::default(),
    );
    assert!(app.frame.text_input().is_some(), "the field has focus");
    app.one(
        EventKind::PointerMove,
        (LEFT + 4.0, LINES[0]),
        None,
        KeyModifiers::default(),
    );
    assert_eq!(app.frame.pointer_cursor(), CursorIcon::Text);
}

#[test]
fn it_is_found_where_it_is_drawn() {
    let src = SRC.replace(
        "Column #[width",
        "Column #[translate: (30, 10), scale: 1.5, origin: (0, 0), width",
    );
    let mut app = App::new(&src);
    // (x, y) of the layout is (30 + 1.5x, 10 + 1.5y) on the screen.
    let on = |y: f32| 10.0 + 1.5 * y;
    app.drag((30.0 + 1.5 * LEFT, on(LINES[1])), (399.0, on(LINES[1])));
    assert_eq!(app.copy(), "three four");
}

#[test]
fn it_is_found_where_it_was_scrolled_to() {
    let mut app = App::new(
        r#"
View Main() {
    var y = 50.0
    ScrollView #[width: 400, height: 100, offset: (0, y)] {
        Text("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight") #[selectable: true, size: 20,
             selection: 0x800000FF]
    }
}
"#,
    );
    // The lines are 24 tall and the first two are above the edge.
    app.drag((0.0, 34.0), (390.0, 34.0));
    assert_eq!(app.copy(), "four");
}
