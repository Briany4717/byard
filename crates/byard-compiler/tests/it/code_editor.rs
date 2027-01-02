//! The `CodeEditor` intrinsic (RFC-0079), driven through the interpreter
//! with the events a window sends: keys, typed text, presses, the wheel and
//! an input method. The model has its own unit tests (`code::buffer`); these
//! are the ones that need the whole path: a press landing where the text was
//! drawn, the keys the editor keeps from shortcuts and from Tab, only the
//! lines in view drawn, the events byld hears, and an edit from the app's
//! Rust drawn in a frame of its own.

use std::fmt::Write as _;
use std::sync::Arc;

use byard_compiler::code::{Documents, Pos, Selection};
use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::platform::ImeEvent;
use byard_core::{
    Clipboard, EventKind, GesturePhase, InputEvent, InputPayload, KeyModifiers, MemoryClipboard,
};

const SRC: &str = r#"
View Main() {
    var line: Int = 0
    var column: Int = 0
    var changes: Int = 0
    var top: Int = 1
    var saved: Int = 0
    var passed: Str = "-"
    var typed: Str = ""
    var hovered: Str = ""
    var popup: Bool = false
    shortcut "mod+s" => saved++
    Column {
        CodeEditor #[
            document: "main.byd",
            width: 600,
            height: 300,
            completing: popup,
            sticky_lines: 3,
            syntax: (keyword: 0xCF8E6D, string: 0x6AAB73),
            caret(c) => { line = c.line
                column = c.column },
            change(c) => changes++,
            scroll(s) => top = s.line,
            key_down(k) => passed = k,
            text_input(t) => typed = typed + t,
            hover_at(h) => hovered = h.message,
        ]
        Button("other") #[width: 100, height: 40] => passed = "button"
    }
}
"#;

const W: f32 = 800.0;
const H: f32 = 600.0;

fn none() -> KeyModifiers {
    KeyModifiers::default()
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
fn a_press_beside_a_line_is_the_apps_when_it_asks_for_it() {
    let source = SRC.replace(
        "scroll(s) => top = s.line,",
        "scroll(s) => top = s.line, gutter_tap(g) => passed = \"beside {g.line}\",",
    );
    let mut app = App::with_source(&source, "one\ntwo\nthree\n");
    let (_, row) = app.at_text("three");
    app.click((6.0, row));
    assert_eq!(app.string("passed"), "beside 3");
    assert!(app.selection().is_empty(), "nothing is selected");
    // With Shift it selects, as it does when nobody asks.
    app.t += 1000;
    app.press((6.0, row), shift());
    assert!(!app.selection().is_empty());
}

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    docs: Arc<Documents>,
    /// The timers the caret's blink is armed through.
    _relay: byard_core::relay::Relay,
    t: u64,
}

impl App {
    fn new(text: &str) -> Self {
        Self::with_source(SRC, text)
    }

    fn with_source(src: &str, text: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let docs = Arc::new(Documents::new());
        docs.open("main.byd", text, Some(Arc::new(byard_compiler::code::Byld)));
        let mut shared = byard_core::render::Shared::new();
        shared.insert(Arc::clone(&docs));
        let relay = byard_core::relay::Relay::new().expect("relay");
        let dispatcher = byard_core::bridge::Dispatcher::new(
            byard_core::bridge::ControllerRegistry::new(),
            relay.io_handle(),
            relay.io_result_sender(),
        );
        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.set_native_shared(shared);
        interp.set_clipboard(Box::new(MemoryClipboard::new()));
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            docs,
            _relay: relay,
            t: 0,
        };
        app.send(&[]);
        app.send(&[]);
        app
    }

    fn send(&mut self, events: &[InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp.render(&self.tree, &mut self.frame, W, H);
        // The events the paint found go out after it, and what they wrote is
        // drawn in the next frame.
        if self.interp.needs_another_frame() {
            self.interp.tick();
            self.frame.clear();
            self.interp.render(&self.tree, &mut self.frame, W, H);
        }
    }

    fn event(
        &mut self,
        kind: EventKind,
        pos: (f32, f32),
        payload: Option<InputPayload>,
        mods: KeyModifiers,
    ) -> InputEvent {
        self.t += 50;
        InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos,
            payload,
            time_ms: self.t,
            mods,
            ..InputEvent::default()
        }
    }

    fn press(&mut self, pos: (f32, f32), mods: KeyModifiers) {
        let down = self.event(EventKind::PointerDown, pos, None, mods);
        let up = self.event(EventKind::PointerUp, pos, None, mods);
        self.send(&[down, up]);
    }

    fn click(&mut self, pos: (f32, f32)) {
        self.t += 1000;
        self.press(pos, none());
    }

    fn key(&mut self, key: &str, mods: KeyModifiers) {
        let e = self.event(
            EventKind::KeyDown,
            (0.0, 0.0),
            Some(InputPayload::Key(key.into())),
            mods,
        );
        self.send(&[e]);
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let e = self.event(
                EventKind::TextInput,
                (0.0, 0.0),
                Some(InputPayload::Key(c.to_string())),
                none(),
            );
            self.send(&[e]);
        }
    }

    fn wheel(&mut self, at: (f32, f32), delta: (f32, f32), mods: KeyModifiers) {
        let mut e = self.event(
            EventKind::Wheel,
            at,
            Some(InputPayload::Wheel {
                phase: GesturePhase::Changed,
                precise: true,
            }),
            mods,
        );
        e.delta = delta;
        self.send(&[e]);
    }

    fn ime(&mut self, events: Vec<ImeEvent>) {
        self.t += 50;
        let t = self.t;
        let inputs: Vec<InputEvent> = events.into_iter().filter_map(|e| e.into_input(t)).collect();
        self.send(&inputs);
    }

    fn var(&self, name: &str) -> Value {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        self.interp.peek(sig)
    }

    fn int(&self, name: &str) -> i64 {
        match self.var(name) {
            Value::Int(n) => n,
            v => panic!("{name} is {v:?}"),
        }
    }

    fn string(&self, name: &str) -> String {
        match self.var(name) {
            Value::Str(s) => s,
            v => panic!("{name} is {v:?}"),
        }
    }

    fn text(&self) -> String {
        self.docs.get("main.byd").unwrap().snapshot().text
    }

    fn selection(&self) -> Selection {
        self.interp.code_selection("main.byd").unwrap()
    }

    /// The texts drawn, with where.
    fn drawn(&self) -> Vec<(String, f32, f32)> {
        self.frame
            .texts()
            .iter()
            .map(|t| (t.text.clone(), t.x, t.y))
            .collect()
    }

    /// Where the text `piece` was drawn: its left edge and middle.
    fn at_text(&self, piece: &str) -> (f32, f32) {
        let t = self
            .frame
            .texts()
            .iter()
            .find(|t| t.text == piece)
            .unwrap_or_else(|| panic!("{piece:?} not drawn: {:?}", self.drawn()));
        (t.x, t.y + t.font_size / 2.0)
    }
}

fn lines(n: usize) -> String {
    let mut out = String::new();
    for i in 1..=n {
        let _ = writeln!(out, "let v{i} = {i}");
    }
    out
}

#[test]
fn a_press_places_the_caret_and_typing_goes_there() {
    let mut app = App::new("let a = 1\nlet b = 2\n");
    let (x, y) = app.at_text("b");
    // A little into `b`: the caret goes before it.
    app.click((x + 1.0, y));
    assert_eq!(app.selection(), Selection::caret(Pos::new(1, 4)));
    app.type_text("x");
    assert_eq!(app.text(), "let a = 1\nlet xb = 2\n");
    assert_eq!((app.int("line"), app.int("column")), (2, 6));
    assert!(app.int("changes") >= 1);
    assert_eq!(app.string("typed"), "x");
    // Keys move it and edit; Enter keeps the indentation.
    app.key("End", none());
    app.key("Enter", none());
    app.type_text("z");
    assert_eq!(app.text(), "let a = 1\nlet xb = 2\nz\n");
}

#[test]
fn two_and_three_presses_select_a_word_and_a_line() {
    let mut app = App::new("let alpha = 1\nlet b = 2\n");
    let (x, y) = app.at_text("alpha");
    app.t += 1000;
    app.press((x + 4.0, y), none());
    app.press((x + 4.0, y), none());
    assert_eq!(
        app.selection(),
        Selection::new(Pos::new(0, 4), Pos::new(0, 9))
    );
    app.press((x + 4.0, y), none());
    assert_eq!(
        app.selection(),
        Selection::new(Pos::new(0, 0), Pos::new(1, 0))
    );
    // A drag from a press selects to where the pointer is.
    app.t += 1000;
    let (bx, by) = app.at_text("b");
    let down = app.event(EventKind::PointerDown, (x + 1.0, y), None, none());
    app.send(&[down]);
    let mv = app.event(EventKind::PointerMove, (bx + 1.0, by), None, none());
    app.send(&[mv]);
    let up = app.event(EventKind::PointerUp, (bx + 1.0, by), None, none());
    app.send(&[up]);
    assert_eq!(
        app.selection(),
        Selection::new(Pos::new(0, 4), Pos::new(1, 4))
    );
}

#[test]
fn the_editor_keeps_tab_and_its_keys_and_leaves_shortcuts_to_the_app() {
    let mut app = App::new("x\n");
    let (x, y) = app.at_text("x");
    app.click((x, y));
    app.key("Tab", none());
    assert_eq!(app.text(), "    x\n");
    app.key("Tab", shift());
    assert_eq!(app.text(), "x\n");
    // Mod+S is not the editor's: the app's shortcut runs.
    app.key("s", modk());
    assert_eq!(app.int("saved"), 1);
    // Mod+Z is.
    app.type_text("y");
    app.key("z", modk());
    assert_eq!(app.text(), "x\n");
    // Ctrl+Tab moves focus on.
    app.type_text("q");
    app.key(
        "Tab",
        KeyModifiers {
            ctrl: true,
            ..none()
        },
    );
    app.type_text("w");
    assert!(!app.text().contains('w'), "{}", app.text());
}

#[test]
fn while_completing_the_popup_keys_go_to_the_app() {
    let mut app = App::new("a\nb\n");
    let (x, y) = app.at_text("a");
    app.click((x, y));
    app.key("ArrowDown", none());
    assert_eq!(app.selection().head, Pos::new(1, 0));
    let popup = app.interp.var_signal(&Symbol::intern("popup")).unwrap();
    app.interp.write_var(popup, Value::Bool(true));
    app.send(&[]);
    app.key("ArrowUp", none());
    assert_eq!(app.selection().head, Pos::new(1, 0));
    assert_eq!(app.string("passed"), "ArrowUp");
    app.key("Enter", none());
    assert_eq!(app.text(), "a\nb\n");
    // Typing still types.
    app.type_text("c");
    assert_eq!(app.text(), "a\ncb\n");
}

#[test]
fn only_the_lines_in_view_are_drawn_and_the_wheel_scrolls() {
    let mut app = App::new(&lines(20_000));
    let numbers: Vec<String> = app
        .drawn()
        .into_iter()
        .map(|(t, ..)| t)
        .filter(|t| t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty())
        .collect();
    assert!(numbers.contains(&"1".to_string()));
    // 300 pixels of 22-pixel lines: 14 numbers, and each line's few runs.
    assert!(app.frame.texts().len() < 200, "{}", app.frame.texts().len());
    app.wheel((300.0, 150.0), (0.0, -22_000.0), none());
    assert_eq!(app.int("top"), 1001);
    assert!(app.drawn().iter().any(|(t, ..)| t == "1001"));
    assert!(!app.drawn().iter().any(|(t, ..)| t == "1"));
    // Sideways with Shift; this file is narrower than the editor, so nothing.
    app.wheel((300.0, 150.0), (0.0, -100.0), shift());
    assert_eq!(app.int("top"), 1001);
    // A key that moves the caret out of view scrolls to it.
    app.click(app.at_text("v1001"));
    app.key("End", modk());
    assert!(app.int("top") > 19_900, "{}", app.int("top"));
}

#[test]
fn copy_and_paste_go_through_the_interpreters_clipboard() {
    let mut app = App::new("one two\n");
    let (x, y) = app.at_text("one two");
    app.t += 1000;
    app.press((x + 2.0, y), none());
    app.press((x + 2.0, y), none());
    app.key("c", modk());
    app.key("End", none());
    app.key("v", modk());
    assert_eq!(app.text(), "one twoone\n");
    let mut clip = MemoryClipboard::new();
    clip.write_text("Z");
    app.interp.set_clipboard(Box::new(clip));
    app.key("v", modk());
    assert_eq!(app.text(), "one twooneZ\n");
}

#[test]
fn an_input_method_composes_at_the_caret_and_commits_there() {
    let mut app = App::new("ab\n");
    let (x, y) = app.at_text("ab");
    app.click((x, y));
    app.ime(vec![ImeEvent::Preedit {
        text: "に".into(),
        cursor: Some((3, 3)),
    }]);
    assert!(app.drawn().iter().any(|(t, ..)| t == "に"));
    assert_eq!(app.text(), "ab\n");
    app.ime(vec![
        ImeEvent::Preedit {
            text: String::new(),
            cursor: None,
        },
        ImeEvent::Commit("日本".into()),
    ]);
    assert_eq!(app.text(), "日本ab\n");
    // The caret steps over the two characters, one grapheme each.
    app.key("ArrowLeft", none());
    assert_eq!(app.selection().head, Pos::new(0, 3));
}

#[test]
fn the_text_follows_the_editor_wherever_it_is_drawn() {
    let app = App::new("let a = 1");
    let moved = App::with_source(
        &SRC.replace("    Column {", "    Column #[translate: (30, 50)] {"),
        "let a = 1",
    );
    let (still, moved) = (app.frame.texts(), moved.frame.texts());
    assert_eq!(still.len(), moved.len());
    for (a, b) in still.iter().zip(moved) {
        assert_eq!(a.text, b.text);
        assert!(
            (b.x - a.x - 30.0).abs() < 0.01 && (b.y - a.y - 50.0).abs() < 0.01,
            "{}: {:?} from {:?}",
            a.text,
            (b.x, b.y),
            (a.x, a.y)
        );
    }
}

#[test]
fn an_edit_from_the_apps_rust_asks_for_a_frame_and_is_drawn() {
    let mut app = App::new("a\n");
    assert!(!app.interp.has_pending_wake());
    let doc = app.docs.get("main.byd").unwrap();
    doc.update(|b| {
        b.edit(
            &[(Pos::new(0, 0), Pos::new(0, 1), "hello".to_string())],
            None,
        )
    });
    assert!(app.interp.has_pending_wake());
    app.send(&[]);
    assert!(app.drawn().iter().any(|(t, ..)| t == "hello"));
}

#[test]
fn an_unfocused_editor_wakes_nothing_and_a_focused_one_only_blinks() {
    let mut app = App::new("a\n");
    app.send(&[]);
    assert!(!app.interp.needs_another_frame());
    assert!(!app.interp.caret_is_blinking());
    let (x, y) = app.at_text("a");
    app.click((x, y));
    app.send(&[]);
    assert!(app.interp.caret_is_blinking());
    assert!(!app.interp.needs_another_frame());
    // Focus elsewhere stops the blink.
    let button = (50.0, 320.0);
    app.click(button);
    app.send(&[]);
    assert!(!app.interp.caret_is_blinking());
}

#[test]
fn the_pointer_resting_on_a_mark_tells_its_message() {
    let mut app = App::new("let x = 1\n");
    let doc = app.docs.get("main.byd").unwrap();
    let v = doc.read(byard_compiler::code::Buffer::version);
    doc.update(|b| {
        b.set_marks(
            v,
            vec![byard_compiler::code::Mark {
                start: Pos::new(0, 4),
                end: Pos::new(0, 5),
                severity: byard_compiler::code::Severity::Error,
                message: "`x` is never read".into(),
            }],
        )
    });
    app.send(&[]);
    let (x, y) = app.at_text("x");
    let mv = app.event(EventKind::PointerMove, (x + 2.0, y), None, none());
    app.send(&[mv]);
    assert_eq!(app.string("hovered"), "`x` is never read");
    // The squiggle is drawn under it, in the error colour.
    let squiggles = app
        .frame
        .instances()
        .iter()
        .filter(|i| i.rect[3] < 2.0 && i.rect[1] > y)
        .count();
    assert!(squiggles > 2, "{squiggles}");
}

#[test]
fn colours_come_from_the_syntax_attribute() {
    let app = App::new("let s = \"hi\"\n");
    let colour = |piece: &str| {
        app.frame
            .texts()
            .iter()
            .find(|t| t.text == piece)
            .map(|t| t.color)
            .unwrap()
    };
    assert_ne!(colour("let"), colour("\"hi\""));
    assert_eq!(
        colour("let"),
        byard_core::color::to_rgba(0x00CF_8E6D, false)
    );
}

#[test]
fn the_lines_of_the_blocks_above_stay_at_the_top_and_take_a_press() {
    let mut text = String::from("View Main() {\n    Column {\n");
    for i in 0..60 {
        let _ = writeln!(text, "        Text(\"{i}\")");
    }
    text.push_str("    }\n}\n");
    let mut app = App::new(&text);
    let doc = app.docs.get("main.byd").unwrap();
    let v = doc.read(byard_compiler::code::Buffer::version);
    let mut sticky = vec![vec![], vec![0]];
    sticky.extend(std::iter::repeat_n(vec![0, 1], 61));
    sticky.push(vec![0]);
    sticky.push(vec![]);
    doc.update(|b| b.set_sticky(v, sticky));
    app.wheel((300.0, 150.0), (0.0, -440.0), none());
    // Twenty lines down, `View` and `Column` are drawn in the top two rows.
    let (_, view_y) = app.at_text("View");
    let (_, column_y) = app.at_text("Column");
    assert!(
        view_y < 22.0 && column_y > 22.0 && column_y < 44.0,
        "{view_y} {column_y}"
    );
    // A press on the second goes to its line.
    app.click((300.0, 30.0));
    assert_eq!(app.selection().head, Pos::new(1, 4));
}

// ── What a person chooses (RFC-0087) ────────────────────────────────────────

const RED: [f32; 3] = [1.0, 0.0, 0.0];
const GREEN: [f32; 3] = [0.0, 1.0, 0.0];
const BLUE: [f32; 3] = [0.0, 0.0, 1.0];

impl App {
    /// An editor with `attrs` besides its own.
    fn choosing(attrs: &str, text: &str) -> Self {
        let src = SRC.replace(
            "sticky_lines: 3,",
            &format!("sticky_lines: 3,\n            {attrs}"),
        );
        Self::with_source(&src, text)
    }

    /// The boxes drawn in `color`, each `[x, y, width, height]`.
    fn boxes(&self, color: [f32; 3]) -> Vec<[f32; 4]> {
        let of = |b: &byard_core::BoxInstance| (b.rect, b.color);
        let plain = self.frame.instances().iter().map(of);
        let seen_through = self.frame.decorated().iter().map(|d| of(&d.base));
        plain
            .chain(seen_through)
            .filter(|(_, c)| (0..3).all(|i| (c[i] - color[i]).abs() < 0.02) && c[3] > 0.0)
            .map(|(rect, _)| rect)
            .collect()
    }

    fn texts(&self) -> Vec<String> {
        self.drawn().into_iter().map(|(text, ..)| text).collect()
    }

    fn select(&mut self, a: (usize, usize), b: (usize, usize)) {
        let sel = Selection::new(Pos::new(a.0, a.1), Pos::new(b.0, b.1));
        let doc = self.docs.get("main.byd").unwrap();
        doc.update(|b| b.set_selection(sel));
        self.send(&[]);
    }

    fn scrolled(&self) -> f32 {
        let doc = self.docs.get("main.byd").unwrap();
        doc.read(byard_compiler::code::Buffer::scroll).1
    }

    /// Presses at `from`, goes to `to` and lets go there.
    fn drag(&mut self, from: (f32, f32), to: (f32, f32), mods: KeyModifiers) {
        self.t += 1000;
        let down = self.event(EventKind::PointerDown, from, None, mods);
        self.send(&[down]);
        let way = self.event(EventKind::PointerMove, to, None, mods);
        self.send(&[way]);
        let up = self.event(EventKind::PointerUp, to, None, mods);
        self.send(&[up]);
    }
}

#[test]
fn the_numbers_count_from_the_caret_and_keep_their_room() {
    let mut app = App::choosing("relative_numbers: true, number_digits: 4,", "a\nb\nc\nd");
    app.select((2, 0), (2, 0));
    let numbers: Vec<String> = app
        .texts()
        .into_iter()
        .filter(|t| t.parse::<u32>().is_ok())
        .collect();
    assert_eq!(numbers, ["2", "1", "3", "1"]);
    let narrow = App::choosing("number_digits: 2,", "a").at_text("a").0;
    assert!(app.at_text("a").0 > narrow + 10.0);
}

#[test]
fn a_line_too_long_goes_on_in_the_next_row_and_is_edited_there() {
    let text = "    alpha beta gamma delta epsilon zeta eta theta\nend";
    let mut app = App::choosing(
        "wrap_lines: column, wrap_column: 24, place_lines: [2], scroll(s) => saved = (s.tops[0] ?? 0.0).round() ?? 0,",
        text,
    );
    // Its row begins as far in as the line.
    let (first, second) = (
        app.at_text("alpha beta gamma"),
        app.at_text("delta epsilon zeta"),
    );
    assert!((first.0 - second.0).abs() < 0.5, "{first:?} {second:?}");
    assert!((second.1 - first.1 - 22.0).abs() < 0.5);
    let end = app.at_text("end");
    assert!(end.1 > second.1 + 30.0);
    // What is under a press is what is drawn there.
    app.click((second.0 + 1.0, second.1));
    let head = app.selection().head;
    assert_eq!(head, Pos::new(0, text.find("delta").unwrap()));
    app.type_text("X");
    assert!(app.text().contains("gamma Xdelta"));
    app.key("ArrowUp", none());
    assert_eq!(app.selection().head, Pos::new(0, 5));
    // One number for the line, and one for the last.
    let numbers = app
        .texts()
        .iter()
        .filter(|t| *t == "1" || *t == "2")
        .count();
    assert_eq!(numbers, 2);
    // The app is told where a line it asks for is.
    let told = i16::try_from(app.int("saved")).unwrap();
    assert!(
        (app.at_text("end").1 - f32::from(told)).abs() < 22.0,
        "{told}"
    );
    assert_eq!(told % 22, 0);
}

#[test]
fn a_word_may_be_a_value() {
    let src = SRC
        .replace(
            "sticky_lines: 3,",
            "sticky_lines: 3, wrap_lines: typed.trim(),",
        )
        .replace("var typed: Str = \"\"", "var typed: Str = \"edge\"");
    let long = "word ".repeat(60);
    let app = App::with_source(&src, &long);
    let rows: std::collections::BTreeSet<u32> = app
        .drawn()
        .iter()
        .filter(|(t, ..)| t.starts_with("word"))
        .map(|(_, _, y)| y.to_bits())
        .collect();
    assert!(rows.len() > 3, "{rows:?}");
}

#[test]
fn spaces_guides_and_rulers_are_drawn_where_asked() {
    let text = "a {\n    b {\n        c \n    }\n}";
    let app = App::choosing(
        "whitespace: trailing, whitespace_color: 0xFF0000, guides: 0x00FF00, rulers: [10], ruler_color: 0x0000FF,",
        text,
    );
    // The one space after `c`, and no other.
    assert_eq!(app.boxes(RED).len(), 1);
    // One down three lines, and one more down the innermost.
    assert_eq!(app.boxes(GREEN).len(), 4);
    assert_eq!(app.boxes(BLUE).len(), 1);
    let marks = |app: &mut App, sel: ((usize, usize), (usize, usize))| {
        app.select(sel.0, sel.1);
        app.boxes(RED).len()
    };
    let mut app = App::choosing("whitespace: selection, whitespace_color: 0xFF0000,", text);
    assert_eq!(marks(&mut app, ((0, 0), (0, 0))), 0);
    assert_eq!(marks(&mut app, ((1, 0), (1, 6))), 5);
    let app = App::choosing("whitespace: all, tab_mark: \"T\",", "\ta");
    assert!(app.texts().contains(&"T".to_string()));
}

#[test]
fn the_block_the_caret_is_in_has_its_own_guide() {
    let text = "a {\n    b {\n        c\n\n        d\n    }\n    e\n}";
    let mut app = App::choosing("guides: 0x00FF00, guide_active: 0xFF0000,", text);
    app.select((2, 8), (2, 8));
    // The three lines inside of `b`, one with nothing on it.
    let lit = app.boxes(RED);
    assert_eq!(lit.len(), 3, "{lit:?}");
    app.select((6, 4), (6, 4));
    assert_eq!(app.boxes(RED).len(), 6);
}

#[test]
fn brackets_take_a_colour_for_how_deep_they_are() {
    let app = App::choosing("bracket_colors: [0xFF0000, 0x00FF00],", "a(b[c(d)])");
    let of = |color: [f32; 3]| -> Vec<&str> {
        app.frame
            .texts()
            .iter()
            .filter(|t| (0..3).all(|i| (t.color[i] - color[i]).abs() < 0.02))
            .map(|t| &*t.text)
            .collect()
    };
    assert_eq!(of(RED), ["(", "(", ")", ")"]);
    assert_eq!(of(GREEN), ["[", "]"]);
}

#[test]
fn what_is_selected_is_marked_wherever_else_it_is() {
    let mut app = App::choosing("same: 0xFF0000,", "row a row\nrow");
    app.select((0, 0), (0, 3));
    assert_eq!(app.boxes(RED).len(), 2);
    app.select((0, 0), (0, 0));
    assert_eq!(app.boxes(RED).len(), 0);
}

#[test]
fn the_wheel_goes_as_fast_as_asked_and_zooms_with_the_shortcut() {
    let attrs = "scroll_speed: 2.0, scroll_speed_alt: 5.0, zoom(n) => saved = saved + n,";
    let mut app = App::choosing(attrs, &lines(200));
    let at = (300.0, 150.0);
    app.wheel(at, (0.0, -10.0), none());
    assert!((app.scrolled() - 20.0).abs() < 0.01);
    let alt = KeyModifiers {
        alt: true,
        ..KeyModifiers::default()
    };
    app.wheel(at, (0.0, -10.0), alt);
    assert!((app.scrolled() - 70.0).abs() < 0.01);
    app.wheel(at, (0.0, 30.0), modk());
    app.wheel(at, (0.0, 20.0), modk());
    app.wheel(at, (0.0, -100.0), modk());
    assert_eq!(app.int("saved"), 1 + 1 - 4);
    assert!(
        (app.scrolled() - 70.0).abs() < 0.01,
        "a zoom scrolls nothing"
    );
}

#[test]
fn it_goes_past_the_last_line_as_far_as_asked() {
    let furthest = |past: &str| {
        let mut app = App::choosing(past, &lines(100));
        app.wheel((300.0, 150.0), (0.0, -100_000.0), none());
        app.scrolled()
    };
    let end = 101.0 * 22.0 - 300.0;
    let near = |a: f32, b: f32| assert!((a - b).abs() < 0.1, "{a} {b}");
    near(furthest("scroll_past: none,"), end);
    near(
        furthest("scroll_past: margin, margin_lines: 4,"),
        end + 88.0,
    );
    near(furthest("scroll_past: page,"), 100.0 * 22.0);
    near(furthest(""), end + 100.0);
}

#[test]
fn as_many_lines_as_asked_are_kept_round_the_caret() {
    let mut app = App::choosing("margin_lines: 5,", &lines(200));
    app.select((50, 0), (50, 0));
    // The last line in view is five under it.
    assert!((app.scrolled() + 300.0 - 56.0 * 22.0).abs() < 0.1);
    app.select((40, 0), (40, 0));
    assert!((app.scrolled() - 35.0 * 22.0).abs() < 0.1);
    let doc = app.docs.get("main.byd").unwrap();
    doc.update(|b| {
        b.set_selection(Selection::caret(Pos::new(100, 0)));
        b.reveal_in_the_middle();
    });
    app.send(&[]);
    assert!((app.scrolled() + 139.0 - 100.0 * 22.0).abs() < 0.1);
}

#[test]
fn what_is_selected_is_dragged_to_another_place() {
    let mut app = App::choosing("drag_text: true,", "one two three");
    let at = app.at_text("one two three");
    let letter = |i: u8| (at.0 + 13.0 * 0.6 * f32::from(i), at.1);
    app.select((0, 0), (0, 4));
    let (from, to) = (letter(1), letter(40));
    app.drag(from, to, none());
    assert_eq!(app.text(), "two threeone ");
    app.key("z", modk());
    let alt = KeyModifiers {
        alt: true,
        ..KeyModifiers::default()
    };
    app.select((0, 0), (0, 4));
    app.drag(from, to, alt);
    assert_eq!(app.text(), "one two threeone ");
    // A press that goes nowhere puts the caret there.
    app.click(from);
    assert!(app.selection().is_empty());
}

#[test]
fn the_caret_has_the_shape_asked_and_need_not_blink() {
    let caret = |shape: &str| {
        let attrs = format!("caret_shape: {shape}, caret_color: 0xFF0000, caret_blink: false,");
        let mut app = App::choosing(&attrs, "abc");
        let at = app.at_text("abc");
        app.click(at);
        app.boxes(RED)
    };
    let bar = caret("bar");
    assert_eq!((bar.len(), bar[0][2]), (1, 2.0));
    assert!(caret("block")[0][2] > 5.0);
    let under = caret("underline");
    assert!(under[0][2] > 5.0 && under[0][3] < 2.1);
    assert_eq!(caret("hollow").len(), 4);
}

#[test]
fn a_gliding_caret_is_on_its_way_for_a_moment() {
    let mut app = App::choosing(
        "caret_glide: true, caret_color: 0xFF0000,",
        "abcdefghijklmnopqrst",
    );
    let at = app.at_text("abcdefghijklmnopqrst");
    app.interp.set_now_ms(1_000);
    app.click(at);
    app.interp.set_now_ms(2_000);
    app.key("End", none());
    app.interp.set_now_ms(2_030);
    app.send(&[]);
    let on_its_way = app.boxes(RED)[0][0];
    app.interp.set_now_ms(2_200);
    app.send(&[]);
    let there = app.boxes(RED)[0][0];
    assert!(
        on_its_way > at.0 + 1.0 && on_its_way < there - 1.0,
        "{on_its_way} {there}"
    );
}

#[test]
fn a_mark_says_what_it_is_after_its_line() {
    let marked = |attrs: &str| {
        let mut app = App::choosing(attrs, "let a = 1\n");
        let doc = app.docs.get("main.byd").unwrap();
        doc.update(|b| {
            let mark = byard_compiler::code::Mark {
                start: Pos::new(0, 4),
                end: Pos::new(0, 5),
                severity: byard_compiler::code::Severity::Warning,
                message: "never read\nmore of it".to_string(),
            };
            b.set_marks(b.version(), vec![mark])
        });
        app.send(&[]);
        let says = app.texts().contains(&"never read".to_string());
        (says, app.boxes(RED).len())
    };
    let red = "warning_color: 0xFF0000,";
    let (says, waves) = marked(red);
    assert!(!says && waves > 0);
    assert!(marked(&format!("{red} mark_text: true,")).0);
    assert_eq!(
        marked(&format!("{red} marks: error, mark_text: true,")),
        (false, 0)
    );
}

#[test]
fn the_bars_are_there_when_asked_with_their_marks() {
    let red = "scrollbar: 0xFF0000,";
    let shown = |attrs: &str| App::choosing(&format!("{red} {attrs}"), &lines(200));
    assert_eq!(shown("").boxes(RED).len(), 1);
    assert_eq!(shown("scrollbar_shown: never,").boxes(RED).len(), 0);
    let mut app = shown("scrollbar_shown: auto,");
    assert_eq!(app.boxes(RED).len(), 0);
    let over = app.event(EventKind::PointerMove, (300.0, 150.0), None, none());
    app.send(&[over]);
    assert_eq!(app.boxes(RED).len(), 1);
    let away = app.event(EventKind::PointerMove, (300.0, 500.0), None, none());
    app.send(&[away]);
    app.send(&[]);
    assert_eq!(app.boxes(RED).len(), 0);

    let mut app = shown("scrollbar_marks: [\"caret\"], caret_color: 0x0000FF,");
    app.select((100, 0), (100, 0));
    let mark = app.boxes(BLUE);
    assert_eq!(mark.len(), 1);
    assert!((mark[0][1] - 146.0).abs() < 1.0, "{mark:?}");
}

#[test]
fn the_picture_of_the_code_takes_a_press_to_its_place() {
    let mut app = App::choosing("minimap: 80,", &lines(1_000));
    let narrower = App::new(&lines(1_000));
    let bar = |app: &App| app.frame.instances().len() + app.frame.decorated().len();
    assert!(bar(&app) > bar(&narrower) + 100);
    app.click((560.0, 290.0));
    let down = app.scrolled();
    assert!(down > 1_000.0, "{down}");
    // At its middle is the middle of the text.
    app.docs
        .get("main.byd")
        .unwrap()
        .update(|b| b.set_scroll((0.0, 0.0)));
    app.drag((560.0, 10.0), (560.0, 298.0), none());
    assert!(app.scrolled() > 1_000.0);
}

#[test]
fn a_selection_is_one_shape_with_its_corners_round() {
    let mut app = App::choosing(
        "selection: 0xFF0000, selection_radius: 4.0,",
        "abcdefgh\nabcdefgh\nabc",
    );
    app.select((0, 2), (2, 2));
    let radii: Vec<[f32; 4]> = app
        .frame
        .instances()
        .iter()
        .filter(|b| b.color[0] > 0.9 && b.color[1] < 0.1)
        .map(|b| b.radii)
        .collect();
    // Top left, top right, bottom right, bottom left.
    assert_eq!(
        radii,
        [
            [4.0, 4.0, 0.0, 0.0],
            [4.0, 0.0, 4.0, 0.0],
            [0.0, 0.0, 4.0, 4.0]
        ]
    );
}

// ── Budgets (RFC-0079 §8) ────────────────────────────────────────────────

/// Counts the allocations made on the thread that asked, so the other
/// tests of this binary, on their threads, are not counted. The one place
/// this crate's tests write `unsafe`: a global allocator is an unsafe trait.
#[allow(unsafe_code)]
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    pub struct Counting;

    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }

    // SAFETY: every call is passed to `System` unchanged; the only addition
    // is a bump of a thread-local counter, which allocates nothing.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            bump();
            // SAFETY: the caller's contract, passed on.
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the caller's contract, passed on.
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            bump();
            // SAFETY: the caller's contract, passed on.
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    fn bump() {
        let _ = ON.try_with(|on| {
            if on.get() {
                let _ = COUNT.try_with(|c| c.set(c.get() + 1));
            }
        });
    }

    /// The allocations `f` made on this thread.
    pub fn allocations(f: impl FnOnce()) -> usize {
        COUNT.with(|c| c.set(0));
        ON.with(|on| on.set(true));
        f();
        ON.with(|on| on.set(false));
        COUNT.with(Cell::get)
    }
}

#[global_allocator]
static ALLOCATOR: counting::Counting = counting::Counting;

/// A ceiling from `ci/budgets.toml`.
fn ceiling(section: &str, key: &str) -> u64 {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path).expect("read ci/budgets.toml");
    let budgets: toml::Table = text.parse().expect("ci/budgets.toml is TOML");
    budgets
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| panic!("ci/budgets.toml has no [{section}] {key}"))
}

/// Stockroom's product list, over and over, to `n` lines: real byld for
/// the highlighting to read.
fn big_file(n: usize) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/inventory/src/products.byd");
    let one = std::fs::read_to_string(path).expect("the inventory example");
    let mut out = String::new();
    while out.lines().count() < n {
        out.push_str(&one);
    }
    out.lines().take(n).collect::<Vec<_>>().join("\n") + "\n"
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
fn opening_twenty_thousand_lines_and_typing_in_them_fit_their_budgets() {
    let text = big_file(20_000);
    // The best of three: the first one also reads the fonts, and any of them
    // can wait for the tests that run beside it.
    let mut opened = f64::INFINITY;
    let mut open = || {
        let started = std::time::Instant::now();
        let app = App::new(&text);
        opened = opened.min(started.elapsed().as_secs_f64() * 1000.0);
        app
    };
    drop((open(), open()));
    let mut app = open();
    let open_limit = ceiling("code_editor", "open_20k_lines_ms");

    // The caret in the middle of the file, then a character typed at a time:
    // each the frame that takes it and draws it.
    app.key("PageDown", none());
    app.docs.get("main.byd").unwrap().update(|b| {
        b.set_selection(Selection::caret(Pos::new(10_000, 4)));
    });
    app.click((300.0, 100.0));
    let mut times = Vec::new();
    for c in "Text(\"typed\")".chars() {
        let e = app.event(
            EventKind::TextInput,
            (0.0, 0.0),
            Some(InputPayload::Key(c.to_string())),
            none(),
        );
        let t = std::time::Instant::now();
        app.send(&[e]);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let typed = median(times);
    let key_limit = ceiling("code_editor", "keystroke_frame_ms");
    println!(
        "code editor, 20,000 lines: opened and drawn in {opened:.1} ms (ceiling {open_limit}), \
         a character typed and drawn in {typed:.2} ms (median, ceiling {key_limit})"
    );
    let doc = app.docs.get("main.byd").unwrap();
    assert!(doc.snapshot().text.contains("Text(\"typed\")"));
    #[allow(clippy::cast_precision_loss)]
    {
        assert!(opened <= open_limit as f64, "opening took {opened:.1} ms");
        assert!(typed <= key_limit as f64, "a keystroke took {typed:.2} ms");
    }
}

#[test]
fn a_steady_frame_of_an_idle_editor_allocates_within_budget() {
    let mut app = App::new(&big_file(2_000));
    // Settled: the lines in view lexed, the widths measured, the buffers of
    // the frame at their size.
    for _ in 0..4 {
        app.send(&[]);
    }
    let first = counting::allocations(|| app.send(&[]));
    let steady = counting::allocations(|| app.send(&[]));
    // The same view with the editor's document not open: the editor draws
    // nothing, and the rest of the frame is the same.
    let mut bare = App::with_source(&SRC.replace("\"main.byd\"", "\"none.byd\""), "");
    for _ in 0..4 {
        bare.send(&[]);
    }
    let without = counting::allocations(|| bare.send(&[]));
    let extra = steady.saturating_sub(without);
    // What an editor allocates a frame is its handlers, made again each
    // frame as every element's are: the same for fewer lines shown and a
    // larger file.
    let mut small = App::with_source(&SRC.replace("height: 300", "height: 40"), &big_file(20_000));
    for _ in 0..4 {
        small.send(&[]);
    }
    let fewer = counting::allocations(|| small.send(&[]));
    assert_eq!(
        fewer, steady,
        "the allocations of a frame follow the lines drawn"
    );
    let limit = ceiling("code_editor", "steady_frame_allocations");
    println!(
        "code editor, idle: {steady} allocations a frame (the one before {first}), \
         {without} without the editor's text, {extra} more (ceiling {limit})"
    );
    assert_eq!(first, steady, "an idle frame allocates the same each time");
    assert!(
        u64::try_from(extra).unwrap_or(u64::MAX) <= limit,
        "a steady frame of an idle editor made {extra} more allocations than one without \
         it, over {limit}"
    );
}

#[test]
fn a_panel_over_the_editor_keeps_the_wheel() {
    let source = r#"
View Main() {
    var top = 1
    var list = 0.0
    ZStack #[width: 800, height: 600, alignment: top_start] {
        CodeEditor #[
            document: "main.byd",
            width: 800,
            height: 600,
            scroll(s) => top = s.line,
        ]
        Overlay #[scrim: 0x80000000] {
            Box #[anchor: center, width: 300, height: 200] {
                ScrollView #[width: 300, height: 200, offset: (0, list)] {
                    Column { Box #[width: 300, height: 1000, bg: 0x404040] }
                }
            }
        }
    }
}
"#;
    let mut app = App::with_source(source, &lines(500));
    app.wheel((400.0, 300.0), (0.0, -100.0), none());
    assert_eq!(app.var("list"), Value::Float(100.0));
    // Past its end, and beside it: the code stays where it was.
    app.wheel((400.0, 300.0), (0.0, -5_000.0), none());
    app.wheel((400.0, 300.0), (0.0, -100.0), none());
    app.wheel((20.0, 20.0), (0.0, -2_200.0), none());
    assert_eq!(app.int("top"), 1);
}
